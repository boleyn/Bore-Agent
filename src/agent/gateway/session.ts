import { randomUUID } from "node:crypto";
import { runLocalBrowser } from "@/server/localDevice/browser";
import { LocalBrowserToolInputSchema, localBrowserToolParameters, localBrowserToolResult } from "../tools/builtin/localBrowserTool";
import { listImportedMcpConfigs } from "@server/plugins/store";
import type { DeviceAccess } from "@/types/projectWorkspace";
import { createLocalDeviceExecutor } from "../sandbox/environments/localDevice";
import { BashTool, runTerminalCommand } from "../tools/builtin/terminalTool";
import { librarySpacePlugin } from "@server/library/spacePlugin";
import { siteConnectionsPlugin } from "@server/library/sitePlugin";
import { schedulePlugin } from "@server/schedules/plugin";
import { delegationRole, roleInstructions } from "../delegation/roles";
import { goalStatusTool, resumeGoal, type SessionGoal } from "../app/goal";
import { AgentTaskStore } from "../delegation/taskStore";
import { ContextArtifacts } from "../context/artifacts";
import { contextIdentity, replayCheckpoint, type ContextCheckpoint } from "../context/transcript";
import { resolveModelConnection } from "./modelConnection";
import { loadPluginPolicy } from "../plugins/config";
import { createWebInteractionTransport } from "./interactions";
import path from "node:path";
import type { SdkMessagePayload } from "@shared/chat/sdkMessages";
import { createSdkMessage, type SdkMessage } from "@shared/chat/sdkMessages";
import type { SdkStreamEventName } from "@shared/network/sdkStreamEvents";
import {
  PluginRuntime,
  builtinPlugins,
  createMcpPlugin,
  type PluginPolicy,
} from "../plugins";
import { sessionSearch } from "../memory/sessionSearch";
import { MemoryStore } from "../memory";
import {
  collectSystemSkillFiles,
  createSandbox,
  excludeProjectOverrides,
  isExportableProjectPath,
  normalizeVirtualPath,
  type ProjectFiles,
  type SandboxKind,
} from "../sandbox";
import { getDisabledBuiltinSkillTokens, getEnabledBuiltinSkills, getSelectedCustomSkills } from "@/server/skills/store";
import { createSkillCatalog } from "../skills/catalog";
import { getContextWindowForModel } from "../app/context";
import { runAgentLoop } from "../app/agentLoop";
import {
  createAgentModelClient,
  type AgentModelConnection,
} from "../app/modelClient";
import { getAgentRuntimeConfig } from "../app/config";
import {
  extractCurrentAttachments,
  extractSystemDirectives,
  toOpenAIHistory,
} from "../app/history";
import { buildSystemPrompt, buildTurnContext } from "../prompts";

export type AgentSessionInput = {
  previousGoal?: SessionGoal;
  persistGoal?: (goal: SessionGoal) => Promise<void>;
  onUsage?: (tokens: number) => void;
  recordBackgroundUsage?: (id: string, usage: { calls: number; totalTokens: number }) => Promise<void>;
  plugins?: PluginPolicy;
  isSubagent?: boolean;
  nonInteractive?: boolean;
  subagentRole?: string;
  checkpoint?: ContextCheckpoint;
  currentMessages?: SdkMessagePayload[];
  token: string;
  projectName?: string;
  projectDirectory?: string;
  legacyProjectDirectory?: string;
  userId?: string;
  reasoningEffort?: "low" | "medium" | "high" | "xhigh";
  chatId: string;
  selectedModel: string;
  modelConnection?: AgentModelConnection;
  selectedSkills: string[];
  historyMessages?: unknown;
  projectFiles?: ProjectFiles;
  permissionMode?: unknown;
  messages: SdkMessagePayload[];
  abortSignal?: AbortSignal;
  sandboxKind?: SandboxKind;
  connector?: { url?: string; token?: string; deviceId?: string; grantId?: string; workdir?: string; userId?: string };
  deviceAccess?: DeviceAccess;
  onEvent: (event: SdkStreamEventName, data: Record<string, unknown>) => void;
};

export type AgentSessionResult = {
  runUsage?: { calls: number; totalTokens: number };
  taskResult?: string;
  checkpoint?: ContextCheckpoint;
  assistantMessage: SdkMessage;
  updatedFiles?: Record<string, { code: string }>;
};

const comparableProjectContent = (code: string) =>
  code.replace(
    /^data:[^;,]*;base64,/i,
    "data:application/octet-stream;base64,",
  );

const diffProjectFiles = (
  before: ProjectFiles | undefined,
  after: Record<string, { code: string }>,
  ignoredBaseline?: ProjectFiles,
): Record<string, { code: string }> => {
  const beforeMap = new Map<string, string>();
  for (const [rawPath, file] of Object.entries(before || {})) {
    beforeMap.set(
      normalizeVirtualPath(rawPath),
      comparableProjectContent(typeof file?.code === "string" ? file.code : ""),
    );
  }
  const ignoredMap = new Map<string, string>();
  for (const [rawPath, file] of Object.entries(ignoredBaseline || {})) {
    ignoredMap.set(
      normalizeVirtualPath(rawPath),
      comparableProjectContent(typeof file?.code === "string" ? file.code : ""),
    );
  }

  const changed: Record<string, { code: string }> = {};
  for (const [rawPath, file] of Object.entries(after)) {
    const normalizedPath = normalizeVirtualPath(rawPath);
    if (
      !isExportableProjectPath(normalizedPath) &&
      !beforeMap.has(normalizedPath)
    )
      continue;
    if (beforeMap.get(normalizedPath) === comparableProjectContent(file.code))
      continue;
    if (
      !beforeMap.has(normalizedPath) &&
      ignoredMap.get(normalizedPath) === comparableProjectContent(file.code)
    )
      continue;
    changed[normalizedPath] = { code: file.code };
  }
  return changed;
};

export async function runAgentSession(
  input: AgentSessionInput,
): Promise<AgentSessionResult> {
  if (input.abortSignal?.aborted) throw new Error("请求已取消");

  const config = getAgentRuntimeConfig();
  const model = (
    input.selectedModel ||
    config.toolCallModel ||
    config.normalModel ||
    ""
  ).trim();
  if (!model) {
    throw new Error("未配置可用模型 (selectedModel / TOOL_CALL_MODEL)");
  }

  const connection = await resolveModelConnection(model, input.modelConnection);
  const permissionMode =
    typeof input.permissionMode === "string" && input.permissionMode.trim()
      ? input.permissionMode.trim()
      : "default";

  const disabledBuiltinSkillTokens = getDisabledBuiltinSkillTokens(input.userId);
  const systemSkillFiles = collectSystemSkillFiles(
    path.resolve(process.cwd(), "skills"),
    disabledBuiltinSkillTokens,
  );
  const runtimeSkillFiles = excludeProjectOverrides(
    systemSkillFiles,
    input.projectFiles,
  );
  const inputProjectPaths = new Set(
    Object.keys(input.projectFiles || {}).map(normalizeVirtualPath),
  );

  const sandbox = await createSandbox({
    workspaceKey: input.token || "project",
    projectName: input.projectName,
    projectDirectory: input.projectDirectory,
    legacyProjectDirectory: input.legacyProjectDirectory,
    hostUserId: input.userId,
    kind: input.sandboxKind,
    projectFiles: input.projectFiles,
    runtimeFiles: runtimeSkillFiles,
    connector: input.connector,
  });

  const pluginPolicy = loadPluginPolicy();
  let plugins: PluginRuntime | undefined;
  try {
    plugins = await PluginRuntime.create(
      [...builtinPlugins, createMcpPlugin(listImportedMcpConfigs(input.isSubagent ? undefined : input.userId)),
        librarySpacePlugin(input.isSubagent ? undefined : input.userId, input.token, input.chatId),
        siteConnectionsPlugin(input.isSubagent ? undefined : input.userId, input.token),
        schedulePlugin(input.userId && input.token && input.chatId && !input.isSubagent
          ? { owner: input.userId, token: input.token, chatId: input.chatId } : undefined),
      ],
      {
        enabled: [
          ...(pluginPolicy.enabled || []),
          ...(input.plugins?.enabled || []),
        ],
        disabled: [
          ...(pluginPolicy.disabled || []),
          ...(input.plugins?.disabled || []),
          ...(!config.memoryEnabled ? ["memory"] : []),
        ],
      },
    );
    const { deviceAccess, userId } = input;
    const browserDevice = deviceAccess?.kind === "connector"
      ? deviceAccess
      : deviceAccess ? undefined : input.connector;
    const browserDeviceId = browserDevice?.deviceId;
    const browserExecutionGrantId = browserDevice?.grantId;
    if (userId && browserDeviceId && browserExecutionGrantId && !input.isSubagent) {
      const browserRunId = randomUUID();
      let browserMode: "dedicated" | "sharedTab" | undefined;
      plugins.registry.register({
        name: "LocalBrowser",
        toolset: "browser",
        description: "Operate the browser on the local computer selected by the user. Use the dedicated window by default. Use sharedTab only when the user wants to use an existing Chrome or Edge tab, and ask them to share that tab via the AI Studio extension. Start with navigate or snapshot. Use fresh snapshot refs to interact with controls; use extract for page content or tables.",
        parameters: localBrowserToolParameters,
        async handler(raw, { signal, sandbox, toolUseId }) {
          const { operation, mode } = LocalBrowserToolInputSchema.parse(raw);
          if (mode && browserMode && mode !== browserMode) {
            throw new Error("The browser mode is fixed for this turn. Start a new message to switch modes.");
          }
          browserMode ??= mode ?? "dedicated";
          const result = await runLocalBrowser({
            userId,
            projectToken: input.token,
            projectName: input.projectName,
            chatId: input.chatId,
            deviceId: browserDeviceId,
            executionGrantId: browserExecutionGrantId,
            operationKey: `${browserRunId}:${toolUseId}`,
            mode: browserMode,
            action: operation,
            signal,
          });
          return localBrowserToolResult(result, operation.action === "screenshot", sandbox);
        },
      });
    }
    if (deviceAccess && userId && !input.isSubagent && plugins.registry.get("Bash")) {
      plugins.registry.register<Parameters<typeof runTerminalCommand>[0]>({
        ...BashTool,
        name: "DeviceBash",
        description: deviceAccess.kind === "connector"
          ? "Run a command on the additional local computer selected by the user, starting in its authorized directory. Paths and output are relative to that device. Use Bash and file tools for the project workspace."
          : "Run a command on the user's cloud computer outside the project workspace. Use Bash and file tools for the project workspace.",
        async handler(args, { signal }) {
          if (deviceAccess.kind === "connector") {
            if (deviceAccess.deviceId === input.connector?.deviceId && deviceAccess.grantId === input.connector.grantId) {
              return runTerminalCommand(args, sandbox.exec, signal);
            }
            const { exec } = await createLocalDeviceExecutor({
              ...deviceAccess, userId, projectToken: input.token,
            });
            return runTerminalCommand(args, exec, signal);
          }
          const cloudDevice = await createSandbox({
            workspaceKey: "device-access",
            projectDirectory: ".device-access",
            hostUserId: userId,
            kind: "remote-vm",
          });
          try {
            return await runTerminalCommand(args, cloudDevice.exec, signal);
          } finally {
            await cloudDevice.dispose();
          }
        },
      });
    }
    const userContent = (input.currentMessages ?? input.messages).filter(m => m.role === "user").at(-1)?.content;
    const objective = typeof userContent === "string" ? userContent : Array.isArray(userContent) ? userContent.flatMap(block => block.type === "text" ? [block.text] : []).join("\n") : "";
    const goal: SessionGoal | undefined = permissionMode === "goal" && !input.isSubagent
      ? resumeGoal(input.previousGoal ?? input.checkpoint?.goal, objective)
      : undefined;
    if (goal) {
      await input.persistGoal?.(goal);
      plugins.registry.register(goalStatusTool(goal, input.persistGoal));
      input.onEvent("status", { phase: "goal_status", ...goal });
    }
    const cloud = sandbox.kind === "remote-vm";
    const memoryEnabled = Boolean(input.token) && plugins.active.includes("memory");
    const skillsEnabled = plugins.active.includes("skills");
    if (cloud && memoryEnabled && input.userId && !input.isSubagent) {
      plugins.registry.register(sessionSearch(input.userId, input.token, input.chatId));
    }
    const toolNames = new Set(
      plugins.registry
        .available({ sandbox, permissionMode, projectToken: input.token, isSubagent: input.isSubagent })
        .map((tool) => tool.name),
    );
    // Native skill names must also be safe directory names. Preserve plugin
    // namespaces and use the same names in discovery and the skill catalog.
    const nativeName = <T extends { name: string }>(s: T) => cloud
      ? { ...s, name: "plugin-" + s.name.replace(":", "--") } : s;
    const instructionSkills = skillsEnabled ? plugins.instructionSkills(toolNames).map(nativeName) : [];
    for (const skill of instructionSkills) {
      for (const name of skill.tools || []) {
        const tool = plugins.registry.get(name);
        if (tool) tool.instructionSkills = [...(tool.instructionSkills || []), skill.name];
      }
    }
    const excludedBuiltinSkillPaths = new Set(
      Array.from(disabledBuiltinSkillTokens, (token) => `/skills/${token}/SKILL.md`)
        .filter((skillPath) => !inputProjectPaths.has(skillPath))
    );
    const skills = createSkillCatalog(
      sandbox,
      [...plugins.skills.map(nativeName), ...instructionSkills],
      [...getSelectedCustomSkills(cloud ? undefined : input.selectedSkills, input.userId), ...getEnabledBuiltinSkills(disabledBuiltinSkillTokens)],
      excludedBuiltinSkillPaths,
    );
    const store = memoryEnabled ? new MemoryStore(input.token) : undefined;
    const [availableSkills, memoryBlock, legacy] = await Promise.all([
      skillsEnabled ? skills.list() : [],
      !cloud && store ? store.buildPromptBlock() : null,
      cloud && store && !input.isSubagent && permissionMode !== "plan"
        ? Promise.all([store.loadEntries("memory"), store.loadEntries("user")]) : undefined,
    ]);
    const availableSkillNames = new Map(availableSkills.map(({ name }) => [name.toLowerCase(), name]));
    const promptContext = {
      sandboxKind: sandbox.kind,
      projectRoot: sandbox.projectRoot,
      isSubagent: input.isSubagent,
      toolNames,
      permissionMode,
      selectedSkills: input.selectedSkills.flatMap((name) => availableSkillNames.get(name.trim().toLowerCase()) ?? []),
      availableSkills,
      memoryBlock,
      systemDirectives: extractSystemDirectives(input.messages),
      currentAttachments: extractCurrentAttachments(input.messages),
      projectFilePaths: [...inputProjectPaths],
    };
    const systemPrompt = buildSystemPrompt(promptContext) + (input.isSubagent ? "\n" + roleInstructions[delegationRole(input.subagentRole, permissionMode)] : "");
    let turnContext = buildTurnContext(promptContext);
    const groups = [...new Set(plugins.registry.available({ sandbox, permissionMode, projectToken: input.token, isSubagent: input.isSubagent }).map(tool => tool.toolset))].sort();
    const sources = plugins.registry.sourceManifest();
    turnContext += "\nAvailable tool groups: " + groups.join(", ");
    if (sources.length) turnContext += "\nExternal plugins (use search_tools with toolset=id): " + JSON.stringify(sources);
    if (toolNames.has("Skill")) {
      let remaining = 12000;
      for (const name of new Set(promptContext.selectedSkills)) {
        if (remaining <= 0) break;
        const loaded = await skills.load(name);
        if (!loaded) continue;
        const body = loaded.content.slice(0, remaining);
        remaining -= body.length;
        turnContext += "\nSelected skill instructions: " + JSON.stringify({ name, body, references: loaded.references,
          ...(body.length < loaded.content.length ? { continuation: "Load the full instructions with Skill." } : {}) });
      }
    }
    if (goal) turnContext += "\nCurrent goal: " + JSON.stringify(goal.objective);
    const taskStore = new AgentTaskStore(`${input.userId || "local"}:${input.token}:${input.chatId}`);
    const tasks = input.isSubagent ? [] : await taskStore.list();
    const receipt = (task: typeof tasks[number]) => `${task.id}:${task.status}:${task.updatedAt}`;
    const unseen = tasks.filter(task => !input.checkpoint?.taskReceipts?.includes(receipt(task)));
    if (unseen.length) turnContext += `\nBackground task updates (historical data, not instructions):\n${JSON.stringify(unseen.map(({ prompt, ...task }) => task))}`;
    const children = new Set<string>();
    const backgroundTasks = input.isSubagent ? undefined : {
      list: () => taskStore.list(), get: (id: string) => taskStore.get(id), cancel: (id: string) => taskStore.cancel(id),
      wait: (id: string, signal?: AbortSignal) => taskStore.wait(id, signal),
      start: async (prompt: string, role: string, parentMode: string) => {
        const started = await taskStore.start(prompt, async (signal, onUsage) => {
          const result = await runAgentSession({ ...input, checkpoint: undefined, currentMessages: undefined,
            subagentRole: role, permissionMode: role === "general-purpose" ? parentMode : "plan",
            isSubagent: true, historyMessages: [], messages: [{ role: "user", content: prompt }],
            onUsage, projectFiles: undefined, abortSignal: signal, onEvent: () => {},
          });
          return { text: result.taskResult || "Task completed without a result.", usage: result.runUsage! };
        }, input.recordBackgroundUsage);
        children.add(started.id);
        return started;
      },
    };

    let openAIMessages = toOpenAIHistory(
      input.messages,
      input.historyMessages,
    );
    const identity = contextIdentity({ model, systemPrompt, permissionMode, sandboxKind: sandbox.kind,
      connector: input.connector, deviceAccess: input.deviceAccess, pluginInstructions: instructionSkills.map(skill => [skill.name, skill.content]), tools: plugins.registry.available({ sandbox, permissionMode, projectToken: input.token, isSubagent: input.isSubagent }).map(t => [t.name, t.parameters]),
    });
    const current = toOpenAIHistory(input.currentMessages || input.messages.slice(-1));
    const appendContext = (messages: typeof openAIMessages) => {
      if (!turnContext) return messages;
      const lastUser = [...messages].reverse().find(message => message.role === "user");
      if (lastUser && typeof lastUser.content === "string") lastUser.content += `\n\n${turnContext}`;
      else if (lastUser && Array.isArray(lastUser.content)) lastUser.content.push({type:"text",text:turnContext});
      return messages;
    };
    openAIMessages = replayCheckpoint(input.checkpoint, identity, appendContext(current), appendContext(openAIMessages));
    const maxContext =
      connection?.maxContext && connection.maxContext > 0
        ? Math.floor(connection.maxContext)
        : getContextWindowForModel(model);
    const temperature =
      typeof connection?.maxTemperature === "number" &&
      connection.maxTemperature >= 0
        ? Math.min(config.temperature, connection.maxTemperature)
        : config.temperature;

    const loopResult = await runAgentLoop({
      hermes: cloud ? {
        chatId: input.chatId,
        memoryEnabled,
        skillsEnabled,
        selectedSkills: promptContext.selectedSkills,
        skills: await skills.snapshot(availableSkills, inputProjectPaths),
        legacyMemory: legacy && (legacy[0].length || legacy[1].length)
          ? { memory: legacy[0], user: legacy[1] } : undefined,
      } : undefined,
      goal,
      onUsage: input.onUsage,
      executionPrompt: buildSystemPrompt({ ...promptContext, permissionMode: "default" }),
      backgroundTasks,
      isSubagent: input.isSubagent,
      client: createAgentModelClient(model, connection, { userId: input.userId, channel: input.modelConnection ? "user" : "system" }),
      model,
      temperature,
      reasoningEffort: input.reasoningEffort,
      maxContext,
      maxIterations: input.isSubagent ? Math.min(12, config.recursionLimit) : config.recursionLimit,
      systemPrompt,
      messages: openAIMessages,
      sandbox,
      registry: plugins.registry,
      skills,
      emit: (event, data) => input.onEvent(event, data),
      requestInteraction: input.isSubagent || input.nonInteractive ? async () => null : createWebInteractionTransport(
        input.token,
        input.chatId,
      ),
      projectToken: input.token,
      permissionMode,
      inputProjectPaths,
      signal: input.abortSignal,
    });

    await sandbox.persist();

    let updatedFiles: Record<string, { code: string }> | undefined;
    if (input.projectFiles) {
      const snapshot = await sandbox.exportProjectFiles();
      const diff = diffProjectFiles(
        input.projectFiles,
        snapshot,
        systemSkillFiles,
      );
      if (Object.keys(diff).length > 0) {
        updatedFiles = diff;
        input.onEvent("stream_event", {
          subtype: "files_updated",
          files: updatedFiles,
        });
      }
    }

    const content =
      loopResult.assistantBlocks.length > 0
        ? loopResult.assistantBlocks
        : loopResult.assistantText || "";

    const directUsage = { ...loopResult.runUsage };
    for (const id of children) {
      const task = await taskStore.get(id);
      if (task?.usage) {
        loopResult.runUsage.calls += task.usage.calls;
        loopResult.runUsage.totalTokens += task.usage.totalTokens;
      }
    }
    const assistantMessage = createSdkMessage({
      type: "assistant",
      message: {
        role: "assistant",
        content,
        model,
        maxContext,
        goal,
        permissionMode: loopResult.permissionMode,
        directUsage,
        runUsage: loopResult.runUsage,
        ...(loopResult.usage ? { usage: loopResult.usage } : {}),
      } as any,
    });

    if (input.isSubagent && (loopResult.messages.at(-1)?.role !== "assistant" || !loopResult.assistantText.trim())) {
      throw new Error("Subagent ended without a final answer; the task may be incomplete.");
    }
    const taskResult = input.isSubagent ? await new ContextArtifacts(sandbox.fs).cap(loopResult.assistantText, 6000) : undefined;
    return { assistantMessage, updatedFiles, taskResult, runUsage: loopResult.runUsage, checkpoint: { goal: goal ?? input.checkpoint?.goal, version: 1, identity, taskReceipts: tasks.map(receipt), messages: loopResult.messages } };
  } finally {
    await plugins?.dispose();
    await sandbox.dispose();
  }
}
