import { useCallback, useEffect, useState } from "react";
import { withAuthHeaders } from "@features/auth/client/authClient";
import { checkProjectFileResponse } from "@features/chat/services/files";
import type { ProjectWorkspace } from "@/types/projectWorkspace";
import { tabKey, type WorkspaceTabs } from "./workspaceTabs";

type ProjectFile = { path: string; modifiedAt: number; size: number };
type Listing = { files: ProjectFile[]; truncated: boolean };
type Result = { scope: string; revision: number; entries: Map<string, ProjectFile>; truncated: boolean; error?: string };

export type ProjectFiles = {
  kind: ProjectWorkspace["kind"];
  host: "云电脑" | "本机";
  entries: Map<string, ProjectFile>;
  truncated: boolean;
  error?: string;
  loading: boolean;
  refresh: () => void;
};

export function projectFileView(tabs: WorkspaceTabs, visible: boolean, resourcesOpen: boolean) {
  if (resourcesOpen) return "resources";
  if (!visible) return;
  const tab = tabs.tabs.find(item => tabKey(item) === tabs.active);
  if (tab?.kind === "home" || tab?.kind === "files" ||
      (tab?.kind === "file" && !tab.archived && !tab.version)) return tabs.active;
}

export function workspaceViewUrl(token: string, path: string, modifiedAt?: number) {
  const query = new URLSearchParams({ token, action: "workspace-view", path });
  if (modifiedAt !== undefined) query.set("mtime", String(modifiedAt));
  return `/api/code?${query}`;
}

export async function loadProjectFiles(token: string, signal: AbortSignal) {
  const query = new URLSearchParams({ token, action: "workspace-files" });
  const endpoint = `/api/code?${query}`;
  const response = await fetch(endpoint, {
    headers: withAuthHeaders(), signal: AbortSignal.any([signal, AbortSignal.timeout(30_000)]), cache: "no-store",
  });
  await checkProjectFileResponse(endpoint, response);
  const { files, truncated } = await response.json() as Listing;
  // Both hosts return newest first. Keep project-relative keys for restored tabs.
  if (!Array.isArray(files) || typeof truncated !== "boolean") throw new Error("请更新服务以支持项目文件。");
  const entries = new Map(files.map(file => [file.path, file]));
  return { entries, truncated };
}

const empty = new Map<string, ProjectFile>();

export function projectFileScope(token: string, workspace?: ProjectWorkspace) {
  if (!token || !workspace) return;
  return JSON.stringify(workspace.kind === "connector"
    ? [token, workspace.kind, workspace.deviceId, workspace.grantId, workspace.workdir]
    : [token, workspace.kind, workspace.directoryName]);
}

export function useProjectFiles(token: string, workspace: ProjectWorkspace | undefined, view?: string): ProjectFiles | undefined {
  const scope = projectFileScope(token, workspace);
  const host = workspace?.kind === "connector" ? "本机" : "云电脑";
  const [result, setResult] = useState<Result>();
  const [revision, setRevision] = useState(0);
  const refresh = useCallback(() => setRevision(n => n + 1), []);

  useEffect(() => {
    if (!scope || !view) return;
    const controller = new AbortController();
    const signal = controller.signal;
    let timer: number;
    let pending = false;
    async function update() {
      if (!scope || pending || document.hidden) return;
      pending = true;
      window.clearTimeout(timer);
      try {
        const data = await loadProjectFiles(token, signal);
        if (!signal.aborted) setResult({ scope, revision, ...data });
      } catch (reason) {
        if (!signal.aborted) setResult({
          scope, revision, entries: empty, truncated: false,
          error: reason instanceof Error && reason.name === "Error"
            ? reason.message : `无法读取${host}文件，请检查网络和主机连接。`,
        });
      } finally {
        pending = false;
        if (!signal.aborted) timer = window.setTimeout(update, 12_000);
      }
    }
    void update();
    document.addEventListener("visibilitychange", update);
    return () => {
      controller.abort();
      window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", update);
    };
  }, [scope, host, token, view, revision]);

  if (!scope || !workspace) return;
  const active = result?.scope === scope ? result : undefined;
  return {
    kind: workspace.kind, host,
    entries: active?.entries ?? empty, truncated: active?.truncated ?? false,
    loading: active?.revision !== revision, error: active?.error, refresh,
  };
}
