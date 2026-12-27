import { expect, test } from "bun:test";
import { checkProjectFileResponse } from "@features/chat/services/files";
import { loadProjectFiles, projectFileScope, projectFileView, workspaceViewUrl } from "./useProjectFiles";
import { searchWorkspaceFiles } from "./workspaceSearch";
import { initialTabs, workspaceTabs, type WorkspaceTab } from "./workspaceTabs";

test("live listings isolate both hosts, project directories and device grants", () => {
  const local = { kind: "connector", deviceId: "mac", grantId: "a", workdir: "/Users/me/demo" } as const;
  const cloud = { kind: "remote-vm", directoryName: "demo" } as const;
  const scopes = [
    projectFileScope("p", cloud),
    projectFileScope("p", { ...cloud, directoryName: "demo-2" }),
    projectFileScope("p2", cloud),
    projectFileScope("p", local),
    projectFileScope("p", { ...local, deviceId: "win" }),
    projectFileScope("p", { ...local, grantId: "b" }),
    projectFileScope("p", { ...local, workdir: "/Users/me/demo-2" }),
  ];
  expect(new Set(scopes).size).toBe(scopes.length);
  expect(projectFileScope("p")).toBeUndefined();
  expect(projectFileScope("", cloud)).toBeUndefined();
});

test("only visible host file views poll the project, never archives, hidden tabs or terminals", () => {
  const selected = (tab: WorkspaceTab) => workspaceTabs(initialTabs, { type: "open", tab });
  const file = { kind: "file", path: "/demo.txt" } as const;
  for (const state of [initialTabs, selected({ kind: "files" }), selected(file)]) {
    expect(projectFileView(state, true, false)).toBe(state.active);
    expect(projectFileView(state, false, false)).toBeUndefined();
  }
  expect(projectFileView(initialTabs, false, true)).toBe("resources");
  for (const state of [selected({ ...file, archived: true }), selected({ ...file, version: "v1" }),
    selected({ kind: "terminal", id: "a" }), selected({ kind: "pages", id: "b" })]) {
    expect(projectFileView(state, true, false)).toBeUndefined();
  }
});

test("project listings keep host order, replace removed files and surface failures without archive fallback", async () => {
  const original = globalThis.fetch;
  const newer = { path: "/z/报告.txt", modifiedAt: 12, size: 0 };
  const older = { path: "/a/报告.txt", modifiedAt: 1, size: 7 };
  const requests: string[] = [];
  const replies = [
    Response.json({ files: [newer, older], truncated: true }),
    Response.json({ files: [older], truncated: false }),
    Response.json({ error: "本机未连接" }, { status: 503 }),
    Response.json({ error: "云电脑未连接" }, { status: 503 }),
    Response.json({ files: { "/stale.txt": { code: "old" } } }),
  ];
  globalThis.fetch = (async (url: string) => {
    requests.push(url);
    return replies.shift()!;
  }) as typeof fetch;
  try {
    const { signal } = new AbortController();
    const listing = await loadProjectFiles("project", signal);
    expect(listing.truncated).toBe(true);
    expect([...listing.entries.values()]).toEqual([newer, older]);
    const paths = [...listing.entries.keys()];
    expect(searchWorkspaceFiles(paths, "报告.txt")).toEqual([newer.path, older.path]);
    expect(searchWorkspaceFiles(paths, "/Users/me/bore/a/报告.txt", "/Users/me/bore")).toEqual([older.path]);
    expect(searchWorkspaceFiles(paths, "/home/user/projects/云电脑/z/报告.txt", "/home/user/projects/云电脑")).toEqual([newer.path]);
    expect([...(await loadProjectFiles("project", signal)).entries.keys()]).toEqual([older.path]);
    await expect(loadProjectFiles("project", signal)).rejects.toThrow("本机未连接");
    expect(requests).toEqual(Array(3).fill("/api/code?token=project&action=workspace-files"));
    await expect(loadProjectFiles("cloud", signal)).rejects.toThrow("云电脑未连接");
    await expect(loadProjectFiles("cloud", signal)).rejects.toThrow("请更新服务");
    expect(requests.slice(3)).toEqual(Array(2).fill("/api/code?token=cloud&action=workspace-files"));
  } finally {
    globalThis.fetch = original;
  }
});

test("project previews use the live project endpoint and invalidate on modification", () => {
  const path = "/图表/2026 #1&2+3.txt";
  const view = workspaceViewUrl("project", path, 23);
  expect(Object.fromEntries(new URL(view, "http://localhost").searchParams)).toEqual({
    token: "project", action: "workspace-view", path, mtime: "23",
  });
  expect(workspaceViewUrl("project", path, 24)).not.toBe(view);
  expect(workspaceViewUrl("project", path)).not.toContain("mtime");
});

test("live previews and downloads report host failures without applying attachment limits to them", async () => {
  const endpoint = workspaceViewUrl("cloud", "/large.xlsx");
  const response = Response.json({ error: "文件预览上限为 25 MiB" }, { status: 413 });
  await checkProjectFileResponse("/api/code?action=view", response);
  expect(response.bodyUsed).toBe(false);
  await expect(checkProjectFileResponse(endpoint, response)).rejects.toThrow("文件预览上限为 25 MiB");
});
