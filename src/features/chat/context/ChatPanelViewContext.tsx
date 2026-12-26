import { createContext, useContext, type ReactNode } from "react";
import type { TFunction } from "next-i18next";
import type { Ref } from "react";
import type { ConversationMessage } from "@/types/conversation";
import type { ChatInteractionContextValue } from "./ChatInteractionContext";
import type { MessageRating } from "../components/message/MessageActionBar";
import type {
  ChatInputFile,
  ChatInputSubmitPayload,
  ReasoningEffortLevel,
  WorkspaceComposerConfig,
} from "../types/chatInput";
import type { UploadedFileArtifact } from "../types/fileArtifact";
import type { SelectionQuote, SideChatThread } from "../types/selectionChat";

export type ChatPanelViewContextValue = {
  customHeader?: ReactNode;
  t: TFunction;
  activeConversationId?: string;
  model: string;
  modelLoading: boolean;
  modelOptions: Array<{ value: string; label: string; channel: string; scope?: "user" | "system"; icon?: string; reasoning?: boolean }>;
  modelGroups: Array<{ id: "user" | "system"; label: string; options: Array<{ value: string; label: string; channel: string; scope?: "user" | "system"; icon?: string; reasoning?: boolean }> }>;
  onChangeModel: (nextModel: string) => void;
  onChangeMode: (mode: "default" | "plan" | "goal") => void;
  scrollRef: Ref<HTMLDivElement>;
  onScroll: (event: { currentTarget: { scrollHeight: number; scrollTop: number; clientHeight: number } }) => void;
  showInitialLoading: boolean;
  emptyStateTitle?: string;
  messages: ConversationMessage[];
  chatInteractionContextValue: ChatInteractionContextValue;
  isLoadingConversation: boolean;
  isSending: boolean;
  messageRatings: Record<string, MessageRating | undefined>;
  onDeleteMessage: (messageId: string) => void;
  onRateMessage: (messageId: string, rating: MessageRating) => void;
  onRegenerateMessage: (messageId: string) => void;
  streamingMessageId: string | null;
  thinkingEnabled: boolean;
  reasoningEffort: ReasoningEffortLevel;
  goalStatus: string;
  chatMode: "default" | "plan" | "goal";
  selectedModelSupportsReasoning?: boolean;
  selectedSkills: string[];
  skillOptions: Array<{ name: string; description?: string }>;
  fileOptions: string[];
  onChangeThinkingEnabled: (enabled: boolean) => void;
  onChangeReasoningEffort: (effort: ReasoningEffortLevel) => void;
  onChangeSelectedSkills: (skills: string[]) => void;
  onUploadFiles: (files: ChatInputFile[]) => Promise<UploadedFileArtifact[]>;
  onSend: (
    payload: ChatInputSubmitPayload,
    options?: {
      onAccepted?: () => void;
      echoUserMessage?: boolean;
      persistIncomingMessages?: boolean;
      continueAssistantMessageId?: string;
    }
  ) => Promise<void>;
  onStop: () => void;
  token: string;
  onFilesApplied?: (files: Record<string, { code: string }>, removed?: string[]) => void;
  artifactRevision?: { text: string; onApplied: () => void };
  onOpenWorkspaceFile?: (filePath: string, version?: string) => boolean;
  workspaceComposer?: WorkspaceComposerConfig;
  selectionQuotes: SelectionQuote[];
  focusInputSignal: number;
  onAddSelectionQuote: (quote: Omit<SelectionQuote, "id">) => void;
  onRemoveSelectionQuote: (id: string) => void;
  sideChatOpen: boolean;
  sideChatThreads: SideChatThread[];
  activeSideChat: SideChatThread | null;
  sideChatPendingQuote: string | null;
  sideChatFocusSignal: number;
  isSideChatStreaming: boolean;
  sideChatError: string | null;
  onOpenSideChatForSelection: (selection: { text: string; messageId?: string }) => void;
  onNewSideChat: () => void;
  onOpenSideChatById: (threadId: string) => void;
  onCloseSideChat: () => void;
  onClearSideChatPendingQuote: () => void;
  onSendSideChatMessage: (prompt: string) => Promise<void>;
  onStopSideChat: () => void;
  onDeleteSideChatThread: (threadId: string) => Promise<void>;
};

const ChatPanelViewContext = createContext<ChatPanelViewContextValue | null>(null);

export const ChatPanelViewProvider = ChatPanelViewContext.Provider;

export const useChatPanelViewContext = () => {
  const context = useContext(ChatPanelViewContext);
  if (!context) {
    throw new Error("useChatPanelViewContext must be used within ChatPanelViewProvider");
  }
  return context;
};
