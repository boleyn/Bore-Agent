import { createContext, useContext, type ReactNode } from "react";
import type { TFunction } from "next-i18next";
import type { Ref } from "react";
import type { ConversationMessage } from "@/types/conversation";
import type { ConversationSummary } from "@/types/conversation";
import type { ChatInteractionContextValue } from "./ChatInteractionContext";
import type { ContextWindowUsage } from "../types/contextWindow";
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
  height: string;
  hideHeader: boolean;
  customHeader?: ReactNode;
  t: TFunction;
  activeConversationId?: string;
  conversations: ConversationSummary[];
  contextUsage: ContextWindowUsage | null;
  contextStatus: "idle" | "pending" | "ready";
  messageCount: number;
  model: string;
  modelLoading: boolean;
  modelOptions: Array<{ value: string; label: string; channel: string; scope?: "user" | "system"; icon?: string; reasoning?: boolean }>;
  modelGroups: Array<{ id: "user" | "system"; label: string; options: Array<{ value: string; label: string; channel: string; scope?: "user" | "system"; icon?: string; reasoning?: boolean }> }>;
  onChangeModel: (nextModel: string) => void;
  onChangeMode: (mode: "default" | "plan" | "goal") => void;
  onDeleteAllConversations: () => void;
  onDeleteConversation: (id: string) => void;
  onNewConversation: () => void;
  onSelectConversation: (id: string) => void;
  activeConversationTitle: string;
  scrollRef: Ref<HTMLDivElement>;
  onScroll: (event: { currentTarget: { scrollHeight: number; scrollTop: number; clientHeight: number } }) => void;
  showInitialLoading: boolean;
  emptyStateTitle?: string;
  emptyStateDescription?: string;
  messages: ConversationMessage[];
  chatInteractionContextValue: ChatInteractionContextValue;
  isLoadingConversation: boolean;
  isSending: boolean;
  messageRatings: Record<string, MessageRating | undefined>;
  onDeleteMessage: (messageId: string) => void;
  onRateMessage: (messageId: string, rating: MessageRating) => void;
  onRegenerateMessage: (messageId: string) => void;
  onRewindLatestTurn: () => void;
  streamingMessageId: string | null;
  thinkingEnabled: boolean;
  reasoningEffort: ReasoningEffortLevel;
  goalStatus: string;
  chatMode: "default" | "plan" | "goal";
  selectedModelSupportsReasoning?: boolean;
  thinkingTooltipEnabled?: string;
  thinkingTooltipDisabled?: string;
  selectedSkills: string[];
  skillOptions: Array<{ name: string; description?: string }>;
  fileOptions: string[];
  addFileRequest?: { path: string; version: number } | null;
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
  hideSkillsManager: boolean;
  isSkillsOpen: boolean;
  onCloseSkills: () => void;
  token: string;
  onFilesApplied?: (files: Record<string, { code: string }>) => void;
  artifactRevision?: { text: string; onApplied: () => void };
  onOpenWorkspaceFile?: (filePath: string, version?: string) => boolean;
  onUseSkill: (skillName: string) => void;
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
