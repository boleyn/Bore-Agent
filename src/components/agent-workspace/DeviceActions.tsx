import { useCallback, useEffect, useRef, useState } from "react";
import { Button, FormControl, FormLabel, IconButton, Input, Menu, MenuButton, MenuItem, MenuList, Text, useToast } from "@chakra-ui/react";
import { MoreHorizontal, Pencil, Trash2 } from "lucide-react";
import { useAuth } from "@/contexts/AuthContext";
import { withAuthHeaders } from "@features/auth/client/authClient";
import { deviceDisplayName } from "@/shared/localDevice/displayName";
import { AppDialog } from "../ui";
import { CliLogin, DownloadCli, PairComputer } from "./CliDialogs";
import { devicePost } from "./cliAccess";

export type PairedDeviceItem = {
  remark?: string;
  deviceId: string;
  name: string;
  platform: string;
  online: boolean;
  browserSupported?: boolean;
};

type DeviceAction = "login" | "download" | "pair" | { kind: "remark" | "revoke"; device: PairedDeviceItem };
type SelectAction = (action: DeviceAction) => void;

export function DeviceMenu({ device, select }: { device: PairedDeviceItem; select: SelectAction }) {
  return <Menu placement="bottom-end" isLazy>
    <MenuButton as={IconButton} aria-label={deviceDisplayName(device) + "更多操作"}
      variant="ghost" size="sm" color="ink.secondary" icon={<MoreHorizontal size={18} />} />
    <MenuList minW="132px" py={1} fontSize="sm">
      <MenuItem icon={<Pencil size={16} />} onClick={() => select({ kind: "remark", device })}>修改备注</MenuItem>
      <MenuItem icon={<Trash2 size={16} />} color="red.500" onClick={() => select({ kind: "revoke", device })}>移除设备</MenuItem>
    </MenuList>
  </Menu>;
}

function DeviceDialog({ action, close, account }: { action: DeviceAction; close: () => void; account?: string }) {
  const toast = useToast();
  const [remark, setRemark] = useState(typeof action === "object" ? action.device.remark || "" : "");
  const [busy, setBusy] = useState(false);
  const field = useRef<HTMLInputElement>(null);
  if (action === "login") return <CliLogin account={account} onClose={close} />;
  if (action === "pair") return <PairComputer onClose={close} />;
  if (action === "download") return <DownloadCli onClose={close} />;
  const { device, kind } = action;
  const edit = kind === "remark";
  const save = async () => {
    if (busy) return;
    setBusy(true);
    try {
      await devicePost("/api/core/localDevice/manage", {
        action: kind, deviceId: device.deviceId, remark: edit ? remark.trim() : undefined,
      });
      toast({ status: "success", title: edit ? "备注已更新" : "已移除设备" });
      close();
    } catch {
      toast({ status: "error", title: edit ? "备注保存失败，请重试" : "移除设备失败，请重试" });
    } finally {
      setBusy(false);
    }
  };
  return <AppDialog isOpen size="sm" onClose={() => { if (!busy) close(); }}
    title={edit ? "修改设备备注" : "移除设备"} initialFocusRef={edit ? field : undefined}
    footer={<>
      <Button variant="ghost" size="sm" isDisabled={busy} onClick={close}>取消</Button>
      <Button variant={edit ? "primary" : "danger"} size="sm" isLoading={busy} onClick={save}>
        {edit ? "保存" : "确认移除"}
      </Button>
    </>}>
    {edit ? <FormControl>
      <FormLabel fontSize="sm">电脑备注</FormLabel>
      <Input ref={field} value={remark} maxLength={32} placeholder="例如：办公 Mac"
        onChange={e => setRemark(e.target.value)} onKeyDown={e => {
          if (e.key === "Enter" && !e.nativeEvent.isComposing) void save();
        }} />
    </FormControl> : <Text color="ink.secondary" fontSize="sm">
      确定移除「{deviceDisplayName(device)}」？下次连接需要重新配对。
    </Text>}
  </AppDialog>;
}

export function usePairedDevices(openCliLogin = false) {
  const { user } = useAuth();
  const [devices, setDevices] = useState<PairedDeviceItem[]>([]);
  const [loadingDevices, setLoadingDevices] = useState(true);
  const [listError, setListError] = useState("");
  const [action, select] = useState<DeviceAction | null>(openCliLogin ? "login" : null);
  const request = useRef<AbortController | null>(null);
  const loadDevices = useCallback(async (background = false) => {
    if (!background) setLoadingDevices(true);
    request.current?.abort();
    const controller = new AbortController();
    request.current = controller;
    try {
      const response = await fetch("/api/core/localDevice/manage", {
        headers: withAuthHeaders(), signal: controller.signal, cache: "no-store",
      });
      if (!response.ok) throw new Error();
      const data = await response.json();
      if (controller.signal.aborted) return;
      setDevices(Array.isArray(data.devices) ? data.devices : []);
      setListError("");
    } catch {
      if (!controller.signal.aborted) setListError("设备列表加载失败，请刷新重试。");
    } finally {
      if (!controller.signal.aborted) {
        request.current = null;
        setLoadingDevices(false);
      }
    }
  }, []);

  useEffect(() => {
    const frame = requestAnimationFrame(() => { void loadDevices(); });
    const timer = window.setInterval(() => {
      if (!request.current && !document.hidden) void loadDevices(true);
    }, 5000);
    return () => {
      request.current?.abort();
      window.clearInterval(timer);
      cancelAnimationFrame(frame);
    };
  }, [loadDevices, user?.id]);

  const dialog = action && <DeviceDialog key={user?.id} account={user?.username} action={action} close={() => {
    select(null);
    if (action === "pair" || typeof action === "object") void loadDevices(true);
  }} />;
  return { devices, loadingDevices, listError, loadDevices, select, dialog };
}
