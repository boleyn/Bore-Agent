import type { Terminal } from "@xterm/xterm";
import { withAuthHeaders } from "@features/auth/client/authClient";

export type TerminalUpdates = {
  files?: Record<string, { code: string }>;
  removed?: string[];
  warning?: string;
};

type Callbacks = {
  ready: () => void;
  recovering?: () => void;
  disconnected: (message: string) => void;
  updated: (changes: TerminalUpdates) => void;
};

// Only the project token goes over the wire. The device ID scopes the
// browser's saved handle, never selects a host on the server.
export type TerminalTarget = { token: string; tabId: string; deviceId?: string };
type Link = { sessionId: string; cols: number; rows: number };
type Output = { data: string; cursor: number; exited: boolean };
const linkKey = ({ token, tabId, deviceId }: TerminalTarget) =>
  "bore:pty:" + JSON.stringify(deviceId ? [token, tabId, deviceId] : [token, tabId]);
const fallback = new Map<string, Link>();

// Only the handle and size belong in this browser tab. Output stays with the
// authenticated server session, including while a replacement page loads.
export function savedTerminal(target: TerminalTarget): Link | undefined {
  const key = linkKey(target);
  try {
    const link = JSON.parse(sessionStorage.getItem(key) ?? "null");
    if (typeof link?.sessionId === "string" && /^[0-9a-f-]{36}$/i.test(link.sessionId)
      && Number.isInteger(link.cols) && link.cols >= 2 && link.cols <= 1000
      && Number.isInteger(link.rows) && link.rows >= 1 && link.rows <= 500) return link;
  } catch { /* A restricted browser may block sessionStorage. */ }
  return fallback.get(key);
}

function remember(target: TerminalTarget, link?: Link) {
  const key = linkKey(target);
  try {
    if (link) sessionStorage.setItem(key, JSON.stringify(link));
    else sessionStorage.removeItem(key);
    fallback.delete(key);
  } catch {
    if (link) fallback.set(key, link);
    else fallback.delete(key);
  }
}

class SessionExpired extends Error {}
class Interrupted extends Error {}

// A sleeping Mac or a backgrounded browser can lose the HTTP poll even if
// the shell is alive. Wake the retry early on a network or visibility change.
function waitToRetry(ms: number, signal: AbortSignal) {
  return new Promise<void>(resolve => {
    const timer = setTimeout(finish, ms);
    function finish() {
      clearTimeout(timer);
      signal.removeEventListener("abort", finish);
      if (typeof window !== "undefined") {
        window.removeEventListener("online", finish);
        document.removeEventListener("visibilitychange", visible);
      }
      resolve();
    }
    function visible() { if (!document.hidden) finish(); }
    signal.addEventListener("abort", finish, { once: true });
    if (typeof window !== "undefined") {
      window.addEventListener("online", finish);
      document.addEventListener("visibilitychange", visible);
    }
  });
}

async function post<T>(token: string, payload: Record<string, unknown>, signal?: AbortSignal): Promise<T> {
  // The device RPC deadline is 20s. A stalled connection must not leave
  // stdin accepting more keys indefinitely.
  const timeout = AbortSignal.timeout(30_000);
  const response = await fetch("/api/core/sandbox/terminal", {
    method: "POST",
    headers: withAuthHeaders({ "Content-Type": "application/json", "x-project-token": token }),
    body: JSON.stringify(payload),
    keepalive: payload.op === "close",
    signal: signal ? AbortSignal.any([signal, timeout]) : timeout,
  }).catch(error => {
    if (signal?.aborted) throw error;
    throw new Interrupted("终端连接中断");
  });
  if (response.status === 404) throw new SessionExpired("终端会话已结束");
  if (!response.ok) {
    const body = await response.json().catch(() => null);
    const message = body?.error || "终端连接中断";
    if (response.status >= 500) throw new Interrupted(message);
    throw new Error(message);
  }
  return response.json().catch(() => { throw new Interrupted("终端连接中断"); });
}

// Only an explicit tab close or an exited shell should end the PTY.
export async function closeTerminal(target: TerminalTarget): Promise<TerminalUpdates> {
  const link = savedTerminal(target);
  remember(target);
  if (!link) return {};
  try {
    return await post(target.token, { op: "close", sessionId: link.sessionId });
  } catch (error) {
    if (error instanceof SessionExpired) return {};
    throw error;
  }
}

export function connectTerminal(terminal: Terminal, target: TerminalTarget, events: Callbacks, replaceExpired = false) {
  const { token, deviceId } = target;
  const lifecycle = new AbortController();
  const { signal } = lifecycle;
  const previous = savedTerminal(target);
  let sessionId = previous?.sessionId;
  const encoder = new TextEncoder();
  let resizeTimer: ReturnType<typeof setTimeout>;
  let syncTimer: ReturnType<typeof setTimeout>;
  let firstPrompt = true;
  let pendingSync = false;
  let syncing = false;
  let writing = false;
  const input: Uint8Array[] = [];

  function request<T = void>(op: string, payload: Record<string, unknown> = {}) {
    return post<T>(token, { op, sessionId, ...payload }, signal);
  }

  function detach() {
    terminal.options.disableStdin = true;
    lifecycle.abort();
    clearTimeout(resizeTimer);
    clearTimeout(syncTimer);
    input.length = 0;
  }

  function disconnect(reason: unknown) {
    if (signal.aborted) return;
    detach();
    if (reason === null || reason instanceof SessionExpired) {
      void closeTerminal(target).then(events.updated).catch(() => {});
    }
    events.disconnected(reason instanceof TypeError ? "终端连接中断"
      : reason instanceof Error ? reason.message : "终端会话已结束");
  }

  async function render(data: string) {
    if (!data) return;
    // xterm decodes UTF-8 across chunks, even when a character splits mid-read.
    const bytes = Uint8Array.from(atob(data), c => c.charCodeAt(0));
    await new Promise<void>(resolve => terminal.write(bytes, resolve));
  }

  // Retries are restricted to the original handle and idempotent operations.
  // Never resend a write whose delivery is uncertain, even after reconnect.
  async function restore<T>(reason: unknown, probe: () => Promise<T>): Promise<T> {
    if (!(reason instanceof Interrupted) || signal.aborted || writing) throw reason;
    terminal.options.disableStdin = true;
    clearTimeout(resizeTimer);
    events.recovering?.();
    for (const delay of [300, 900, 2000, 4000, 8000]) {
      await waitToRetry(delay, signal);
      signal.throwIfAborted();
      try {
        return await probe();
      } catch (err) {
        if (!(err instanceof Interrupted) || signal.aborted) throw err;
        reason = err;
      }
    }
    throw reason;
  }

  async function read() {
    const size = { cols: terminal.cols, rows: terminal.rows };
    let cursor = 0;
    if (previous) {
      const resume = () => request<Output>("resume", size);
      let replay: Output | undefined;
      try {
        replay = await resume().catch(error => restore(error, resume));
      } catch (error) {
        if (!replaceExpired || !(error instanceof SessionExpired)) throw error;
      }
      if (signal.aborted) return;
      if (!replay || (replay.exited && replaceExpired)) {
        // A single explicit reconnect may replace an expired shell. A
        // background retry must never open another one on its own.
        if (replay) void closeTerminal(target).then(events.updated).catch(() => {});
        else remember(target);
        sessionId = undefined;
      } else {
        // No input, automatic terminal replies or prompt hooks during replay.
        await render(replay.data);
        if (signal.aborted) return;
        if (replay.exited) return disconnect(null);
        cursor = replay.cursor;
        firstPrompt = !cursor;
      }
    }
    if (!sessionId) {
      const opened = await post<{ sessionId: string }>(token, { op: "open", ...size });
      if (signal.aborted) {
        await post(token, { op: "close", sessionId: opened.sessionId });
        return;
      }
      sessionId = opened.sessionId;
    }
    if (!sessionId) throw new Error("终端会话不可用");
    remember(target, { ...size, sessionId });
    if (terminal.cols !== size.cols || terminal.rows !== size.rows) {
      await resize(terminal.cols, terminal.rows);
    }
    if (signal.aborted) return;
    terminal.options.disableStdin = false;
    events.ready();
    if (previous?.sessionId === sessionId) void sync();
    while (!signal.aborted) {
      let chunk: Output;
      try {
        chunk = await request<Output>("read", { cursor });
      } catch (error) {
        // A resize checks the same live shell immediately. The next read
        // continues at the last rendered byte without clearing scrollback.
        await restore(error, () => resize(terminal.cols, terminal.rows));
        if (signal.aborted) return;
        terminal.options.disableStdin = false;
        events.ready();
        continue;
      }
      if (signal.aborted) return;
      await render(chunk.data);
      if (chunk.exited) return disconnect(null);
      cursor = chunk.cursor;
    }
  }

  async function resize(cols: number, rows: number) {
    if (!sessionId) return;
    remember(target, { cols, rows, sessionId });
    await request("resize", { cols, rows });
  }

  // Only one write in flight. Coalesce keystrokes received while the last
  // request was in transit and split large pastes without altering bytes.
  async function flush() {
    if (writing || !sessionId || signal.aborted) return;
    writing = true;
    try {
      while (input.length && !signal.aborted) {
        const batch = input.splice(0);
        const bytes = new Uint8Array(batch.reduce((n, part) => n + part.length, 0));
        let offset = 0;
        for (const part of batch) {
          bytes.set(part, offset);
          offset += part.length;
        }
        for (let i = 0; i < bytes.length && !signal.aborted; i += 8192) {
          await request("write", { data: btoa(String.fromCharCode(...bytes.subarray(i, i + 8192))) });
        }
      }
    } finally {
      writing = false;
    }
  }

  async function sync() {
    // Local shells edit the actual worktree, with no cloud checkpoint.
    if (deviceId) return;
    pendingSync = true;
    if (syncing || signal.aborted) return;
    syncing = true;
    try {
      while (pendingSync && !signal.aborted) {
        pendingSync = false;
        const changes = await request<TerminalUpdates>("sync");
        if (!signal.aborted) events.updated(changes);
      }
    } catch {
      if (!signal.aborted) events.updated({ warning: "暂时无法同步项目文件" });
    } finally {
      syncing = false;
    }
  }

  terminal.onData(data => {
    if (signal.aborted || terminal.options.disableStdin) return;
    input.push(encoder.encode(data));
    void flush().catch(disconnect);
  });
  terminal.onBinary(data => {
    if (signal.aborted || terminal.options.disableStdin) return;
    input.push(Uint8Array.from(data, c => c.charCodeAt(0)));
    void flush().catch(disconnect);
  });
  terminal.onResize(({ cols, rows }) => {
    if (signal.aborted || terminal.options.disableStdin) return;
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(() => void resize(cols, rows).catch(disconnect), 70);
  });
  terminal.parser.registerOscHandler(133, data => {
    if (data !== "A" || signal.aborted || terminal.options.disableStdin) return false;
    if (!firstPrompt) {
      clearTimeout(syncTimer);
      syncTimer = setTimeout(() => void sync(), 200);
    }
    firstPrompt = false;
    return true;
  });
  void read().catch(disconnect);
  return detach;
}
