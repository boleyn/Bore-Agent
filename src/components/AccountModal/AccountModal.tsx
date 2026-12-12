import { useRef, useState } from "react";
import {
  AlertDialog, AlertDialogBody, AlertDialogContent, AlertDialogFooter, AlertDialogHeader,
  AlertDialogOverlay, Box, Button, Modal, ModalCloseButton, ModalContent,
  ModalHeader, ModalOverlay, useDisclosure, useToast,
} from "@chakra-ui/react";
import { BarChart3, KeyRound, LogOut, SlidersHorizontal, UserRound } from "lucide-react";
import styles from "./Settings.module.css";
import { useAuth } from "../../contexts/AuthContext";
import { ModelUsageWorkspace } from "../workbench/ModelUsageWorkspace";
import { AccountInfoPanel } from "./AccountInfoPanel";
import { AccountModelConfigPanel } from "./AccountModelConfigPanel";
import { AccountPasswordPanel } from "./AccountPasswordPanel";

const tabs = [
  { id: "account", label: "个人资料", icon: UserRound },
  { id: "password", label: "修改密码", icon: KeyRound },
  { id: "modelConfig", label: "模型配置", icon: SlidersHorizontal },
  { id: "usage", label: "用量统计", icon: BarChart3 },
] as const;
type Panel = (typeof tabs)[number]["id"];

export function AccountModal({ isOpen, onClose }: { isOpen: boolean; onClose: () => void }) {
  return (
    <Modal isOpen={isOpen} onClose={onClose} isCentered scrollBehavior="inside" size="4xl">
      <ModalOverlay />
      <ModalContent mx={3} overflow="hidden" maxW="776px" maxH="90dvh" h={{ base: "538px", md: "464px" }} bg="transparent">
        <Settings onClose={onClose} />
      </ModalContent>
    </Modal>
  );
}

function Settings({ onClose }: { onClose: () => void }) {
  const { user, logout, loadUser } = useAuth();
  const [panel, setPanel] = useState<Panel>("account");
  const confirm = useDisclosure();
  const cancelRef = useRef<HTMLButtonElement>(null);
  const toast = useToast();

  return (
    <div className={styles.window}>
      <div className={styles.rail}>
        <ModalHeader fontSize="20px" px={2} pt={0} pb={5}>设置</ModalHeader>
        <nav aria-label="设置">
          {tabs.map(({ id, label, icon: Icon }) => (
            <button type="button" key={id} aria-current={panel === id ? "page" : undefined}
              onClick={() => setPanel(id)}>
              <Icon size={20} strokeWidth={1.75} />
              {label}
            </button>
          ))}
        </nav>
        <button type="button" className={styles.logout} onClick={confirm.onOpen}>
          <LogOut size={19} />退出登录
        </button>
      </div>
      <ModalCloseButton aria-label="关闭设置" />
      <section className={styles.detail} aria-label={tabs.find(tab => tab.id === panel)?.label}>
        {/* Keep unsaved profile edits while switching sections. Password fields unmount on leave. */}
        <Box hidden={panel !== "account"}>
          <AccountInfoPanel user={user} onSaved={async () => { await loadUser(); }} />
        </Box>
        {panel === "password" && <AccountPasswordPanel onSuccess={() => toast({ title: "密码已修改", status: "success" })} />}
        {panel === "modelConfig" && <AccountModelConfigPanel />}
        {panel === "usage" && <ModelUsageWorkspace />}
      </section>
      <AlertDialog isOpen={confirm.isOpen} onClose={confirm.onClose} leastDestructiveRef={cancelRef} isCentered>
        <AlertDialogOverlay />
        <AlertDialogContent mx={4} maxW="360px" textAlign="center" p={1}>
          <Box mx="auto" mt={5} p={3} borderRadius="full" bg="red.50" color="red.600"><LogOut size={29}/></Box>
          <AlertDialogHeader pb={1}>退出登录？</AlertDialogHeader>
          <AlertDialogBody color="ink.secondary" fontSize="15px" overflowWrap="anywhere">退出后需要重新登录，未保存的更改会丢失。</AlertDialogBody>
          <AlertDialogFooter gap={3} sx={{ "& button": { flex: 1, borderRadius: "full" } }}>
            <Button ref={cancelRef} bg="surface.rail" onClick={confirm.onClose}>取消</Button>
            <Button variant="danger" onClick={() => { confirm.onClose(); onClose(); logout(); }}>退出登录</Button>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  );
}
