import type { LibraryFile } from "@/types/library";
import type { PageDraft } from "./LibraryPageEditor";

export const pageUrl = (id: string) => "/api/library/pages?id=" + encodeURIComponent(id);
export const pageName = (title: string) => title.trim() || "无标题页";
export const conflictMessage = "原页面已有新版本。重试将草稿另存为副本。";

export type PageApi = {
  list(signal: AbortSignal): Promise<LibraryFile[]>;
  load(id: string, signal: AbortSignal): Promise<PageDraft>;
  save(id: string | undefined, draft: PageDraft): Promise<{ id: string; revision: number } | "conflict">;
};

function read(key?: string) {
  try {
    if (key) return JSON.parse(sessionStorage.getItem(key) ?? "null") as Record<string, unknown> | null;
  } catch { /* Ignore invalid or disabled storage. */ }
}

function write(key: string, value?: object) {
  try {
    if (value) sessionStorage.setItem(key, JSON.stringify(value));
    else sessionStorage.removeItem(key);
  } catch { /* Drafts are still available in memory. */ }
}

type Snapshot = {
  documentKey: string;
  title: string;
  body: string;
  ready: boolean;
  dirty: boolean;
  saving: boolean;
  error: string;
  pages: LibraryFile[];
};

// Each tab has an independent editor and one in-flight write at a time.
// The server ID can change on first save without remounting the editor.
export class WorkspaceDocument {
  private readonly key?: string;
  private readonly listeners = new Set<() => void>();
  private state: Snapshot;
  private id?: string;
  private revision = 0;
  private timer?: ReturnType<typeof setTimeout>;
  private lookup?: AbortController;
  private loadingList?: AbortController;
  private pending?: Promise<void>;
  private retryAction?: () => void;
  private edited = false;

  constructor(private api: PageApi, key?: string, private memory = new Map<string, PageDraft>()) {
    this.key = key && key + ":pages";
    const stored = read(this.key);
    if (typeof stored?.id === "string" && stored.id) this.id = stored.id;
    const blank = !this.id && this.draft();
    const title = typeof stored?.title === "string" ? stored.title.slice(0, 255) : "";
    this.state = {
      documentKey: key ?? "new", ready: !this.id, dirty: !!blank || (!this.id && !!title),
      title: blank ? blank.name : this.id ? "" : title, body: blank ? blank.body : "",
      saving: false, pages: [], error: "",
    };
    if (blank && stored?.creating)
      this.state.error = "上次创建结果未确认，请先检查资料空间。重试将创建新页面。";
  }

  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };
  snapshot = () => this.state;
  private update(changes: Partial<Snapshot>) {
    this.state = { ...this.state, ...changes };
    this.listeners.forEach(listener => listener());
  }

  private draftKey(id?: string) {
    return this.key + ":" + (id ? pageUrl(id) : "new");
  }

  private draft(id?: string) {
    if (!this.key) return;
    const key = this.draftKey(id);
    const { name, body, revision } = this.memory.get(key) ?? read(key) ?? {};
    if (typeof name === "string" && typeof body === "string" &&
        typeof revision === "number" && Number.isSafeInteger(revision) && revision >= 0)
      return { name, body, revision };
  }

  private remember(draft?: PageDraft, id = this.id) {
    if (!this.key) return;
    const key = this.draftKey(id);
    if (draft) this.memory.set(key, draft);
    else this.memory.delete(key);
    write(key, draft);
  }

  start = () => {
    if (this.id && !this.state.ready) void this.load(this.id);
    else if (this.state.dirty && !this.state.error && this.draft()) this.schedule();
    return () => {
      clearTimeout(this.timer);
      this.lookup?.abort();
      this.loadingList?.abort();
      // Closing the tab during the debounce interval should not strand edits.
      if (this.edited && !this.state.error) void this.save();
    };
  };

  private async list(signal: AbortSignal) {
    const files = await this.api.list(signal);
    signal.throwIfAborted();
    const pages = files.filter(item => item.kind === "页面" && !item.shareId && !item.deleted)
      .sort((a, b) => b.time.localeCompare(a.time));
    this.update({ pages });
    return pages;
  }

  refreshPages = async () => {
    this.loadingList?.abort();
    const { signal } = this.loadingList = new AbortController();
    try {
      await this.list(signal);
      if (this.retryAction === this.refreshPages) this.clearError();
    } catch {
      if (!signal.aborted && !this.state.error) {
        this.retryAction = this.refreshPages;
        this.update({ error: "无法读取资料空间，请重试。" });
      }
    }
  };

  openPage = async (id: string) => {
    if ((!this.state.ready && !this.retryAction) || id === this.id) return;
    if (this.state.dirty && this.state.error && !this.retryAction) return;
    if (this.state.dirty) await this.save();
    if (this.state.dirty || !this.state.ready) return;
    await this.load(id);
  };

  private async load(id: string) {
    this.lookup?.abort();
    const { signal } = this.lookup = new AbortController();
    this.retryAction = undefined;
    this.update({ ready: false, error: "" });
    try {
      const pages = this.state.pages.some(page => page.id === id) ? this.state.pages : await this.list(signal);
      if (!pages.some(page => page.id === id)) throw new Error("unavailable");
      const current = await this.api.load(id, signal);
      signal.throwIfAborted();
      const draft = this.draft(id);
      const dirty = !!draft && (draft.body !== current.body || pageName(draft.name) !== current.name);
      const conflict = dirty && draft?.revision !== current.revision;
      this.id = id;
      this.revision = dirty && draft ? draft.revision : current.revision;
      this.edited = false;
      this.update({
        documentKey: id, title: draft?.name ?? current.name, body: draft?.body ?? current.body,
        ready: true, dirty, error: conflict ? conflictMessage : "",
      });
      if (this.key) write(this.key, { id });
      if (!dirty) this.remember();
      else if (!conflict) this.schedule();
    } catch {
      if (signal.aborted) return;
      this.retryAction = () => { void this.load(id); };
      this.update({ ready: this.id !== id, error: "页面无法打开，请确认仍有访问权限后重试。" });
    }
  }

  private clearError() {
    this.retryAction = undefined;
    this.update({ error: "" });
  }

  private currentDraft() {
    return { name: this.state.title, body: this.state.body, revision: this.revision };
  }

  edit = (changes: { title?: string; body?: string }) => {
    const { title = this.state.title, body = this.state.body } = changes;
    if (!this.state.ready || (title === this.state.title && body === this.state.body)) return;
    this.edited = true;
    this.update({ title, body, dirty: true });
    this.remember(this.currentDraft());
    if (this.retryAction) this.clearError();
    if (!this.state.error) this.schedule();
  };

  private schedule() {
    clearTimeout(this.timer);
    this.timer = setTimeout(() => { void this.save(); }, 800);
  }

  retry = () => {
    if (this.retryAction) this.retryAction();
    else void this.save(this.state.error === conflictMessage);
  };

  save = (copy = false): Promise<void> => {
    clearTimeout(this.timer);
    if (this.pending) return this.pending;
    if (!this.state.ready || !this.state.dirty || (!copy && this.state.error === conflictMessage))
      return Promise.resolve();
    this.pending = this.submit(copy).finally(() => {
      this.pending = undefined;
      this.update({ saving: false });
    });
    return this.pending;
  };

  private async submit(copy: boolean) {
    this.retryAction = undefined;
    this.update({ saving: true, error: "" });
    try {
      while (this.state.dirty) {
        const sent = this.currentDraft();
        const name = pageName(sent.name);
        const savedName = copy ? Array.from(name).slice(0, 252).join("") + " 副本" : name;
        const destination = copy ? undefined : this.id;
        if (this.key && !destination) write(this.key, { id: this.id, creating: true });
        const result = await this.api.save(destination, { ...sent, name: savedName });
        if (result === "conflict") {
          this.update({ error: conflictMessage });
          return;
        }
        const dirty = sent.body !== this.state.body || sent.name !== this.state.title;
        this.remember();
        this.id = result.id;
        this.revision = result.revision;
        if (this.key) write(this.key, { id: this.id });
        if (copy && sent.name === this.state.title) this.update({ title: savedName });
        copy = false;
        this.update({ dirty });
        if (dirty) this.remember(this.currentDraft());
      }
    } catch {
      this.update({ error: copy ? conflictMessage : "保存失败，草稿已保留，请重试。" });
    }
  }
}
