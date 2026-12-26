import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  AlertDialog,
  AlertDialogBody,
  AlertDialogContent,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogOverlay,
  Badge,
  Box,
  Button,
  Checkbox,
  Modal,
  ModalBody,
  ModalCloseButton,
  ModalContent,
  ModalFooter,
  ModalHeader,
  ModalOverlay,
  Flex,
  FormControl,
  FormLabel,
  Grid,
  IconButton,
  Input,
  Select,
  Skeleton,
  Text,
  useDisclosure,
  useToast,
} from "@chakra-ui/react";
import { withAuthHeaders } from "@features/auth/client/authClient";
import MyTooltip from "@components/ui/MyTooltip";
import {
  EmptyIcon,
  CloseIcon,
  EditCustomIcon,
  SearchIcon,
} from "@components/common/Icon";


type EditableModelConfig = {
  id: string;
  label?: string;
  icon?: string;
  protocol?: string;
  baseUrl?: string;
  key?: string;
  maxContext?: number;
  reasoning?: boolean;
  vision?: boolean;
  scope?: "user" | "system";
};

type ModelConfigResponse = {
  models: EditableModelConfig[];
  iconOptions: string[];
};

const STORED_KEY = "••••••••";

const createEmptyModel = (): EditableModelConfig => ({
  id: "",
  label: "",
  icon: "auto.svg",
  protocol: "openai",
  baseUrl: "",
  key: "",
  maxContext: undefined,
  reasoning: false,
  vision: false,
});

const resolveIconSrc = (icon?: string) => {
  const value = (icon || "").trim();
  if (!value) return "/icons/llms/auto.svg";
  if (value.startsWith("/") || value.startsWith("http://") || value.startsWith("https://")) {
    return value;
  }
  return `/icons/llms/${value.replace(/^\/+/, "")}`;
};

const parsePositiveNumber = (value: unknown): number | undefined => {
  if (typeof value === "number" && Number.isFinite(value) && value > 0) return value;
  if (typeof value === "string" && value.trim()) {
    const parsed = Number(value);
    if (Number.isFinite(parsed) && parsed > 0) return parsed;
  }
  return undefined;
};

const formatContextWindow = (value?: number) => {
  if (!value || !Number.isFinite(value)) return "-";
  if (value < 1000) return String(Math.floor(value));
  const asK = value / 1000;
  return `${Number.isInteger(asK) ? asK.toFixed(0) : asK.toFixed(1)}k`;
};

type AccountModelConfigPanelProps = {
  title?: string;
  description?: string;
  tableMaxHeight?: string;
  hideHeader?: boolean;
  hideToolbar?: boolean;
  fillParent?: boolean;
  searchValue?: string;
  onSearchValueChange?: (value: string) => void;
  scopeFilter?: "all" | "user" | "system";
  onModelClick?: (model: {
    modelId: string;
    label: string;
    icon?: string;
    scope: "user" | "system";
  }) => void;
};

export type AccountModelConfigPanelRef = {
  openCreateEditor: () => void;
};

export const AccountModelConfigPanel = forwardRef<AccountModelConfigPanelRef, AccountModelConfigPanelProps>(function AccountModelConfigPanel({
  title = "模型配置",
  description,
  tableMaxHeight = "38vh",
  hideHeader = false,
  hideToolbar = false,
  fillParent = false,
  searchValue,
  onSearchValueChange,
  scopeFilter,
  onModelClick,
}: AccountModelConfigPanelProps, ref) {
  const toast = useToast();
  const editor = useDisclosure();
  const deleteDialog = useDisclosure();
  const cancelDeleteRef = useRef<HTMLButtonElement>(null);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState(false);
  const [iconOptions, setIconOptions] = useState<string[]>([]);
  const [models, setModels] = useState<EditableModelConfig[]>([]);
  const [editingIndex, setEditingIndex] = useState<number | null>(null);
  const [deleteIndex, setDeleteIndex] = useState<number | null>(null);
  const [draft, setDraft] = useState<EditableModelConfig>(createEmptyModel());
  const [innerSearchValue, setInnerSearchValue] = useState("");

  const effectiveSearchValue = typeof searchValue === "string" ? searchValue : innerSearchValue;
  const keyword = effectiveSearchValue.trim().toLowerCase();

  const filteredModels = useMemo(() => {
    const list = models.map((item, index) => ({ item, index }));
    const byScope = typeof scopeFilter === "string" && scopeFilter !== "all"
      ? list.filter(({ item }) => (item.scope || "user") === scopeFilter)
      : list;
    if (!keyword) return byScope;
    return byScope.filter(({ item }) => {
      const label = (item.label || "").toLowerCase();
      const id = (item.id || "").toLowerCase();
      const protocol = (item.protocol || "").toLowerCase();
      return label.includes(keyword) || id.includes(keyword) || protocol.includes(keyword);
    });
  }, [keyword, models, scopeFilter]);


  const openCreateEditor = () => {
    setEditingIndex(null);
    setDraft(createEmptyModel());
    editor.onOpen();
  };

  useImperativeHandle(ref, () => ({
    openCreateEditor,
  }));

  const loadData = useCallback(async () => {
    setLoading(true);
    try {
      const response = await fetch("/api/chat/model-config", {
        headers: withAuthHeaders(),
      });
      if (!response.ok) {
        throw new Error(`读取模型配置失败: ${response.status}`);
      }
      const data = (await response.json()) as ModelConfigResponse;
      const systemResponse = await fetch("/api/chat/models", {
        headers: withAuthHeaders(),
      });
      const systemPayload = await systemResponse.json().catch(() => ({}));
      const systemModels = Array.isArray(systemPayload?.models) ? systemPayload.models : [];

      const userModels = (data.models || []).map((item) => ({
        id: item.id || "",
        label: item.label || item.id || "",
        icon: item.icon || "auto.svg",
        protocol: item.protocol || "openai",
        baseUrl: item.baseUrl || "",
        key: item.key || "",
        maxContext: parsePositiveNumber(item.maxContext),
        reasoning: Boolean(item.reasoning),
        vision: Boolean(item.vision),
        scope: "user" as const,
      }));

      const mergedById = new Map<string, EditableModelConfig>();
      userModels.forEach((item) => {
        if (!item.id) return;
        mergedById.set(item.id, item);
      });
      systemModels.forEach((item: any) => {
        const id = typeof item?.id === "string" ? item.id.trim() : "";
        if (!id || mergedById.has(id)) return;
        mergedById.set(id, {
          id,
          label: (typeof item?.label === "string" && item.label.trim()) ? item.label.trim() : id,
          icon: typeof item?.icon === "string" ? item.icon : "auto.svg",
          protocol: typeof item?.protocol === "string" && item.protocol.trim() ? item.protocol.trim() : "openai",
          baseUrl: "",
          key: "",
          maxContext: parsePositiveNumber(item?.maxContext),
          reasoning: Boolean(item?.reasoning),
          vision: Boolean(item?.vision),
          scope: "system",
        });
      });

      setIconOptions(data.iconOptions || []);
      setModels(Array.from(mergedById.values()));
      setEditingIndex(null);
      setDraft(createEmptyModel());
    } catch (error) {
      toast({
        title: error instanceof Error ? error.message : "读取模型配置失败",
        status: "error",
        duration: 2500,
      });
    } finally {
      setLoading(false);
    }
  }, [toast]);

  useEffect(() => {
    void loadData();
  }, [loadData]);

  const openEditEditor = (index: number) => {
    setEditingIndex(index);
    setDraft(models[index]);
    editor.onOpen();
  };

  const persistModels = async (
    nextModels: EditableModelConfig[],
    successTitle: string,
    closeEditor?: boolean
  ) => {
    setSaving(true);
    try {
      const response = await fetch("/api/chat/model-config", {
        method: "PATCH",
        headers: {
          "Content-Type": "application/json",
          ...withAuthHeaders(),
        },
        body: JSON.stringify({
          models: nextModels
            .filter((item) => item.scope !== "system")
            .map((item) => ({
            id: item.id.trim(),
            label: (item.label || "").trim() || item.id.trim(),
            icon: (item.icon || "").trim() || "auto.svg",
            protocol: (item.protocol || "").trim() || "openai",
            baseUrl: (item.baseUrl || "").trim(),
            key: (item.key || "").trim(),
            maxContext:
              Number.isFinite(Number(item.maxContext)) && Number(item.maxContext) > 0
                ? Math.floor(Number(item.maxContext))
                : undefined,
            reasoning: Boolean(item.reasoning),
            vision: Boolean(item.vision),
          })),
        }),
      });
      const payload = await response.json().catch(() => ({}));
      if (!response.ok) {
        throw new Error(payload?.error || `保存失败: ${response.status}`);
      }
      setModels(nextModels.map((item) => item.key ? { ...item, key: STORED_KEY } : item));
      toast({ title: successTitle, status: "success", duration: 1600 });
      if (closeEditor) {
        editor.onClose();
        setDraft(createEmptyModel());
      }
    } catch (error) {
      toast({
        title: error instanceof Error ? error.message : "保存失败",
        status: "error",
        duration: 2600,
      });
    } finally {
      setSaving(false);
    }
  };

  const buildValidatedDraft = (): EditableModelConfig | null => {
    const id = draft.id.trim();
    const label = (draft.label || "").trim();
    const baseUrl = (draft.baseUrl || "").trim();
    const original = editingIndex === null ? undefined : models[editingIndex];
    const key = (draft.key || "").trim() || (original?.key === STORED_KEY ? STORED_KEY : "");
    const maxContext =
      Number.isFinite(Number(draft.maxContext)) && Number(draft.maxContext) > 0
        ? Math.floor(Number(draft.maxContext))
        : undefined;

    if (!id) {
      toast({ title: "请填写模型 ID", status: "warning", duration: 2000 });
      return null;
    }
    if (!baseUrl) {
      toast({ title: "请填写 Base URL", status: "warning", duration: 2000 });
      return null;
    }
    if (key === STORED_KEY && (id !== original?.id || baseUrl !== original?.baseUrl || draft.protocol !== original?.protocol)) {
      toast({ title: "更换模型、地址或协议后，请重新填写 API Key", status: "warning", duration: 2000 });
      return null;
    }
    if (!key) {
      toast({ title: "请填写 API Key", status: "warning", duration: 2000 });
      return null;
    }
    if (!maxContext) {
      toast({ title: "请填写最大上下文", status: "warning", duration: 2000 });
      return null;
    }

    return {
      id,
      label: label || id,
      icon: (draft.icon || "").trim() || "auto.svg",
      protocol: (draft.protocol || "").trim() || "openai",
      baseUrl,
      key,
      maxContext,
      reasoning: Boolean(draft.reasoning),
      vision: Boolean(draft.vision),
    };
  };

  const commitDraft = () => {
    const nextItem = buildValidatedDraft();
    if (!nextItem) return;

    const nextModels =
      editingIndex === null
        ? [...models, nextItem]
        : models.map((item, idx) => (idx === editingIndex ? nextItem : item));

    if (nextModels.some((item) => !item.id.trim())) {
      toast({ title: "存在空的模型 ID", status: "warning", duration: 2200 });
      return;
    }

    const countById = new Map<string, number>();
    nextModels.forEach((item) => {
      const modelId = item.id.trim();
      if (!modelId) return;
      countById.set(modelId, (countById.get(modelId) || 0) + 1);
    });
    const duplicate = Array.from(countById.entries()).find(([, count]) => count > 1)?.[0] || "";
    if (duplicate) {
      toast({ title: `模型 ID 重复: ${duplicate}`, status: "warning", duration: 2200 });
      return;
    }

    void persistModels(nextModels, editingIndex === null ? "模型已新增" : "模型已更新", true);
  };

  const testDraft = async () => {
    const nextItem = buildValidatedDraft();
    if (!nextItem) return;

    setTesting(true);
    try {
      const response = await fetch("/api/chat/model-config-test", {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          ...withAuthHeaders(),
        },
        body: JSON.stringify({
          model: nextItem,
        }),
      });
      const payload = await response.json().catch(() => ({}));
      if (!response.ok) {
        toast({
          title: payload?.error || `模型测试失败: ${response.status}`,
          description:
            (typeof payload?.hint === "string" && payload.hint.trim()) ||
            (typeof payload?.detail === "string" && payload.detail.trim())
              ? `${String(payload?.hint || "").trim()}${payload?.hint && payload?.detail ? " | " : ""}${String(payload?.detail || "").trim()}`
              : undefined,
          status: "error",
          duration: 4200,
        });
        return;
      }
      toast({
        title: payload?.message || "模型测试通过",
        description:
          typeof payload?.output === "string" && payload.output.trim()
            ? `返回示例：${payload.output.trim().slice(0, 80)}`
            : undefined,
        status: "success",
        duration: 2400,
      });
    } catch (error) {
      toast({
        title: error instanceof Error ? error.message : "模型测试失败",
        status: "error",
        duration: 2800,
      });
    } finally {
      setTesting(false);
    }
  };

  const handleDelete = (index: number) => {
    setDeleteIndex(index);
    deleteDialog.onOpen();
  };

  const confirmDelete = () => {
    if (deleteIndex === null) return;
    const nextModels = models.filter((_, idx) => idx !== deleteIndex);
    void persistModels(nextModels, "模型已删除");
    setDeleteIndex(null);
    deleteDialog.onClose();
  };

  const closeDeleteDialog = () => {
    setDeleteIndex(null);
    deleteDialog.onClose();
  };

  return (
    <Flex
      direction="column"
      flex={fillParent ? 1 : undefined}
      minH={fillParent ? 0 : undefined}
      h={fillParent ? "100%" : "auto"}
    >
      <Box
        overflow="hidden"
        bg="transparent"
        display="flex"
        flexDirection="column"
        flex={fillParent ? 1 : undefined}
        minH={fillParent ? 0 : undefined}
      >
        {!hideHeader ? (
          <Flex mb={5} justify="space-between" align="center" pr={{ base: 0, md: 10 }}>
            <Box>
              <Text fontSize="21px" fontWeight="600" color="ink.primary">
                {title}
              </Text>
              {description ? (
                <Text mt={1} fontSize="14px" color="ink.secondary">
                  {description}
                </Text>
              ) : null}
            </Box>
            <Button variant="primary" borderRadius="full" ml={2} size="sm" onClick={openCreateEditor}>新增模型</Button>
          </Flex>
        ) : !hideToolbar ? (
          <Flex mb={4} justify="space-between" align="center" gap={3} wrap="wrap">
            <Box position="relative" w={{ base: "100%", md: "320px" }}>
              <Box
                as={SearchIcon}
                w={4}
                h={4}
                position="absolute"
                left={3}
                top="50%"
                transform="translateY(-50%)"
                color="myGray.500"
              />
              <Input
                pl={9}
                value={effectiveSearchValue}
                onChange={(event) => {
                  const value = event.target.value;
                  if (onSearchValueChange) {
                    onSearchValueChange(value);
                  } else {
                    setInnerSearchValue(value);
                  }
                }}
                placeholder="搜索模型名称或 ID"
                bg="myWhite.100"
                borderColor="myGray.200"
                _hover={{ borderColor: "myGray.300" }}
                _focusVisible={{ borderColor: "primary.400", boxShadow: "0 0 0 1px var(--chakra-colors-primary-400)" }}
                name="model_search_keyword"
                autoComplete="off"
              />
            </Box>
            <Button variant="primary" size="sm" onClick={openCreateEditor}>
              新增模型
            </Button>
          </Flex>
        ) : null}

        <Box
          px={1}
          py={1}
          flex={fillParent ? 1 : undefined}
          minH={0}
          maxH={fillParent || !hideHeader ? "none" : tableMaxHeight}
          overflowY={loading || filteredModels.length === 0 ? "visible" : "auto"}
        >
          {loading ? (
            <Box
              border="1px solid"
              borderColor="stroke.subtle"
              borderRadius="12px"
              overflow="hidden"
              bg="white"
            >
              {Array.from({ length: 5 }).map((_, idx) => (
                <Flex
                  key={idx}
                  align="center"
                  justify="space-between"
                  gap={4}
                  px={4}
                  py={3}
                  borderBottom={idx === 4 ? "none" : "1px solid"}
                  borderColor="stroke.light"
                >
                  <Flex align="center" gap={3} flex={1}>
                    <Skeleton w="34px" h="34px" borderRadius="9px" flexShrink={0} />
                    <Box flex={1}>
                      <Skeleton height="14px" width="120px" borderRadius="6px" mb={1.5} />
                      <Skeleton height="11px" width="90px" borderRadius="6px" />
                    </Box>
                  </Flex>
                  <Flex align="center" gap={2}>
                    <Skeleton height="12px" width="84px" borderRadius="6px" />
                    <Skeleton height="20px" width="40px" borderRadius="999px" />
                  </Flex>
                </Flex>
              ))}
            </Box>
          ) : filteredModels.length === 0 ? (
            <Flex direction="column" align="center" justify="center" py={8}>
              <Box mb={5}>
                <Box as={EmptyIcon} w="140px" h="116px" />
              </Box>
              <Text fontSize="md" color="myGray.700" fontWeight="600" mb={2}>
                {effectiveSearchValue ? "没有匹配的模型" : "暂无模型"}
              </Text>
              <Text fontSize="sm" color="myGray.500">
                {effectiveSearchValue ? "请尝试更换关键词。" : "选择“新增模型”开始配置。"}
              </Text>
            </Flex>
          ) : (
            <Box
              border="1px solid"
              borderColor="stroke.subtle"
              borderRadius="12px"
              overflow="hidden"
              bg="white"
            >
              {filteredModels.map(({ item, index }, rowIdx) => (
                <Flex
                  key={`${item.id}-${index}`}
                  align="center"
                  justify="space-between"
                  gap={4}
                  px={4}
                  py={3}
                  borderBottom={rowIdx === filteredModels.length - 1 ? "none" : "1px solid"}
                  borderColor="stroke.light"
                  transition="background 0.12s"
                  cursor={onModelClick ? "pointer" : "default"}
                  _hover={{ bg: "surface.sidebar" }}
                  onClick={() => {
                    if (!onModelClick) return;
                    onModelClick({
                      modelId: item.id,
                      label: item.label || item.id,
                      icon: item.icon,
                      scope: (item.scope || "user") as "user" | "system",
                    });
                  }}
                >
                  <Flex align="center" gap={3} minW={0} flex="1">
                    <Box
                      w="34px"
                      h="34px"
                      borderRadius="9px"
                      bg="surface.sidebar"
                      border="1px solid"
                      borderColor="stroke.light"
                      display="flex"
                      alignItems="center"
                      justifyContent="center"
                      flexShrink={0}
                    >
                      <Box as="img" src={resolveIconSrc(item.icon)} w="18px" h="18px" />
                    </Box>
                    <Box minW={0}>
                      <Text fontSize="15px" fontWeight="600" color="ink.primary" noOfLines={1}>
                        {item.label || item.id}
                      </Text>
                      <Text fontSize="12px" color="ink.muted" noOfLines={1}>
                        {item.id}
                      </Text>
                    </Box>
                  </Flex>

                  <Flex align="center" gap={2} flexShrink={0}>
                    <Text fontSize="13px" color="ink.secondary" display={{ base: "none", md: "block" }}>
                      {(item.protocol || "openai").toUpperCase()}{item.maxContext ? " · " + formatContextWindow(item.maxContext) : ""}
                    </Text>
                    {item.reasoning ? (
                      <Badge bg="surface.hover" color="ink.primary" fontWeight="500" fontSize="11px" px={2} py={0.5}>
                        思考
                      </Badge>
                    ) : null}
                    {item.vision ? (
                      <Badge bg="surface.hover" color="ink.primary" fontWeight="500" fontSize="11px" px={2} py={0.5}>
                        视觉
                      </Badge>
                    ) : null}
                    <Badge
                      bg="transparent"
                      border="1px solid"
                      borderColor="stroke.subtle"
                      color="ink.muted"
                      fontWeight="400"
                      fontSize="11px"
                      px={2}
                      py={0.5}
                    >
                      {item.scope === "system" ? "系统" : "自定义"}
                    </Badge>

                    {item.scope !== "system" ? (
                      <Flex gap={1} ml={1}>
                        <MyTooltip label="编辑">
                          <IconButton
                            aria-label="编辑"
                            size="xs"
                            variant="ghost"
                            icon={<Box as={EditCustomIcon} w={4} h={4} />}
                            onClick={(event) => {
                              event.stopPropagation();
                              openEditEditor(index);
                            }}
                            isDisabled={saving}
                          />
                        </MyTooltip>
                        <MyTooltip label="删除">
                          <IconButton
                            aria-label="删除"
                            size="xs"
                            variant="ghost"
                            _hover={{ bg: "red.50", color: "red.600" }}
                            icon={<Box as={CloseIcon} w={4} h={4} />}
                            onClick={(event) => {
                              event.stopPropagation();
                              handleDelete(index);
                            }}
                            isDisabled={saving}
                          />
                        </MyTooltip>
                      </Flex>
                    ) : null}
                  </Flex>
                </Flex>
              ))}
            </Box>
          )}
        </Box>

      </Box>

      {!hideHeader && <Text fontSize="sm" color="ink.secondary" mt={3}>自定义模型仅当前账号可用。</Text>}
      <AlertDialog
        isOpen={deleteDialog.isOpen}
        onClose={closeDeleteDialog}
        leastDestructiveRef={cancelDeleteRef}
        isCentered
      >
        <AlertDialogOverlay bg="blackAlpha.400">
          <AlertDialogContent
            borderRadius="xl"
            border="1px solid rgba(255,255,255,0.65)"
            bg="rgba(255,255,255,0.95)"
            backdropFilter="blur(18px)"
          >
            <AlertDialogHeader color="myGray.800">删除模型</AlertDialogHeader>
            <AlertDialogBody color="myGray.700">
              {`确定删除模型「${deleteIndex !== null ? models[deleteIndex]?.label || models[deleteIndex]?.id || "" : ""}」吗？此操作无法撤销。`}
            </AlertDialogBody>
            <AlertDialogFooter gap={2}>
              <Button ref={cancelDeleteRef} variant="ghost" onClick={closeDeleteDialog}>
                取消
              </Button>
              <Button
                colorScheme="red"
                onClick={confirmDelete}
                isLoading={saving}
              >
                删除
              </Button>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialogOverlay>
      </AlertDialog>

      <Modal isOpen={editor.isOpen} isCentered scrollBehavior="inside" onClose={editor.onClose} size="2xl">
        <ModalOverlay />
        <ModalContent mx={3} maxH="90dvh">
          <ModalCloseButton aria-label="关闭模型编辑" />
          <ModalHeader pt={5} pb={1}>
            <Text fontSize="21px" fontWeight="700">
              {editingIndex === null ? "新增模型" : "编辑模型"}
            </Text>
          </ModalHeader>

          <ModalBody py={4}>
            <Text fontSize="sm" fontWeight="600" color="myGray.600" mb={3}>
              基础信息
            </Text>
            <Grid gap={3} mb={5} templateColumns={{base:"1fr",md:"repeat(2,minmax(0,1fr))"}}>
              <FormControl isRequired>
                <FormLabel fontSize="sm">模型 ID</FormLabel>
                <Input value={draft.id} onChange={(e) => setDraft((prev) => ({ ...prev, id: e.target.value }))} placeholder="例如：claude-3-opus-20240229" />
              </FormControl>
              <FormControl>
                <FormLabel fontSize="sm">显示名称</FormLabel>
                <Input value={draft.label || ""} onChange={(e) => setDraft((prev) => ({ ...prev, label: e.target.value }))} placeholder="例如：Claude 3 Opus" />
              </FormControl>
            </Grid>

            <Text fontSize="sm" fontWeight="600" color="myGray.600" mb={3}>
              连接配置
            </Text>
            <Grid gap={3} mb={5} templateColumns={{base:"1fr",md:"repeat(2,minmax(0,1fr))"}}>
              <FormControl>
                <FormLabel fontSize="sm">协议</FormLabel>
                <Select value={draft.protocol || "openai"} onChange={(e) => setDraft((prev) => ({ ...prev, protocol: e.target.value }))}>
                  <option value="openai">OpenAI API</option>
                  <option value="anthropic">Anthropic API</option>
                  <option value="google">Google API</option>
                </Select>
              </FormControl>
              <FormControl isRequired>
                <FormLabel fontSize="sm">Base URL</FormLabel>
                <Input value={draft.baseUrl || ""} onChange={(e) => setDraft((prev) => ({ ...prev, baseUrl: e.target.value }))} placeholder="https://api.openai.com/v1" autoComplete="off" inputMode="url" />
              </FormControl>
              <FormControl isRequired>
                <FormLabel fontSize="sm">API Key</FormLabel>
                <Input
                  type="password"
                  value={draft.key === STORED_KEY ? "" : draft.key || ""}
                  placeholder={editingIndex !== null && models[editingIndex]?.key === STORED_KEY ? "已保存，留空保留原密钥" : undefined}
                  onChange={(e) => setDraft((prev) => ({ ...prev, key: e.target.value }))}
                  autoComplete="new-password"
                  spellCheck={false}
                />
              </FormControl>
              <FormControl isRequired>
                <FormLabel fontSize="sm">最大上下文</FormLabel>
                <Input
                  type="number"
                  min={1}
                  step={1000}
                  value={draft.maxContext ?? ""}
                  onChange={(e) =>
                    setDraft((prev) => ({
                      ...prev,
                      maxContext: e.target.value ? Number(e.target.value) : undefined,
                    }))
                  }
                  placeholder="例如：128000"
                />
              </FormControl>
            </Grid>

            <Text fontSize="sm" fontWeight="600" color="myGray.600" mb={3}>
              图标与能力
            </Text>
            <Grid gap={3}>
              <FormControl>
                <Box border="1px solid" borderColor="myGray.200" borderRadius="md" p={2}>
                  <Flex wrap="wrap" gap={2}>
                    {Array.from(new Set(["auto.svg", ...iconOptions])).map((icon) => {
                      const active = (draft.icon || "auto.svg") === icon;
                      return (
                        <Button
                          key={icon}
                          aria-label={icon === "auto.svg" ? "自动选择图标" : icon.replace(/\.svg$/, "")}
                          aria-pressed={active}
                          size="xs"
                          variant="ghost"
                          minW="36px"
                          h="36px"
                          p={0}
                          borderRadius="md"
                          border="1px solid"
                          borderColor={active ? "brand.action" : "stroke.subtle"}
                          bg={active ? "surface.active" : "white"}
                          onClick={() => setDraft((prev) => ({ ...prev, icon }))}
                        >
                          <Box as="img" src={resolveIconSrc(icon)} w="21px" h="21px" />
                        </Button>
                      );
                    })}
                  </Flex>
                </Box>
              </FormControl>
              <Flex gap={6}>
                <Checkbox isChecked={Boolean(draft.reasoning)} onChange={(e) => setDraft((prev) => ({ ...prev, reasoning: e.target.checked }))}>
                  思考模型
                </Checkbox>
                <Checkbox isChecked={Boolean(draft.vision)} onChange={(e) => setDraft((prev) => ({ ...prev, vision: e.target.checked }))}>
                  支持视觉
                </Checkbox>
              </Flex>
            </Grid>
          </ModalBody>

          <ModalFooter gap={2} flexWrap="wrap">
            <Button variant="outline" onClick={editor.onClose} isDisabled={saving || testing}>
              取消
            </Button>
            <Button variant="outline" isLoading={testing} isDisabled={saving} onClick={() => void testDraft()}>
              测试模型
            </Button>
            <Button
              variant="primary"
              size="sm"
              isLoading={saving}
              isDisabled={testing}
              onClick={commitDraft}
            >
              {editingIndex === null ? "保存模型" : "更新模型"}
            </Button>
          </ModalFooter>
        </ModalContent>
      </Modal>
    </Flex>
  );
});
