import {
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
  type FormEvent,
  type ReactNode,
  type RefObject,
} from "react";
import { Box, Flex, IconButton, Text, type BoxProps } from "@chakra-ui/react";
import { X } from "lucide-react";

export type AppDialogSize = "sm" | "md" | "lg" | "xl";

const SIZE_MAX_WIDTH: Record<AppDialogSize, string> = {
  sm: "448px",
  md: "520px",
  lg: "640px",
  xl: "900px",
};

let supportsDisplayTransitionCache: boolean | undefined;

function canTransitionDisplay(): boolean {
  if (supportsDisplayTransitionCache !== undefined) return supportsDisplayTransitionCache;
  if (typeof window === "undefined" || !window.CSS?.supports?.("transition-behavior", "allow-discrete") || !document.body) {
    return false;
  }
  const probe = document.createElement("div");
  probe.style.cssText = "transition: display 1s allow-discrete !important; display: block;";
  document.body.appendChild(probe);
  getComputedStyle(probe).display;
  probe.style.display = "none";
  supportsDisplayTransitionCache = getComputedStyle(probe).display === "block";
  probe.remove();
  return supportsDisplayTransitionCache;
}

function supportsTopLayerExit(): boolean {
  return typeof window !== "undefined" && Boolean(window.CSS?.supports?.("overlay", "auto")) && canTransitionDisplay();
}

export type AppDialogProps = {
  isOpen: boolean;
  onClose: () => void;
  title?: ReactNode;
  subtitle?: ReactNode;
  emblem?: ReactNode;
  ariaLabel?: string;
  size?: AppDialogSize | string;
  maxW?: string;
  initialFocusRef?: RefObject<HTMLElement | null>;
  onSubmit?: (e: FormEvent) => void;
  footer?: ReactNode;
  bodyPadding?: number | string;
  children: ReactNode;
};

/**
 * 全站统一原生 <dialog> 弹窗容器（遵循 modern-web-guidance: dialog / animate-to-from-top-layer / prevent-page-scroll-under-modal-dialog）。
 * 使用浏览器原生 top-layer、::backdrop、overscroll-behavior: contain 与 @starting-style 入场/退场动画。
 */
export function AppDialog({
  isOpen,
  onClose,
  title,
  subtitle,
  emblem,
  ariaLabel = "对话框",
  size = "md",
  maxW,
  initialFocusRef,
  onSubmit,
  footer,
  bodyPadding,
  children,
}: AppDialogProps) {
  const dialogRef = useRef<HTMLDialogElement>(null);
  const titleId = useId();
  const [rendered, setRendered] = useState(isOpen);
  const closingRef = useRef(false);
  const onCloseRef = useRef(onClose);
  useEffect(() => { onCloseRef.current = onClose; }, [onClose]);

  const resolvedMaxW =
    maxW || SIZE_MAX_WIDTH[(size as AppDialogSize) in SIZE_MAX_WIDTH ? (size as AppDialogSize) : "md"];

  const performAnimatedClose = useCallback(async (dialog: HTMLDialogElement) => {
    if (!dialog.open || closingRef.current) return;
    closingRef.current = true;
    if (!supportsTopLayerExit()) {
      dialog.setAttribute("data-closing", "");
      const animations = typeof dialog.getAnimations === "function" ? dialog.getAnimations({ subtree: true }) : [];
      if (animations.length > 0) {
        await Promise.race([
          Promise.allSettled(animations.map((a) => a.finished)),
          new Promise((resolve) => setTimeout(resolve, 260)),
        ]);
      }
      dialog.removeAttribute("data-closing");
    }
    if (dialog.open) {
      dialog.close();
    }
    closingRef.current = false;
    setRendered(false);
  }, []);

  if (isOpen && !rendered) setRendered(true);

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;

    if (isOpen && rendered) {
      dialog.removeAttribute("data-closing");
      closingRef.current = false;
      if (!dialog.open) {
        dialog.showModal();
        if (initialFocusRef?.current) {
          requestAnimationFrame(() => initialFocusRef.current?.focus());
        } else {
          dialog.focus();
        }
      }
    } else if (!isOpen && dialog.open) {
      void performAnimatedClose(dialog);
    }
  }, [initialFocusRef, isOpen, performAnimatedClose, rendered]);

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;

    const handleCancel = (event: Event) => {
      event.preventDefault();
      onCloseRef.current();
    };

    const handleClose = () => {
      dialog.returnValue = "";
      if (isOpen) onCloseRef.current();
    };

    dialog.addEventListener("cancel", handleCancel);
    dialog.addEventListener("close", handleClose);

    // Fallback for browsers without native <dialog closedby="any">
    let pressedOutside = false;
    const isOutside = (e: PointerEvent) => {
      const r = dialog.getBoundingClientRect();
      return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
    };
    const handlePointerDown = (e: PointerEvent) => {
      if ("closedBy" in HTMLDialogElement.prototype) return;
      pressedOutside = isOutside(e);
    };
    const handlePointerUp = (e: PointerEvent) => {
      if ("closedBy" in HTMLDialogElement.prototype) return;
      if (pressedOutside && isOutside(e)) {
        onCloseRef.current();
      }
      pressedOutside = false;
    };

    dialog.addEventListener("pointerdown", handlePointerDown);
    dialog.addEventListener("pointerup", handlePointerUp);

    return () => {
      dialog.removeEventListener("cancel", handleCancel);
      dialog.removeEventListener("close", handleClose);
      dialog.removeEventListener("pointerdown", handlePointerDown);
      dialog.removeEventListener("pointerup", handlePointerUp);
    };
  }, [isOpen]);

  const content = rendered ? (
    <Box
      as={onSubmit ? "form" : "div"}
      onSubmit={onSubmit}
      position="relative"
      display="flex"
      flexDirection="column"
      w="100%"
      maxH="86dvh"
      minH={0}
    >
      <IconButton
        type="button"
        aria-label="关闭窗口"
        icon={<X size={18} strokeWidth={2.3} />}
        borderRadius="full"
        bg="surface.rail"
        size="sm"
        variant="ghost"
        position="absolute"
        top={4}
        right={4}
        color="ink.secondary"
        _hover={{ bg: "surface.hover", color: "ink.primary" }}
        _focus={{ boxShadow: "none" }}
        _focusVisible={{ boxShadow: "0 0 0 3px rgba(0,122,255,.35)" }}
        onClick={onClose}
        zIndex={10}
      />

      {title ? (
        <Box pt={6} pb={3} px={6} pr={emblem ? 6 : 16} overflowWrap="anywhere" flexShrink={0} textAlign={emblem ? "center" : "left"}>
          {emblem}
          <Text id={titleId} as="h2" fontSize="21px" letterSpacing="-0.025em" fontWeight="650" color="ink.primary" lineHeight="1.35">
            {title}
          </Text>
          {subtitle ? (
            <Text fontSize="14px" fontWeight="400" color="ink.secondary" mt={1} lineHeight="1.5">
              {subtitle}
            </Text>
          ) : null}
        </Box>
      ) : null}

      <Box p={bodyPadding ?? (title ? "10px 24px 24px" : "24px")} flex={1} minH={0} overflowY="auto">
        {children}
      </Box>

      {footer ? (
        <Flex
          px={6}
          className="dialog-actions"
          pt={1} pb={6}
          justify="flex-end"
          align="center"
          gap={3}
          flexWrap="wrap"
          flexShrink={0}
        >
          {footer}
        </Flex>
      ) : null}
    </Box>
  ) : null;

  return (
    <dialog
      ref={dialogRef}
      tabIndex={-1}
      className={emblem ? "app-dialog illustrated-dialog" : "app-dialog"}
      style={{ maxWidth: resolvedMaxW }}
      aria-labelledby={title ? titleId : undefined}
      aria-label={!title ? ariaLabel : undefined}
      {...({ closedby: "any" } as Record<string, string>)}
    >
      {content}
    </dialog>
  );
}

export function AppSectionCard({ children, ...rest }: BoxProps) {
  return (
    <Box
      p={3.5}
      borderRadius="12px"
      bg="surface.sidebar"
      border="1px solid"
      borderColor="stroke.subtle"
      {...rest}
    >
      {children}
    </Box>
  );
}
