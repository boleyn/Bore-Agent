import { afterEach, beforeEach, expect, test } from "bun:test";
import { initialTabs, loadWorkspaceTabs, saveWorkspaceTabs, workspaceTabsKey, workspaceTabs, type WorkspaceTabs } from "./workspaceTabs";

const original = Object.getOwnPropertyDescriptor(globalThis, "sessionStorage");
const originalLocation = Object.getOwnPropertyDescriptor(globalThis, "location");
const storage = new Map<string, string>();
beforeEach(() => {
  storage.clear();
  Object.defineProperty(globalThis, "location", { configurable: true, value: new URL("http://localhost:18367/") });
  Object.defineProperty(globalThis, "sessionStorage", { configurable: true, value: {
    getItem: (key: string) => storage.get(key) ?? null,
    setItem: (key: string, value: string) => storage.set(key, value),
    removeItem: (key: string) => storage.delete(key),
  } });
});
afterEach(() => {
  if (original) Object.defineProperty(globalThis, "sessionStorage", original);
  else Reflect.deleteProperty(globalThis, "sessionStorage");
  if (originalLocation) Object.defineProperty(globalThis, "location", originalLocation);
  else Reflect.deleteProperty(globalThis, "location");
});

const key = workspaceTabsKey("project", "chat");
const first = workspaceTabs(initialTabs, { type: "open", tab: { kind: "terminal", id: "a", title: "测试" } });
const second = workspaceTabs(first, { type: "open", tab: { kind: "terminal", id: "b", title: "projects" } });

test("reload restores order, selected file version and collapsed state for this conversation only", () => {
  const hidden: WorkspaceTabs = {
    tabs: [
      ...second.tabs, { kind: "files" }, { kind: "file", path: "/报告.md", version: "abc" },
      { kind: "file", path: "/archive.md", archived: true }, { kind: "file", path: "/live.md" },
      { kind: "pages", id: "one", title: "周报" }, { kind: "pages", id: "two" },
      { kind: "web", url: "https://example.org/?k=1#text" },
      { kind: "chat" }, { kind: "home", query: "报告" },
    ],
    active: "file:/报告.md", visible: false,
  };
  saveWorkspaceTabs(key, hidden);
  expect(workspaceTabs(initialTabs, { type: "reset", restored: loadWorkspaceTabs(key) })).toEqual(hidden);
  expect(loadWorkspaceTabs(workspaceTabsKey("project", "other"))).toBeUndefined();
  expect(loadWorkspaceTabs(workspaceTabsKey("other", "chat"))).toBeUndefined();
  expect(loadWorkspaceTabs(workspaceTabsKey("project"))).toBeUndefined();
});

test("an active launcher with a pending search and an explicit last tab close both survive reload", () => {
  const home = workspaceTabs(first, { type: "open", tab: { kind: "home", query: "check.txt" } });
  saveWorkspaceTabs(key, home);
  expect(loadWorkspaceTabs(key)).toEqual(home);
  const remaining = workspaceTabs(home, { type: "close", key: "home" });
  saveWorkspaceTabs(key, remaining);
  expect(loadWorkspaceTabs(key)).toEqual(first);
  saveWorkspaceTabs(key, workspaceTabs(remaining, { type: "close", key: remaining.active }));
  expect(loadWorkspaceTabs(key)).toEqual({ ...initialTabs, visible: false });
});

test("invalid, duplicate, over-limit and unsafe tabs cannot be restored", () => {
  const tabs = [
    null, { kind: "unknown" }, { kind: "file", path: "../secret.txt" }, { kind: "file", path: 42 },
    ...["javascript:alert(1)", "ftp://example.org", "https://bad:secret@example.org", "data:text/html,hello",
      "http://localhost:18367/c/me", "https://", "//example.org"].map(url => ({ kind: "web", url })),
    { kind: "files", extra: "discard" }, { kind: "files" },
    ...["a", "a", "bad/id", "b", "c", "d"].map(id => ({ kind: "terminal", id, sessionId: "secret" })),
  ];
  storage.set(key, JSON.stringify({ tabs, active: "web:javascript:alert(1)", visible: "yes" }));
  const loaded = loadWorkspaceTabs(key);
  expect(loaded).toEqual({ tabs: [{ kind: "files" }, ...["a", "b", "c"].map(id => ({ kind: "terminal", id }))], active: "files" });
  expect(JSON.stringify(loaded)).not.toContain("secret");
});

test("canonicalizing the selected website keeps it selected", () => {
  const website = workspaceTabs(first, { type: "open", tab: { kind: "web", url: "https://EXAMPLE.org" } });
  saveWorkspaceTabs(key, website);
  expect(loadWorkspaceTabs(key)?.active).toBe("web:https://example.org/");
});

test("malformed snapshots and disabled storage do not block the workspace", () => {
  for (const raw of ["{", "{}", "null", '{"tabs":[]}', '{"tabs":[{"kind":"web","url":"data:image/png"}]}']) {
    storage.set(key, raw);
    expect(loadWorkspaceTabs(key)).toBeUndefined();
  }
  Reflect.deleteProperty(globalThis, "sessionStorage");
  expect(() => saveWorkspaceTabs(key, first)).not.toThrow();
  expect(loadWorkspaceTabs(key)).toBeUndefined();
});

test("legacy terminal IDs are migrated only once, even after later manual closure", () => {
  const legacyKey = 'bore:workspace-terminals:["project","chat"]';
  storage.set(legacyKey, JSON.stringify({ terminals: [{ id: "a", title: "测试" }], active: "a", visible: true }));
  expect(loadWorkspaceTabs(key)).toEqual(first);
  saveWorkspaceTabs(key, first);
  expect(storage.has(legacyKey)).toBe(false);
  saveWorkspaceTabs(key, workspaceTabs(first, { type: "close", key: first.active }));
  expect(loadWorkspaceTabs(key)).toEqual({ ...initialTabs, visible: false });
});

test("a legacy page stays selected and can coexist with a newly opened page after migration", () => {
  storage.set(key, JSON.stringify({ tabs: [{ kind: "files" }, { kind: "pages" }], active: "pages", visible: true }));
  const old = loadWorkspaceTabs(key)!;
  expect(old.active).toBe("pages:legacy");
  expect(old.tabs[1]).toEqual({ kind: "pages", id: "legacy" });
  const current = workspaceTabs(old, { type: "open", tab: { kind: "pages", id: "new", title: "新文档" } });
  saveWorkspaceTabs(key, current);
  expect(loadWorkspaceTabs(key)).toEqual(current);
  expect(current.active).toBe("pages:new");
});

test("an untrusted page cannot restore a non-text title, unsafe id, duplicate or extra props", () => {
  storage.set(key, JSON.stringify({ tabs: [
    { kind: "pages", id: "../other" }, { kind: "pages", id: null },
    { kind: "pages", id: "a", title: { html: "<b>bad</b>" }, html: "unexpected" },
    { kind: "pages", id: "a", title: "duplicate" },
    { kind: "pages", id: "b", title: "\u202eSafe\n" },
  ], active: "pages:b" }));
  expect(loadWorkspaceTabs(key)?.tabs).toEqual([{ kind: "pages", id: "a" }, { kind: "pages", id: "b", title: "Safe" }]);
});

test("only the exact login page can be opened or restored from the application's origin", () => {
  const origin = "http://localhost:18367";
  const login = origin + "/login";
  const opened = workspaceTabs(first, { type: "open", tab: { kind: "web", url: login } });
  const other = workspaceTabs(opened, { type: "navigate", key: opened.active, url: "https://example.org/" });
  for (const url of [
    origin, origin + "/c/me", login + "/", login + "?return=/", login + "#test", login + "?", login + "#",
    "javascript:alert(1)", "https://u:p@example.org/", "file:///tmp/file",
  ]) {
    expect(workspaceTabs(first, { type: "open", tab: { kind: "web", url } })).toBe(first);
    expect(workspaceTabs(other, { type: "navigate", key: other.active, url })).toBe(other);
  }
  const prior = workspaceTabs(other, { type: "history", key: other.active, delta: -1 });
  expect(prior.tabs[1]).toMatchObject({ url: login, forward: ["https://example.org/"] });
  saveWorkspaceTabs(key, prior);
  expect(loadWorkspaceTabs(key)).toEqual(prior);
});

test("web history strips unsafe entries on reload and caps both stacks", () => {
  const url = "https://example.org/";
  const list = Array.from({ length: 30 }, (_, i) => url + i);
  storage.set(key, JSON.stringify({
    active: "web:" + url, tabs: [{
      kind: "web", url,
      back: list, forward: [...list, "http://localhost:18367/projects", "https://u:p@example.org/", "javascript:alert(1)", 2],
    }],
  }));
  const restored = loadWorkspaceTabs(key)!;
  expect(restored.tabs[0]).toMatchObject({ url, back: list.slice(-25), forward: list.slice(-21) });
  expect(workspaceTabs(restored, { type: "history", key: restored.active, delta: 1 }).tabs[0]).toMatchObject({ url: list.at(-1) });
});

test("reloaded tabs with a shared starting URL keep independent keys and history", () => {
  const url = "https://example.org/";
  const start = workspaceTabs(initialTabs, { type: "open", tab: { kind: "web", url } });
  const changed = workspaceTabs(start, { type: "navigate", key: start.active, url: url + "doc" });
  const next = workspaceTabs(changed, { type: "open", tab: { kind: "web", url } });
  const samePage = workspaceTabs(next, { type: "navigate", key: next.active, url: url + "doc" });
  saveWorkspaceTabs(key, samePage);
  const restored = loadWorkspaceTabs(key)!;
  expect(restored).toEqual(samePage);
  expect(restored.active).not.toBe(start.active);
  const previous = workspaceTabs(restored, { type: "history", key: restored.active, delta: -1 });
  expect(previous.tabs[0]).toMatchObject({ url: url + "doc", back: [url] });
  expect(previous.tabs[1]).toMatchObject({ url, forward: [url + "doc"] });
});
