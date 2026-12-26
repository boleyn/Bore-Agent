import { bridge } from "@server/bridge";
import type { ProjectWorkspace } from "@/types/projectWorkspace";
import type { ContextCheckpoint } from "@/agent/context/transcript";
import type { SessionGoal } from "@/agent/app/goal";
import { saveLinkedSkillFiles } from "@server/library/skillDeliverables";
import { z } from "zod";
import type { AgentModelProfile } from "@/agent/app/modelClient";
import {
  toPublicSkillRuntimeFiles,
  toStoredSkillRuntimeFiles,
} from "@server/skills/runtimeFilePaths";
import { runAgentGateway } from "@/agent/gateway";
import { createDataId } from "@shared/chat/ids";
import { extractText } from "@shared/chat/messages";
import {
  createSdkMessage,
  sdkContentToText,
  type SdkContentBlock,
  type SdkMessage,
  type SdkMessagePayload,
} from "@shared/chat/sdkMessages";
import { SdkStreamEventEnum, type SdkStreamEventName } from "@shared/network/sdkStreamEvents";
import {
  formatSelectionQuotesForPrompt,
  normalizeSelectionQuotes,
} from "@features/chat/types/selectionChat";

type RequestBodyMessage = {
  type?: string;
  role?: string;
  uuid?: string;
  timestamp?: string;
  content?: unknown;
  message?: {
    role?: string;
    content?: unknown;
  };
  meta?: Record<string, unknown>;
  additional_kwargs?: Record<string, unknown>;
};

const deviceAccessSchema = z.discriminatedUnion("kind", [
  z.object({ kind: z.literal("remote-vm") }).strict(),
  z.object({
    kind: z.literal("connector"),
    deviceId: z.string().uuid(),
    grantId: z.string().uuid(),
  }).strict(),
]).optional();

const mergeImageBlocksIntoMessages = ({
  messages,
  imageBlocks,
}: {
  messages: unknown;
  imageBlocks: SdkContentBlock[];
}): unknown => {
  if (!Array.isArray(messages) || imageBlocks.length === 0) return messages;
  const cloned = [...messages];
  for (let i = cloned.length - 1; i >= 0; i -= 1) {
    const item = cloned[i];
    if (!item || typeof item !== "object" || Array.isArray(item)) continue;
    const msg = item as RequestBodyMessage;
    const role = (msg.type || msg.role || msg.message?.role || "").trim();
    if (role !== "user") continue;
    const raw = msg.message?.content ?? msg.content;
    const blocks =
      Array.isArray(raw)
        ? (raw as SdkContentBlock[])
        : typeof raw === "string"
        ? raw.trim()
          ? ([{ type: "text", text: raw }] as SdkContentBlock[])
          : []
        : [];
    const alreadyHasImage = blocks.some(
      (block) => block && typeof block === "object" && (block as Record<string, unknown>).type === "image"
    );
    if (alreadyHasImage) break;
    const mergedContent: SdkContentBlock[] = [...imageBlocks, ...blocks];
    const nextItem: RequestBodyMessage = {
      ...msg,
      message: {
        role: msg.message?.role || role || "user",
        content: mergedContent,
      },
      content: mergedContent,
    };
    cloned[i] = nextItem as unknown as typeof item;
    break;
  }
  return cloned;
};

const toSdkMessages = (messages: unknown): SdkMessage[] => {
  if (!Array.isArray(messages)) return [];
  return messages
    .map((item) => {
      if (!item || typeof item !== "object") return null;
      const msg = item as RequestBodyMessage;
      const role = (msg.type || msg.role || msg.message?.role || "").trim();
      if (!role || !["user", "assistant", "system", "tool"].includes(role)) return null;
      const selectionQuotes = normalizeSelectionQuotes(
        msg.meta?.selectionQuotes ?? msg.additional_kwargs?.selectionQuotes
      );
      const mergedMeta =
        msg.meta || selectionQuotes.length > 0
          ? {
              ...(msg.meta || {}),
              ...(selectionQuotes.length > 0 ? { selectionQuotes } : {}),
            }
          : undefined;
      return createSdkMessage({
        type: role === "tool" ? "assistant" : (role as SdkMessage["type"]),
        uuid: typeof msg.uuid === "string" ? msg.uuid : undefined,
        timestamp: typeof msg.timestamp === "string" ? msg.timestamp : undefined,
        message: {
          role: role as "user" | "assistant" | "system" | "tool",
          content: (() => {
            const raw = msg.message?.content ?? msg.content;
            if (typeof raw === "string") return raw;
            if (Array.isArray(raw)) return raw as SdkContentBlock[];
            return extractText(raw);
          })(),
        },
        ...(mergedMeta ? { meta: mergedMeta } : {}),
      });
    })
    .filter((item): item is SdkMessage => Boolean(item));
};

const toAgentMessages = (messages: SdkMessage[]): SdkMessagePayload[] =>
  messages
    .map((message): SdkMessagePayload | null => {
      const role = message.message?.role || "user";
      if (role !== "user" && role !== "assistant" && role !== "system" && role !== "tool") {
        return null;
      }
      const content = message.message?.content;
      if (role === "tool") {
        return {
          role: "tool",
          tool_call_id: createDataId(),
          content: sdkContentToText(content),
        };
      }
      const selectionQuotes =
        role === "user"
          ? normalizeSelectionQuotes(message.meta?.selectionQuotes)
          : [];
      const quotePrefix =
        selectionQuotes.length > 0
          ? formatSelectionQuotesForPrompt(selectionQuotes)
          : "";
      if (quotePrefix) {
        if (typeof content === "string") {
          return {
            role,
            content: content.trim() ? `${quotePrefix}\n\n${content}` : quotePrefix,
          };
        }
        if (Array.isArray(content)) {
          return {
            role,
            content: [{ type: "text", text: quotePrefix }, ...content],
          };
        }
        const extracted = sdkContentToText(content);
        return {
          role,
          content: extracted.trim() ? `${quotePrefix}\n\n${extracted}` : quotePrefix,
        };
      }
      return {
        role,
        content:
          typeof content === "string"
            ? content
            : Array.isArray(content)
            ? content
            : sdkContentToText(content),
      };
    })
    .filter((item): item is SdkMessagePayload => Boolean(item));

const normalizeUpdatedFiles = (
  value: unknown
): Record<string, { code: string }> => {
  if (!value || typeof value !== "object" || Array.isArray(value)) return {};
  const output: Record<string, { code: string }> = {};
  for (const [rawPath, entry] of Object.entries(value as Record<string, unknown>)) {
    if (!rawPath || typeof rawPath !== "string") continue;
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) continue;
    const code = (entry as { code?: unknown }).code;
    if (typeof code !== "string") continue;
    const normalizedPath = rawPath.trim().replace(/\\/g, "/");
    if (!normalizedPath) continue;
    const workspacePath = normalizedPath.startsWith("/") ? normalizedPath : `/${normalizedPath}`;
    output[workspacePath] = { code };
  }
  return output;
};

type RunRequest = {
  token: string;
  chatId: string;
  runId: string;
  modelProfile: AgentModelProfile;
  hermes: boolean;
  body: Record<string, unknown>;
};

export async function handleChat(
  { token, chatId, runId, hermes, modelProfile, body }: RunRequest, userId: string, signal: AbortSignal,
  start: () => void, emit: (event: SdkStreamEventName, data: Record<string, unknown>) => void,
): Promise<string | void> {
  const target = await bridge<{
    kind: "project" | "skill";
    name: string;
    workspace?: ProjectWorkspace;
    files?: Record<string, { code: string }>;
    attachments: Record<string, { code: string }>;
    imageBlocks: SdkContentBlock[];
  }>("/project", userId, { action: "load", token, messages: body.messages }, signal);
  const isProjectToken = target.kind === "project";
  const project = isProjectToken ? target : null;
  const skill = isProjectToken ? null : target;
  const workspace = project?.workspace;
  const deviceAccess = project
    ? deviceAccessSchema.safeParse(body?.deviceAccess)
    : undefined;
  if (deviceAccess && !deviceAccess.success) {
    return "设备访问配置无效";
  }

  const messagesWithImages = mergeImageBlocksIntoMessages({
    messages: body.messages,
    imageBlocks: target.imageBlocks,
  });
  const sdkMessages = toSdkMessages(messagesWithImages);
  if (sdkMessages.length === 0) {
    return "缺少 messages";
  }

  const conversationId =
    typeof body?.conversation_id === "string"
      ? body.conversation_id
      : typeof body?.conversationId === "string"
      ? body.conversationId
      : undefined;
  const selectedModel = modelProfile.id;

  const selectedSkills = Array.isArray(body?.selectedSkills)
    ? body.selectedSkills
        .filter((item: unknown): item is string => typeof item === "string")
        .map((item: string) => item.trim())
        .filter(Boolean)
    : typeof body?.selectedSkill === "string" && body.selectedSkill.trim()
    ? [body.selectedSkill.trim()]
    : [];
  const permissionMode =
    typeof body?.permissionMode === "string" && body.permissionMode.trim()
      ? body.permissionMode.trim()
      : typeof body?.mode === "string" && body.mode.trim()
      ? body.mode.trim()
      : undefined;

  const lastIncomingUserMessage = (() => {
    for (let i = sdkMessages.length - 1; i >= 0; i -= 1) {
      const candidate = sdkMessages[i];
      if ((candidate.message?.role || "user") === "user") {
        return candidate;
      }
    }
    return null;
  })();
  if (!lastIncomingUserMessage) {
    return "缺少用户消息";
  }
  const incomingUserMessages = [lastIncomingUserMessage];

  const state = <T>(action: string, fields?: Record<string, unknown>) =>
    bridge<T>("/conversation", userId, { token, chatId, action, ...fields });
  const transcript = conversationId
    ? await state<{ messages: unknown[]; checkpoint: ContextCheckpoint | null }>("read")
    : undefined;
  const persistedHistoryMessages = transcript?.messages ?? [];
  const historySdkMessages = hermes ? sdkMessages.slice(0, -1) : toSdkMessages(persistedHistoryMessages);
  const historyAgentMessages = toAgentMessages(historySdkMessages);
  const incomingAgentMessages = toAgentMessages(incomingUserMessages);

  signal.throwIfAborted();
  start();

  try {
    const streamedUpdatedFiles: Record<string, { code: string }> = {};

    const baseFiles = isProjectToken
      ? (project?.files || {})
      : toStoredSkillRuntimeFiles(
          (skill?.files || {}) as Record<string, { code: string }>,
          skill?.name || ""
        );
    // Attachments are inputs for this run only. Rollback uses baseFiles.
    const projectFilesForRun = { ...target.attachments, ...baseFiles };

    const rawReasoningEffort =
      typeof body?.reasoningEffort === "string"
        ? body.reasoningEffort.trim().toLowerCase()
        : typeof body?.reasoning_effort === "string"
        ? body.reasoning_effort.trim().toLowerCase()
        : "";
    const reasoningEffort =
      rawReasoningEffort === "low" ||
      rawReasoningEffort === "medium" ||
      rawReasoningEffort === "high" ||
      rawReasoningEffort === "xhigh"
        ? rawReasoningEffort
        : undefined;

    const runResult = await runAgentGateway({
      nonInteractive: hermes,
      runId,
      checkpoint: transcript?.checkpoint ?? undefined,
      previousGoal: permissionMode === "goal" && conversationId ? (await state<SessionGoal | null>("goal")) ?? undefined : undefined,
      persistGoal: conversationId ? goal => state<void>("goal", { value: goal }) : undefined,
      recordBackgroundUsage: (id, usage) => state<void>("usage", { id, modelId: selectedModel, ...usage }),
      currentMessages: incomingAgentMessages,
      token,
      projectName: isProjectToken ? project?.name : skill?.name,
      projectDirectory: workspace?.kind === "remote-vm" ? workspace.directoryName : undefined,
      userId,
      chatId,
      modelProfile,
      reasoningEffort,
      selectedSkills,
      historyMessages: persistedHistoryMessages,
      projectFiles: projectFilesForRun,
      permissionMode,
      sandboxKind: workspace?.kind === "connector" ? "connector" : "remote-vm",
      connector: workspace?.kind === "connector"
        ? { ...workspace, userId }
        : undefined,
      deviceAccess: deviceAccess?.data,
      messages: [...historyAgentMessages, ...incomingAgentMessages],
      abortSignal: signal,
      onEvent: (event, data) => {
        if (event === SdkStreamEventEnum.streamEvent && data.subtype === "files_updated") {
          const normalizedRaw = normalizeUpdatedFiles(data.files);
          const normalized = isProjectToken
            ? normalizedRaw
            : toStoredSkillRuntimeFiles(normalizedRaw, skill?.name || "");
          Object.assign(streamedUpdatedFiles, normalized);
          emit(event, {
            ...data,
            files: isProjectToken ? normalized : toPublicSkillRuntimeFiles(normalized),
          });
          return;
        }
        emit(event, data);
      },
    });

    const updatedFiles = {
      ...streamedUpdatedFiles,
      ...(isProjectToken
        ? normalizeUpdatedFiles(runResult.updatedFiles)
        : toStoredSkillRuntimeFiles(
            normalizeUpdatedFiles(runResult.updatedFiles),
            skill?.name || ""
          )),
    };

    const artifactSizes = new Map<string,number>();
    let artifactVersion: string | undefined;
    if (Object.keys(updatedFiles).length > 0) {
      const result = await bridge<{ version?: string | null }>("/project", userId, {
        action: "commit", token, chatId, kind: target.kind,
        assistantMessageId: runResult.assistantMessage?.uuid?.trim() || createDataId(),
        before: normalizeUpdatedFiles(baseFiles), files: updatedFiles,
        versioned: Boolean(conversationId),
      });
      artifactVersion = result.version ?? undefined;
      if (isProjectToken) {
        for (const [path, file] of Object.entries(updatedFiles)) {
          const binary = /^data:[^,]*;base64,(.*)$/.exec(file.code);
          artifactSizes.set(path, binary ? Buffer.byteLength(binary[1], "base64") : Buffer.byteLength(file.code));
        }
      }
      emit(SdkStreamEventEnum.streamEvent, {
        subtype: "files_updated",
        persisted: true,
        artifactVersion,
        files: isProjectToken ? updatedFiles : toPublicSkillRuntimeFiles(updatedFiles),
      });
    }

    if (selectedSkills.length > 0) {
      emit(SdkStreamEventEnum.status, {
        phase: "skills_selected",
        selectedSkills,
      });
    }

    emit(SdkStreamEventEnum.message, {
      message: runResult.assistantMessage,
    });

    if (conversationId) {
      await state<void>("turn", {
        user: lastIncomingUserMessage, assistant: runResult.assistantMessage,
        checkpoint: runResult.checkpoint,
        artifacts: artifactVersion ? {
          version: artifactVersion, sizes: [...artifactSizes].map(([path, size]) => ({ path, size })),
        } : undefined,
      });
      if (!isProjectToken && Object.keys(updatedFiles).length) {
        const reply = runResult.assistantMessage.message?.content;
        try {
          const failed = await saveLinkedSkillFiles(userId, token, conversationId, runResult.assistantMessage.uuid || createDataId(),
            typeof reply === "string" ? reply : sdkContentToText(reply ?? []), toPublicSkillRuntimeFiles(updatedFiles));
          if (failed.length) emit(SdkStreamEventEnum.status, {phase:"library_save_failed", failed});
        } catch (error) {
          console.warn("[library] skill file save failed", error instanceof Error ? error.name : "unknown");
          emit(SdkStreamEventEnum.status, {phase:"library_save_failed"});
        }
      }
    }

    emit(SdkStreamEventEnum.done, {
      reason: "completed",
    });
  } catch (error) {
    emit(SdkStreamEventEnum.error, {
      message: error instanceof Error ? error.message : String(error ?? "未知错误"),
    });
  }
}
