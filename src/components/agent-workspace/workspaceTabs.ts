import { parseWorkspaceUrl } from "./workspaceSearch";

export type WorkspaceTab =
  | { kind: "home"; query?: string }
  | { kind: "chat" | "files" }
  | { kind: "pages"; id: string; title?: string }
  | { kind: "terminal"; id: string; title?: string }
  | { kind: "file"; path: string; version?: string; archived?: true }
  | { kind: "web"; url: string; id?: string; back?: string[]; forward?: string[] };

type WebTab = Extract<WorkspaceTab, { kind: "web" }>;
const historyLimit = 25;

export const tabKey = (tab: WorkspaceTab) => {
  if (tab.kind === "terminal" || tab.kind === "pages") return tab.kind + ":" + tab.id;
  if (tab.kind === "file") return "file:" + tab.path;
  if (tab.kind === "web") return "web:" + (tab.id ?? tab.url);
  return tab.kind;
};

export type WorkspaceTabs = {
  tabs: WorkspaceTab[];
  active: string;
  visible?: boolean;
};

export const initialTabs: WorkspaceTabs = { tabs: [{ kind: "home" }], active: "home" };

export const workspaceTabsKey = (token: string, chatId?: string) =>
  "bore:workspace-tabs:" + JSON.stringify([token, chatId]);

const oldTabsKey = (key: string) => key.replace(/^bore:workspace-tabs:/, "bore:workspace-terminals:");

function tabTitle(title: unknown) {
  if (typeof title !== "string") return;
  return title.replace(/[\p{Cc}\u202a-\u202e\u2066-\u2069]/gu, "").trim().slice(0, 100) || undefined;
}

export function workspaceWebUrl(value: unknown): string | undefined {
  const origin = globalThis.location?.origin;
  if (origin && value === "/login") return origin + "/login";
  if (typeof value !== "string" || value.length > 8192 || !/^https?:\/\//i.test(value)) return;
  const url = parseWorkspaceUrl(value);
  if (url && (new URL(url).origin !== origin || url === origin + "/login")) return url;
}

function checkedHistory(values: unknown, current: string) {
  if (!Array.isArray(values)) return;
  const stack: string[] = [];
  for (const value of values.slice(-historyLimit).reverse()) {
    const url = workspaceWebUrl(value);
    if (url && url !== (stack[0] ?? current)) stack.unshift(url);
  }
  return stack;
}

function checkedWeb(tab: Partial<WebTab>): WebTab | undefined {
  const url = workspaceWebUrl(tab.url);
  if (!url) return;
  const web: WebTab = { kind: "web", url };
  if (tab.id !== undefined) {
    if (typeof tab.id !== "string") return;
    const prefix = tab.id.match(/^[1-9]\d{0,5}:/)?.[0] ?? "";
    const initial = workspaceWebUrl(tab.id.slice(prefix.length));
    if (!initial) return;
    web.id = prefix + initial;
  }
  if (tab.back) web.back = checkedHistory(tab.back, url);
  if (tab.forward) web.forward = checkedHistory(tab.forward, url);
  return web;
}

function webTarget(tabs: WorkspaceTab[], request: WebTab): WebTab | undefined {
  const web = checkedWeb(request);
  if (!web) return;
  const websites = tabs.filter(tab => tab.kind === "web");
  const existing = websites.find(tab => tabKey(tab) === tabKey(web));
  // A recent item can be an old snapshot of a live tab. Focus it without
  // overwriting the page or the navigation stacks it now owns.
  if (existing && (web.id || existing.url === web.url)) return existing;
  const sameUrl = websites.find(tab => tab.url === web.url);
  if (sameUrl) return sameUrl;
  // Another tab may still own this starting URL after navigating elsewhere.
  if (existing) {
    const keys = new Set(websites.map(tabKey));
    let n = 1;
    do { web.id = n++ + ":" + web.url; } while (keys.has(tabKey(web)));
  }
  return web;
}

// Rebuild only tab descriptors. Never merge arbitrary browser storage into
// the workspace or let it restore an embedded copy of this application.
function checkedTab(input: unknown): WorkspaceTab | undefined {
  if (!input || typeof input !== "object") return;
  const tab = input as Partial<WorkspaceTab>;
  switch (tab.kind) {
    case "chat": case "files":
      return { kind: tab.kind };
    case "home":
      return typeof tab.query === "string" && tab.query
        ? { kind: "home", query: tab.query.slice(0, 8192) } : { kind: "home" };
    case "pages": case "terminal": {
      // Earlier workspaces had a single pages tab with no ID.
      const id = tab.kind === "pages" && tab.id === undefined ? "legacy" : tab.id;
      if (typeof id !== "string" || !/^[a-zA-Z0-9_-]{1,64}$/.test(id)) return;
      return { kind: tab.kind, id, title: tabTitle(tab.title) };
    }
    case "file": {
      const { path, version } = tab;
      if (typeof path !== "string" || !path || path.length > 4096 || path.includes("\0") ||
          path.includes("\\") || path.split("/").includes("..")) return;
      if (version !== undefined && (typeof version !== "string" || !/^[a-zA-Z0-9_-]{1,128}$/.test(version))) return;
      if (!version && tab.archived === true) return { kind: "file", path, archived: true };
      return { kind: "file", path, version };
    }
    case "web":
      return checkedWeb(tab);
  }
}

function checkedTabs(input: WorkspaceTabs): WorkspaceTabs | undefined {
  if (!Array.isArray(input?.tabs)) return;
  const tabs: WorkspaceTab[] = [];
  const keys = new Set<string>();
  let active: string | undefined;
  let terminals = 0;
  for (const item of input.tabs) {
    const tab = checkedTab(item);
    if (!tab) continue;
    const key = tabKey(tab);
    if (keys.has(key)) continue;
    if (tab.kind === "terminal" && ++terminals > 3) continue;
    const savedKey = item.kind === "pages" && item.id === undefined ? "pages" : tabKey(item);
    if (savedKey === input.active) active = key;
    keys.add(key);
    tabs.push(tab);
  }
  if (!tabs.length) return;
  return { tabs, active: active ?? tabKey(tabs[0]), visible: typeof input.visible === "boolean" ? input.visible : undefined };
}

export function saveWorkspaceTabs(key: string, state: WorkspaceTabs) {
  try {
    const saved = checkedTabs(state);
    if (saved) sessionStorage.setItem(key, JSON.stringify(saved));
    else sessionStorage.removeItem(key);
    if (oldTabsKey(key) !== key) sessionStorage.removeItem(oldTabsKey(key));
  } catch {
    // Tabs still work if the browser disallows session storage.
  }
}

export function loadWorkspaceTabs(key: string): WorkspaceTabs | undefined {
  try {
    const stored = sessionStorage.getItem(key);
    if (stored !== null) return checkedTabs(JSON.parse(stored));
    // The old snapshot contained only terminals and omitted the launcher.
    const old = JSON.parse(sessionStorage.getItem(oldTabsKey(key)) ?? "null");
    if (!Array.isArray(old?.terminals)) return;
    const tabs: WorkspaceTab[] = old.terminals.map(({ id, title }: { id: string; title?: string }) =>
      ({ kind: "terminal", id, title }));
    const active = old.active ? "terminal:" + old.active : "home";
    if (active === "home") tabs.push({ kind: "home" });
    return checkedTabs({ tabs, active, visible: old.visible });
  } catch {
    return undefined;
  }
}

export type TabAction =
  | { type: "open"; tab: WorkspaceTab }
  | { type: "close"; key: string }
  | { type: "visibility"; visible: boolean }
  | { type: "terminalTitle"; id: string; title: string }
  | { type: "pageTitle"; id: string; title: string }
  | { type: "navigate"; key: string; url: string }
  | { type: "history"; key: string; delta: 1 | -1 }
  | { type: "reset"; restored?: WorkspaceTabs };

export function workspaceTabs(state: WorkspaceTabs, action: TabAction): WorkspaceTabs {
  switch (action.type) {
    case "reset":
      return action.restored ?? { ...initialTabs, visible: state.visible === false ? false : undefined };
    case "terminalTitle": case "pageTitle": {
      const kind = action.type === "pageTitle" ? "pages" : "terminal";
      const tab = state.tabs.find(item => item.kind === kind && item.id === action.id);
      const title = tabTitle(action.title);
      if (tab?.kind !== kind || tab.title === title) return state;
      return { ...state, tabs: state.tabs.map(item => item === tab ? { ...tab, title } : item) };
    }
    case "visibility":
      return { ...state, visible: action.visible };
    case "navigate": case "history": {
      const tab = state.tabs.find(item => tabKey(item) === action.key);
      if (tab?.kind !== "web") return state;
      const { back = [], forward = [] } = tab;
      const previous = action.type === "history" && action.delta === -1;
      const url = workspaceWebUrl(action.type === "navigate" ? action.url : (previous ? back : forward).at(-1));
      if (!url || url === tab.url) return state;
      const next: WebTab = {
        kind: "web", id: tab.id ?? tab.url, url,
        back: previous ? back.slice(0, -1) : [...back, tab.url].slice(-historyLimit),
        forward: action.type === "navigate" ? [] :
          previous ? [...forward, tab.url].slice(-historyLimit) : forward.slice(0, -1),
      };
      return { ...state, tabs: state.tabs.map(item => item === tab ? next : item) };
    }
    case "open": {
      const tab = action.tab.kind === "web" ? webTarget(state.tabs, action.tab) : action.tab;
      if (!tab) return state;
      const active = tabKey(tab);
      const tabs = [...state.tabs];
      const index = tabs.findIndex(tab => tabKey(tab) === active);
      // A blank tab becomes its destination. Switching to an existing tab
      // preserves the launcher and never creates a duplicate.
      if (index >= 0) tabs[index] = tab;
      else if (state.active === "home") tabs[tabs.findIndex(tab => tab.kind === "home")] = tab;
      else tabs.push(tab);
      return { tabs, active, visible: true };
    }
    case "close": {
      const index = state.tabs.findIndex(tab => tabKey(tab) === action.key);
      if (index === -1) return state;
      const tabs = state.tabs.filter(tab => tabKey(tab) !== action.key);
      if (!tabs.length) return { ...initialTabs, visible: false };
      const active = state.active === action.key ? tabKey(tabs[index] ?? tabs[index - 1]) : state.active;
      return { ...state, tabs, active };
    }
  }
}
