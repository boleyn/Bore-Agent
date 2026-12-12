import { createHermesOutput, hermesRequest } from "./hermes";
import { saveLinkedSkillFiles } from "@server/library/skillDeliverables";
import { chatAttachmentMirrorPath } from "@shared/chat/attachmentPath";
import { z } from "zod";
import { loadConversationGoal, saveConversationGoal, loadAgentContext, saveAgentContext } from "@server/conversations/agentContextStorage";
import { randomBytes } from "node:crypto";
import path from "node:path";
import type {
  ChatCompletionMessageParam,
} from "@aistudio/ai/compat/global/core/ai/type";
import { getAgentRuntimeConfig } from "@/agent/app/config";
import { userModelConnection } from "@/agent/gateway/modelConnection";
import { toTokenBudget } from "@/agent/app/context";
import { getUserModelConfigsFromUser } from "@server/auth/userModelConfig";
import { requireAuth } from "@server/auth/session";
import { touchUserCloudHost } from "@server/sandbox/userCloudHostManager";
import { getChatTokenAccessState } from "@server/chat/tokenAccess";
import { getProject, updateFile, updateBinaryFile, saveProjectArtifactVersion } from "@server/projects/projectStorage";
import { getUserSkill, updateUserSkill } from "@server/skills/skillStorage";
import {
  toPublicSkillRuntimeFiles,
  toStoredSkillRuntimeFiles,
} from "@server/skills/runtimeFilePaths";
import { saveChatFileSnapshot } from "@server/chat/fileSnapshotStorage";
import {
  appendConversationMessages,
  getConversation,
  type ConversationMessage,
} from "@server/conversations/conversationStorage";
import {
  registerActiveConversationRun,
  unregisterActiveConversationRun,
} from "@server/chat/activeRuns";
import { bindAgentAbortToConnection } from "@server/chat/completions/agentConnectionLifecycle";
import { runAgentGateway } from "@/agent/gateway";
import { createDataId } from "@shared/chat/ids";
import { extractText } from "@shared/chat/messages";
import {
  createSdkMessage,
  sdkContentToText,
  type SdkContentBlock,
  type SdkMessage,
} from "@shared/chat/sdkMessages";
import { SdkStreamEventEnum, type SdkStreamEventName } from "@shared/network/sdkStreamEvents";
import { sendSseEvent, startSse, startSseHeartbeat } from "@server/http/sse";
import { getObjectFromStorage, normalizeStorageKey } from "@server/storage/s3";
import { saveBackgroundUsage } from "@server/usage/modelUsageEventStorage";
import {
  formatSelectionQuotesForPrompt,
  normalizeSelectionQuotes,
} from "@features/chat/types/selectionChat";
import type { NextApiRequest, NextApiResponse } from "next";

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

type ImageInputPart = {
  type: "image_url";
  image_url: { url: string };
  key?: string;
};

const deviceAccessSchema = z.discriminatedUnion("kind", [
  z.object({ kind: z.literal("remote-vm") }).strict(),
  z.object({
    kind: z.literal("connector"),
    deviceId: z.string().uuid(),
    grantId: z.string().uuid(),
  }).strict(),
]).optional();

const IMAGE_MEDIA_TYPES = new Set([
  "image/jpeg",
  "image/png",
  "image/gif",
  "image/webp",
] as const);

const normalizeImageMediaType = (
  value: unknown
): "image/jpeg" | "image/png" | "image/gif" | "image/webp" | null => {
  if (typeof value !== "string") return null;
  const normalized = value.toLowerCase().split(";")[0].trim();
  if (normalized === "image/jpg") return "image/jpeg";
  if (IMAGE_MEDIA_TYPES.has(normalized as "image/jpeg")) {
    return normalized as "image/jpeg" | "image/png" | "image/gif" | "image/webp";
  }
  return null;
};

const isImageInputPart = (value: unknown): value is ImageInputPart => {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const record = value as Record<string, unknown>;
  if (record.type !== "image_url") return false;
  const imageUrl = record.image_url;
  if (!imageUrl || typeof imageUrl !== "object" || Array.isArray(imageUrl)) return false;
  const url = (imageUrl as Record<string, unknown>).url;
  if (typeof url !== "string") return false;
  if (typeof record.key !== "undefined" && typeof record.key !== "string") return false;
  return true;
};

const extractImageInputParts = (messages: unknown): ImageInputPart[] => {
  if (!Array.isArray(messages)) return [];
  const output: ImageInputPart[] = [];
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const item = messages[index];
    if (!item || typeof item !== "object" || Array.isArray(item)) continue;
    const msg = item as RequestBodyMessage;
    const role = (msg.type || msg.role || msg.message?.role || "").trim();
    if (role !== "user") continue;
    const kwargs =
      msg.additional_kwargs && typeof msg.additional_kwargs === "object" && !Array.isArray(msg.additional_kwargs)
        ? (msg.additional_kwargs as Record<string, unknown>)
        : null;
    if (!kwargs) break;
    const raw = kwargs.imageInputParts;
    if (!Array.isArray(raw)) break;
    for (const candidate of raw) {
      if (!isImageInputPart(candidate)) continue;
      output.push(candidate);
    }
    break;
  }
  return output;
};

const toStorageKeyFromImagePart = (token: string, part: ImageInputPart): string | null => {
  const key = typeof part.key === "string" ? part.key.trim() : "";
  if (!key) return null;
  try {
    const normalized = normalizeStorageKey(key);
    if (!normalized.startsWith(`chat_uploads/${token}/`)) return null;
    return normalized;
  } catch {
    return null;
  }
};

const materializeImageBlocksFromInputParts = async ({
  token,
  parts,
}: {
  token: string;
  parts: ImageInputPart[];
}): Promise<SdkContentBlock[]> => {
  const output: SdkContentBlock[] = [];
  const seen = new Set<string>();

  for (const part of parts) {
    const storageKey = toStorageKeyFromImagePart(token, part);
    if (!storageKey || seen.has(storageKey)) continue;
    seen.add(storageKey);
    try {
      const object = await getObjectFromStorage({
        key: storageKey,
        bucketType: "private",
      });
      const mediaType = normalizeImageMediaType(object.contentType);
      if (!mediaType) continue;
      output.push({
        type: "image",
        source: {
          type: "base64",
          media_type: mediaType,
          data: object.buffer.toString("base64"),
        },
      });
    } catch (error) {
      console.warn("[v2/chat] materialize image part failed", {
        key: storageKey,
        error: error instanceof Error ? error.message : String(error ?? ""),
      });
    }
    if (output.length >= 4) break;
  }
  return output;
};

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

const getToken = (req: NextApiRequest): string | null => {
  const headerToken =
    typeof req.headers["x-project-token"] === "string"
      ? req.headers["x-project-token"]
      : null;
  const queryToken = typeof req.query.token === "string" ? req.query.token : null;
  const bodyToken = typeof req.body?.token === "string" ? req.body.token : null;
  return headerToken ?? bodyToken ?? queryToken;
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

const toAgentMessages = (messages: SdkMessage[]): ChatCompletionMessageParam[] =>
  messages
    .map((message) => {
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
        } as ChatCompletionMessageParam;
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
          } as ChatCompletionMessageParam;
        }
        if (Array.isArray(content)) {
          return {
            role,
            content: [{ type: "text", text: quotePrefix }, ...content],
          } as ChatCompletionMessageParam;
        }
        const extracted = sdkContentToText(content);
        return {
          role,
          content: extracted.trim() ? `${quotePrefix}\n\n${extracted}` : quotePrefix,
        } as ChatCompletionMessageParam;
      }
      return {
        role,
        content:
          typeof content === "string"
            ? content
            : Array.isArray(content)
            ? content
            : sdkContentToText(content),
      } as ChatCompletionMessageParam;
    })
    .filter((item): item is ChatCompletionMessageParam => Boolean(item));

const toConversationMessage = (message: SdkMessage): ConversationMessage => {
  const role = message.message?.role || "assistant";
  const content = message.message?.content ?? "";
  const selectionQuotes = normalizeSelectionQuotes(message.meta?.selectionQuotes);
  const usage = message.message?.usage as { input_tokens?: unknown; output_tokens?: unknown } | undefined;
  const model = message.message?.model;
  const promptTokens = usage?.input_tokens;
  const completionTokens = usage?.output_tokens;
  const contextWindow = role === "assistant" && typeof model === "string" && model.trim()
    && typeof promptTokens === "number" && Number.isFinite(promptTokens) && promptTokens >= 0
    && typeof completionTokens === "number" && Number.isFinite(completionTokens) && completionTokens >= 0
    && promptTokens + completionTokens > 0
    ? toTokenBudget({ model, promptTokens, completionTokens, maxContext: typeof message.message?.maxContext === "number" ? message.message.maxContext : undefined })
    : undefined;
  return {
    type: message.type,
    role: role === "tool" ? "assistant" : (role as ConversationMessage["role"]),
    content,
    id: message.uuid,
    time: new Date(message.timestamp),
    uuid: message.uuid,
    timestamp: message.timestamp,
    message: message.message,
    meta: message.meta,
    additional_kwargs: {
      sdkMessage: message,
      ...(contextWindow ? { contextWindow } : {}),
      ...(selectionQuotes.length > 0 ? { selectionQuotes } : {}),
    },
  };
};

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

const normalizeSnapshotFiles = (
  files: Record<string, { code?: string }>
): Record<string, { code: string }> => {
  const output: Record<string, { code: string }> = {};
  for (const [rawPath, entry] of Object.entries(files || {})) {
    const code = typeof entry?.code === "string" ? entry.code : "";
    const normalizedPath = rawPath.trim().replace(/\\/g, "/");
    if (!normalizedPath) continue;
    const workspacePath = normalizedPath.startsWith("/") ? normalizedPath : `/${normalizedPath}`;
    output[workspacePath] = { code };
  }
  return output;
};

const isLikelyTextContentType = (contentType?: string) => {
  const normalized = (contentType || "").toLowerCase().split(";")[0].trim();
  if (!normalized) return false;
  if (normalized.startsWith("text/")) return true;
  return [
    "application/json",
    "application/ld+json",
    "application/xml",
    "application/javascript",
    "application/x-javascript",
    "application/typescript",
    "application/x-typescript",
    "application/ecmascript",
    "application/x-www-form-urlencoded",
    "application/graphql",
    "application/yaml",
    "application/x-yaml",
    "application/toml",
    "image/svg+xml",
  ].includes(normalized);
};

const toSafeFileName = (value: string) => {
  const base = path.posix.basename((value || "file").trim());
  const withoutControlChars = base.replace(/[\u0000-\u001f\u007f]/g, "");
  const sanitized = withoutControlChars
    .replace(/[\\/:"*?<>|]/g, "_")
    .replace(/\s+/g, " ")
    .trim();
  const normalized = sanitized.replace(/^\.+/, "").slice(0, 180);
  return normalized || "file";
};

const normalizeAttachmentRuntimePath = (rawPath: string, name: string): string => {
  const normalized = rawPath.replace(/\\/g, "/").trim();
  if (!normalized) return `/.files/${toSafeFileName(name)}`;
  if (normalized === ".files" || normalized === "/.files") return "/.files";
  if (normalized.startsWith(".files/")) return `/${normalized}`;
  if (normalized.startsWith("/.files/")) return normalized;
  if (normalized.startsWith("chat_uploads/") || normalized.startsWith("/chat_uploads/")) {
    return chatAttachmentMirrorPath(normalized, toSafeFileName(name || normalized));
  }
  return normalized.startsWith("/") ? normalized : `/${normalized}`;
};

const extractAttachmentBlocks = (messages: SdkMessage[]) => {
  const output: Array<{ name: string; runtimePath: string; sourceStoragePath?: string }> = [];
  for (const message of messages) {
    if ((message.message?.role || "user") !== "user") continue;
    const content = message.message?.content;
    if (!Array.isArray(content)) continue;
    for (const block of content) {
      if (!block || typeof block !== "object") continue;
      const record = block as Record<string, unknown>;
      if (record.type !== "attachment") continue;
      const name = typeof record.name === "string" ? record.name.trim() : "";
      const storagePath = typeof record.storage_path === "string" ? record.storage_path.trim() : "";
      const sourceStoragePathRaw =
        typeof record.source_storage_path === "string" ? record.source_storage_path.trim() : "";
      const sourceStoragePath =
        sourceStoragePathRaw ||
        (storagePath.startsWith("chat_uploads/") || storagePath.startsWith("/chat_uploads/")
          ? storagePath
          : "");
      const runtimePath = normalizeAttachmentRuntimePath(storagePath || sourceStoragePath, name);
      if (!runtimePath.startsWith("/.files/")) continue;
      output.push({
        name,
        runtimePath,
        ...(sourceStoragePath ? { sourceStoragePath } : {}),
      });
    }
  }
  return output;
};

const materializeAttachmentRuntimeFiles = async ({
  token,
  projectFiles,
  messages,
}: {
  token: string;
  projectFiles: Record<string, { code?: string }>;
  messages: SdkMessage[];
}): Promise<Record<string, { code?: string }>> => {
  const merged: Record<string, { code?: string }> = { ...projectFiles };
  const attachments = extractAttachmentBlocks(messages);
  if (attachments.length === 0) return merged;

  for (const attachment of attachments) {
    if (merged[attachment.runtimePath]?.code) continue;
    const source = (attachment.sourceStoragePath || "").trim();
    if (!source) continue;
    let normalizedSource = "";
    try {
      normalizedSource = normalizeStorageKey(source);
    } catch {
      continue;
    }
    if (!normalizedSource.startsWith(`chat_uploads/${token}/`)) continue;
    try {
      const object = await getObjectFromStorage({
        key: normalizedSource,
        bucketType: "private",
      });
      const mime =
        (object.contentType || "application/octet-stream").split(";")[0].trim() || "application/octet-stream";
      const code = isLikelyTextContentType(object.contentType)
        ? object.buffer.toString("utf8")
        : `data:${mime};base64,${object.buffer.toString("base64")}`;
      merged[attachment.runtimePath] = { code };
    } catch (error) {
      console.warn("[v2/chat] materialize attachment failed", {
        runtimePath: attachment.runtimePath,
        sourceStoragePath: normalizedSource,
        error: error instanceof Error ? error.message : String(error ?? ""),
      });
    }
  }

  return merged;
};

export async function handleChat(req: NextApiRequest, res: NextApiResponse, protocol: "workspace" | "hermes") {
  const hermes = protocol === "hermes";
  if (req.method !== "POST") {
    res.setHeader("Allow", ["POST"]);
    res.status(405).json({ error: `方法 ${req.method} 不被允许` });
    return;
  }

  if (hermes && !req.headers.authorization?.match(/^Bearer \S+$/)) {
    res.status(401).json({ error: { type: "authentication_error", message: "Bearer token required" } });
    return;
  }
  const auth = await requireAuth(req, res);
  if (!auth) return;

  if (hermes) {
    const parsed = hermesRequest.safeParse(req.body);
    if (!parsed.success || req.headers["x-hermes-session-id"] !== undefined ||
        req.headers["x-hermes-session-key"] !== undefined) {
      res.status(400).json({ error: { type: "invalid_request_error", message: "Expected stateless text messages, model and optional stream" } });
      return;
    }
    req.body = parsed.data;
  }
  const token = hermes ? req.headers["x-project-token"] : getToken(req);
  if (typeof token !== "string" || !token) {
    res.status(400).json({ error: "缺少项目或技能 token" });
    return;
  }

  const access = await getChatTokenAccessState(token, String(auth.user._id));
  if (access === "not_found") {
    res.status(404).json({ error: "项目或技能不存在" });
    return;
  }
  if (access === "forbidden") {
    res.status(403).json({ error: "无权访问该项目或技能" });
    return;
  }
  const isProjectToken = access === "ok_project";
  const project = isProjectToken ? await getProject(token) : null;
  const skill = !isProjectToken ? await getUserSkill({ token, userId: String(auth.user._id) }) : null;
  if (isProjectToken && !project) {
    res.status(404).json({ error: "项目不存在" });
    return;
  }
  if (!isProjectToken && !skill) {
    res.status(404).json({ error: "技能不存在" });
    return;
  }

  const workspace = project?.workspace;
  const deviceAccess = project
    ? deviceAccessSchema.safeParse(req.body?.deviceAccess)
    : undefined;
  if (deviceAccess && !deviceAccess.success) {
    res.status(400).json({ error: "设备访问配置无效" });
    return;
  }

  const rawMessages = req.body?.messages;
  const imageInputParts = extractImageInputParts(rawMessages);
  const imageBlocks = await materializeImageBlocksFromInputParts({
    token,
    parts: imageInputParts,
  });
  const messagesWithImages = mergeImageBlocksIntoMessages({
    messages: rawMessages,
    imageBlocks,
  });
  const sdkMessages = toSdkMessages(messagesWithImages);
  if (sdkMessages.length === 0) {
    res.status(400).json({ error: "缺少 messages" });
    return;
  }

  const stream = req.body?.stream !== false;
  const conversationId =
    typeof req.body?.conversation_id === "string"
      ? req.body.conversation_id
      : typeof req.body?.conversationId === "string"
      ? req.body.conversationId
      : undefined;
  const selectedModel =
    typeof req.body?.model === "string" && req.body.model.trim()
      ? req.body.model.trim()
      : getAgentRuntimeConfig().toolCallModel;
  const channel = typeof req.body?.channel === "string" ? req.body.channel.trim() : "";
  let modelConnection;
  try {
    modelConnection = userModelConnection(selectedModel, channel, getUserModelConfigsFromUser(auth.user));
  } catch (error) {
    res.status(400).json({ error: error instanceof Error ? error.message : "模型连接配置无效" });
    return;
  }

  const selectedSkills = Array.isArray(req.body?.selectedSkills)
    ? req.body.selectedSkills
        .filter((item: unknown): item is string => typeof item === "string")
        .map((item: string) => item.trim())
        .filter(Boolean)
    : typeof req.body?.selectedSkill === "string" && req.body.selectedSkill.trim()
    ? [req.body.selectedSkill.trim()]
    : [];
  const permissionMode =
    typeof req.body?.permissionMode === "string" && req.body.permissionMode.trim()
      ? req.body.permissionMode.trim()
      : typeof req.body?.mode === "string" && req.body.mode.trim()
      ? req.body.mode.trim()
      : undefined;

  if (!hermes && !stream) {
    res.status(400).json({ error: "v2 chat requires stream=true" });
    return;
  }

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
    res.status(400).json({ error: "缺少用户消息" });
    return;
  }
  const incomingUserMessages = [lastIncomingUserMessage];

  const persistedHistoryMessages: ConversationMessage[] = conversationId
    ? ((await getConversation(token, conversationId))?.messages || [])
    : [];
  const historySdkMessages = hermes ? sdkMessages.slice(0, -1) : toSdkMessages(persistedHistoryMessages);
  const historyAgentMessages = toAgentMessages(historySdkMessages);
  const incomingAgentMessages = toAgentMessages(incomingUserMessages);

  if (stream) startSse(res);
  const stopHeartbeat = stream ? startSseHeartbeat(res) : undefined;
  const emit = hermes
    ? createHermesOutput(res, selectedModel, stream)
    : (event: SdkStreamEventName, data: Record<string, unknown>) => sendSseEvent(res, event, JSON.stringify(data));

  const abortController = new AbortController();
  const unbind = bindAgentAbortToConnection({
    req,
    res,
    controller: abortController,
    scope: protocol,
  });

  const chatId = hermes ? createDataId() : conversationId || `${isProjectToken ? "project" : "skill"}-${token}`;
  registerActiveConversationRun({ token, chatId, controller: abortController });

  try {
    const streamedUpdatedFiles: Record<string, { code: string }> = {};

    const baseFiles = isProjectToken
      ? (project?.files || {})
      : toStoredSkillRuntimeFiles(
          (skill?.files || {}) as Record<string, { code: string }>,
          skill?.name || ""
        );
    const projectFilesForRun = await materializeAttachmentRuntimeFiles({
      token,
      projectFiles: baseFiles,
      messages: incomingUserMessages,
    });

    const rawReasoningEffort =
      typeof req.body?.reasoningEffort === "string"
        ? req.body.reasoningEffort.trim().toLowerCase()
        : typeof req.body?.reasoning_effort === "string"
        ? req.body.reasoning_effort.trim().toLowerCase()
        : "";
    const reasoningEffort =
      rawReasoningEffort === "low" ||
      rawReasoningEffort === "medium" ||
      rawReasoningEffort === "high" ||
      rawReasoningEffort === "xhigh"
        ? rawReasoningEffort
        : undefined;

    touchUserCloudHost(String(auth.user._id));

    const checkpoint = conversationId ? await loadAgentContext(token, conversationId, persistedHistoryMessages) : undefined;
    const runResult = await runAgentGateway({
      nonInteractive: hermes,
      checkpoint,
      previousGoal: permissionMode === "goal" && conversationId ? await loadConversationGoal(token, conversationId) : undefined,
      persistGoal: conversationId ? goal => saveConversationGoal(token, conversationId, goal) : undefined,
      recordBackgroundUsage: (id, usage) => saveBackgroundUsage({ id, token, chatId, modelId: selectedModel, ...usage }),
      currentMessages: incomingAgentMessages,
      token,
      projectName: isProjectToken ? project?.name : skill?.name,
      projectDirectory: workspace?.kind === "remote-vm" ? workspace.directoryName : undefined,
      userId: String(auth.user._id),
      chatId,
      selectedModel,
      modelConnection,
      reasoningEffort,
      selectedSkills,
      historyMessages: persistedHistoryMessages,
      projectFiles: projectFilesForRun,
      permissionMode,
      sandboxKind: project ? workspace?.kind ?? "remote-vm" : req.body?.sandboxKind,
      connector: workspace?.kind === "connector"
        ? { ...workspace, userId: String(auth.user._id) }
        : !project && req.body?.connector && typeof req.body.connector === "object"
          ? { ...req.body.connector, userId: String(auth.user._id) }
          : undefined,
      deviceAccess: deviceAccess?.data,
      messages: [...historyAgentMessages, ...incomingAgentMessages],
      abortSignal: abortController.signal,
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
    const artifactVersion = isProjectToken && conversationId && Object.keys(updatedFiles).length > 0
      ? randomBytes(16).toString("hex")
      : undefined;
    if (Object.keys(updatedFiles).length > 0) {
      const assistantMessageIdForSnapshot =
        typeof runResult.assistantMessage?.uuid === "string" && runResult.assistantMessage.uuid.trim()
          ? runResult.assistantMessage.uuid.trim()
          : createDataId();
      await saveChatFileSnapshot({
        token,
        chatId,
        assistantMessageId: assistantMessageIdForSnapshot,
        files: normalizeSnapshotFiles(baseFiles),
      });
      if (isProjectToken) {
        await Promise.all(
          Object.entries(updatedFiles).map(async ([filePath, file]) => {
            const encoded = /^data:application\/octet-stream;base64,([A-Za-z0-9+/=]+)$/.exec(file.code);
            const bytes = encoded ? Buffer.from(encoded[1], "base64") : null;
            artifactSizes.set(filePath, bytes?.byteLength ?? Buffer.byteLength(file.code));
            if (artifactVersion) await saveProjectArtifactVersion(token, artifactVersion, filePath, bytes ?? file.code);
            if (bytes) return updateBinaryFile(token, filePath, bytes);
            return updateFile(token, filePath, file.code);
          })
        );
      } else {
        const nextSkillFiles: Record<string, { code: string }> = {
          ...toStoredSkillRuntimeFiles(
            (skill?.files || {}) as Record<string, { code: string }>,
            skill?.name || ""
          ),
          ...updatedFiles,
        };
        await updateUserSkill({
          token,
          userId: String(auth.user._id),
          updates: {
            files: nextSkillFiles,
          },
        });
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
      const incomingMessages = incomingUserMessages
        .filter((message) => (message.message?.role || "user") === "user")
        .map(toConversationMessage);
      const assistantStored = toConversationMessage(runResult.assistantMessage);
      const savedMode = (runResult.assistantMessage.message as { permissionMode?: string })?.permissionMode;
      assistantStored.additional_kwargs = { ...assistantStored.additional_kwargs, chatMode: savedMode, planModeState: savedMode === "plan" };
      if (isProjectToken && Object.keys(updatedFiles).length > 0) {
        assistantStored.additional_kwargs = {
          ...assistantStored.additional_kwargs,
          workspaceArtifactPaths: Object.keys(updatedFiles).sort(),
          workspaceArtifactSizes: [...artifactSizes].map(([path,size]) => ({path,size})),
          workspaceArtifactVersion: artifactVersion,
        };
      }
      await appendConversationMessages(token, conversationId, [
        ...incomingMessages,
        assistantStored,
      ]);
      if (!isProjectToken && Object.keys(updatedFiles).length) {
        const reply = runResult.assistantMessage.message?.content;
        try {
          const failed = await saveLinkedSkillFiles(String(auth.user._id), token, conversationId, assistantStored.uuid || createDataId(),
            typeof reply === "string" ? reply : sdkContentToText(reply ?? []), toPublicSkillRuntimeFiles(updatedFiles));
          if (failed.length) emit(SdkStreamEventEnum.status, {phase:"library_save_failed", failed});
        } catch (error) {
          console.warn("[library] skill file save failed", error instanceof Error ? error.name : "unknown");
          emit(SdkStreamEventEnum.status, {phase:"library_save_failed"});
        }
      }
      if (runResult.checkpoint) {
        const committed = await getConversation(token, conversationId);
        if (committed) await saveAgentContext(token, conversationId, committed.messages, runResult.checkpoint).catch(error => {
          console.warn("[agent-context] checkpoint save failed", error instanceof Error ? error.message : "unknown");
        });
      }
    }

    emit(SdkStreamEventEnum.done, {
      reason: "completed",
    });
  } catch (error) {
    emit(SdkStreamEventEnum.error, {
      message: error instanceof Error ? error.message : String(error ?? "未知错误"),
    });
  } finally {
    unregisterActiveConversationRun({ token, chatId, controller: abortController });
    unbind();
    stopHeartbeat?.();
    if (!res.writableEnded) res.end();
  }
}
