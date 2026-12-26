import { useRef, useState } from "react";
import { ArrowDown } from "lucide-react";
import { Box, Flex, IconButton, Spinner, Text } from "@chakra-ui/react";
import { useChatPanelViewContext } from "../context/ChatPanelViewContext";
import ChatInput from "./ChatInput";
import SelectionPopover from "./SelectionPopover";
import WorkspacePanel, { type WorkspacePanelProps } from "@/components/agent-workspace/WorkspacePanel";
import ChatInteractionSurface from "./message/ChatInteractionSurface";
import ChatMessageTimeline from "./message/ChatMessageTimeline";

const ChatPanelView = ({ workspacePanel }: { workspacePanel: WorkspacePanelProps }) => {
  const attachFiles = useRef<((files: File[]) => void) | null>(null);
  const { scrollRef, ...context } = useChatPanelViewContext();
  const scrolledElement = useRef<HTMLDivElement | null>(null);
  const selectionScopeRef = useRef<HTMLDivElement | null>(null);
  const [awayFromBottom, setAwayFromBottom] = useState(false);
  const [scrollConversation, setScrollConversation] = useState(context.activeConversationId);
  if (scrollConversation !== context.activeConversationId) {
    setScrollConversation(context.activeConversationId);
    setAwayFromBottom(false);
  }

  const centeredComposer = !context.showInitialLoading && context.messages.length === 0;

  return (
    <Flex bg="white" direction="column" h="100%" minH={0} overflow="hidden">
      <Flex flex="1" minH={0} overflow="hidden" position="relative" style={{ container: "workspace / inline-size" }}>
      <Flex direction="column" flex="1" minW={0} minH={0} overflow="hidden" position="relative">
        {context.customHeader}
      <Flex direction="column" flex="1" minW={0} minH={0} overflow="hidden" position="relative"
        justify={centeredComposer ? "center" : undefined} pb={centeredComposer ? { base: 10, md: 24 } : 0}>
        <Box
          ref={scrollRef}
          bg="transparent"
          flex={centeredComposer ? "0 0 auto" : "1"}
          minH={0}
          overflowY="auto"
          sx={{
            scrollbarWidth: "none",
            msOverflowStyle: "none",
            "&::-webkit-scrollbar": {
              display: "none",
            },
          }}
          px={4}
          py={4}
          onScroll={(event) => {
            context.onScroll(event);
            const element = event.currentTarget as HTMLDivElement;
            scrolledElement.current = element;
            setAwayFromBottom(element.scrollHeight - element.scrollTop - element.clientHeight > 160);
          }}
        >
          <Box ref={selectionScopeRef} h={context.messages.length === 0 ? "full" : undefined}>
          {context.showInitialLoading ? (
            <Flex align="center" color="gray.600" gap={2} h="full" justify="center">
              <Spinner size="sm" />
              <Text fontSize="sm">
                {context.t("chat:loading_conversation", { defaultValue: "加载对话..." })}
              </Text>
            </Flex>
          ) : context.messages.length === 0 ? (
            <Flex align="center" color="gray.500" h="full" justify="center">
              <Box textAlign="center">
                <Text as="h1" color="gray.900" fontSize={{ base: "26px", md: "30px" }} fontWeight="600" letterSpacing="-0.025em">
                  {context.emptyStateTitle ||
                    context.t("chat:ready_start", { defaultValue: "准备开始" })}
                </Text>
              </Box>
            </Flex>
          ) : (
            <Flex direction="column" gap={5} minH={0} maxW="800px" mx="auto" w="full">
              <ChatMessageTimeline
                chatInteractionContextValue={context.chatInteractionContextValue}
                isLoadingConversation={context.isLoadingConversation}
                isSending={context.isSending}
                messageRatings={context.messageRatings}
                messages={context.messages}
                onDelete={context.onDeleteMessage}
                onRate={context.onRateMessage}
                onRegenerate={context.onRegenerateMessage}
                onOpenWorkspaceFile={context.onOpenWorkspaceFile}
                streamingMessageId={context.streamingMessageId}
                t={context.t}
              />
            </Flex>
          )}
          </Box>
        </Box>

        <SelectionPopover
          containerRef={selectionScopeRef}
          onAskInMain={(selection) => {
            context.onAddSelectionQuote({
              text: selection.text,
              messageId: selection.messageId,
              role: selection.role,
            });
          }}
          onAskInSideChat={(selection) => {
            workspacePanel.dispatchTab({ type: "open", tab: { kind: "chat" } });
            context.onOpenSideChatForSelection({
              text: selection.text,
              messageId: selection.messageId,
            });
          }}
        />

        <Box w="full" maxW="832px" mx="auto" position="relative" pt={centeredComposer ? 2 : 0}>
        {awayFromBottom && context.messages.length > 0 && (
          <IconButton aria-label="回到最新消息" icon={<ArrowDown size={17} />} size="sm"
            position="absolute" bottom="100%" left="50%" transform="translateX(-50%)"
            zIndex={1} borderRadius="full" bg="white" boxShadow="sm" border="1px solid"
            borderColor="gray.200" onClick={() => {
              const element = scrolledElement.current;
              if (element) element.scrollTop = element.scrollHeight;
            }} />
        )}
        {context.chatMode === "goal" && context.goalStatus && (
          <Text role="status" fontSize="sm" noOfLines={2} mb={2} title={context.goalStatus}>{context.goalStatus}</Text>
        )}
        <ChatInteractionSurface
          interaction={context.chatInteractionContextValue}
        />

        <ChatInput
          attachFilesRef={attachFiles}
          workspaceComposer={context.workspaceComposer}
          key={context.activeConversationId ?? "new-conversation"}
          artifactRevision={context.artifactRevision}
          draftStorageKey={context.activeConversationId
            ? `aistudio:draft:${context.token}:${context.activeConversationId}`
            : undefined}
          placeholder="发消息或创建任务... / 使用技能 @ 添加资料"
          isSending={context.isSending}
          conversationLoading={context.showInitialLoading}
          model={context.model}
          modelLoading={context.modelLoading}
          modelOptions={context.modelOptions}
          modelGroups={context.modelGroups}
          thinkingEnabled={context.thinkingEnabled}
          reasoningEffort={context.reasoningEffort}
          mode={context.chatMode}
          showThinkingToggle={context.selectedModelSupportsReasoning}
          selectedSkill={context.selectedSkills[0]}
          selectedSkills={context.selectedSkills}
          skillOptions={context.skillOptions}
          fileOptions={context.fileOptions}
          selectionQuotes={context.selectionQuotes}
          onRemoveSelectionQuote={context.onRemoveSelectionQuote}
          focusInputSignal={context.focusInputSignal}
          onChangeModel={context.onChangeModel}
          onChangeMode={context.onChangeMode}
          onChangeThinkingEnabled={context.onChangeThinkingEnabled}
          onChangeReasoningEffort={context.onChangeReasoningEffort}
          onChangeSelectedSkills={context.onChangeSelectedSkills}
          onUploadFiles={context.onUploadFiles}
          onSend={context.onSend}
          onStop={context.onStop}
        />
        </Box>
      </Flex>
      </Flex>

      <WorkspacePanel key={workspacePanel.storageKey ?? context.activeConversationId ?? "new"} {...workspacePanel}
        onAttachFiles={files => attachFiles.current?.(files)} />
      </Flex>
    </Flex>
  );
};

export default ChatPanelView;
