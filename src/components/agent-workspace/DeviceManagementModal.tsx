import { Box, Button, HStack, IconButton, Spinner, Text, VStack } from "@chakra-ui/react";
import { Laptop, Plus, RefreshCw, SquareTerminal } from "lucide-react";
import { deviceDisplayName } from "@/shared/localDevice/displayName";
import { AppDialog } from "../ui";
import { DeviceMenu, usePairedDevices } from "./DeviceActions";

export default function DeviceManagementModal({ isOpen, onClose }: { isOpen: boolean; onClose: () => void }) {
  return isOpen ? <DeviceList onClose={onClose} /> : null;
}

function DeviceList({ onClose }: { onClose: () => void }) {
  const { devices, loadingDevices, listError, loadDevices, select, dialog } = usePairedDevices();
  return <>
    <AppDialog isOpen onClose={onClose} title="我的设备" size="md" footer={<>
      <Button size="sm" variant="ghost" mr="auto" leftIcon={<SquareTerminal size={16} />} onClick={() => select("login")}>CLI 登录</Button>
      <Button size="sm" variant="outline" leftIcon={<Plus size={16} />} onClick={() => select("pair")}>连接电脑</Button>
      <Button size="sm" variant="primary" onClick={onClose}>完成</Button>
    </>}>
      <VStack spacing={2} align="stretch">
        <HStack justify="space-between">
          <Button size="sm" variant="link" color="ink.secondary" onClick={() => select("download")}>下载 Bore CLI</Button>
          <IconButton aria-label="刷新设备" size="sm" variant="ghost" icon={<RefreshCw size={16} />} onClick={() => void loadDevices()} />
        </HStack>
        {listError ? <Text role="alert" fontSize="sm">{listError}</Text>
          : loadingDevices ? <Spinner size="sm" />
            : !devices.length ? <Text color="ink.secondary" fontSize="sm">还没有连接电脑。</Text>
              : devices.map(device => <HStack key={device.deviceId} p={3} bg="surface.sidebar" borderRadius="12px" spacing={3}>
                <Laptop size={20} />
                <Box flex="1" minW="0">
                  <Text fontSize="sm" isTruncated>{deviceDisplayName(device)}</Text>
                  <Text fontSize="13px" color="ink.secondary">
                    {device.online ? "在线" : "离线"}{device.browserSupported && " · 支持本地浏览器"}
                  </Text>
                </Box>
                <DeviceMenu device={device} select={select} />
              </HStack>)}
      </VStack>
    </AppDialog>
    {dialog}
  </>;
}
