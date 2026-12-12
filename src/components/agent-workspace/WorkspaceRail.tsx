import { Button, Flex, IconButton, Menu, MenuButton, MenuItem, MenuList, Tooltip } from "@chakra-ui/react";
import { ChevronDown, Clock, Folder, Home, Library, MonitorSmartphone, PanelLeftOpen, SquarePen } from "lucide-react";
import { useAuth } from "@/contexts/AuthContext";
import type { WorkspaceView } from "@shared/workspaceRoute";
import { ChatGptPluginsRailIcon } from "../customize/CustomizeIcons";
import { UserAccountMenu } from "../UserAccountMenu";
import { useDrawer } from "./useWorkspaceDrawers";

const items = [
  { view: "chat", label: "主页", icon: Home },
  { view: "new", label: "新聊天", icon: SquarePen },
  { view: "library", label: "资料空间", icon: Library },
  { view: "projects", label: "项目列表", icon: Folder },
  { view: "schedules", label: "定时任务", icon: Clock },
  { view: "plugins", label: "插件", icon: ChatGptPluginsRailIcon },
  { view: "devices", label: "我的设备", icon: MonitorSmartphone },
] as const;

export function WorkspaceRail({ newChat, libraryHome }: { newChat: () => void; libraryHome: () => void }) {
  const { user } = useAuth();
  const drawer = useDrawer();
  const active = drawer.active === "skills" ? "plugins" : drawer.active;
  function select(view: WorkspaceView | "new") {
    drawer.dismiss();
    if (view === "new") newChat();
    else if (view === "library") libraryHome();
    else drawer.navigate(view);
  }
  const account = <UserAccountMenu user={user} loadingUser={false} compact />;
  if (!drawer.desktop) {
    return (
      <Flex as="nav" aria-label="主导航" className="workspace-mobile" align="center" h="52px" px={2} gap={1}>
        {active !== "schedules" && <IconButton variant="ghost" aria-label="展开侧边栏"
          icon={<PanelLeftOpen size={20} />} onClick={() => drawer.toggle()} />}
        <Menu>
          <MenuButton as={Button} variant="ghost" rightIcon={<ChevronDown size={16} />}>
            {drawer.active === "skills" ? "技能" : items.find(item => item.view === active)?.label}
          </MenuButton>
          <MenuList>
            {items.map(({ view, label, icon: Icon }) => (
              <MenuItem key={view} icon={<Icon size={20} />} onClick={() => select(view)}>{label}</MenuItem>
            ))}
          </MenuList>
        </Menu>
        <Flex ml="auto">{account}</Flex>
      </Flex>
    );
  }
  return (
    <Flex as="nav" aria-label="主导航" className="workspace-rail" direction="column" align="center"
      flexShrink={0} py={3} gap={2} bg="surface.rail" borderRightWidth="1px" borderColor="stroke.light"
      onPointerLeave={drawer.leave}>
      {items.map(({ view, label, icon: Icon }) => (
        <Tooltip key={view} label={label} placement="right" isDisabled={!drawer.pinned && view !== "new"}>
          <IconButton
            aria-label={label}
            aria-current={active === view ? "page" : undefined}
            data-previewed={view === drawer.peek || undefined}
            variant="ghost" color="ink.secondary"
            icon={<Icon size={view === "plugins" ? 25 : 24} strokeWidth={1.8} />}
            onPointerEnter={event => {
              if (event.pointerType === "touch") return;
              if (view === "new") drawer.leave();
              else drawer.hover(view);
            }}
            onClick={() => select(view)}
          />
        </Tooltip>
      ))}
      <Flex mt="auto" direction="column" gap={2} onPointerEnter={drawer.leave}>
        {!drawer.pinned && <IconButton aria-label="固定当前侧边栏" title="固定当前侧边栏"
          icon={<PanelLeftOpen size={21} />} variant="ghost" onClick={() => drawer.toggle()} />}
        {account}
      </Flex>
    </Flex>
  );
}
