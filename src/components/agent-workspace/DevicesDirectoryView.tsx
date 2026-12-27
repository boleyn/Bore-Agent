import { useDrawer } from "./useWorkspaceDrawers";
import { useCallback, useEffect, useMemo, useState } from "react";
import {
  Box,
  Button,
  Flex,
  FormControl,
  FormLabel,
  HStack,
  IconButton,
  Input,
  InputGroup,
  InputLeftElement,
  Menu,
  MenuButton,
  MenuItem,
  MenuList,
  Select,
  SimpleGrid,
  Text,
  Textarea,
  Tooltip,
  useToast,
  VStack,
} from "@chakra-ui/react";
import {
  ChevronDown,
  Cloud,
  Database,
  Download,
  Laptop,
  LayoutGrid,
  SquareTerminal,
  List,
  MoreHorizontal,
  Pencil,
  PlugZap,
  Plus,
  RefreshCw,
  Search,
  Server,
  Trash2,
} from "lucide-react";
import { AppDialog } from "../ui";
import BoreLoading from "../ui/BoreLoading";
import WorkspaceSidebar, {
  SIDEBAR_ICON_SIZE,
  SidebarHeaderIconButton,
  SidebarSectionHeader,
  sidebarNavItemProps,
} from "./WorkspaceSidebar";
import { deviceDisplayName } from "@/shared/localDevice/displayName";
import {
  getCloudHostStatusMeta,
  type CloudHostStatus,
} from "@shared/sandbox/cloudHostStatus";
import { withAuthHeaders } from "@features/auth/client/authClient";

import { DeviceMenu, usePairedDevices, type PairedDeviceItem } from "./DeviceActions";

type CloudHostInfo = {
  status: CloudHostStatus;
  username?: string;
  hostname?: string;
  runtime?: string;
  host?: string;
  updatedAt?: string;
};

type InfraResourceKind = "ssh" | "database";
type SshAuthType = "password" | "privateKey";
type DatabaseType = "postgresql" | "mysql" | "mongodb" | "redis";

type InfraResourceItem = {
  resourceId: string;
  kind: InfraResourceKind;
  name: string;
  host: string;
  port: number;
  username?: string;
  authType?: SshAuthType;
  dbType?: DatabaseType;
  database?: string;
  remark?: string;
  hasSecret: boolean;
  lastTestStatus?: "ok" | "error";
  lastTestMessage?: string;
  lastTestedAt?: string;
};

type ResourceCategory = "all" | "cloud" | "local" | "ssh" | "database";

type UnifiedRow = {
  id: string;
  category: Exclude<ResourceCategory, "all">;
  name: string;
  subtitle: string;
  statusLabel: string;
  statusDotColor: string;
  rawDevice?: PairedDeviceItem;
  rawResource?: InfraResourceItem;
};

const DB_DEFAULT_PORTS: Record<DatabaseType, number> = {
  postgresql: 5432,
  mysql: 3306,
  mongodb: 27017,
  redis: 6379,
};

const DB_LABELS: Record<DatabaseType, string> = {
  postgresql: "PostgreSQL",
  mysql: "MySQL",
  mongodb: "MongoDB",
  redis: "Redis",
};

const CATEGORY_LABELS: Record<ResourceCategory, string> = {
  all: "全部",
  cloud: "云服务器",
  local: "本地设备",
  ssh: "服务器 (SSH)",
  database: "数据库",
};

type ResourceFormState = {
  resourceId?: string;
  kind: InfraResourceKind;
  name: string;
  host: string;
  port: string;
  username: string;
  authType: SshAuthType;
  dbType: DatabaseType;
  database: string;
  remark: string;
  secret: string;
  hasSecret?: boolean;
};

function createEmptyForm(kind: InfraResourceKind): ResourceFormState {
  return {
    kind,
    name: "",
    host: "",
    port: kind === "ssh" ? "22" : "5432",
    username: kind === "ssh" ? "root" : "",
    authType: "password",
    dbType: "postgresql",
    database: "",
    remark: "",
    secret: "",
    hasSecret: false,
  };
}

export default function DevicesDirectoryView({ openCliLogin = false }: { openCliLogin?: boolean }) {
  const toast = useToast();

  const drawer = useDrawer();
  const sidebarOpen = drawer.pinned;
  const [category, setCategory] = useState<ResourceCategory>("all");
  const [viewMode, setViewMode] = useState<"list" | "grid">("list");
  const [searchQuery, setSearchQuery] = useState("");

  // 云服务器
  const [cloudHost, setCloudHost] = useState<CloudHostInfo | null>(null);
  const [loadingCloud, setLoadingCloud] = useState(true);

  // 本地设备
  const { devices, loadingDevices, listError, loadDevices, select, dialog } = usePairedDevices(openCliLogin);

  const [resources, setResources] = useState<InfraResourceItem[]>([]);
  const [loadingResources, setLoadingResources] = useState(true);
  const [testingId, setTestingId] = useState<string | null>(null);
  const [resourceForm, setResourceForm] = useState<ResourceFormState | null>(null);
  const [savingResource, setSavingResource] = useState(false);
  const [deleteResourceTarget, setDeleteResourceTarget] =
    useState<InfraResourceItem | null>(null);
  const [deletingResourceId, setDeletingResourceId] = useState<string | null>(null);

  const loadCloudHost = useCallback(async (background = false) => {
    if (!background) setLoadingCloud(true);
    try {
      const response = await fetch("/api/core/sandbox/hostStatus", {
        headers: withAuthHeaders({}),
      });
      if (!response.ok) throw new Error();
      const data = (await response.json()) as { host?: CloudHostInfo };
      setCloudHost(data.host || { status: "unavailable" });
    } catch {
      setCloudHost({ status: "unavailable" });
    } finally {
      setLoadingCloud(false);
    }
  }, []);

  const loadResources = useCallback(async (background = false) => {
    if (!background) setLoadingResources(true);
    try {
      const response = await fetch("/api/core/resources/manage", {
        headers: withAuthHeaders({}),
      });
      if (!response.ok) throw new Error();
      const data = (await response.json()) as { resources?: InfraResourceItem[] };
      setResources(Array.isArray(data.resources) ? data.resources : []);
    } catch {
      // ignore
    } finally {
      setLoadingResources(false);
    }
  }, []);

  const refreshAll = useCallback(
    (background = false) => {
      void loadCloudHost(background);
      void loadDevices(background);
      void loadResources(background);
    },
    [loadCloudHost, loadDevices, loadResources]
  );

  useEffect(() => {
    const frame = requestAnimationFrame(() => {
      void loadCloudHost();
      void loadResources();
    });
    return () => cancelAnimationFrame(frame);
  }, [loadCloudHost, loadResources]);

  const cloudMeta = getCloudHostStatusMeta(cloudHost?.status);
  const sshResources = useMemo(() => resources.filter((r) => r.kind === "ssh"), [resources]);
  const dbResources = useMemo(() => resources.filter((r) => r.kind === "database"), [resources]);

  const allRows = useMemo<UnifiedRow[]>(() => {
    const rows: UnifiedRow[] = [];

    rows.push({
      id: "cloud-host-default",
      category: "cloud",
      name: "我的云服务器",
      subtitle: cloudHost?.hostname && cloudHost.username
        ? `${cloudHost.runtime === "hermes" ? "Hermes Agent" : "内置云端主机"} · ${cloudHost.username}@${cloudHost.hostname}`
        : "内置云端执行环境",
      statusLabel: cloudMeta.label,
      statusDotColor: cloudMeta.dotColor,
    });

    for (const device of devices) {
      rows.push({
        id: `device:${device.deviceId}`,
        category: "local",
        name: deviceDisplayName(device),
        subtitle: `本地设备${device.browserSupported ? " · 支持本地浏览器" : ""}`,
        statusLabel: device.online ? "在线" : "离线",
        statusDotColor: device.online ? "#22c55e" : "#a1a1aa",
        rawDevice: device,
      });
    }

    for (const item of resources) {
      const isSsh = item.kind === "ssh";
      const endpoint = isSsh
        ? `SSH · ${item.username ? `${item.username}@` : ""}${item.host}:${item.port}`
        : `${item.dbType ? DB_LABELS[item.dbType] : "数据库"} · ${item.host}:${item.port}${item.database ? `/${item.database}` : ""}`;
      rows.push({
        id: `resource:${item.resourceId}`,
        category: item.kind,
        name: item.name,
        subtitle: item.remark ? `${endpoint} · ${item.remark}` : endpoint,
        statusLabel: item.lastTestMessage
          ? item.lastTestStatus === "ok"
            ? "已连通"
            : "连接异常"
          : "未检测",
        statusDotColor:
          item.lastTestStatus === "ok"
            ? "#22c55e"
            : item.lastTestStatus === "error"
              ? "#ef4444"
              : "#a1a1aa",
        rawResource: item,
      });
    }

    return rows;
  }, [cloudHost, cloudMeta, devices, resources]);

  const visibleRows = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return allRows.filter((row) => {
      if (category !== "all" && row.category !== category) return false;
      if (!q) return true;
      return (
        row.name.toLowerCase().includes(q) ||
        row.subtitle.toLowerCase().includes(q) ||
        row.statusLabel.toLowerCase().includes(q)
      );
    });
  }, [allRows, category, searchQuery]);

  const openEditResource = (item: InfraResourceItem) => {
    setResourceForm({
      resourceId: item.resourceId,
      kind: item.kind,
      name: item.name,
      host: item.host,
      port: String(item.port),
      username: item.username || "",
      authType: item.authType || "password",
      dbType: item.dbType || "postgresql",
      database: item.database || "",
      remark: item.remark || "",
      secret: "",
      hasSecret: item.hasSecret,
    });
  };

  const saveResource = async () => {
    if (!resourceForm) return;
    const portNum = Number(resourceForm.port);
    if (!resourceForm.name.trim() || !resourceForm.host.trim()) {
      toast({ title: "请填写名称和主机地址", status: "warning" });
      return;
    }
    if (!Number.isInteger(portNum) || portNum < 1 || portNum > 65535) {
      toast({ title: "请输入有效的端口号 (1-65535)", status: "warning" });
      return;
    }
    setSavingResource(true);
    try {
      const isEdit = Boolean(resourceForm.resourceId);
      const payload = {
        action: isEdit ? "update" : "create",
        ...(isEdit ? { resourceId: resourceForm.resourceId } : { kind: resourceForm.kind }),
        name: resourceForm.name.trim(),
        host: resourceForm.host.trim(),
        port: portNum,
        username: resourceForm.username.trim() || undefined,
        ...(resourceForm.kind === "ssh" ? { authType: resourceForm.authType } : {}),
        ...(resourceForm.kind === "database"
          ? {
              dbType: resourceForm.dbType,
              database: resourceForm.database.trim() || undefined,
            }
          : {}),
        remark: resourceForm.remark.trim() || undefined,
        ...(resourceForm.secret ? { secret: resourceForm.secret } : {}),
      };
      const response = await fetch("/api/core/resources/manage", {
        method: "POST",
        headers: withAuthHeaders({ "content-type": "application/json" }),
        body: JSON.stringify(payload),
      });
      if (!response.ok) throw new Error();
      setResourceForm(null);
      toast({ title: isEdit ? "配置已更新" : "添加成功", status: "success" });
      await loadResources(true);
    } catch {
      toast({ title: "保存失败，请检查填写内容后重试", status: "error" });
    } finally {
      setSavingResource(false);
    }
  };

  const testResource = async (item: InfraResourceItem) => {
    setTestingId(item.resourceId);
    try {
      const response = await fetch("/api/core/resources/manage", {
        method: "POST",
        headers: withAuthHeaders({ "content-type": "application/json" }),
        body: JSON.stringify({ action: "test", resourceId: item.resourceId }),
      });
      const data = (await response.json()) as { ok?: boolean; message?: string };
      toast({
        title: data.ok ? "连接测试通过" : "连接测试失败",
        description: data.message,
        status: data.ok ? "success" : "error",
      });
      await loadResources(true);
    } catch {
      toast({ title: "连接测试请求失败", status: "error" });
    } finally {
      setTestingId(null);
    }
  };

  const confirmDeleteResource = async (item: InfraResourceItem) => {
    setDeletingResourceId(item.resourceId);
    try {
      const response = await fetch("/api/core/resources/manage", {
        method: "POST",
        headers: withAuthHeaders({ "content-type": "application/json" }),
        body: JSON.stringify({ action: "delete", resourceId: item.resourceId }),
      });
      if (!response.ok) throw new Error();
      setDeleteResourceTarget(null);
      toast({ title: `已移除「${item.name}」`, status: "success" });
      await loadResources(true);
    } catch {
      toast({ title: "移除失败，请重试", status: "error" });
    } finally {
      setDeletingResourceId(null);
    }
  };

  const renderAddMenuItems = () => (
    <MenuList>
      <MenuItem icon={<Laptop size={17} />} onClick={() => select("pair")}>
        连接电脑
      </MenuItem>
      <MenuItem icon={<Server size={17} />} onClick={() => setResourceForm(createEmptyForm("ssh"))}>
        添加服务器 (SSH)
      </MenuItem>
      <MenuItem
        icon={<Database size={17} />}
        onClick={() => setResourceForm(createEmptyForm("database"))}
      >
        添加数据库
      </MenuItem>
      <MenuItem icon={<Download size={17} />} onClick={() => select("download")}>
        下载 Bore CLI
      </MenuItem>
    </MenuList>
  );

  const renderCategoryIcon = (cat: UnifiedRow["category"], size = 16) => {
    if (cat === "cloud") return <Cloud size={size} />;
    if (cat === "local") return <Laptop size={size} />;
    if (cat === "ssh") return <Server size={size} />;
    return <Database size={size} />;
  };

  const renderRowActions = (row: UnifiedRow) => {
    if (row.category === "cloud") {
      return (
        <Tooltip label="刷新云主机状态" placement="top">
          <IconButton
            aria-label="刷新云主机状态"
            size="sm"
            variant="ghost"
            borderRadius="8px"
            color="ink.secondary"
            isLoading={loadingCloud}
            icon={<RefreshCw size={20} />}
            onClick={() => void loadCloudHost(false)}
          />
        </Tooltip>
      );
    }

    if (row.rawDevice) {
      return <DeviceMenu device={row.rawDevice} select={select} />;
    }

    if (row.rawResource) {
      const item = row.rawResource;
      return (
        <HStack spacing={0.5} justify="flex-end">
          <Tooltip label="测试连接" placement="top">
            <IconButton
              aria-label={`测试${item.name}连接`}
              size="sm"
              variant="ghost"
              borderRadius="8px"
              color="ink.secondary"
              isLoading={testingId === item.resourceId}
              icon={<PlugZap size={17} />}
              onClick={() => void testResource(item)}
            />
          </Tooltip>
          <Menu placement="bottom-end" isLazy>
            <MenuButton
              as={IconButton}
              aria-label={`${item.name}更多操作`}
              size="sm"
              variant="ghost"
              borderRadius="8px"
              color="ink.secondary"
              _hover={{ bg: "blackAlpha.100", color: "ink.primary" }}
              icon={<MoreHorizontal size={18} />}
            />
            <MenuList minW="132px" py={1}>
              <MenuItem
                icon={<PlugZap size={16} />}
                fontSize="sm"
                onClick={() => void testResource(item)}
              >
                测试连接
              </MenuItem>
              <MenuItem
                icon={<Pencil size={16} />}
                fontSize="sm"
                onClick={() => openEditResource(item)}
              >
                编辑配置
              </MenuItem>
              <MenuItem
                icon={<Trash2 size={16} />}
                fontSize="sm"
                color="red.500"
                onClick={() => setDeleteResourceTarget(item)}
              >
                移除
              </MenuItem>
            </MenuList>
          </Menu>
        </HStack>
      );
    }
    return null;
  };

  const navItems: {
    id: ResourceCategory;
    label: string;
    icon: React.ReactNode;
    count?: number;
  }[] = [
    { id: "all", label: "全部", icon: <LayoutGrid size={SIDEBAR_ICON_SIZE} /> },
    { id: "cloud", label: "云服务器", icon: <Cloud size={SIDEBAR_ICON_SIZE} />, count: 1 },
    {
      id: "local",
      label: "本地设备",
      icon: <Laptop size={SIDEBAR_ICON_SIZE} />,
      count: devices.length,
    },
    {
      id: "ssh",
      label: "服务器 (SSH)",
      icon: <Server size={SIDEBAR_ICON_SIZE} />,
      count: sshResources.length,
    },
    {
      id: "database",
      label: "数据库",
      icon: <Database size={SIDEBAR_ICON_SIZE} />,
      count: dbResources.length,
    },
  ];

  const isLoading = loadingCloud && loadingDevices && loadingResources;

  const sidebar = (
    <WorkspaceSidebar view="devices"
          title="我的设备"
          headerActions={
            <>
              <Tooltip label="刷新" placement="bottom">
                <SidebarHeaderIconButton
                  aria-label="刷新"
                  icon={<RefreshCw size={20} />}
                  onClick={() => refreshAll(false)}
                  isLoading={loadingDevices || loadingCloud || loadingResources}
                />
              </Tooltip>

            </>
          }
        >
          <VStack align="stretch" spacing={0.5}>
            {navItems.map((item) => {
              const active = category === item.id;
              return (
                <Button
                  key={item.id}
                  {...sidebarNavItemProps}
                  leftIcon={item.icon as React.ReactElement}
                  bg={active ? "surface.active" : "transparent"}
                  fontWeight={active ? "500" : "400"}
                  color={active ? "ink.primary" : "ink.secondary"}
                  onClick={() => { setCategory(item.id); if (!drawer.previewOnly("devices")) drawer.dismiss(); }}
                >
                  <Flex align="center" justify="space-between" w="full" minW={0}>
                    <Text isTruncated>{item.label}</Text>
                    {item.count !== undefined && (
                      <Text fontSize="13px" color="ink.muted" ml={2}>
                        {item.count}
                      </Text>
                    )}
                  </Flex>
                </Button>
              );
            })}
          </VStack>

          <Box px={2} mt={5}>
            <SidebarSectionHeader label="已连接" />
            <VStack align="stretch" spacing={0.5} mt={0.5}>
              {allRows.map((row) => (
                <Button
                  key={row.id}
                  {...sidebarNavItemProps}
                  h="32px"
                  fontSize="14px"
                  color="ink.secondary"
                  onClick={() => {
                    setCategory(row.category);
                    if (row.rawDevice) {
                      select({ kind: "remark", device: row.rawDevice });
                    } else if (row.rawResource) {
                      openEditResource(row.rawResource);
                    }
                  }}
                >
                  <HStack spacing={2} w="full" minW={0}>
                    <Box
                      boxSize="7px"
                      borderRadius="full"
                      flexShrink={0}
                      bg={row.statusDotColor}
                    />
                    <Text isTruncated flex="1" textAlign="left">
                      {row.name}
                    </Text>
                  </HStack>
                </Button>
              ))}
            </VStack>
          </Box>
        </WorkspaceSidebar>
  );
  if (drawer.previewOnly("devices")) return sidebar;

  return (
    <Flex flex="1" h="100%" minW={0} overflow="hidden" bg="surface.canvas">
      {sidebar}
      {/* 右侧主内容区：对齐资料空间 LibraryView */}
      <Box flex="1" h="100%" overflowY="auto" px={{ base: 4, md: 10 }} py={6}>
        <Box maxW="1040px" mx="auto">
          {/* 顶部栏：大标题 + 圆角搜索框 + 黑色药丸主按钮 */}
          <Flex
            direction={{ base: "column", md: "row" }}
            align={{ base: "stretch", md: "center" }}
            justify="space-between"
            gap={3}
            mb={4}
          >
            <HStack spacing={2}>

              <Text fontSize="var(--ws-page-title)" fontWeight="600" color="ink.primary">
                {category === "all" ? "全部设备" : CATEGORY_LABELS[category]}
              </Text>
              <IconButton
                display={{ base: "inline-flex", md: sidebarOpen ? "none" : "inline-flex" }}
                aria-label="刷新" variant="ghost" size="sm"
                icon={<RefreshCw size={18} />}
                onClick={() => refreshAll(false)}
                isLoading={loadingDevices || loadingCloud || loadingResources}
              />
            </HStack>

            <HStack spacing={2.5} flexWrap="wrap">
              <InputGroup size="md" minW={0} w={{ base: "full", md: "200px" }}>
                <InputLeftElement pointerEvents="none" color="ink.muted">
                  <Search size={16} />
                </InputLeftElement>
                <Input
                  aria-label="搜索设备"
                  placeholder="搜索"
                  borderRadius="11px"
                  bg="surface.sidebar"
                  borderColor="stroke.light"
                  value={searchQuery}
                  onChange={(e) => setSearchQuery(e.target.value)}
                />
              </InputGroup>

              <HStack spacing={0} bg="surface.rail" p="3px" borderRadius="10px">
                <Tooltip label="网格视图" placement="top">
                  <IconButton
                    aria-label="网格视图" aria-pressed={viewMode === "grid"}
                    size="xs"
                    boxSize="32px"
                    borderRadius="8px"
                    variant="ghost"
                    bg={viewMode === "grid" ? "white" : "transparent"}
                    color={viewMode === "grid" ? "ink.primary" : "ink.muted"}
                    icon={<LayoutGrid size={18} />}
                    onClick={() => setViewMode("grid")}
                  />
                </Tooltip>
                <Tooltip label="列表视图" placement="top">
                  <IconButton
                    aria-label="列表视图" aria-pressed={viewMode === "list"}
                    size="xs"
                    boxSize="32px"
                    borderRadius="8px"
                    variant="ghost"
                    bg={viewMode === "list" ? "white" : "transparent"}
                    color={viewMode === "list" ? "ink.primary" : "ink.muted"}
                    icon={<List size={18} />}
                    onClick={() => setViewMode("list")}
                  />
                </Tooltip>
              </HStack>
              <Button size="sm" h="38px" borderRadius="full" variant="outline"
                leftIcon={<SquareTerminal size={17} />} onClick={() => select("login")}>
                CLI 登录
              </Button>
              <Menu placement="bottom-end">
                <MenuButton
                  as={Button}
                  size="sm"
                  h="38px"
                  px={4}
                  borderRadius="full"
                  bg="#111111"
                  color="white"
                  fontWeight="500"
                  rightIcon={<ChevronDown size={16} />}
                  _hover={{ bg: "#2a2a2a" }}
                  _active={{ bg: "#000000" }}
                >
                  添加
                </MenuButton>
                {renderAddMenuItems()}
              </Menu>
            </HStack>
          </Flex>

          <HStack display={{ base: "flex", md: sidebarOpen ? "none" : "flex" }} spacing={1} flexWrap="wrap" mb={4}>
              {(Object.keys(CATEGORY_LABELS) as ResourceCategory[]).map((key) => {
                const active = category === key;
                return (
                  <Button
                    key={key}
                    size="xs"
                    h="28px"
                    px={3.5}
                    borderRadius="full"
                    variant="ghost"
                    bg={active ? "#ececec" : "transparent"}
                    color={active ? "ink.primary" : "ink.secondary"}
                    fontWeight={active ? "500" : "400"}
                    fontSize="14px"
                    _hover={{ bg: active ? "#e5e5e5" : "surface.hover", color: "ink.primary" }}
                    onClick={() => setCategory(key)}
                  >
                    {CATEGORY_LABELS[key]}
                  </Button>
                );
              })}
          </HStack>

          {listError && (
            <Text role="alert" fontSize="sm" color="red.500" mb={4}>
              {listError}
            </Text>
          )}

          {/* 主体列表 / 网格 */}
          {isLoading ? (
            <BoreLoading label="正在加载设备与资源" />
          ) : visibleRows.length === 0 ? (
            <Box py={16} textAlign="center">
              <Text fontSize="sm" color="ink.muted" mb={3}>
                {searchQuery.trim() ? "没有找到匹配的设备或资源" : `暂无${CATEGORY_LABELS[category]}`}
              </Text>
              {!searchQuery.trim() && (
                <Button
                  size="sm"
                  variant="outline"
                  borderRadius="full"
                  leftIcon={<Plus size={16} />}
                  onClick={() => {
                    if (category === "ssh") setResourceForm(createEmptyForm("ssh"));
                    else if (category === "database") setResourceForm(createEmptyForm("database"));
                    else select("pair");
                  }}
                >
                  {category === "ssh"
                    ? "添加服务器 (SSH)"
                    : category === "database"
                      ? "添加数据库"
                      : "连接电脑"}
                </Button>
              )}
            </Box>
          ) : viewMode === "list" ? (
            /* 列表视图（完全对齐资料空间底部表格） */
            <Box>
              <Flex
                px={3}
                py={2}
                fontSize="12px"
                color="ink.muted"
                borderBottom="1px solid"
                borderColor="stroke.light"
              >
                <Box flex="2" minW={0}>名称</Box>
                <Box flex="2.5" minW={0} display={{ base: "none", sm: "block" }}>连接信息</Box>
                <Box w={{ base: "94px", sm: "110px" }} flexShrink={0}>状态</Box>
                <Box w={{ base: "64px", sm: "76px" }} flexShrink={0} textAlign="right" />
              </Flex>

              <VStack align="stretch" spacing={0}>
                {visibleRows.map((row) => (
                  <Box key={row.id} borderBottom="1px solid" borderColor="stroke.light">
                    <Flex
                      align="center"
                      px={3}
                      py={3}
                      transition="background 0.12s"
                      _hover={{ bg: "surface.hover" }}
                    >
                      <HStack flex="2" minW={0} spacing={3} pr={3}>
                        <Box
                          p={1.5}
                          borderRadius="8px"
                          bg="blackAlpha.50"
                          color="ink.secondary"
                          flexShrink={0}
                        >
                          {renderCategoryIcon(row.category, 16)}
                        </Box>
                        <Box minW={0}>
                          <Text fontSize="15px" fontWeight="500" color="ink.primary" noOfLines={1}>
                            {row.name}
                          </Text>
                          {row.rawDevice?.browserSupported && (
                            <Text display={{ sm: "none" }} fontSize="12px" color="ink.secondary">支持本地浏览器</Text>
                          )}
                        </Box>
                      </HStack>

                      <Box flex="2.5" minW={0} pr={3} display={{ base: "none", sm: "block" }}>
                        <Text fontSize="14px" color="ink.secondary" noOfLines={1}>
                          {row.subtitle}
                        </Text>
                      </Box>

                      <HStack w={{ base: "94px", sm: "110px" }} flexShrink={0} spacing={2}>
                        <Box boxSize="7px" borderRadius="full" bg={row.statusDotColor} />
                        <Text fontSize="12.5px" color="ink.secondary" noOfLines={1}>
                          {row.statusLabel}
                        </Text>
                      </HStack>

                      <Box w={{ base: "64px", sm: "76px" }} flexShrink={0} textAlign="right">
                        {renderRowActions(row)}
                      </Box>
                    </Flex>
                  </Box>
                ))}
              </VStack>
            </Box>
          ) : (
            /* 网格视图 */
            <SimpleGrid columns={{ base: 1, sm: 2, lg: 3 }} spacing={3.5}>
              {visibleRows.map((row) => (
                <Box
                  key={row.id}
                  p={4}
                  borderRadius="14px"
                  bg="surface.canvas"
                  border="1px solid"
                  borderColor="stroke.light"
                  transition="border-color 0.15s, background 0.15s"
                  _hover={{ borderColor: "blackAlpha.300" }}
                >
                  <Flex align="flex-start" justify="space-between" mb={3}>
                    <Box p={2} borderRadius="10px" bg="blackAlpha.50" color="ink.secondary">
                      {renderCategoryIcon(row.category, 18)}
                    </Box>
                    {renderRowActions(row)}
                  </Flex>
                  <Text fontSize="14px" fontWeight="600" color="ink.primary" noOfLines={1}>
                    {row.name}
                  </Text>
                  <Text fontSize="12.5px" color="ink.secondary" mt={1} noOfLines={1}>
                    {row.subtitle}
                  </Text>
                  <HStack spacing={1.5} mt={3}>
                    <Box boxSize="7px" borderRadius="full" bg={row.statusDotColor} />
                    <Text fontSize="12px" color="ink.secondary">
                      {row.statusLabel}
                    </Text>
                  </HStack>
                </Box>
              ))}
            </SimpleGrid>
          )}
        </Box>
      </Box>

      {dialog}

      {/* 移除 SSH/数据库资源确认弹窗 */}
      <AppDialog
        isOpen={Boolean(deleteResourceTarget)}
        onClose={() => {
          if (!deletingResourceId) setDeleteResourceTarget(null);
        }}
        size="sm"
        title="移除资源"
        footer={
          <HStack spacing={2} justify="flex-end" w="full">
            <Button
              size="sm"
              variant="ghost"
              isDisabled={Boolean(deletingResourceId)}
              onClick={() => setDeleteResourceTarget(null)}
            >
              取消
            </Button>
            <Button
              size="sm"
              colorScheme="red"
              isLoading={Boolean(deletingResourceId)}
              onClick={() => {
                if (deleteResourceTarget) void confirmDeleteResource(deleteResourceTarget);
              }}
            >
              确认移除
            </Button>
          </HStack>
        }
      >
        <Text fontSize="sm" color="ink.secondary">
          确定移除「{deleteResourceTarget?.name}」？已保存的连接配置与加密凭据将被删除。
        </Text>
      </AppDialog>

      {/* 添加/编辑 SSH 服务器或数据库弹窗 */}
      <AppDialog
        isOpen={Boolean(resourceForm)}
        onClose={() => {
          if (!savingResource) setResourceForm(null);
        }}
        size="md"
        title={
          resourceForm
            ? `${resourceForm.resourceId ? "编辑" : "添加"}${
                resourceForm.kind === "ssh" ? "服务器 (SSH)" : "数据库"
              }`
            : ""
        }
        footer={
          <HStack spacing={2} justify="flex-end" w="full">
            <Button
              size="sm"
              variant="ghost"
              isDisabled={savingResource}
              onClick={() => setResourceForm(null)}
            >
              取消
            </Button>
            <Button
              size="sm"
              bg="#111111"
              color="white"
              _hover={{ bg: "#2a2a2a" }}
              isLoading={savingResource}
              onClick={() => void saveResource()}
            >
              保存
            </Button>
          </HStack>
        }
      >
        {resourceForm && (
          <VStack spacing={3} align="stretch">
            <FormControl isRequired>
              <FormLabel fontSize="xs" mb={1}>
                名称
              </FormLabel>
              <Input
                size="sm"
                placeholder={
                  resourceForm.kind === "ssh" ? "例如：生产环境跳板机" : "例如：业务主库"
                }
                value={resourceForm.name}
                onChange={(e) =>
                  setResourceForm((f) => (f ? { ...f, name: e.target.value } : f))
                }
              />
            </FormControl>

            {resourceForm.kind === "database" && (
              <FormControl isRequired>
                <FormLabel fontSize="xs" mb={1}>
                  数据库类型
                </FormLabel>
                <Select
                  size="sm"
                  value={resourceForm.dbType}
                  onChange={(e) => {
                    const nextType = e.target.value as DatabaseType;
                    setResourceForm((f) =>
                      f
                        ? {
                            ...f,
                            dbType: nextType,
                            port: f.resourceId ? f.port : String(DB_DEFAULT_PORTS[nextType]),
                          }
                        : f
                    );
                  }}
                >
                  <option value="postgresql">PostgreSQL</option>
                  <option value="mysql">MySQL</option>
                  <option value="mongodb">MongoDB</option>
                  <option value="redis">Redis</option>
                </Select>
              </FormControl>
            )}

            <HStack spacing={3}>
              <FormControl isRequired flex={2}>
                <FormLabel fontSize="xs" mb={1}>
                  主机地址 (Host / IP)
                </FormLabel>
                <Input
                  size="sm"
                  placeholder="例如：192.168.1.10 或 db.example.com"
                  value={resourceForm.host}
                  onChange={(e) =>
                    setResourceForm((f) => (f ? { ...f, host: e.target.value } : f))
                  }
                />
              </FormControl>
              <FormControl isRequired flex={1}>
                <FormLabel fontSize="xs" mb={1}>
                  端口
                </FormLabel>
                <Input
                  size="sm"
                  type="number"
                  value={resourceForm.port}
                  onChange={(e) =>
                    setResourceForm((f) => (f ? { ...f, port: e.target.value } : f))
                  }
                />
              </FormControl>
            </HStack>

            <HStack spacing={3}>
              <FormControl flex={1}>
                <FormLabel fontSize="xs" mb={1}>
                  用户名
                </FormLabel>
                <Input
                  size="sm"
                  placeholder={resourceForm.kind === "ssh" ? "root" : "可选"}
                  value={resourceForm.username}
                  onChange={(e) =>
                    setResourceForm((f) => (f ? { ...f, username: e.target.value } : f))
                  }
                />
              </FormControl>
              {resourceForm.kind === "database" && (
                <FormControl flex={1}>
                  <FormLabel fontSize="xs" mb={1}>
                    数据库名
                  </FormLabel>
                  <Input
                    size="sm"
                    placeholder="例如：app_prod"
                    value={resourceForm.database}
                    onChange={(e) =>
                      setResourceForm((f) => (f ? { ...f, database: e.target.value } : f))
                    }
                  />
                </FormControl>
              )}
              {resourceForm.kind === "ssh" && (
                <FormControl flex={1}>
                  <FormLabel fontSize="xs" mb={1}>
                    认证方式
                  </FormLabel>
                  <Select
                    size="sm"
                    value={resourceForm.authType}
                    onChange={(e) =>
                      setResourceForm((f) =>
                        f ? { ...f, authType: e.target.value as SshAuthType } : f
                      )
                    }
                  >
                    <option value="password">密码</option>
                    <option value="privateKey">私钥 (PEM)</option>
                  </Select>
                </FormControl>
              )}
            </HStack>

            <FormControl>
              <FormLabel fontSize="xs" mb={1}>
                {resourceForm.kind === "ssh" && resourceForm.authType === "privateKey"
                  ? "SSH 私钥"
                  : "密码"}
                {resourceForm.hasSecret && (
                  <Text as="span" color="ink.muted" fontWeight="400" ml={1.5}>
                    （已加密保存，留空则保持不变）
                  </Text>
                )}
              </FormLabel>
              {resourceForm.kind === "ssh" && resourceForm.authType === "privateKey" ? (
                <Textarea
                  size="sm"
                  rows={3}
                  fontFamily="mono"
                  placeholder="-----BEGIN OPENSSH PRIVATE KEY-----"
                  value={resourceForm.secret}
                  onChange={(e) =>
                    setResourceForm((f) => (f ? { ...f, secret: e.target.value } : f))
                  }
                />
              ) : (
                <Input
                  size="sm"
                  type="password"
                  placeholder={resourceForm.hasSecret ? "••••••••" : "输入密码"}
                  value={resourceForm.secret}
                  onChange={(e) =>
                    setResourceForm((f) => (f ? { ...f, secret: e.target.value } : f))
                  }
                />
              )}
            </FormControl>

            <FormControl>
              <FormLabel fontSize="xs" mb={1}>
                备注
              </FormLabel>
              <Input
                size="sm"
                placeholder="可选描述信息"
                value={resourceForm.remark}
                onChange={(e) =>
                  setResourceForm((f) => (f ? { ...f, remark: e.target.value } : f))
                }
              />
            </FormControl>
          </VStack>
        )}
      </AppDialog>
    </Flex>
  );
}
