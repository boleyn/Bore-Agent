import { Avatar, Box, Button, Text, Tooltip, useDisclosure } from "@chakra-ui/react";
import { Settings } from "lucide-react";
import type { AuthUser } from "../types/auth";
import { AccountModal } from "./AccountModal";

type UserAccountMenuProps = {
  user: AuthUser | null;
  loadingUser: boolean;
  compact?: boolean;
};

export function UserAccountMenu({ user, loadingUser, compact = false }: UserAccountMenuProps) {
  const settings = useDisclosure();
  const name = loadingUser ? "加载中…" : user?.displayName || user?.username || "个人账号";
  const avatar = user?.avatar?.trim();

  return (
    <>
      <Tooltip label="账号与设置" placement="right" isDisabled={!compact || settings.isOpen}>
        <Button
          aria-label="账号与设置"
          aria-haspopup="dialog"
          aria-expanded={settings.isOpen}
          onClick={settings.onOpen}
          isDisabled={loadingUser}
          variant="ghost"
          w={compact ? "46px" : "full"} h={compact ? "46px" : "60px"} p={compact ? 0 : 2}
          gap={3} borderRadius={compact ? "full" : "14px"}
        >
          <Avatar name={name} src={avatar && !/^data:/i.test(avatar) ? avatar : undefined}
            boxSize="38px" fontSize="15px" bg="#dddde0" color="ink.primary"
            border="1px solid" borderColor="stroke.subtle" />
          {!compact && <>
            <Box as="span" flex="1" minW={0} textAlign="left">
              <Text as="span" noOfLines={1} fontSize="15px">{name}</Text>
              <Text as="span" display="block" mt={1} fontSize="13px" color="ink.muted">账号与设置</Text>
            </Box>
            <Settings size={20} />
          </>}
        </Button>
      </Tooltip>
      <AccountModal isOpen={settings.isOpen} onClose={settings.onClose} />
    </>
  );
}
