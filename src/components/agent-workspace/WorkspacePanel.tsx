import { workspaceDisplayPath } from "@features/chat/utils/workspacePaths";
import { useEffect, useRef, useState, type Dispatch } from "react";
import dynamic from "next/dynamic";
import { useToast } from "@chakra-ui/react";
import { Maximize2, Minimize2, PanelRight, Plus, X } from "lucide-react";
import { useChatPanelViewContext } from "@features/chat/context/ChatPanelViewContext";
import type { UploadedFileArtifact } from "@features/chat/types/fileArtifact";
import type { PageDraft } from "./LibraryPageEditor";
import FileChatDivider from "./FileChatDivider";
import WorkspaceWeb, { isLoginPreview } from "./WorkspaceWeb";
import WorkspaceNewTab, { tabInfo } from "./WorkspaceNewTab";
import { closeTerminal } from "./terminalSession";
import { parseWorkspaceUrl } from "./workspaceSearch";
import type { ProjectFiles } from "./useProjectFiles";
import { tabKey, workspaceWebUrl, type TabAction, type WorkspaceTab, type WorkspaceTabs } from "./workspaceTabs";
import styles from "./WorkspacePanel.module.css";

const WorkspaceFilesPanel = dynamic(() => import("./WorkspaceFilesPanel"));
const WorkspaceTerminal = dynamic(() => import("./WorkspaceTerminal"), { ssr: false });
const WorkspacePages = dynamic(() => import("./WorkspacePages"));
const SideChatPanel = dynamic(() => import("@features/chat/components/SideChatPanel"));

export type WorkspacePanelProps = {
  storageKey?: string;
  tabs: WorkspaceTabs;
  dispatchTab: Dispatch<TabAction>;
  visible: boolean;
  files: Record<string, { code: string }>;
  projectFiles?: ProjectFiles;
  sources: UploadedFileArtifact[];
  onRequestRevision: (text: string, keepOpen?: boolean) => void;
};

function readLayout(key?: string) {
  const defaults = { width: 67, expanded: false };
  if (!key) return defaults;
  try {
    const saved = JSON.parse(sessionStorage.getItem(key + ":layout") ?? "null");
    if (Number.isInteger(saved?.width) && saved.width >= 35 && saved.width <= 75) {
      return { width: saved.width as number, expanded: saved.expanded === true };
    }
  } catch { /* The browser may restrict session storage. */ }
  return defaults;
}

export default function WorkspacePanel({
  storageKey, tabs: { tabs, active }, dispatchTab, visible, files, projectFiles, sources, onRequestRevision, onAttachFiles,
}: WorkspacePanelProps & { onAttachFiles: (files: File[]) => void }) {
  const chat = useChatPanelViewContext();
  const toast = useToast();
  const terminals = tabs.filter(tab => tab.kind === "terminal");
  const [layout, setLayout] = useState(() => readLayout(storageKey));
  const { width, expanded } = layout;
  const setExpanded = (value: boolean) => setLayout(prev => ({ ...prev, expanded: value }));
  const [recent, setRecent] = useState<WorkspaceTab[]>(() =>
    tabs.filter(tab => tab.kind === "file" || tab.kind === "web").reverse().slice(0, 3));
  const [drafts] = useState(() => new Map<string, PageDraft>());
  const tabList = useRef<HTMLDivElement>(null);
  const workspace = chat.workspaceComposer?.projectWorkspace;
  const cwd = workspace?.kind === "remote-vm" ? "/home/user/projects/" + workspace.directoryName : workspace?.workdir;
  const terminalDevice = workspace?.kind === "connector" ? workspace.deviceId : undefined;
  const terminalTarget = (tabId: string) => ({ token: chat.token, tabId, deviceId: terminalDevice });
  const terminalTitle = terminalDevice ? cwd?.split(/[\\/]/).filter(Boolean).at(-1) || "本机终端" : undefined;
  const current = tabs.find(tab => tabKey(tab) === active)!;
  const has = (kind: WorkspaceTab["kind"]) => tabs.some(tab => tab.kind === kind);
  const refreshFiles = projectFiles?.refresh;
  const wasSending = useRef(chat.isSending);
  useEffect(() => {
    if (wasSending.current && !chat.isSending) refreshFiles?.();
    wasSending.current = chat.isSending;
  }, [chat.isSending, refreshFiles]);

  useEffect(() => {
    if (!storageKey) return;
    try {
      sessionStorage.setItem(storageKey + ":layout", JSON.stringify(layout));
    } catch { /* Resizing also works with storage disabled. */ }
  }, [storageKey, layout]);

  useEffect(() => {
    const list = tabList.current;
    if (!visible || !list) return;
    const reveal = () => list.querySelector('[data-selected]')?.scrollIntoView({ block: "nearest", inline: "nearest" });
    const observer = new ResizeObserver(reveal);
    observer.observe(list);
    return () => observer.disconnect();
  }, [active, visible]);

  function open(tab: WorkspaceTab) {
    if (tab.kind === "terminal" && terminals.length >= 3 && !terminals.some(t => t.id === tab.id)) {
      toast({ title: "可同时打开 3 个终端，请先关闭一个", status: "info" });
      return;
    }
    if (tab.kind === "file" || tab.kind === "web") {
      setRecent(previous => [tab, ...previous.filter(item => tabKey(item) !== tabKey(tab))].slice(0, 3));
      // Do not recursively embed the authenticated workspace inside itself.
      if (tab.kind === "web" && !workspaceWebUrl(tab.url)) {
        const url = parseWorkspaceUrl(tab.url);
        if (url && new URL(url).origin === location.origin) window.open(url, "_blank", "noopener,noreferrer");
        return;
      }
    }
    if (tab.kind === "chat" && !chat.sideChatOpen) {
      const thread = chat.activeSideChat ?? chat.sideChatThreads[0];
      if (thread) chat.onOpenSideChatById(thread.id);
      else chat.onNewSideChat();
    }
    dispatchTab({ type: "open", tab });
  }
  function close(key: string) {
    if (key === "chat") chat.onCloseSideChat();
    const terminal = terminals.find(tab => tabKey(tab) === key);
    if (terminal) {
      void closeTerminal(terminalTarget(terminal.id)).then(({ files, removed, warning }) => {
        if (warning) toast({ title: warning, status: "warning" });
        if (files || removed) chat.onFilesApplied?.(files ?? {}, removed);
      }).catch(() => toast({ title: "未能确认终端已关闭，断开后会自动释放", status: "warning" }));
    }
    if (tabs.length === 1) setExpanded(false);
    dispatchTab({ type: "close", key });
  }
  function collapse() {
    setExpanded(false);
    dispatchTab({ type: "visibility", visible: false });
  }
  const expandLabel = expanded ? "退出完整视图" : "进入完整视图";

  return (
    <aside className={styles.panel} aria-label="右侧工作区" hidden={!visible} data-expanded={expanded || undefined}
      style={{ width: width + "%" }}
      onKeyDown={event => {
        if (event.key !== "Escape" || event.defaultPrevented || event.nativeEvent.isComposing) return;
        if (event.target instanceof Element && event.target.closest(".chakra-portal")) return;
        event.preventDefault();
        if (expanded) setExpanded(false);
        else collapse();
      }}>
      {!expanded && <FileChatDivider fileChatWidth={width} setFileChatWidth={value => setLayout(prev => ({ ...prev, width: value }))}
        min={35} max={75} label="调整右侧工作区宽度" />}
      <header className={styles.bar}>
        <div className={styles.tabList} role="tablist" aria-label="工作区标签页" ref={tabList}>
          {tabs.map((tab, index) => {
            const key = tabKey(tab);
            const { label, Icon } = tabInfo(tab, terminalTitle) ?? { label: "新标签页", Icon: Plus };
            return (
              <div key={key} className={styles.tab} data-selected={active === key || undefined}>
                <button type="button" role="tab" aria-selected={active === key} tabIndex={active === key ? 0 : -1}
                  title={tab.kind === "terminal" && terminalDevice ? `本机终端 · ${cwd || label}` :
                    tab.kind === "file" ? workspaceDisplayPath(tab.path, cwd) : tab.kind === "web" ? tab.url : label}
                  onClick={() => open(tab)}
                  onKeyDown={event => {
                    if (event.key === "Delete") { close(key); return; }
                    const targets: Record<string, number> = {
                      ArrowLeft: (index + tabs.length - 1) % tabs.length,
                      ArrowRight: (index + 1) % tabs.length,
                      Home: 0, End: tabs.length - 1,
                    };
                    if (!Object.hasOwn(targets, event.key)) return;
                    event.preventDefault();
                    const next = targets[event.key];
                    open(tabs[next]);
                    tabList.current?.querySelectorAll<HTMLButtonElement>('[role="tab"]')[next]?.focus();
                  }}>
                  {tab.kind === "web" && isLoginPreview(tab.url)
                    ? <span className={styles.siteIcon} aria-hidden />
                    : <Icon size={16} strokeWidth={1.7} aria-hidden />}
                  <span>{label}</span>
                </button>
                <button type="button" aria-label={"关闭" + label} className={styles.close}
                  onClick={() => close(key)}><X size={14} /></button>
              </div>
            );
          })}
        </div>
        {!has("home") && <button type="button" title="新建标签页" aria-label="新建标签页"
          onClick={() => open({ kind: "home" })}><Plus size={18} /></button>}
        <div className={styles.spacer} />
        <button type="button" title={expandLabel} aria-label={expandLabel} className={styles.expand}
          onClick={() => setExpanded(!expanded)}>
          {expanded ? <Minimize2 size={16} /> : <Maximize2 size={16} />}
        </button>
        <button type="button" title="收起右侧工作区" aria-label="收起右侧工作区" className={styles.collapse}
          onClick={collapse}><PanelRight size={17} strokeWidth={1.7} /></button>
      </header>
      <div className={styles.content} role="tabpanel" aria-label={tabInfo(current, terminalTitle)?.label ?? "新标签页"}>
        {visible && current.kind === "home" && (
          <WorkspaceNewTab paths={projectFiles ? [...projectFiles.entries.keys()] : Object.keys(files)} projectFiles={projectFiles}
            cwd={cwd} recent={recent} open={open} onAttachFiles={onAttachFiles}
            token={chat.token} query={current.query ?? ""} onQuery={query => dispatchTab({ type: "open", tab: { kind: "home", query } })} />
        )}
        {tabs.map(tab => tab.kind === "web" &&
          <WorkspaceWeb key={tabKey(tab)} tab={tab} active={visible && active === tabKey(tab)}
            dispatch={dispatchTab}
            onRequestRevision={text => {
              setExpanded(false);
              onRequestRevision(text, true);
            }}
            onDiscuss={text => {
              dispatchTab({ type: "open", tab: { kind: "chat" } });
              chat.onOpenSideChatForSelection({ text });
            }} />)}
        {visible && (current.kind === "files" || current.kind === "file") && (
          <WorkspaceFilesPanel token={chat.token} conversationId={chat.activeConversationId} files={files} cwd={cwd} projectFiles={projectFiles}
            sources={sources} selectedPath={current.kind === "file" ? current.path : ""}
            version={current.kind === "file" ? current.version : undefined}
            archived={current.kind === "file" && current.archived}
            onSelect={(path, version, archived) => open({ kind: "file", path, version, archived })}
            onShowList={() => open({ kind: "files" })} onRequestRevision={onRequestRevision} />
        )}
        {tabs.map(tab => tab.kind === "pages" && (
          <div key={tabKey(tab)} hidden={active !== tabKey(tab)}>
            <WorkspacePages storageKey={storageKey && tab.id !== "legacy" ? storageKey + ":page:" + tab.id : storageKey}
              drafts={drafts} active={visible && active === tabKey(tab)}
              onTitle={title => dispatchTab({ type: "pageTitle", id: tab.id, title })}
              onAttach={file => { setExpanded(false); onAttachFiles([file]); }} />
          </div>
        ))}
        {terminals.map(tab => (
          <div key={tab.id} hidden={active !== tabKey(tab)}>
            <WorkspaceTerminal key={terminalDevice ?? "cloud"} {...terminalTarget(tab.id)}
              active={visible && active === tabKey(tab)}
              onTitle={title => dispatchTab({ type: "terminalTitle", id: tab.id, title })}
              onFilesUpdated={chat.onFilesApplied} />
          </div>
        ))}
        {has("chat") && <div hidden={active !== "chat"}>
          {chat.activeSideChat ? <SideChatPanel key={chat.activeSideChat.id}
            thread={chat.activeSideChat} pendingQuote={chat.sideChatPendingQuote}
            focusSignal={chat.sideChatFocusSignal} isStreaming={chat.isSideChatStreaming}
            errorMessage={chat.sideChatError} model={chat.model} modelLoading={chat.modelLoading}
            modelOptions={chat.modelOptions} modelGroups={chat.modelGroups}
            onChangeModel={chat.onChangeModel} onClearPendingQuote={chat.onClearSideChatPendingQuote}
            onNewThread={chat.onNewSideChat} threads={chat.sideChatThreads} onSelectThread={chat.onOpenSideChatById}
            onDeleteThread={id => { void chat.onDeleteSideChatThread(id); close("chat"); }}
            onSend={chat.onSendSideChatMessage} onStop={chat.onStopSideChat} onClose={() => close("chat")} />
            : <button type="button" className={styles.empty} onClick={chat.onNewSideChat}>新建侧边聊天</button>}
        </div>}
      </div>
    </aside>
  );
}
