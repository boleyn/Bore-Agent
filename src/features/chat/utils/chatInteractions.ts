import { chatAttachmentMirrorPath } from "@shared/chat/attachmentPath";
import type { UploadedFileArtifact } from "../types/fileArtifact";
import { getPlanModeApprovalFromMessage } from "../utils/planModeDisplay";


import type { ConversationMessage } from "@/types/conversation";

import type { PendingChatInteraction, PendingPlanQuestion } from "../context/ChatInteractionContext";
import { getPermissionApproval, getPermissionApprovalDecision, getPlanModeApprovalPending, getPlanQuestions } from "../utils/chatItemParsers";

export const hasPendingInteractionState = (kwargs: unknown): boolean => {
  if (!kwargs || typeof kwargs !== "object" || Array.isArray(kwargs)) return false;
  const record = kwargs as Record<string, unknown>;
  const planState =
    record.planModeInteractionState &&
    typeof record.planModeInteractionState === "object" &&
    !Array.isArray(record.planModeInteractionState)
      ? (record.planModeInteractionState as Record<string, unknown>)
      : {};
  for (const value of Object.values(planState)) {
    if (!value || typeof value !== "object" || Array.isArray(value)) continue;
    if ((value as Record<string, unknown>).status === "pending") return true;
  }

  const permissionState =
    record.permissionApprovalState &&
    typeof record.permissionApprovalState === "object" &&
    !Array.isArray(record.permissionApprovalState)
      ? (record.permissionApprovalState as Record<string, unknown>)
      : {};
  for (const value of Object.values(permissionState)) {
    if (!value || typeof value !== "object" || Array.isArray(value)) continue;
    if ((value as Record<string, unknown>).status === "pending") return true;
  }

  return Boolean(record.planModeApproval || record.permissionApproval);
};

export const isSdkLikeMessage = (value: unknown): value is {
  type: "user" | "assistant" | "system" | "progress";
  uuid?: string;
  timestamp?: string;
  message?: {
    role?: "user" | "assistant" | "system" | "tool";
    content?: unknown;
  };
  meta?: Record<string, unknown>;
} => {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const record = value as Record<string, unknown>;
  const type = typeof record.type === "string" ? record.type : "";
  return type === "user" || type === "assistant" || type === "system" || type === "progress";
};

export const sdkContentToText = (content: unknown): string => {
  if (typeof content === "string") return content;
  if (!Array.isArray(content)) return "";
  return content
    .map((item) => {
      if (!item || typeof item !== "object") return "";
      const block = item as Record<string, unknown>;
      if (block.type === "text" && typeof block.text === "string") return block.text;
      // Only assistant "text" blocks should become the final visible answer body.
      // thinking/tool_result are intermediate protocol artifacts and must stay in timeline metadata.
      return "";
    })
    .join("");
};

export const toUserMessageContentBlocks = ({
  text,
  artifacts,
}: {
  text: string;
  artifacts: UploadedFileArtifact[];
}): Array<Record<string, unknown>> => {
  const toSafeFileName = (value: string): string => {
    const base = (value || "file")
      .split("/")
      .pop()
      ?.split("\\")
      .pop()
      ?.trim() || "file";
    const withoutControlChars = base.replace(/[\u0000-\u001f\u007f]/g, "");
    const sanitized = withoutControlChars
      .replace(/[\\/:"*?<>|]/g, "_")
      .replace(/\s+/g, " ")
      .trim();
    const normalized = sanitized.replace(/^\.+/, "").slice(0, 180);
    return normalized || "file";
  };
  const toRuntimeAttachmentPath = (file: UploadedFileArtifact): string => {
    const raw = typeof file.storagePath === "string" ? file.storagePath.trim() : "";
    if (!raw) {
      return `/.files/${toSafeFileName(file.name || "file")}`;
    }
    const normalized = raw.replace(/\\/g, "/");
    if (normalized === ".files" || normalized === "/.files") return "/.files";
    if (normalized.startsWith(".files/")) return `/${normalized}`;
    if (normalized.startsWith("/.files/")) return normalized;
    if (normalized.startsWith("chat_uploads/") || normalized.startsWith("/chat_uploads/")) {
      return chatAttachmentMirrorPath(normalized, toSafeFileName(file.name || normalized));
    }
    return normalized.startsWith("/") ? normalized : `/${normalized}`;
  };

  const blocks: Array<Record<string, unknown>> = [];
  if (text.trim()) {
    blocks.push({
      type: "text",
      text,
    });
  }
  artifacts.forEach((file) => {
    const storagePath = toRuntimeAttachmentPath(file);
    if (!storagePath) return;
    blocks.push({
      type: "attachment",
      name: file.name || "",
      mime_type: file.type || "application/octet-stream",
      size: file.size,
      ...(file.libraryItemId ? {library_item_id:file.libraryItemId} : {}),
      storage_path: storagePath,
      ...(typeof file.storagePath === "string" && file.storagePath.trim()
        ? { source_storage_path: file.storagePath.trim() }
        : {}),
      ...(file.previewUrl ? { preview_url: file.previewUrl } : {}),
      ...(file.downloadUrl ? { download_url: file.downloadUrl } : {}),
    });
  });
  return blocks;
};

export const getPendingInteractionKey = (interaction: PendingChatInteraction) => {
  if (interaction.type === "permission") {
    return (interaction.permission.toolUseId || interaction.requestId || interaction.permission.toolName || "")
      .toString()
      .trim()
      .toLowerCase();
  }
  return interaction.requestId.trim().toLowerCase();
};

export const collectResolvedInteractionKeys = (messages: ConversationMessage[]) => {
  const resolvedRequestIds = new Set<string>();
  const resolvedPermissionKeys = new Set<string>();

  for (const message of messages) {
    const kwargs =
      message.additional_kwargs && typeof message.additional_kwargs === "object"
        ? (message.additional_kwargs as Record<string, unknown>)
        : null;
    if (!kwargs) continue;

    const planQuestionResponse =
      kwargs.planQuestionResponse &&
      typeof kwargs.planQuestionResponse === "object" &&
      !Array.isArray(kwargs.planQuestionResponse)
        ? (kwargs.planQuestionResponse as Record<string, unknown>)
        : null;
    const planQuestionRequestId =
      typeof planQuestionResponse?.requestId === "string" ? planQuestionResponse.requestId.trim().toLowerCase() : "";
    if (planQuestionRequestId) resolvedRequestIds.add(planQuestionRequestId);

    const planModeApprovalResponse =
      kwargs.planModeApprovalResponse &&
      typeof kwargs.planModeApprovalResponse === "object" &&
      !Array.isArray(kwargs.planModeApprovalResponse)
        ? (kwargs.planModeApprovalResponse as Record<string, unknown>)
        : null;
    const planModeApprovalRequestId =
      typeof planModeApprovalResponse?.requestId === "string"
        ? planModeApprovalResponse.requestId.trim().toLowerCase()
        : "";
    if (planModeApprovalRequestId) resolvedRequestIds.add(planModeApprovalRequestId);

    const permissionApprovalResponse =
      kwargs.permissionApprovalResponse &&
      typeof kwargs.permissionApprovalResponse === "object" &&
      !Array.isArray(kwargs.permissionApprovalResponse)
        ? (kwargs.permissionApprovalResponse as Record<string, unknown>)
        : null;
    const permissionRequestId =
      typeof permissionApprovalResponse?.requestId === "string"
        ? permissionApprovalResponse.requestId.trim().toLowerCase()
        : "";
    const permissionToolUseId =
      typeof permissionApprovalResponse?.toolUseId === "string"
        ? permissionApprovalResponse.toolUseId.trim().toLowerCase()
        : "";
    const permissionToolName =
      typeof permissionApprovalResponse?.toolName === "string"
        ? permissionApprovalResponse.toolName.trim().toLowerCase()
        : "";
    if (permissionRequestId) resolvedRequestIds.add(permissionRequestId);
    if (permissionToolUseId) resolvedPermissionKeys.add(permissionToolUseId);
    if (permissionToolName) resolvedPermissionKeys.add(permissionToolName);
  }

  return {
    resolvedRequestIds,
    resolvedPermissionKeys,
  };
};

export const buildPendingInteractionsFromMessages = (
  messages: ConversationMessage[],
  options?: {
    isPlanModeActive?: boolean;
  }
): PendingChatInteraction[] => {
  const { resolvedRequestIds, resolvedPermissionKeys } = collectResolvedInteractionKeys(messages);
  const isPlanModeActive = options?.isPlanModeActive === true;

  const pending: PendingChatInteraction[] = [];
  for (const message of messages) {
    if (message.role !== "assistant") continue;
    const assistantMessageId = (message.id || "").trim();
    if (!assistantMessageId) continue;

    const permission = getPermissionApproval(message);
    const permissionDecision = getPermissionApprovalDecision(message);
    if (permission && !permissionDecision) {
      const permissionRequestId = (permission.toolUseId || "").trim().toLowerCase();
      const permissionToolKey = permission.toolName.trim().toLowerCase();
      if (
        (permissionRequestId && resolvedRequestIds.has(permissionRequestId)) ||
        (permissionRequestId && resolvedPermissionKeys.has(permissionRequestId)) ||
        (permissionToolKey && resolvedPermissionKeys.has(permissionToolKey))
      ) {
        continue;
      }
      pending.push({
        type: "permission",
        requestId: permission.toolUseId,
        assistantMessageId,
        permission: {
          toolName: permission.toolName,
          ...(permission.toolUseId ? { toolUseId: permission.toolUseId } : {}),
          ...(permission.reason ? { reason: permission.reason } : {}),
        },
      });
    }

    const approval = getPlanModeApprovalFromMessage(message);
    const approvalPending = getPlanModeApprovalPending(message);
    if (approval && approvalPending && approval.requestId) {
      if (!isPlanModeActive) continue;
      const requestId = approval.requestId.trim().toLowerCase();
      if (requestId && resolvedRequestIds.has(requestId)) continue;
      pending.push({
        type: "plan_approval",
        requestId: approval.requestId,
        assistantMessageId,
        approval: {
          requestId: approval.requestId,
          action: approval.action,
          ...(approval.title ? { title: approval.title } : {}),
          ...(approval.description ? { description: approval.description } : {}),
        },
      });
    }

    const questions = getPlanQuestions(message);
    if (questions.length > 0) {
      if (!isPlanModeActive) continue;
      const requestId = (questions[0]?.requestId || "").trim();
      if (requestId) {
        const normalizedRequestId = requestId.toLowerCase();
        if (resolvedRequestIds.has(normalizedRequestId)) continue;
        pending.push({
          type: "plan_questions",
          requestId,
          assistantMessageId,
          questions: questions.map((question) => ({
            header: question.header,
            id: question.id,
            question: question.question,
            options: question.options,
          })),
        });
      }
    }
  }
  return pending;
};

const normalizePendingPlanQuestionPayload = (
  input: unknown
): { questions: PendingPlanQuestion[] } | null => {
  if (!input || typeof input !== "object" || Array.isArray(input)) return null;
  const questionsRaw = Array.isArray((input as { questions?: unknown }).questions)
    ? ((input as { questions: unknown[] }).questions ?? [])
    : [];
  const questions = questionsRaw
    .filter((question): question is Record<string, unknown> => Boolean(question && typeof question === "object" && !Array.isArray(question)))
    .map((question) => ({
      ...(typeof question.header === "string" && question.header.trim() ? { header: question.header.trim() } : {}),
      id: typeof question.id === "string" ? question.id.trim() : "",
      question: typeof question.question === "string" ? question.question.trim() : "",
      options: Array.isArray(question.options)
        ? question.options
            .filter(
              (option): option is Record<string, unknown> =>
                Boolean(option && typeof option === "object" && !Array.isArray(option) && typeof option.label === "string")
            )
            .map((option) => ({
              label: String(option.label).trim(),
              ...(typeof option.description === "string" && option.description.trim()
                ? { description: option.description.trim() }
                : {}),
            }))
            .filter((option) => option.label.length > 0)
        : [],
    }))
    .filter((question) => question.id.length > 0 && question.question.length > 0);
  if (questions.length === 0) return null;
  return { questions };
};

const normalizePendingPlanApprovalPayload = (
  input: unknown
): { action: "enter" | "exit"; title?: string; description?: string } => {
  if (!input || typeof input !== "object" || Array.isArray(input)) {
    return {
      action: "exit",
      title: "计划已完成，是否进入执行？",
    };
  }
  const record = input as Record<string, unknown>;
  return {
    action: record.action === "enter" ? "enter" : "exit",
    ...(typeof record.title === "string" && record.title.trim() ? { title: record.title.trim() } : {}),
    ...(typeof record.description === "string" && record.description.trim()
      ? { description: record.description.trim() }
      : {}),
  };
};

export const toPendingInteractionFromApi = (
  item: unknown,
  assistantMessageId: string
): PendingChatInteraction | null => {
  if (!item || typeof item !== "object" || Array.isArray(item)) return null;
  const record = item as Record<string, unknown>;
  const requestId = typeof record.requestId === "string" ? record.requestId.trim() : "";
  const kind = typeof record.kind === "string" ? record.kind.trim() : "";
  if (!requestId || !assistantMessageId) return null;

  if (kind === "plan_question") {
    const inputValue =
      record.input && typeof record.input === "object" && !Array.isArray(record.input) ? record.input : undefined;
    const payload = normalizePendingPlanQuestionPayload(inputValue);
    if (!payload || payload.questions.length === 0) return null;
    return {
      type: "plan_questions",
      requestId,
      assistantMessageId,
      questions: payload.questions,
    };
  }

  if (kind === "plan_approval") {
    const payload = normalizePendingPlanApprovalPayload(record.input);
    return {
      type: "plan_approval",
      requestId,
      assistantMessageId,
      approval: {
        requestId,
        action: payload.action,
        ...(payload.title ? { title: payload.title } : {}),
        ...(payload.description ? { description: payload.description } : {}),
      },
    };
  }

  if (kind === "permission") {
    const toolName = typeof record.toolName === "string" ? record.toolName.trim() : "";
    if (!toolName) return null;
    const toolUseId =
      typeof record.toolUseId === "string" && record.toolUseId.trim() ? record.toolUseId.trim() : requestId;
    return {
      type: "permission",
      requestId,
      assistantMessageId,
      permission: {
        toolName,
        ...(toolUseId ? { toolUseId } : {}),
      },
    };
  }

  return null;
};
