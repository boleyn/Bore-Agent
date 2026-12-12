import { createContext, useCallback, useContext, useEffect, useRef, useState } from "react";
import { useMediaQuery } from "@chakra-ui/react";
import type { WorkspaceView } from "@shared/workspaceRoute";
import { useInputsChanged } from "@/hooks/useInputsChanged";

const preference = "bore.sidebar.pinned";
const group = (view: WorkspaceView) => view === "skills" ? "plugins" : view;

export function useWorkspaceDrawers(active: WorkspaceView, navigate: (view: WorkspaceView) => void, path: string) {
  const [desktop] = useMediaQuery("(min-width: 768px)", { fallback: false });
  const [fixed, setFixed] = useState(true);
  const [peek, setPeek] = useState<WorkspaceView | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const cancel = useCallback(() => clearTimeout(timer.current), []);
  const dismiss = useCallback(() => { cancel(); setPeek(null); }, [cancel]);
  const pinned = desktop && fixed;
  const current = group(active);
  if (useInputsChanged(active, desktop, path)) setPeek(null);

  useEffect(() => {
    const frame = requestAnimationFrame(() => {
      try { setFixed(localStorage.getItem(preference) !== "false"); } catch { /* private browsing */ }
    });
    return () => cancelAnimationFrame(frame);
  }, []);
  useEffect(() => cancel, [active, desktop, path, cancel]);
  useEffect(() => {
    if (!peek) return;
    const escape = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !e.defaultPrevented) dismiss();
    };
    const outside = (e: PointerEvent) => {
      if (e.target instanceof Element && !e.target.closest("[data-workspace-drawer], .workspace-rail, .chakra-portal")) dismiss();
    };
    document.addEventListener("keydown", escape);
    document.addEventListener("pointerdown", outside);
    window.addEventListener("blur", dismiss);
    return () => {
      document.removeEventListener("keydown", escape);
      document.removeEventListener("pointerdown", outside);
      window.removeEventListener("blur", dismiss);
    };
  }, [peek, dismiss]);

  function toggle(view: WorkspaceView = active) {
    dismiss();
    if (!desktop) {
      if (!peek) setPeek(current);
      return;
    }
    if (group(view) !== current) navigate(view);
    setFixed(!fixed);
    try { localStorage.setItem(preference, String(!fixed)); } catch { /* session only */ }
  }
  function hover(view: WorkspaceView) {
    cancel();
    if (!desktop || pinned || peek === group(view)) return;
    timer.current = setTimeout(() => setPeek(group(view)), 150);
  }
  function leave() {
    cancel();
    if (!desktop || pinned) return;
    timer.current = setTimeout(() => {
      if (!document.querySelector(
        '[data-workspace-drawer]:hover, [data-workspace-drawer] [aria-haspopup="menu"][aria-expanded="true"]',
      )) {
        setPeek(null);
      }
    }, 220);
  }
  const shown = (view: WorkspaceView) => group(view) === (pinned ? current : peek);
  const previewOnly = (view: WorkspaceView) => group(view) !== current;
  return { active, desktop, pinned, peek, shown, previewOnly, toggle, hover, leave, cancel, dismiss, navigate };
}

export const DrawerContext = createContext<ReturnType<typeof useWorkspaceDrawers> | null>(null);
export function useDrawer() {
  const drawer = useContext(DrawerContext);
  if (!drawer) throw new Error("Workspace drawer provider missing");
  return drawer;
}
