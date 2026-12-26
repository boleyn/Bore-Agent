import type { SideChatThread } from "../types/selectionChat";

type ThreadKey = Pick<SideChatThread, "token" | "chatId" | "id">;
type SideChatSession = {
  activeThreadId: string | null;
  pendingQuote: string | null;
  isOpen: boolean;
  threads: SideChatThread[];
};

const sessionKey = (token: string, chatId: string) => "bore:side-chat:" + JSON.stringify([token, chatId]);
const draftKey = ({ token, chatId, id }: ThreadKey) => "bore:side-draft:" + JSON.stringify([token, chatId, id]);

export function readSideDraft(thread: ThreadKey) {
  try { return sessionStorage.getItem(draftKey(thread)) ?? ""; }
  catch { return ""; }
}

export function writeSideDraft(thread: ThreadKey, text: string) {
  try {
    if (text) sessionStorage.setItem(draftKey(thread), text);
    else sessionStorage.removeItem(draftKey(thread));
  } catch { /* Keep the composer usable when storage is blocked or full. */ }
}

// Only local, unsent threads need reconstruction. Messages are loaded from
// the authenticated history endpoint so a deleted conversation stays deleted.
export function saveSideChatSession(token: string, chatId: string, state: SideChatSession) {
  if (!token) return;
  try {
    const key = sessionKey(token, chatId);
    const { activeThreadId, pendingQuote, isOpen, threads } = state;
    if (!activeThreadId) return sessionStorage.removeItem(key);
    const drafts = threads
      .filter(t => !t.messages.length && (t.id === activeThreadId || t.quoteText || readSideDraft(t)))
      .map(({ id, title, sourceMessageId, quoteText, createdAt }) =>
        ({ id, title, sourceMessageId, quoteText, createdAt }));
    sessionStorage.setItem(key, JSON.stringify({ activeThreadId, pendingQuote, isOpen, drafts }));
  } catch { /* Storage is optional. */ }
}

const validId = (input: unknown): input is string =>
  typeof input === "string" && /^[a-zA-Z0-9_-]{1,128}$/.test(input);

export function restoreSideChatSession(token: string, chatId: string): SideChatSession {
  const empty = { activeThreadId: null, pendingQuote: null, isOpen: false, threads: [] };
  if (!token) return empty;
  try {
    const stored = JSON.parse(sessionStorage.getItem(sessionKey(token, chatId)) ?? "null");
    if (!validId(stored?.activeThreadId) || !Array.isArray(stored.drafts)) return empty;
    const drafts = new Map<string, SideChatThread>();
    for (const draft of stored.drafts) {
      if (!validId(draft?.id) || typeof draft.title !== "string" ||
          typeof draft.quoteText !== "string" || typeof draft.createdAt !== "string") continue;
      drafts.set(draft.id, {
        id: draft.id, token, chatId, title: draft.title, quoteText: draft.quoteText, messages: [],
        createdAt: draft.createdAt, updatedAt: draft.createdAt,
        ...(validId(draft.sourceMessageId) ? { sourceMessageId: draft.sourceMessageId } : {}),
      });
    }
    return {
      activeThreadId: stored.activeThreadId,
      pendingQuote: typeof stored.pendingQuote === "string" ? stored.pendingQuote : null,
      isOpen: stored.isOpen === true,
      threads: Array.from(drafts.values()),
    };
  } catch { return empty; }
}
