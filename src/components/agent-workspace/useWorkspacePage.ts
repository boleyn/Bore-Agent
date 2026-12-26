import { useEffect, useMemo, useSyncExternalStore } from "react";
import { withAuthHeaders } from "@features/auth/client/authClient";
import { loadLibraryFiles, recordLibraryOpen } from "@features/chat/services/libraryAttachment";
import { httpPost } from "@features/chat/services/http";
import type { PageDraft } from "./LibraryPageEditor";
import { pageUrl, WorkspaceDocument, type PageApi } from "./workspacePageState";

const library: PageApi = {
  list: loadLibraryFiles,
  async load(id, signal) {
    const response = await fetch(pageUrl(id), { headers: withAuthHeaders(), signal });
    if (!response.ok) throw new Error();
    const { name, body, revision = 0 } = await response.json();
    if (typeof name !== "string" || typeof body !== "string" || !Number.isSafeInteger(revision) || revision < 0)
      throw new Error();
    return { name, body, revision };
  },
  async save(id, { name, body, revision }) {
    if (!id) {
      const created = await httpPost<{ id: string }>("/library/pages", { kind: "页面", name, body });
      if (!created?.id) throw new Error();
      return { id: created.id, revision: 0 };
    }
    const response = await fetch(pageUrl(id), {
      method: "PATCH", headers: withAuthHeaders({ "Content-Type": "application/json" }),
      body: JSON.stringify({ name, body, expectedRevision: revision }),
    });
    if (response.status === 409) {
      // A previous PATCH might have succeeded before its response was lost.
      const current = await response.json();
      if (current?.name === name && current.body === body && Number.isSafeInteger(current.revision))
        return { id, revision: current.revision };
      return "conflict";
    }
    if (!response.ok) throw new Error();
    const next = await response.json();
    if (!Number.isSafeInteger(next?.revision) || next.revision <= revision) throw new Error();
    return { id, revision: next.revision };
  },
};

type Options = { storageKey?: string; drafts?: Map<string, PageDraft>; active: boolean };

export function useWorkspacePage({ storageKey, drafts, active }: Options) {
  const page = useMemo(() => new WorkspaceDocument(library, storageKey, drafts), [storageKey, drafts]);
  const state = useSyncExternalStore(page.subscribe, page.snapshot, page.snapshot);
  useEffect(page.start, [page]);
  useEffect(() => {
    if (!active) return;
    const save = (event: KeyboardEvent) => {
      if (!(event.ctrlKey || event.metaKey) || event.key.toLowerCase() !== "s" ||
          event.isComposing || event.altKey || event.shiftKey) return;
      event.preventDefault();
      void page.save();
    };
    document.addEventListener("keydown", save, true);
    return () => document.removeEventListener("keydown", save, true);
  }, [active, page]);

  const actions = useMemo(() => ({
    edit: page.edit, save: () => { void page.save(); }, retry: page.retry, refreshPages: page.refreshPages,
    openPage: (id: string) => {
      void page.openPage(id).then(() => {
        if (page.snapshot().documentKey === id) recordLibraryOpen(id);
      });
    },
  }), [page]);
  return { ...state, ...actions };
}
