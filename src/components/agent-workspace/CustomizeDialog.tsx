import { Modal, ModalBody, ModalCloseButton, ModalContent, ModalHeader, ModalOverlay } from "@chakra-ui/react";
import { X } from "lucide-react";
import type { ReactNode } from "react";

type CustomizeDialogProps = {
  title: string;
  onClose: () => void;
  children: ReactNode;
  maxW?: string;
  icon?: ReactNode;
  subtitle?: ReactNode;
  busy?: boolean;
  closeOnOverlayClick?: boolean;
};

export default function CustomizeDialog({
  title, onClose, children, maxW = "520px", icon, subtitle, busy = false, closeOnOverlayClick = true,
}: CustomizeDialogProps) {
  return (
    <Modal isOpen isCentered scrollBehavior="inside" onClose={onClose}
      closeOnEsc={!busy} closeOnOverlayClick={!busy && closeOnOverlayClick}>
      <ModalOverlay />
      <ModalContent w="calc(100% - 24px)" maxW={maxW} maxH="calc(100dvh - 32px)" overflow="hidden">
        <div className="flex shrink-0 items-start gap-3 pl-5 pr-16 pt-4 pb-3 md:pl-6">
          {icon}
          <div className="min-w-0 flex-1 [overflow-wrap:anywhere]">
            <ModalHeader as="h2" p={0} fontSize={{ base: "18px", md: "20px" }} lineHeight="32px"
              className="text-balance" noOfLines={2} title={title}>
              {title}
            </ModalHeader>
            {subtitle && <div className="max-h-[20dvh] overflow-y-auto text-xs text-neutral-500">{subtitle}</div>}
          </div>
        </div>
        <ModalCloseButton aria-label="关闭" isDisabled={busy}>
          <X size={17} aria-hidden="true" />
        </ModalCloseButton>
        <ModalBody minW={0} minH={0} px={{ base: 5, md: 6 }} pt={1} pb={6}
          overflowWrap="anywhere" overscrollBehavior="contain">
          {children}
        </ModalBody>
      </ModalContent>
    </Modal>
  );
}
