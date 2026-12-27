import { createDataId } from "@shared/chat/ids";
import { workspaceDisplayPath } from "@features/chat/utils/workspacePaths";
import { useId, useRef, useState } from "react";
import { Menu, MenuButton, MenuItem, MenuList, Portal } from "@chakra-ui/react";
import {
  CloudUpload, Ellipsis, FileText, Folders, Globe, MessageCirclePlus,
  Search, SquareTerminal, X,
} from "lucide-react";
import { parseWorkspaceUrl, searchWorkspaceFiles } from "./workspaceSearch";
import { isLoginPreview } from "./WorkspaceWeb";
import { tabKey, type WorkspaceTab } from "./workspaceTabs";
import type { ProjectFiles } from "./useProjectFiles";
import styles from "./WorkspacePanel.module.css";

const shortcuts = [
  { kind: "chat", label: "侧边聊天", Icon: MessageCirclePlus },
  { kind: "terminal", label: "终端", Icon: SquareTerminal },
  { kind: "pages", label: "页面", Icon: FileText },
  { kind: "files", label: "文件", Icon: Folders },
] as const;

export function tabInfo(tab: WorkspaceTab, terminalTitle = "终端") {
  if (tab.kind === "terminal") return { label: tab.title || terminalTitle, Icon: SquareTerminal };
  if (tab.kind === "pages") return { label: tab.title || "无标题页", Icon: FileText };
  if (tab.kind === "file") return { label: tab.path.split("/").pop() || tab.path, Icon: FileText };
  if (tab.kind === "web") return { label: isLoginPreview(tab.url) ? "欢迎回来 · 伯仁" : new URL(tab.url).host, Icon: Globe };
  return shortcuts.find(entry => entry.kind === tab.kind);
}

type Props = {
  token: string;
  query: string;
  onQuery: (query: string) => void;
  paths: string[];
  projectFiles?: ProjectFiles;
  cwd?: string;
  recent: WorkspaceTab[];
  open: (tab: WorkspaceTab) => void;
  onAttachFiles: (files: File[]) => void;
};

function recommendations(paths: string[], recent: WorkspaceTab[], token: string, live: boolean) {
  const suggestions = new Map<string, WorkspaceTab>();
  function add(tab: WorkspaceTab) {
    if (tab.kind === "file" && !paths.includes(tab.path)) return;
    if (!suggestions.has(tabKey(tab))) suggestions.set(tabKey(tab), tab);
  }
  if (live) paths.slice(0, 3).forEach(path => add({ kind: "file", path }));
  recent.forEach(add);
  // Carry the verified project through a fresh browser load, never arbitrary query strings.
  if (typeof window === "undefined") return [];
  const { origin, pathname } = window.location;
  if (pathname.startsWith("/c/")) add({ kind: "web", url: origin + pathname + "?" + new URLSearchParams({ workspaceProject: token }) });
  add({ kind: "web", url: origin + "/login" });
  for (const path of paths.slice(0, 2)) add({ kind: "file", path });
  for (const route of ["/library", "/", "/projects"]) add({ kind: "web", url: origin + route });
  return [...suggestions.values()].slice(0, 3);
}

export default function WorkspaceNewTab({ token, query, onQuery, paths, projectFiles, cwd, recent, open, onAttachFiles }: Props) {
  const search = useRef<HTMLInputElement>(null);
  const picker = useRef<HTMLInputElement>(null);
  const listId = useId();
  const [cursor, setCursor] = useState(-1);
  const [dragging, setDragging] = useState(false);
  const term = query.trim();
  const url = parseWorkspaceUrl(term);
  const results: WorkspaceTab[] = term
    ? searchWorkspaceFiles(paths, term, cwd).slice(0, 30).map(path => ({ kind: "file", path }))
    : recommendations(paths, recent, token, Boolean(projectFiles));
  if (url) {
    const exactFile = results.some(tab => tab.kind === "file" && tab.path.split("/").pop() === term);
    results.splice(exactFile ? 1 : 0, 0, { kind: "web", url });
  }
  const active = cursor < results.length ? cursor : -1;
  function update(value: string) {
    onQuery(value);
    setCursor(-1);
  }
  function attach(files: FileList | null) {
    if (files?.length) onAttachFiles(Array.from(files));
  }
  return (
    <div className={styles.launcher} data-drag={dragging || undefined}
      onDragOver={event => {
        if (!event.dataTransfer.types.includes("Files")) return;
        event.preventDefault();
        event.dataTransfer.dropEffect = "copy";
        setDragging(true);
      }}
      onDragLeave={event => {
        if (!(event.relatedTarget instanceof Node && event.currentTarget.contains(event.relatedTarget))) setDragging(false);
      }}
      onDrop={event => {
        event.preventDefault();
        setDragging(false);
        attach(event.dataTransfer.files);
      }}>
      <div className={styles.start}>
        <div className={styles.search}>
          <Search size={17} strokeWidth={1.7} aria-hidden />
          <input ref={search} placeholder="搜索文件或输入 URL" aria-label="搜索文件或输入 URL"
            role="combobox" aria-expanded={results.length > 0} aria-controls={listId} aria-autocomplete="list"
            aria-activedescendant={active >= 0 ? listId + active : undefined}
            autoComplete="off" autoCapitalize="off" spellCheck={false}
            value={query} onChange={event => update(event.target.value)}
            onKeyDown={event => {
              if (event.nativeEvent.isComposing) return;
              if (event.key === "Escape" && query) {
                event.preventDefault();
                update("");
              } else if (results.length && ["ArrowUp", "ArrowDown"].includes(event.key)) {
                event.preventDefault();
                const delta = event.key === "ArrowDown" ? 1 : -1;
                const next = active < 0 ? (delta > 0 ? 0 : results.length - 1)
                  : (active + results.length + delta) % results.length;
                setCursor(next);
                document.getElementById(listId + next)?.scrollIntoView({ block: "nearest" });
              } else if (event.key === "Enter" && (term || active >= 0) && results.length) {
                event.preventDefault();
                open(results[Math.max(active, 0)]);
              }
            }} />
          {query && <button type="button" className={styles.clear} aria-label="清空搜索"
            onClick={() => { update(""); search.current?.focus(); }}><X size={17} /></button>}
        </div>

        {!term && <>
          <div className={styles.sectionTitle}>
            <h3>打开</h3>
            <Menu isLazy placement="bottom-end">
              <MenuButton type="button" aria-label="更多打开方式" className={styles.more}><Ellipsis size={17} /></MenuButton>
              <Portal>
                <MenuList minW="175px" fontSize="14px">
                  <MenuItem icon={<CloudUpload size={17} />} onClick={() => picker.current?.click()}>上传到当前对话</MenuItem>
                  <MenuItem icon={<Search size={17} />} onClick={() => search.current?.focus()}>搜索文件或网址</MenuItem>
                </MenuList>
              </Portal>
            </Menu>
          </div>
          <div className={styles.shortcuts}>
            {shortcuts.map(({ kind, label, Icon }) => (
              <button key={kind} type="button" onClick={() => open(
                kind === "terminal" || kind === "pages" ? { kind, id: createDataId() } : { kind },
              )}>
                <Icon size={18} strokeWidth={1.65} aria-hidden />
                {label}
              </button>
            ))}
          </div>
        </>}

        <h3 className={styles.resultTitle}>{term ? "搜索结果" : "推荐"}</h3>
        <div key={term} id={listId} className={styles.results} role="listbox" aria-label={term ? "搜索结果" : "推荐"}>
          {results.map((tab, index) => {
            const site = tab.kind === "web";
            const label = site ? tab.url.replace(/^https?:\/\//i, "").replace(/\?workspaceProject=[^&]+$/, "").replace(/\/$/, "") : tabInfo(tab)?.label;
            const detail = tab.kind === "file" ? workspaceDisplayPath(tab.path, cwd) : "网站";
            const Icon = site ? Globe : FileText;
            return (
              <button type="button" role="option" id={listId + index} key={tabKey(tab)}
                aria-selected={index === active} title={site ? tab.url : detail} onClick={() => open(tab)}>
                <Icon size={18} strokeWidth={1.65} aria-hidden />
                <span><span>{label}</span><small>{detail}</small></span>
              </button>
            );
          })}
        </div>
        {(!results.length || (!term && projectFiles?.error)) && <p className={styles.empty} role="status">
          {projectFiles?.error || (projectFiles?.loading ? `正在加载${projectFiles.host}文件…` : projectFiles
            ? `最近的${projectFiles.host}文件中没有匹配项。` : "未找到匹配的文件，请检查文件名或输入完整网址。")}
        </p>}
      </div>
      <input hidden multiple ref={picker} type="file" onChange={event => {
        attach(event.target.files);
        event.target.value = "";
      }} />
      <button type="button" className={styles.upload} onClick={() => picker.current?.click()}
        aria-label="上传文件到当前对话" title="上传文件到当前对话">
        <span><CloudUpload size={24} strokeWidth={2} /></span>
        {dragging ? "松开以上传" : "拖拽至此上传"}
      </button>
    </div>
  );
}
