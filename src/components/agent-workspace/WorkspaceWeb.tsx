import { useEffect, useState, type Dispatch, type PointerEvent } from "react";
import { Menu, MenuButton, MenuItem, MenuList, Portal, useToast } from "@chakra-ui/react";
import {
  ArrowLeft, ArrowRight, Copy, Ellipsis, Globe, MessageSquareDashed,
  Minus, MousePointerSquareDashed, Plus, RotateCw, X,
} from "lucide-react";
import { withAuthHeaders } from "@features/auth/client/authClient";
import { canPreviewWebsite, framePermissions, parseWorkspaceUrl } from "./workspaceSearch";
import { tabKey, workspaceWebUrl, type TabAction, type WorkspaceTab } from "./workspaceTabs";
import styles from "./WorkspaceWeb.module.css";

type Props = {
  tab: Extract<WorkspaceTab, { kind: "web" }>;
  active: boolean;
  dispatch: Dispatch<TabAction>;
  onRequestRevision: (text: string) => void;
  onDiscuss: (text: string) => void;
};

export function isLoginPreview(url: string) {
  return typeof window !== "undefined" && url === window.location.origin + "/login";
}

async function checkPreview(url: URL, signal: AbortSignal) {
  if (url.origin === window.location.origin) return isLoginPreview(url.href);
  if (url.protocol === "http:") return window.location.protocol === "http:";
  if (url.port || !url.hostname.includes(".") || /^[\d.]+$/.test(url.hostname)) return true;
  // Preflight is advisory. In particular, a DNS proxy may prevent a public
  // address check on the server while the user's browser can load the site.
  let verdict: unknown;
  try {
    const response = await fetch("/api/core/web-preview", {
      method: "POST",
      headers: withAuthHeaders({ "Content-Type": "application/json" }),
      body: JSON.stringify({ url: url.origin + url.pathname }),
      signal: AbortSignal.any([signal, AbortSignal.timeout(1800)]),
    });
    if (response.ok) verdict = (await response.json()).embeddable;
  } catch { /* The sandboxed frame still enforces the site's response headers. */ }
  return canPreviewWebsite(url.hostname, verdict);
}

function WebFrame({ url, active, zoom }: { url: string; active: boolean; zoom: number }) {
  const [allowed, setAllowed] = useState<boolean>();
  useEffect(() => {
    if (!active || allowed !== undefined) return;
    const controller = new AbortController();
    void checkPreview(new URL(url), controller.signal).then(value => {
      if (!controller.signal.aborted) setAllowed(value);
    });
    return () => controller.abort();
  }, [url, active, allowed]);

  if (allowed === undefined) return <div className={styles.loading} role="status" aria-label="正在加载网页" />;
  if (!allowed) return (
    <section className={styles.blocked} role="status">
      <Globe size={32} strokeWidth={1.5} aria-hidden />
      <strong>{new URL(url).hostname}</strong>
      <p>此网站不允许在工作区内显示。可以复制网址，或在地址栏输入其他网址。</p>
      <CopyAddress url={url} />
    </section>
  );
  return <iframe title={url} src={url} sandbox={framePermissions(url, window.location.origin)}
    referrerPolicy="no-referrer" style={{ width: 10000 / zoom + "%", height: 10000 / zoom + "%", transform: "scale(" + zoom / 100 + ")" }} />;
}

function CopyAddress({ url, menu }: { url: string; menu?: boolean }) {
  const toast = useToast();
  async function copy() {
    try {
      await navigator.clipboard.writeText(url);
      toast({ title: "网址已复制", status: "success", duration: 1300 });
    } catch {
      toast({ title: "请在地址栏选中网址后复制", status: "info" });
    }
  }
  return menu ? <MenuItem onClick={copy} icon={<Copy size={16} />}>复制网址</MenuItem>
    : <button type="button" onClick={copy}>复制网址</button>;
}

function Address({ url, navigate }: { url: string; navigate: (next: string) => void }) {
  const [input, setInput] = useState<string>();
  const toast = useToast();
  return <input aria-label="网页地址" className={styles.address} autoComplete="off" spellCheck={false}
    value={input ?? url.replace(/^https?:\/\//i, "").replace(/\/$/, "")}
    onFocus={event => {
      const field = event.currentTarget;
      setInput(url);
      requestAnimationFrame(() => { if (document.activeElement === field) field.select(); });
    }}
    onChange={event => setInput(event.target.value)}
    onBlur={() => setInput(undefined)}
    onKeyDown={event => {
      if (event.nativeEvent.isComposing) return;
      if (event.key === "Escape") {
        event.preventDefault();
        event.currentTarget.blur();
      }
      if (event.key !== "Enter") return;
      event.preventDefault();
      const next = input?.trim() === "/login" ? workspaceWebUrl("/login") : parseWorkspaceUrl(input ?? url);
      if (!next || !workspaceWebUrl(next)) {
        toast({ status: "info", title: next ? "不能在工作区内重复打开工作区" : "请输入有效的网页地址" });
        return;
      }
      event.currentTarget.blur();
      navigate(next);
    }} />;
}

// The parent cannot inspect cross-origin documents. Capture viewport coordinates
// without reading the website, its forms or the user's credentials.
function RegionPicker({ onPick, cancel }: { onPick: (location: string) => void; cancel: () => void }) {
  const [rect, setRect] = useState<{ x: number; y: number; w: number; h: number }>();
  const point = (e: PointerEvent<HTMLDivElement>) => {
    const box = e.currentTarget.getBoundingClientRect();
    return { x: Math.max(0, Math.min(100, (e.clientX - box.left) * 100 / box.width)),
      y: Math.max(0, Math.min(100, (e.clientY - box.top) * 100 / box.height)) };
  };
  return <>
    <div className={styles.selector}
      onPointerDown={event => {
        if (event.button !== 0 || !event.isPrimary) return;
        event.currentTarget.setPointerCapture(event.pointerId);
        setRect({ ...point(event), w: 0, h: 0 });
      }}
      onPointerMove={event => {
        if (!rect || !event.isPrimary) return;
        const { x, y } = point(event);
        setRect({ ...rect, w: x - rect.x, h: y - rect.y });
      }}
      onPointerCancel={cancel}
      onPointerUp={event => {
        if (!rect || !event.isPrimary) return;
        const { x, y } = point(event);
        const location = (x: number, y: number) => `（距左 ${Math.round(x)}%，距顶 ${Math.round(y)}%）`;
        onPick(Math.abs(x - rect.x) < 1 && Math.abs(y - rect.y) < 1 ? location(x, y)
          : location(Math.min(x, rect.x), Math.min(y, rect.y)) + " 至 " + location(Math.max(x, rect.x), Math.max(y, rect.y)));
      }}>
      {rect && <span style={{ left: Math.min(rect.x, rect.x + rect.w) + "%", top: Math.min(rect.y, rect.y + rect.h) + "%",
        width: Math.abs(rect.w) + "%", height: Math.abs(rect.h) + "%" }} />}
    </div>
    <div className={styles.hint}>点击或拖选要修改的区域<button type="button" onClick={cancel} aria-label="取消选择"><X size={15} /></button></div>
  </>;
}

export default function WorkspaceWeb({ tab, active, dispatch, onRequestRevision, onDiscuss }: Props) {
  const [attempt, setAttempt] = useState(0);
  const [selecting, setSelecting] = useState(false);
  const [zoom, setZoom] = useState(100);
  const { url } = tab;
  const key = tabKey(tab);
  const target = new URL(url);
  const reference = target.origin + target.pathname;
  function reload() {
    setSelecting(false);
    setAttempt(n => n + 1);
  }
  function history(delta: 1 | -1) {
    setSelecting(false);
    dispatch({ type: "history", key, delta });
  }
  function request(location = "") {
    setSelecting(false);
    onRequestRevision("请修改网页 " + reference + (location ? " 的可视区域" + location : "") + "，具体要求是");
  }
  return (
    <div className={styles.web} hidden={!active}
      onKeyDown={event => {
        if (selecting && event.key === "Escape") { event.preventDefault(); setSelecting(false); }
      }}>
      <div className={styles.bar}>
        <div className={styles.left}>
          <div className={styles.group}>
            <button type="button" title="后退" aria-label="后退" disabled={!tab.back?.length} onClick={() => history(-1)}><ArrowLeft /></button>
            <button type="button" title="前进" aria-label="前进" disabled={!tab.forward?.length} onClick={() => history(1)}><ArrowRight /></button>
            <i />
            <button type="button" title="重新加载网页" aria-label="重新加载网页" onClick={reload}><RotateCw /></button>
          </div>
          <button type="button" className={styles.revise} aria-label="提出修改要求" title="提出修改要求"
            aria-pressed={selecting} onClick={() => setSelecting(!selecting)}>
            <MousePointerSquareDashed /><span>提出修改要求</span>
          </button>
        </div>
        <Address key={url} url={url} navigate={next => {
          setSelecting(false);
          if (url === next) reload();
          else dispatch({ type: "navigate", key, url: next });
        }} />
        <div className={styles.right}>
          <button type="button" aria-label="在侧边聊天讨论网页" title="在侧边聊天讨论网页"
            onClick={() => onDiscuss(reference)}><MessageSquareDashed /></button>
          <Menu isLazy placement="bottom-end">
            <MenuButton type="button" title="更多网页操作" aria-label="更多网页操作"><Ellipsis /></MenuButton>
            <Portal><MenuList fontSize="14px" minW="180px">
              <CopyAddress url={url} menu />
              <MenuItem icon={<MousePointerSquareDashed size={16} />} onClick={() => request()}>修改整个网页</MenuItem>
              <MenuItem icon={<Plus size={16} />} isDisabled={zoom >= 175} onClick={() => setZoom(zoom + 25)}>放大</MenuItem>
              <MenuItem icon={<Minus size={16} />} isDisabled={zoom <= 50} onClick={() => setZoom(zoom - 25)}>缩小</MenuItem>
              <MenuItem icon={<RotateCw size={16} />} isDisabled={zoom === 100} onClick={() => setZoom(100)}>还原缩放（{zoom}%）</MenuItem>
            </MenuList></Portal>
          </Menu>
        </div>
      </div>
      <div className={styles.frame}>
        <WebFrame key={url + ":" + attempt} url={url} active={active} zoom={zoom} />
        {selecting && <RegionPicker onPick={request} cancel={() => setSelecting(false)} />}
      </div>
    </div>
  );
}
