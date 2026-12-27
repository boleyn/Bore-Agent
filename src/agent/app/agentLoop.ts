import { delegationRole, roleInstructions } from "../delegation/roles";
import { contextLimits } from "../context/budget";
import type { HostFrame } from "../sandbox/types";
import { createToolDisclosure, toolCatalog } from "../tools/disclosure";
import { encodeProjectFile } from "../sandbox/paths";
import { randomUUID } from "node:crypto";
import type { AgentModelClient } from "./modelClient";
import type { ChatCompletionMessageParam } from "openai/resources/chat/completions";
import type { SdkContentBlock } from "@shared/chat/sdkMessages";
import {
  isExportableProjectPath,
  normalizeVirtualPath,
  type Sandbox,
} from "../sandbox";
import type {
  InteractionDecision,
  InteractionKind,
  ToolEventEmitter,
  ToolRegistry,
} from "../tools";
import { getContextWindowForModel } from "./context";

export type InteractionTransport = (request: {
  kind: InteractionKind;
  toolName: string;
  toolUseId: string;
  input: unknown;
  signal?: AbortSignal;
}) => Promise<InteractionDecision | null>;

type AgentLoopInput = {
  hermes?: {
    chatId: string;
    memoryEnabled: boolean;
    skillsEnabled: boolean;
    selectedSkills: string[];
    skills: import("../skills/catalog").HermesSkill[];
    legacyMemory?: { memory: string[]; user: string[] };
  };
  onUsage?: (tokens: number) => void;
  hostMcp?: boolean;
  goal?: import("./goal").SessionGoal;
  executionPrompt?: string;
  backgroundTasks?: import("../tools/types").ToolContext["backgroundTasks"];
  client: AgentModelClient;
  model: string;
  temperature: number;
  reasoningEffort?: "low" | "medium" | "high" | "xhigh";
  maxContext?: number;
  maxIterations: number;
  systemPrompt: string;
  messages: ChatCompletionMessageParam[];
  sandbox: Sandbox;
  registry: ToolRegistry;
  skills?: import("../skills/catalog").SkillCatalog;
  emit: ToolEventEmitter;
  requestInteraction: InteractionTransport;
  userId?: string;
  projectToken?: string;
  permissionMode: string;
  inputProjectPaths: Set<string>;
  signal?: AbortSignal;
  isSubagent?: boolean;
  parentToolUseId?: string;
};

type AgentLoopResult = {
  messages: ChatCompletionMessageParam[];
  assistantText: string;
  assistantBlocks: SdkContentBlock[];
  usage?: {
    input_tokens: number;
    output_tokens: number;
    cached_input_tokens?: number;
  };
  runUsage: { calls: number; totalTokens: number };
  permissionMode: string;
  pendingInteraction: boolean;
  stopReason: string | null;
};

type Chunk = import("openai/resources/chat/completions").ChatCompletionChunk;
const object = (v: unknown): v is HostFrame =>
  Boolean(v && typeof v === "object" && !Array.isArray(v));

// Carry a bounded burst of chunks per round trip. Keep a single outstanding
// next() while a slow provider is idle, so a deadline cannot lose a delta.
async function* bursts(stream: AsyncIterable<Chunk>) {
  const it = stream[Symbol.asyncIterator]();
  let pending = it.next();
  try {
    for (;;) {
      const chunks: Chunk[] = [];
      let timer: number | NodeJS.Timeout | undefined;
      const deadline = new Promise<undefined>((resolve) => {
        timer = setTimeout(resolve, 24);
      });
      try {
        while (chunks.length < 64) {
          const result = await Promise.race([pending, deadline]);
          if (!result) break;
          if (result.done) {
            yield { chunks, done: true };
            return;
          }
          chunks.push(result.value);
          pending = it.next();
          void pending.catch(() => {});
        }
      } finally {
        clearTimeout(timer);
      }
      if (chunks.length) yield { chunks, done: false };
      else await pending;
    }
  } finally {
    await it.return?.();
  }
}

const eventTypes = new Set([
  "text_delta",
  "thinking_delta",
  "tool_use_start",
  "tool_use_delta",
  "tool_result",
  "agent_tool_use_start",
  "agent_tool_use_delta",
  "agent_tool_result",
  "compact_boundary",
]);
const statusPhases = new Set([
  "context_usage",
  "session_summary",
  "mode_changed",
]);

/** Gateway for a single host turn. Model credentials, device grants and plugin
 * credentials stay here. The agent runs on the selected host. */
export async function runAgentLoop(
  initial: AgentLoopInput,
): Promise<AgentLoopResult> {
  const input = { ...initial };
  const host = input.sandbox.host;
  if (!host) throw new Error("未连接到 bore-host 智能体，请更新连接器后重试。");
  input.signal?.throwIfAborted();
  const runId = randomUUID();
  const maxContext = input.maxContext ?? getContextWindowForModel(input.model);
  const execution = { ...input, permissionMode: "default" };
  const canApprove = input.permissionMode === "plan" && !input.isSubagent;
  let disclosed = createToolDisclosure(input.registry, input);
  const approvedTools = canApprove
    ? createToolDisclosure(input.registry, execution)
    : undefined;
  const schemas = () => disclosed.toOpenAITools(disclosed.available(input));
  const start = {
    ...(input.hermes && { ...input.hermes, projectToken: input.projectToken }),
    model: input.model,
    temperature: input.temperature,
    reasoningEffort: input.reasoningEffort,
    maxContext,
    maxIterations: input.maxIterations,
    systemPrompt: input.systemPrompt,
    messages: input.messages,
    permissionMode: input.permissionMode,
    // The native host reconstructs public schemas from this authorized snapshot.
    // Older desktop connectors continue to consume the flat tools arrays.
    catalog: toolCatalog(input.registry, input),
    executionCatalog: canApprove ? toolCatalog(input.registry, execution) : undefined,
    hostMcp: Boolean(input.hostMcp && !input.isSubagent),
    tools: schemas(),
    hostTools: input.registry
      .available(canApprove ? execution : input)
      .filter((tool) => tool.toolset === "file" || tool.toolset === "terminal")
      .map((tool) => tool.name),
    executionTools: approvedTools?.toOpenAITools(
      approvedTools.available(execution),
    ),
    goal: input.goal,
    executionPrompt: input.executionPrompt,
    isSubagent: Boolean(input.isSubagent),
    parentToolUseId: input.parentToolUseId,
  };

  async function filesChanged(paths: unknown) {
    if (input.isSubagent || !Array.isArray(paths)) return;
    const files: Record<string, { code: string }> = {};
    for (const path of paths) {
      if (typeof path !== "string") continue;
      const name = normalizeVirtualPath(path);
      if (!isExportableProjectPath(name) && !input.inputProjectPaths.has(name))
        continue;
      try {
        const meta = await input.sandbox.fs.stat(name);
        if (meta?.type === "file" && meta.size <= 2 * 1024 * 1024) {
          files[name] = {
            code: encodeProjectFile(await input.sandbox.fs.readFile(name)),
          };
        }
      } catch {
        /* A subsequent command may already have moved the file. */
      }
    }
    if (Object.keys(files).length)
      input.emit("stream_event", { subtype: "files_updated", files });
  }

  async function dispatch(call: HostFrame) {
    if (
      typeof call.name !== "string" ||
      typeof call.id !== "string" ||
      !object(call.input) ||
      call.mode !== input.permissionMode
    )
      throw new Error("Invalid host tool request");
    const { name, id, input: args } = call;
    const toolName =
      name === "call_dynamic_tool" && typeof args.tool_name === "string"
        ? args.tool_name
        : name;
    let pendingInteraction = false;
    let approved = false;
    let runUsage: AgentLoopResult["runUsage"] | undefined;
    const result = await disclosed.dispatch(name, args, {
      sandbox: input.sandbox,
      backgroundTasks: input.backgroundTasks,
      skills: input.skills,
      toolUseId: id,
      signal: input.signal,
      emit: input.emit,
      projectToken: input.projectToken,
      userId: input.userId,
      permissionMode: input.permissionMode,
      isSubagent: input.isSubagent,
      async requestInteraction(kind, payload) {
        pendingInteraction = true;
        const decision = await input.requestInteraction({
          kind,
          toolName,
          toolUseId: id,
          input: payload,
          signal: input.signal,
        });
        approved =
          canApprove &&
          kind === "plan_approval" &&
          toolName === "ExitPlanMode" &&
          decision?.decision === "approve";
        return decision;
      },
      async runSubagent(sub) {
        const role = delegationRole(sub.subagentType, input.permissionMode);
        const child = await runAgentLoop({
          ...input,
          systemPrompt:
            input.systemPrompt +
            "\nRole: isolated subagent. " +
            roleInstructions[role],
          maxContext: Math.min(maxContext, 64000),
          maxIterations: Math.min(12, input.maxIterations),
          messages: [{ role: "user", content: sub.prompt }],
          goal: undefined,
          isSubagent: true,
          parentToolUseId: sub.toolUseId,
          permissionMode:
            role === "general-purpose" ? input.permissionMode : "plan",
          signal: sub.signal ?? input.signal,
        });
        runUsage = child.runUsage;
        if (
          child.messages.at(-1)?.role !== "assistant" ||
          !child.assistantText.trim()
        )
          throw new Error("Subagent ended without a final answer");
        return child.assistantText;
      },
    });
    if (approved && !result.isError && approvedTools) {
      input.permissionMode = "default";
      input.systemPrompt = input.executionPrompt || input.systemPrompt;
      disclosed = approvedTools;
    }
    await filesChanged(result.changedPaths);
    return { ...result, approved, pendingInteraction, runUsage };
  }

  let completed = false;
  let calls = 0;
  let summaries = 0;
  let compacting = false;
  let stream: ReturnType<typeof bursts> | undefined;
  const controller = new AbortController();
  const signal = input.signal
    ? AbortSignal.any([input.signal, controller.signal])
    : controller.signal;
  let cancellation: Promise<unknown> | undefined;
  const cancel = () => {
    cancellation ??= host.exchange({ op: "cancel", runId }).catch(() => {});
  };
  input.signal?.addEventListener("abort", cancel, { once: true });
  try {
    if (!input.isSubagent)
      input.emit("status", {
        phase: "host_connected",
        kind: input.sandbox.kind,
        runtime: input.hermes ? "hermes" : "bore-host",
      });
    let response = await host.exchange({ op: "start", runId, frame: start });
    for (;;) {
      signal.throwIfAborted();
      for (const event of Array.isArray(response.events)
        ? response.events
        : []) {
        if (!object(event) || !object(event.data)) continue;
        const data = event.data;
        if (
          event.event === "stream_event" &&
          eventTypes.has(String(data.subtype))
        )
          input.emit("stream_event", data);
        if (event.event === "control" && !input.isSubagent) {
          // Never accept approval or mode changes from a workspace process.
          const interaction = data.interaction;
          if (object(interaction) && interaction.type === "plan_progress"
              && typeof interaction.requestId === "string" && object(interaction.payload)
              && Array.isArray(interaction.payload.plan)) {
            input.emit("control", { interaction: {
              type: "plan_progress", requestId: interaction.requestId, payload: interaction.payload,
            } });
          }
        }
        if (event.event === "status") {
          if (data.phase === "host_files") await filesChanged(data.paths);
          else if (
            data.text === "token_budget" ||
            statusPhases.has(String(data.phase))
          )
            input.emit("status", data);
        }
      }
      let frame: unknown;
      switch (response.type) {
        case "done": {
          const result = response.result as AgentLoopResult;
          if (
            !result?.runUsage ||
            !Array.isArray(result.messages) ||
            !Array.isArray(result.assistantBlocks) ||
            result.permissionMode !== input.permissionMode
          )
            throw new Error("Invalid agent result");
          completed = true;
          return result;
        }
        case "error":
          throw new Error(String(response.error || "host_agent_error"));
        case "poll":
          break;
        case "tool":
          frame = await dispatch(response);
          break;
        case "parallel": {
          const list = response.calls;
          if (
            !Array.isArray(list) ||
            list.length !== 2 ||
            !list.every(
              (call) =>
                call?.name === "call_dynamic_tool" &&
                call.input?.tool_name === "Agent" &&
                !call.input.arguments?.background &&
                (input.permissionMode === "plan" ||
                  ["explore", "review"].includes(
                    call.input.arguments?.subagent_type,
                  )),
            )
          )
            throw new Error("Invalid parallel tool batch");
          frame = { results: await Promise.all(list.map(dispatch)) };
          break;
        }
        case "model":
        case "more": {
          try {
            if (response.type === "model") {
              const body = response.body;
              compacting = object(body) && body.bore_compaction === true;
              if (
                stream ||
                (compacting ? ++summaries : ++calls) > input.maxIterations ||
                !object(body) ||
                !Array.isArray(body.messages)
              )
                throw new Error("Invalid model request");
              // Bind provider, model, limits and tool schemas to the authenticated session.
              const tools = compacting ? [] : schemas();
              if (!compacting && input.hermes && Array.isArray(body.tools)) {
                // Trust only native schemas for the enabled Hermes features.
                // A worker cannot replace the gateway's authenticated tools.
                const allowed = new Set(input.hermes.skillsEnabled ? ["skills_list", "skill_view"] : []);
                if (input.hermes.memoryEnabled && !input.isSubagent &&
                    ["default", "goal"].includes(input.permissionMode)) allowed.add("memory");
                for (const tool of body.tools) {
                  if (tool?.type === "function" && allowed.delete(tool.function?.name) &&
                      object(tool.function.parameters) && JSON.stringify(tool).length <= 32768) tools.push(tool);
                }
              }
              stream = bursts(
                await input.client.stream(
                  {
                    model: input.model,
                    messages: body.messages,
                    temperature: compacting ? 0 : input.temperature,
                    ...(tools.length
                      ? { tools, tool_choice: "auto" as const }
                      : {}),
                    ...(!compacting && input.reasoningEffort
                      ? { reasoning_effort: input.reasoningEffort }
                      : {}),
                    max_tokens: compacting
                      ? Math.min(1200, contextLimits(maxContext).output)
                      : contextLimits(maxContext).output,
                    stream: true,
                    stream_options: { include_usage: true },
                  } as Parameters<AgentModelClient["stream"]>[0],
                  signal,
                ),
              );
            }
            if (!stream) throw new Error("No active model stream");
            const burst = await stream.next();
            if (burst.done) throw new Error("Model stream closed");
            for (const chunk of burst.value.chunks) {
              if (chunk.usage) input.onUsage?.(chunk.usage.total_tokens);
            }
            frame = burst.value;
            if (burst.value.done) {
              await stream.return(undefined);
              stream = undefined;
            }
          } catch (error) {
            if (!compacting || signal.aborted) throw error;
            await stream?.return(undefined).catch(() => {});
            stream = undefined;
            frame = { error: "context_summary_unavailable" };
          }
          break;
        }
        default:
          throw new Error("Unknown bore-host response");
      }
      signal.throwIfAborted();
      response = await host.exchange({ op: "next", runId, frame });
    }
  } finally {
    input.signal?.removeEventListener("abort", cancel);
    controller.abort();
    if (!completed) cancel();
    await stream?.return(undefined).catch(() => {});
    await cancellation;
  }
}
