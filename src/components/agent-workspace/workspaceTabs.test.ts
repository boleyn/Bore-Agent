import { expect, test } from "bun:test";
import { initialTabs, tabKey, workspaceTabs, type WorkspaceTab, type WorkspaceTabs } from "./workspaceTabs";

function open(state: WorkspaceTabs, tab: WorkspaceTab) {
  return workspaceTabs(state, { type: "open", tab });
}

test("launcher becomes its destination and shares one preview for each file's versions", () => {
  const current = open(initialTabs, { kind: "file", path: "/check.txt" });
  const another = open(open(current, { kind: "home" }), { kind: "terminal", id: "a" });
  const previous = open(another, { kind: "file", path: "/check.txt", version: "old" });
  expect(previous.tabs.map(tabKey)).toEqual(["file:/check.txt", "terminal:a"]);
  expect(previous.tabs[0]).toMatchObject({ version: "old" });
  expect(previous.active).toBe("file:/check.txt");
  const closed = workspaceTabs(previous, { type: "close", key: previous.active });
  expect(closed.active).toBe("terminal:a");
  expect(workspaceTabs(closed, { type: "close", key: "terminal:a" })).toEqual({ ...initialTabs, visible: false });
});

test("collapsing retains tabs, but changing project or conversation clears them", () => {
  const openTabs = open(open(initialTabs, { kind: "chat" }), { kind: "web", url: "https://example.org/" });
  const hidden = workspaceTabs(openTabs, { type: "visibility", visible: false });
  expect(workspaceTabs(hidden, { type: "visibility", visible: true })).toEqual(openTabs);
  expect(workspaceTabs(hidden, { type: "reset" })).toEqual({ ...initialTabs, visible: false });
  expect(workspaceTabs(openTabs, { type: "reset" })).toEqual(initialTabs);
});

test("shell title updates are scoped to one tab and never switch focus", () => {
  const first = open(initialTabs, { kind: "terminal", id: "a" });
  const second = open(first, { kind: "terminal", id: "b" });
  const renamed = workspaceTabs(second, { type: "terminalTitle", id: "a", title: "projects" });
  expect(renamed.tabs[0]).toMatchObject({ title: "projects" });
  expect(renamed.active).toBe("terminal:b");
  expect(renamed.tabs[1]).toEqual({ kind: "terminal", id: "b" });
  const closed = workspaceTabs(renamed, { type: "close", key: "terminal:a" });
  expect(workspaceTabs(closed, { type: "terminalTitle", id: "a", title: "late" })).toBe(closed);
});

test("new pages have independent tabs and late title updates never rename a sibling or shell", () => {
  const terminal = open(initialTabs, { kind: "terminal", id: "a", title: "work" });
  const first = open(open(terminal, { kind: "home" }), { kind: "pages", id: "a" });
  const second = open(open(first, { kind: "home" }), { kind: "pages", id: "b" });
  expect(second.tabs.map(tabKey)).toEqual(["terminal:a", "pages:a", "pages:b"]);
  const renamed = workspaceTabs(second, { type: "pageTitle", id: "a", title: "  周报\u202E\n " });
  expect(renamed.active).toBe("pages:b");
  expect(renamed.tabs[0]).toBe(terminal.tabs[0]);
  expect(renamed.tabs[1]).toMatchObject({ title: "周报" });
  expect(renamed.tabs[2]).toBe(second.tabs[2]);
  const cleared = workspaceTabs(renamed, { type: "pageTitle", id: "a", title: " " });
  expect(cleared.tabs[1]).toEqual({ kind: "pages", id: "a" });
  const closed = workspaceTabs(cleared, { type: "close", key: "pages:a" });
  expect(workspaceTabs(closed, { type: "pageTitle", id: "a", title: "late" })).toBe(closed);
});

const a = "https://example.org/";
const b = a + "second";
const c = a + "third";
const navigate = (state: WorkspaceTabs, url: string, key = state.active) =>
  workspaceTabs(state, { type: "navigate", key, url });
const history = (state: WorkspaceTabs, delta: 1 | -1, key = state.active) =>
  workspaceTabs(state, { type: "history", key, delta });

test("address changes preserve tab identity, history is reversible and a branch clears forward", () => {
  const start = open(initialTabs, { kind: "web", url: a });
  expect(start.active).toBe("web:" + a);
  expect(history(start, -1)).toBe(start);
  const end = navigate(navigate(start, b), c);
  expect(end.active).toBe(start.active);
  expect(end.tabs.map(tabKey)).toEqual([start.active]);
  expect(end.tabs[0]).toMatchObject({ url: c, back: [a, b], forward: [] });
  const beginning = history(history(end, -1), -1);
  expect(beginning.tabs[0]).toMatchObject({ url: a, back: [], forward: [c, b] });
  expect(history(history(beginning, 1), 1)).toEqual(end);
  const branch = navigate(beginning, c);
  expect(branch.tabs[0]).toMatchObject({ url: c, back: [a], forward: [] });
  expect(history(branch, 1)).toBe(branch);
  expect(navigate(branch, c)).toBe(branch);
});

test("a starting URL can be reopened independently while recents cannot overwrite live history", () => {
  const middle = navigate(open(initialTabs, { kind: "web", url: a }), b);
  const end = navigate(middle, c);
  expect(open(end, middle.tabs[0])).toEqual(end);
  expect(open(end, { kind: "web", url: c })).toEqual(end);
  const another = open(open(end, { kind: "home" }), { kind: "web", url: a });
  expect(new Set(another.tabs.map(tabKey)).size).toBe(2);
  expect(another.active).not.toBe(end.active);
  const sharedAddress = navigate(another, c);
  expect(open(sharedAddress, sharedAddress.tabs[0]).active).toBe(end.active);
  expect(open(sharedAddress, sharedAddress.tabs[1]).active).toBe(another.active);
  const back = history(sharedAddress, -1);
  expect(back.tabs[0]).toBe(end.tabs[0]);
  expect(back.tabs[1]).toMatchObject({ url: a, back: [], forward: [c] });
  const closed = workspaceTabs(back, { type: "close", key: end.active });
  expect(navigate(closed, b, end.active)).toBe(closed);
});

test("web navigation stays scoped to the target even if another tab is selected, with bounded stacks", () => {
  const start = open(initialTabs, { kind: "web", url: a });
  let current = open(start, { kind: "files" });
  expect(navigate(current, a)).toBe(current);
  for (let i = 1; i <= 30; i++) current = navigate(current, a + i, start.active);
  expect(current.active).toBe("files");
  expect(current.tabs[0]).toMatchObject({ url: a + "30", back: Array.from({ length: 25 }, (_, i) => a + (i + 5)) });
  for (let i = 0; i < 25; i++) current = history(current, -1, start.active);
  expect(current.tabs[0]).toMatchObject({ url: a + "5", back: [] });
  expect(history(current, -1, start.active)).toBe(current);
});
