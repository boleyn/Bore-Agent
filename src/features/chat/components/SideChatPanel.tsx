import {
  Box,
  Button,
  CloseButton,
  Flex,
  IconButton,
  Menu,
  MenuButton,
  MenuDivider,
  MenuItem,
  MenuList,
  Popover,
  PopoverBody,
  PopoverContent,
  PopoverTrigger,
  Portal,
  Spinner,
  Text,
  Textarea,
} from "@chakra-ui/react";
import {
  ArrowUp,
  Copy,
  History,
  CornerDownRight,
  MessageCirclePlus,
  MessageSquareText,
  MoreHorizontal,
  SlidersHorizontal,
  Square,
  Trash2,
  X,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import Markdown from "@/components/Markdown";
import { useCopyData } from "@/hooks/useCopyData";
import type { ChatInputModelGroup, ChatInputModelOption } from "../types/chatInput";
import type { SideChatThread } from "../types/selectionChat";
import { readSideDraft, writeSideDraft } from "../utils/sideChatSession";
import ModelCascader from "./ModelCascader";

function fitComposer(el: HTMLTextAreaElement) {
  el.style.height = "46px";
  el.style.height = `${Math.max(46, Math.min(el.scrollHeight, 140))}px`;
  el.style.overflowY = el.scrollHeight > 140 ? "auto" : "hidden";
}

interface SideChatPanelProps {
  thread: SideChatThread;
  threads: SideChatThread[];
  onSelectThread: (threadId: string) => void;
  pendingQuote: string | null;
  focusSignal: number;
  isStreaming: boolean;
  errorMessage: string | null;
  model: string;
  modelLoading?: boolean;
  modelOptions: ChatInputModelOption[];
  modelGroups?: ChatInputModelGroup[];
  onChangeModel: (model: string) => void;
  onClearPendingQuote: () => void;
  onNewThread: () => void;
  onDeleteThread: (threadId: string) => void;
  onSend: (prompt: string) => Promise<void> | void;
  onStop: () => void;
  onClose: () => void;
}

const SideChatPanel = ({
  thread,
  threads,
  onSelectThread,
  pendingQuote,
  focusSignal,
  isStreaming,
  errorMessage,
  model,
  modelLoading,
  modelOptions,
  modelGroups,
  onChangeModel,
  onClearPendingQuote,
  onNewThread,
  onDeleteThread,
  onSend,
  onStop,
  onClose,
}: SideChatPanelProps) => {
  const [input, setInput] = useState(() => readSideDraft(thread));
  const [isFocused, setIsFocused] = useState(false);
  const [resourcesOpen, setResourcesOpen] = useState(false);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const { copyData } = useCopyData();

  useEffect(() => {
    const frame = requestAnimationFrame(() => {
      const el = textareaRef.current;
      if (el?.clientWidth) el.focus();
    });
    return () => cancelAnimationFrame(frame);
  }, [thread.id, focusSignal]);

  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
  }, [thread.messages, isStreaming]);

  const canSend = !isStreaming && (input.trim().length > 0 || Boolean(pendingQuote?.trim()));
  const history = threads.filter(item => item.messages.length || (item.id !== thread.id && (item.quoteText || readSideDraft(item))));
  const activeSourceQuote = pendingQuote || thread.quoteText || "";

  const handleSubmit = async () => {
    if (!canSend) return;
    const value = input.trim();
    setInput("");
    writeSideDraft(thread, "");
    if (textareaRef.current) {
      textareaRef.current.style.height = "46px";
      textareaRef.current.style.overflowY = "hidden";
    }
    await onSend(value);
  };

  return (
    <Flex aria-label="侧边聊天" direction="column" w="full" h="full" minH={0} bg="white">
      <Box flex="1" minH={0} position="relative" overflow="hidden" display="flex" flexDirection="column">
        <Flex align="center" gap={2} px={4} pt={3}>
          <Button type="button" variant="ghost" size="sm" h="34px" px={2}
            borderRadius="10px" fontWeight="500" mr="auto"
            leftIcon={<MessageCirclePlus size={17} strokeWidth={1.75} />}
            onClick={onNewThread} isDisabled={isStreaming || !thread.messages.length && !pendingQuote && !input}>新建侧边聊天</Button>
          {history.length > 0 && (
            <Menu placement="bottom-end" isLazy>
              <MenuButton as={IconButton} aria-label="侧边聊天历史" title="侧边聊天历史" icon={<History size={17} />}
                borderRadius="full" variant="ghost" size="sm" isDisabled={isStreaming} />
              <Portal>
                <MenuList w="260px" maxH="45vh" overflowY="auto">
                  {history.map(item => (
                    <MenuItem key={item.id} aria-current={item.id === thread.id ? "true" : undefined}
                      fontWeight={item.id === thread.id ? 600 : 400}
                      onClick={() => onSelectThread(item.id)}><Text isTruncated>
                        {item.messages.length ? item.title : "草稿 · " + (readSideDraft(item).trim().slice(0, 36) || item.title)}
                      </Text></MenuItem>
                  ))}
                </MenuList>
              </Portal>
            </Menu>
          )}
          <Popover
            placement="bottom-end"
            isLazy
            isOpen={resourcesOpen}
            onOpen={() => setResourcesOpen(true)}
            onClose={() => setResourcesOpen(false)}
          >
            <PopoverTrigger>
              <IconButton
                aria-label="侧边聊天输出与来源"
                title="输出与来源"
                icon={<SlidersHorizontal size={15} strokeWidth={1.8} />}
                size="sm"
                w="34px"
                h="34px"
                minW="34px"
                borderRadius="full"
                bg={resourcesOpen ? "#f4f4f5" : "white"}
                border="1px solid rgba(0, 0, 0, 0.08)"
                boxShadow="0 2px 8px rgba(0, 0, 0, 0.06)"
                color="#18181b"
                _hover={{ bg: "#f4f4f5" }}
              />
            </PopoverTrigger>
            <Portal>
              <PopoverContent
                aria-label="输出与来源"
                w="268px"
                borderRadius="16px"
                borderColor="rgba(0, 0, 0, 0.08)"
                boxShadow="0 6px 20px rgba(0, 0, 0, 0.08)"
                zIndex={1500}
              >
                <PopoverBody px={4} py={3.5}>
                  <Text fontSize="13px" fontWeight="500" color="#52525b" mb={2}>
                    输出
                  </Text>
                  <Text fontSize="13px" color="#a1a1aa" mb={4}>
                    暂无输出
                  </Text>
                  <Text fontSize="13px" fontWeight="500" color="#52525b" mb={2}>
                    来源
                  </Text>
                  {activeSourceQuote ? (
                    <Box
                      bg="#f9f9fa"
                      border="1px solid rgba(0, 0, 0, 0.07)"
                      borderRadius="10px"
                      px={2.5}
                      py={2}
                    >
                      <Text fontSize="12px" color="#3f3f46" noOfLines={3} lineHeight="1.5">
                        {activeSourceQuote}
                      </Text>
                    </Box>
                  ) : (
                    <Text fontSize="13px" color="#a1a1aa">
                      暂无来源
                    </Text>
                  )}
                </PopoverBody>
              </PopoverContent>
            </Portal>
          </Popover>

          <Menu placement="bottom-end" isLazy>
            <MenuButton
              as={IconButton}
              aria-label="更多操作"
              title="更多操作"
              icon={<MoreHorizontal size={15} strokeWidth={1.8} />}
              size="sm"
              w="34px"
              h="34px"
              minW="34px"
              borderRadius="full"
              bg="white"
              border="1px solid rgba(0, 0, 0, 0.08)"
              boxShadow="0 2px 8px rgba(0, 0, 0, 0.06)"
              color="#18181b"
              _hover={{ bg: "#f4f4f5" }}
              _active={{ bg: "#f4f4f5" }}
            />
            <Portal>
              <MenuList
                minW="192px"
                borderRadius="14px"
                p={1.5}
                borderColor="rgba(0, 0, 0, 0.08)"
                boxShadow="0 6px 20px rgba(0, 0, 0, 0.08)"
                zIndex={1500}
              >
                <MenuItem
                  borderRadius="8px"
                  fontSize="13.5px"
                  color="#18181b"
                  py={2}
                  icon={<Trash2 size={14} strokeWidth={1.8} />}
                  onClick={() => onDeleteThread(thread.id)}
                >
                  删除此侧边聊天
                </MenuItem>
                <MenuDivider my={1} />
                <MenuItem
                  borderRadius="8px"
                  fontSize="13.5px"
                  color="#18181b"
                  py={2}
                  icon={<X size={14} strokeWidth={1.8} />}
                  onClick={onClose}
                >
                  关闭
                </MenuItem>
              </MenuList>
            </Portal>
          </Menu>
        </Flex>

        <Box
          ref={scrollRef}
          flex="1"
          minH={0}
          overflowY="auto"
          px={5}
          pt={4}
          pb={4}
          sx={{
            scrollbarWidth: "none",
            msOverflowStyle: "none",
            "&::-webkit-scrollbar": { display: "none" },
          }}
        >
          {thread.messages.length > 0 ? (
            <Flex direction="column" gap={5} w="100%">
              {thread.messages.map((msg, index) => {
                const isUser = msg.role === "user";
                const isLastAssistant =
                  !isUser && index === thread.messages.length - 1 && isStreaming;
                const displayQuote =
                  isUser && (msg.quoteText || (index === 0 ? thread.quoteText : ""));

                return (
                  <Flex
                    key={msg.id}
                    direction="column"
                    align={isUser ? "flex-end" : "flex-start"}
                    w="100%"
                    sx={{
                      "&:hover .side-msg-actions": { opacity: 1 },
                    }}
                  >
                    {isUser ? (
                      <Flex
                        direction="column"
                        gap={1.5}
                        bg="#f4f4f4"
                        color="#0d0d0d"
                        borderRadius="20px"
                        px={4}
                        py={2.5}
                        maxW="85%"
                      >
                        {displayQuote ? (
                          <Flex
                            align="flex-start"
                            gap={1.5}
                            bg="rgba(0, 0, 0, 0.04)"
                            borderLeft="2.5px solid rgba(0, 0, 0, 0.22)"
                            borderRadius="8px"
                            px={2.5}
                            py={1.5}
                          >
                            <Box mt="3px" color="#71717a" flexShrink={0}>
                              <CornerDownRight size={12} />
                            </Box>
                            <Text
                              fontSize="12.5px"
                              lineHeight="1.5"
                              color="#52525b"
                              noOfLines={3}
                              wordBreak="break-word"
                              title={displayQuote}
                            >
                              {displayQuote}
                            </Text>
                          </Flex>
                        ) : null}
                        <Text
                          fontSize="15px"
                          lineHeight="1.65"
                          whiteSpace="pre-wrap"
                          wordBreak="break-word"
                        >
                          {msg.content}
                        </Text>
                      </Flex>
                    ) : (
                      <Box
                        w="100%"
                        fontSize="15px"
                        lineHeight="1.75"
                        color="#0d0d0d"
                        sx={{
                          "& .markdown": { fontSize: "15px", lineHeight: 1.75, color: "#0d0d0d" },
                          "& .markdown p": { marginTop: "8px", marginBottom: "8px" },
                          "& .markdown p:first-of-type": { marginTop: "0" },
                          "& .markdown p:last-of-type": { marginBottom: "0" },
                        }}
                      >
                        {msg.content ? (
                          <Markdown source={msg.content} showAnimation={isLastAssistant} />
                        ) : isLastAssistant ? (
                          <Flex align="center" gap={2} color="#71717a" py={1}>
                            <Spinner size="xs" />
                            <Text fontSize="13.5px">正在思考...</Text>
                          </Flex>
                        ) : null}

                        {!isLastAssistant && msg.content ? (
                          <Flex
                            className="side-msg-actions"
                            align="center"
                            gap={1}
                            mt={1.5}
                            opacity={0}
                            transition="opacity 0.15s"
                          >
                            <IconButton
                              aria-label="复制回复"
                              title="复制"
                              icon={<Copy size={14} />}
                              size="xs"
                              variant="ghost"
                              borderRadius="md"
                              color="#71717a"
                              _hover={{ bg: "#f4f4f5", color: "#18181b" }}
                              onClick={() => copyData(msg.content)}
                            />
                          </Flex>
                        ) : null}
                      </Box>
                    )}
                  </Flex>
                );
              })}
            </Flex>
          ) : null}

          {errorMessage ? (
            <Box
              mt={3}
              px={3}
              py={2}
              borderRadius="10px"
              bg="#fef2f2"
              border="1px solid #fecaca"
              color="#b91c1c"
              fontSize="12.5px"
            >
              {errorMessage}
            </Box>
          ) : null}
        </Box>
      </Box>

      {/* Bottom Composer — exact same styling & colors as main ChatInput */}
      <Box px={4} py={3} flexShrink={0}>
        <Flex
          bg="white"
          border="1px solid"
          borderColor={isFocused ? "rgba(0, 0, 0, 0.18)" : "rgba(0, 0, 0, 0.09)"}
          borderRadius="22px"
          boxShadow={
            isFocused
              ? "0px 4px 18px rgba(0, 0, 0, 0.06)"
              : "0px 2px 10px rgba(0, 0, 0, 0.035)"
          }
          direction="column"
          minH="96px"
          overflow="visible"
          transition="border-color 0.15s, box-shadow 0.15s"
        >
          {pendingQuote ? (
            <Flex gap={2.5} px={3.5} pt={3} pb={0.5} wrap="wrap" userSelect="none">
              <Box
                position="relative"
                w="162px"
                minH="114px"
                bg="white"
                border="1px solid"
                borderColor="rgba(0, 0, 0, 0.11)"
                borderRadius="16px"
                px={3}
                py={2.5}
                display="flex"
                flexDirection="column"
                justifyContent="space-between"
                transition="border-color 0.15s, box-shadow 0.15s"
                _hover={{
                  borderColor: "rgba(0, 0, 0, 0.2)",
                  boxShadow: "0 2px 8px rgba(0, 0, 0, 0.05)",
                }}
                sx={{
                  "@media (hover: hover) and (pointer: fine)": {
                    "&:not(:hover):not(:focus-within) .side-quote-close": { opacity: 0 },
                  },
                }}
              >
                <CloseButton
                  className="side-quote-close"
                  aria-label="移除选中引用"
                  size="sm"
                  w="20px"
                  h="20px"
                  fontSize="9px"
                  position="absolute"
                  top="-7px"
                  right="-7px"
                  bg="#18181b"
                  color="white"
                  borderRadius="full"
                  boxShadow="0 1px 4px rgba(0,0,0,0.2)"
                  _hover={{ bg: "#3f3f46" }}
                  transition="opacity 0.12s ease"
                  onClick={() => {
                    onClearPendingQuote();
                    textareaRef.current?.focus();
                  }}
                />
                <Text
                  fontSize="12.5px"
                  lineHeight="1.45"
                  color="#3f3f46"
                  noOfLines={4}
                  wordBreak="break-word"
                  title={pendingQuote}
                >
                  {pendingQuote}
                </Text>
                <Flex align="center" gap={1.5} mt={2.5} color="#52525b">
                  <MessageSquareText size={13} strokeWidth={1.9} />
                  <Text fontSize="11.5px" fontWeight="500" color="#3f3f46">
                    选中引用
                  </Text>
                </Flex>
              </Box>
            </Flex>
          ) : null}

          <Flex align="center" px={4} pt={3}>
            <Textarea
              ref={textareaRef}
              value={input}
              onFocus={(e) => {
                setIsFocused(true);
                fitComposer(e.target);
              }}
              onBlur={() => setIsFocused(false)}
              onChange={(e) => {
                setInput(e.target.value);
                writeSideDraft(thread, e.target.value);
                fitComposer(e.target);
              }}
              onKeyDown={(e) => {
                if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
                if (e.key === "Enter" && !e.shiftKey) {
                  e.preventDefault();
                  void handleSubmit();
                }
              }}
              placeholder="发消息..."
              aria-label="侧边聊天输入框"
              bg="transparent"
              border="none"
              outline="none"
              boxShadow="none"
              _hover={{ border: "none", boxShadow: "none" }}
              _focus={{ border: "none", boxShadow: "none", outline: "none" }}
              _focusVisible={{ border: "none", boxShadow: "none", outline: "none" }}
              p={0}
              minH="46px"
              maxH="140px"
              resize="none"
              rows={1}
              overflowX="hidden"
              overflowY="hidden"
              fontSize="15px"
              lineHeight="1.5"
              color="myGray.700"
              _placeholder={{ color: "#707070", fontSize: "15px" }}
              isDisabled={isStreaming}
              whiteSpace="pre-wrap"
            />
          </Flex>

          <Flex align="center" h="44px" justify="flex-end" gap={1.5} mt="auto" pb={2} px={3}>
            <ModelCascader
              showLabel
              disabled={Boolean(modelLoading || isStreaming)}
              loading={modelLoading}
              model={model}
              modelOptions={modelOptions}
              modelGroups={modelGroups}
              onChangeModel={onChangeModel}
            />
            <IconButton
              aria-label={isStreaming ? "停止生成" : "发送"}
              icon={
                isStreaming ? (
                  <Square size={13} fill="currentColor" />
                ) : (
                  <ArrowUp size={17} strokeWidth={2.2} />
                )
              }
              size="sm"
              w="34px"
              h="34px"
              minW="34px"
              borderRadius="full"
              bg={isStreaming ? "#f4f4f5" : canSend ? "#0f172a" : "#f4f4f5"}
              color={isStreaming ? "#0f172a" : canSend ? "#ffffff" : "#71717a"}
              _hover={{
                bg: isStreaming
                  ? "rgba(15, 23, 42, 0.14)"
                  : canSend
                  ? "#111827"
                  : "#e4e4e7",
              }}
              isDisabled={!isStreaming && !canSend}
              onClick={() => {
                if (isStreaming) {
                  onStop();
                  return;
                }
                void handleSubmit();
              }}
              flexShrink={0}
              type="button"
            />
          </Flex>
        </Flex>
      </Box>
    </Flex>
  );
};

export default SideChatPanel;
