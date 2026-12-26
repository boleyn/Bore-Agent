import { afterEach, beforeEach, expect, test } from "bun:test";
import type { LibraryFile } from "@/types/library";
import type { PageDraft } from "./LibraryPageEditor";
import { WorkspaceDocument, pageUrl, conflictMessage, type PageApi } from "./workspacePageState";

const original = Object.getOwnPropertyDescriptor(globalThis, "sessionStorage");
const storage = new Map<string, string>();
const page: LibraryFile = {
  id: "页面 / 1", name: "初稿", kind: "页面", time: "", path: "", token: "", project: "", chatId: "", conversation: "",
};
const draft = { name: "新标题", body: "未保存的正文", revision: 3 };
const key = "project/chat:page:example";

beforeEach(() => {
  storage.clear();
  Object.defineProperty(globalThis, "sessionStorage", { configurable: true, value: {
    getItem: (key: string) => storage.get(key) ?? null,
    setItem: (key: string, value: string) => storage.set(key, value),
    removeItem: (key: string) => storage.delete(key),
  } });
});

afterEach(() => {
  if (original) Object.defineProperty(globalThis, "sessionStorage", original);
  else Reflect.deleteProperty(globalThis, "sessionStorage");
});

function fixture(overrides: Partial<PageApi> = {}) {
  const calls: string[] = [];
  const saved: Array<PageDraft & { id?: string }> = [];
  const api: PageApi = {
    list: async () => { calls.push("list"); return [page]; },
    load: async id => { calls.push("load " + id); return { name: page.name, body: "正文", revision: 3 }; },
    save: async (id, content) => {
      saved.push({ id, ...content });
      return { id: id ?? "new-id", revision: id ? content.revision + 1 : 0 };
    },
    ...overrides,
  };
  return { api, calls, saved, doc: new WorkspaceDocument(api, key) };
}

const tick = () => new Promise(resolve => setTimeout(resolve, 0));

test("opening or closing a blank tab performs no requests; first edits save once without changing editor key", async () => {
  const { calls, saved, doc } = fixture();
  doc.start()();
  expect(doc.snapshot().ready).toBe(true);
  await doc.save();
  expect(calls).toEqual([]);
  expect(saved).toEqual([]);
  const stop = doc.start();
  const original = doc.snapshot().documentKey;
  doc.edit({ body: "Markdown" });
  expect(doc.snapshot().dirty).toBe(true);
  await new Promise(resolve => setTimeout(resolve, 850));
  expect(saved).toEqual([{ id: undefined, name: "无标题页", body: "Markdown", revision: 0 }]);
  expect(doc.snapshot().dirty).toBe(false);
  expect(doc.snapshot().documentKey).toBe(original);
  expect(storage.size).toBe(1);
  doc.edit({ title: "标题" });
  await Promise.all([doc.save(), doc.save()]);
  expect(saved[1]).toEqual({ id: "new-id", name: "标题", body: "Markdown", revision: 0 });
  expect(saved).toHaveLength(2);
  expect(doc.snapshot().documentKey).toBe(original);
  stop();
});

test("edits during a pending creation use the returned ID and revision before switching documents", async () => {
  const { api, saved, doc } = fixture();
  let finish!: () => void;
  const first = new Promise<void>(resolve => { finish = resolve; });
  const save = api.save;
  api.save = async (id, draft) => {
    if (!id) await first;
    return save(id, draft);
  };
  doc.edit({ title: "草稿" });
  const pending = doc.save();
  doc.edit({ body: "继续写" });
  const switching = doc.openPage(page.id);
  expect(doc.snapshot().saving).toBe(true);
  expect(doc.snapshot().body).toBe("继续写");
  finish();
  await Promise.all([pending, switching]);
  expect(saved).toEqual([
    { id: undefined, name: "草稿", body: "", revision: 0 },
    { id: "new-id", name: "草稿", body: "继续写", revision: 0 },
  ]);
  expect(doc.snapshot().documentKey).toBe(page.id);
  expect(doc.snapshot().body).toBe("正文");
  doc.edit({ title: "我的标题" });
  await doc.save();
  expect(saved[2]).toEqual({ id: page.id, name: "我的标题", body: "正文", revision: 3 });
});

test("a draft survives refresh in this tab only; a failed save cannot replace it with a different page", async () => {
  const { doc, api, saved } = fixture();
  doc.edit({ title: draft.name, body: draft.body });
  const reloaded = new WorkspaceDocument(api, key);
  expect(reloaded.snapshot().title).toBe(draft.name);
  expect(reloaded.snapshot().body).toBe(draft.body);
  expect(new WorkspaceDocument(api, key + "2").snapshot().body).toBe("");
  const save = api.save;
  api.save = async () => { throw new Error("offline"); };
  await doc.openPage(page.id);
  expect(doc.snapshot().dirty).toBe(true);
  expect(doc.snapshot().body).toBe(draft.body);
  expect(doc.snapshot().error).toBeTruthy();
  api.save = save;
  doc.retry();
  await tick();
  expect(saved).toHaveLength(1);
  expect(doc.snapshot().dirty).toBe(false);
  expect(doc.snapshot().error).toBe("");
});

test("load only a still valid personal page; recover legacy title and revision conflict as an explicit copy", async () => {
  storage.set(key + ":pages", JSON.stringify({ title: "旧页面名称" }));
  const { api, saved } = fixture();
  expect(new WorkspaceDocument(api, key).snapshot().title).toBe("旧页面名称");
  storage.set(key + ":pages", JSON.stringify({ id: page.id }));
  storage.set(key + ":pages:" + pageUrl(page.id), JSON.stringify(draft));
  for (const files of [[], [{ ...page, deleted: true }], [{ ...page, shareId: "share" }]]) {
    const { doc, calls } = fixture({ list: async () => files });
    const stop = doc.start();
    await tick();
    expect(calls).toEqual([]);
    expect(doc.snapshot().error).toBeTruthy();
    expect(doc.snapshot().body).toBe("");
    stop();
  }
  api.load = async () => ({ ...draft, revision: 4, body: "其他人已修改" });
  const restored = new WorkspaceDocument(api, key);
  const stop = restored.start();
  await tick();
  expect(restored.snapshot().error).toBe(conflictMessage);
  expect(restored.snapshot().body).toBe(draft.body);
  await restored.save();
  expect(saved).toHaveLength(0);
  restored.retry();
  await tick();
  expect(saved).toEqual([{ ...draft, id: undefined, name: draft.name + " 副本" }]);
  expect(restored.snapshot().title).toBe(draft.name + " 副本");
  expect(restored.snapshot().dirty).toBe(false);
  expect(storage.size).toBe(1);
  stop();
});

test("refresh loads a valid saved document; a retry after a failed load uses the latest library list", async () => {
  storage.set(key + ":pages", JSON.stringify({ id: page.id }));
  const { api, doc, saved } = fixture({ list: async () => [{ ...page, deleted: true }] });
  const stop = doc.start();
  await tick();
  expect(doc.snapshot().error).toBeTruthy();
  api.list = async () => [page];
  doc.retry();
  await tick();
  expect(doc.snapshot().ready).toBe(true);
  expect(doc.snapshot().title).toBe(page.name);
  expect(doc.snapshot().body).toBe("正文");
  expect(doc.snapshot().dirty).toBe(false);
  await doc.save();
  expect(saved).toEqual([]);
  stop();
});

test("an interrupted first POST is not repeated on refresh or opening another page", async () => {
  storage.set(key + ":pages", JSON.stringify({ creating: true }));
  storage.set(key + ":pages:new", JSON.stringify({ ...draft, revision: 0 }));
  const { doc, saved } = fixture();
  const stop = doc.start();
  await doc.openPage(page.id);
  expect(saved).toEqual([]);
  expect(doc.snapshot().body).toBe(draft.body);
  expect(doc.snapshot().error).toContain("未确认");
  stop();
});

test("server-side conflicts never trigger an unconditional retry; save on close flushes ordinary edits", async () => {
  const { doc, api, saved } = fixture();
  const stop = doc.start();
  await doc.openPage(page.id);
  const save = api.save;
  api.save = async () => "conflict";
  doc.edit({ title: "本地版本" });
  await doc.save();
  expect(doc.snapshot().error).toBe(conflictMessage);
  api.save = save;
  doc.edit({ body: "本地修改" });
  stop();
  expect(saved).toEqual([]);
  const second = new WorkspaceDocument(api, "other");
  const close = second.start();
  second.edit({ title: "另一个标签" });
  close();
  await tick();
  expect(saved.map(page => page.name)).toEqual(["另一个标签"]);
});

test("malformed data and disabled storage keep the editor usable", async () => {
  storage.set(key + ":pages", "{");
  storage.set(key + ":pages:new", JSON.stringify({ ...draft, revision: -1 }));
  const { doc, api } = fixture();
  expect(doc.snapshot().dirty).toBe(false);
  Reflect.deleteProperty(globalThis, "sessionStorage");
  const memory = new Map();
  const current = new WorkspaceDocument(api, key, memory);
  current.edit({ body: "临时正文" });
  expect(new WorkspaceDocument(api, key, memory).snapshot().body).toBe("临时正文");
  expect(new WorkspaceDocument(api, key + "/other", memory).snapshot().body).toBe("");
  await current.save();
  expect(memory.size).toBe(0);
});
