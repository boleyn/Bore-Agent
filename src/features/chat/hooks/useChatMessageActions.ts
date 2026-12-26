import { extractText } from "@shared/chat/messages";
import { useCallback } from "react";
import type { Dispatch, SetStateAction } from "react";
import type { ConversationMessage } from "@/types/conversation";
import { updateMessageFeedback } from "../services/feedback";
import {
  deleteConversationMessageById,
  truncateConversationFromMessageId,
} from "../services/conversations";
import type { ChatInputSubmitPayload } from "../types/chatInput";
import type { UploadedFileArtifact } from "../types/fileArtifact";
import {
  extractSelectedFilePathsFromUserContent,
  stripInlineImageMarkdown,
  stripTagMarkersFromUserContent,
} from "../utils/chatPanelUtils";
import type { MessageRating } from "../components/message/MessageActionBar";

const VIRTUAL_FAILED_ASSISTANT_PREFIX = "virtual-failed-assistant:";

export const useChatMessageActions = ({
  token,
  activeConversationId,
  isSending,
  messages,
  setMessages,
  streamingMessageId,
  setStreamingMessageId,
  setMessageRatings,
  selectedSkills,
  handleSend,
}: {
  token: string;
  activeConversationId?: string;
  isSending: boolean;
  messages: ConversationMessage[];
  setMessages: Dispatch<SetStateAction<ConversationMessage[]>>;
  streamingMessageId: string | null;
  setStreamingMessageId: Dispatch<SetStateAction<string | null>>;
  setMessageRatings: Dispatch<SetStateAction<Record<string, MessageRating | undefined>>>;
  selectedSkills: string[];
  handleSend: (
    payload: ChatInputSubmitPayload,
    options?: {
      echoUserMessage?: boolean;
      persistIncomingMessages?: boolean;
      continueAssistantMessageId?: string;
    }
  ) => Promise<void>;
}) => {
  const handleRateMessage = useCallback(
    async (messageId: string, nextRating: MessageRating) => {
      const conversationId = activeConversationId;
      if (!conversationId) return;

      let previous: MessageRating | undefined;
      let resolved: MessageRating | undefined;

      setMessageRatings((prev) => {
        previous = prev[messageId];
        resolved = previous === nextRating ? undefined : nextRating;
        return {
          ...prev,
          [messageId]: resolved,
        };
      });

      setMessages((prev) =>
        prev.map((message) => {
          if (message.id !== messageId) return message;
          const kwargs =
            message.additional_kwargs && typeof message.additional_kwargs === "object"
              ? message.additional_kwargs
              : {};
          return {
            ...message,
            additional_kwargs: {
              ...kwargs,
              userFeedback: resolved,
            },
          };
        })
      );

      try {
        await updateMessageFeedback({
          token,
          conversationId,
          messageId,
          feedback: resolved,
        });
      } catch {
        setMessageRatings((prev) => ({
          ...prev,
          [messageId]: previous,
        }));
        setMessages((prev) =>
          prev.map((message) => {
            if (message.id !== messageId) return message;
            const kwargs =
              message.additional_kwargs && typeof message.additional_kwargs === "object"
                ? message.additional_kwargs
                : {};
            return {
              ...message,
              additional_kwargs: {
                ...kwargs,
                userFeedback: previous,
              },
            };
          })
        );
      }
    },
    [activeConversationId, setMessageRatings, setMessages, token]
  );

  const handleDeleteMessage = useCallback(
    async (messageId: string) => {
      if (isSending) return;
      const snapshot = [...messages];
      const isVirtualFailedAssistant = messageId.startsWith(VIRTUAL_FAILED_ASSISTANT_PREFIX);
      const resolvedDeleteId = isVirtualFailedAssistant
        ? messageId.slice(VIRTUAL_FAILED_ASSISTANT_PREFIX.length)
        : messageId;
      if (!resolvedDeleteId) return;

      const targetIndex = snapshot.findIndex((message) => message.id === resolvedDeleteId);
      if (targetIndex < 0) return;

      const remainedMessages = snapshot.filter((message) => message.id !== resolvedDeleteId);
      const conversationId = activeConversationId;
      if (conversationId) {
        const deleted = await deleteConversationMessageById(token, conversationId, resolvedDeleteId);
        if (!deleted) return;
      }

      setMessages(remainedMessages);
      setMessageRatings((prev) => {
        const next = { ...prev };
        delete next[resolvedDeleteId];
        return next;
      });
      if (streamingMessageId === resolvedDeleteId) {
        setStreamingMessageId(null);
      }
    },
    [
      activeConversationId,
      isSending,
      messages,
      setMessageRatings,
      setMessages,
      setStreamingMessageId,
      streamingMessageId,
      token,
    ]
  );

  const handleRegenerateMessage = useCallback(
    async (assistantMessageId: string) => {
      if (isSending) return;
      const snapshot = [...messages];
      let userIndex = -1;
      let assistantIndex = snapshot.findIndex((message) => message.id === assistantMessageId);
      if (assistantIndex >= 0) {
        const assistantMessage = snapshot[assistantIndex];
        if (assistantMessage.role !== "assistant") return;
        for (let i = assistantIndex - 1; i >= 0; i -= 1) {
          if (snapshot[i].role === "user") {
            userIndex = i;
            break;
          }
        }
      } else if (assistantMessageId.startsWith(VIRTUAL_FAILED_ASSISTANT_PREFIX)) {
        const failedUserId = assistantMessageId.slice(VIRTUAL_FAILED_ASSISTANT_PREFIX.length);
        userIndex = snapshot.findIndex((message) => message.role === "user" && message.id === failedUserId);
        assistantIndex = userIndex >= 0 ? userIndex + 1 : -1;
      }
      if (userIndex < 0) return;
      const userMessage = snapshot[userIndex];

      const userContent = extractText(userMessage.content);
      const text = stripInlineImageMarkdown(stripTagMarkersFromUserContent(userContent));
      if (!text) return;
      const selectedFilePathsFromKwargs =
        userMessage.additional_kwargs &&
        typeof userMessage.additional_kwargs === "object" &&
        Array.isArray((userMessage.additional_kwargs as { selectedFilePaths?: unknown }).selectedFilePaths)
          ? ((userMessage.additional_kwargs as { selectedFilePaths: unknown[] }).selectedFilePaths
              .filter((item): item is string => typeof item === "string")
              .map((item) => item.trim())
              .filter(Boolean))
          : [];
      const selectedFilePaths =
        selectedFilePathsFromKwargs.length > 0
          ? Array.from(new Set(selectedFilePathsFromKwargs))
          : extractSelectedFilePathsFromUserContent(userContent);
      const uploadedFiles =
        userMessage.artifact && typeof userMessage.artifact === "object"
          ? (
              Array.isArray((userMessage.artifact as { files?: unknown }).files)
                ? ((userMessage.artifact as { files?: unknown }).files as unknown[])
                : []
            ).filter((item): item is UploadedFileArtifact => Boolean(item && typeof item === "object"))
          : [];

      const conversationId = activeConversationId;
      if (!conversationId) return;

      const cutIndex = Math.max(0, Math.min(assistantIndex, snapshot.length));
      const truncated = await truncateConversationFromMessageId(
        token,
        conversationId,
        assistantMessageId,
        userMessage.id
      );
      if (!truncated) return;

      setMessages((prev) => prev.slice(0, cutIndex));
      setMessageRatings((prev) => {
        const next = { ...prev };
        for (const message of snapshot.slice(cutIndex)) {
          if (!message.id) continue;
          delete next[message.id];
        }
        return next;
      });
      if (streamingMessageId && snapshot.slice(cutIndex).some((message) => message.id === streamingMessageId)) {
        setStreamingMessageId(null);
      }

      await handleSend(
        {
          text,
          files: [],
          uploadedFiles,
          selectedSkill: Array.from(new Set(selectedSkills.filter(Boolean)))[0],
          selectedSkills: Array.from(new Set(selectedSkills.filter(Boolean))),
          selectedFilePaths: selectedFilePaths.length > 0 ? selectedFilePaths : undefined,
        },
        {
          echoUserMessage: false,
          persistIncomingMessages: false,
        }
      );
    },
    [
      activeConversationId,
      handleSend,
      isSending,
      messages,
      selectedSkills,
      setMessageRatings,
      setMessages,
      setStreamingMessageId,
      streamingMessageId,
      token,
    ]
  );

  return {
    handleRateMessage,
    handleDeleteMessage,
    handleRegenerateMessage,
  };
};
