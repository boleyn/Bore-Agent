import { afterEach, beforeEach, expect, test } from "bun:test";
import type { SideChatThread } from "../types/selectionChat";
import { readSideDraft, restoreSideChatSession, saveSideChatSession, writeSideDraft } from "./sideChatSession";

const previous = Object.getOwnPropertyDescriptor(globalThis, "sessionStorage");
const cache = new Map<string, string>();
beforeEach(() => {
  cache.clear();
  Object.defineProperty(globalThis, "sessionStorage", { configurable: true, value: {
    getItem: (key: string) => cache.get(key) ?? null,
    setItem: (key: string, value: string) => cache.set(key, value),
    removeItem: (key: string) => cache.delete(key),
  } });
});
afterEach(() => {
  if (previous) Object.defineProperty(globalThis, "sessionStorage", previous);
  else Reflect.deleteProperty(globalThis, "sessionStorage");
});

const empty: SideChatThread = {
  token: "p", chatId: "c", id: "draft", quoteText: "引用", sourceMessageId: "from",
  title: "草稿", messages: [], createdAt: "now", updatedAt: "now",
};
const existing: SideChatThread = {
  ...empty, id: "saved", messages: [{ id: "msg", createdAt: "now", role: "user", content: "serverSecret" }],
};

test("reopen a side-chat draft with its quote, source and unsent text in the same conversation only", () => {
  writeSideDraft(empty, "  未发送\n");
  const state = { activeThreadId: empty.id, isOpen: true, pendingQuote: "新引用", threads: [empty] };
  saveSideChatSession("p", "c", state);
  expect(restoreSideChatSession("p", "c")).toEqual(state);
  expect(readSideDraft(empty)).toBe("  未发送\n");
  expect(restoreSideChatSession("p", "different").threads).toEqual([]);
  expect(readSideDraft({ ...empty, token: "different" })).toBe("");
  expect(readSideDraft({ ...empty, chatId: "different" })).toBe("");
  writeSideDraft(empty, "");
  expect(readSideDraft(empty)).toBe("");
});

test("remember the selected server thread without caching messages or losing a separate draft", () => {
  const state = { activeThreadId: existing.id, isOpen: false, pendingQuote: null, threads: [existing, empty] };
  writeSideDraft(existing, "未发送的追问");
  writeSideDraft(empty, "另一个草稿");
  saveSideChatSession("p", "c", state);
  expect([...cache.values()].join("")).not.toContain("serverSecret");
  expect(restoreSideChatSession("p", "c")).toEqual({ ...state, threads: [empty] });
  expect(readSideDraft(existing)).toBe("未发送的追问");
  expect(readSideDraft(empty)).toBe("另一个草稿");
  saveSideChatSession("p", "c", { ...state, activeThreadId: null, threads: [] });
  expect(restoreSideChatSession("p", "c").activeThreadId).toBeNull();
});

test("ignore invalid side-chat cache", () => {
  saveSideChatSession("p", "c", { activeThreadId: empty.id, isOpen: true, pendingQuote: null, threads: [empty] });
  for (const key of cache.keys()) cache.set(key, "{bad-json");
  expect(restoreSideChatSession("p", "c")).toEqual({
    activeThreadId: null, threads: [], isOpen: false, pendingQuote: null,
  });
});
