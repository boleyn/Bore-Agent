import { expect, test } from "bun:test";
import type { Terminal } from "@xterm/xterm";
import { closeTerminal, connectTerminal, savedTerminal, type TerminalTarget } from "./terminalSession";

function shell(target: TerminalTarget, manual = false) {
  let data: (s: string) => void;
  const output: string[] = [];
  const terminal = {
    cols: 114, rows: 39, options: { disableStdin: true },
    onData: (fn: typeof data) => { data = fn; },
    onResize() {}, onBinary() {}, parser: { registerOscHandler() {} },
    write(bytes: Uint8Array, done: () => void) {
      output.push(new TextDecoder().decode(bytes));
      data("automatic cursor position reply");
      done();
    },
  } as unknown as Terminal;
  const ready = Promise.withResolvers<void>();
  const disconnected = Promise.withResolvers<string>();
  const recovering = Promise.withResolvers<void>();
  const resumed = Promise.withResolvers<void>();
  let connected = false;
  const detach = connectTerminal(terminal, target, {
    ready: () => {
      if (connected) resumed.resolve();
      else ready.resolve();
      connected = true;
    },
    recovering: recovering.resolve,
    disconnected: disconnected.resolve, updated() {},
  }, manual);
  return {
    detach, output, ready: ready.promise, disconnected: disconnected.promise,
    recovering: recovering.promise, resumed: resumed.promise,
    write: (s: string) => data(s), options: terminal.options,
  };
}

for (const deviceId of [undefined, "mac"]) {
  test(`${deviceId ?? "cloud"} refresh resumes only this project's shell without replaying input`, async () => {
    const priorStorage = Object.getOwnPropertyDescriptor(globalThis, "sessionStorage");
    const priorFetch = globalThis.fetch;
    const cache = new Map<string, string>();
    const sessionId = crypto.randomUUID();
    const target = { token: "project", tabId: "a", deviceId };
    const requests: { op: string; sessionId?: string; cursor?: number }[] = [];
    Object.defineProperty(globalThis, "sessionStorage", { configurable: true, value: {
      getItem: (key: string) => cache.get(key) ?? null,
      setItem: (key: string, value: string) => cache.set(key, value),
      removeItem: (key: string) => cache.delete(key),
    } });
    const replay = Buffer.from("old prompt\r\n\x1b[6n");
    globalThis.fetch = (async (_url: string, init: RequestInit) => {
      const request = JSON.parse(String(init.body));
      requests.push(request);
      if (request.op === "open") return Response.json({ sessionId });
      if (request.op === "resume") return Response.json({ sessionId, cursor: replay.length, data: replay.toString("base64"), exited: false });
      if (request.op === "read") return new Promise<Response>((_, reject) => {
        init.signal?.addEventListener("abort", () => reject(new Error("unload")));
      });
      return Response.json({});
    }) as typeof fetch;
    try {
      const first = shell(target);
      await first.ready;
      first.detach();
      first.write("must not leak to a new shell");
      expect(savedTerminal(target)).toEqual({ sessionId, cols: 114, rows: 39 });
      expect(savedTerminal({ ...target, token: "other" })).toBeUndefined();
      expect(savedTerminal({ ...target, tabId: "b" })).toBeUndefined();
      expect(savedTerminal({ ...target, deviceId: deviceId ? undefined : "mac" })).toBeUndefined();
      expect(savedTerminal({ ...target, deviceId: "other" })).toBeUndefined();
      const second = shell(target);
      await second.ready;
      expect(second.output).toEqual([replay.toString()]);
      expect(requests[0]).toEqual({ op: "open", cols: 114, rows: 39 });
      expect(requests.map(r => r.op)).toEqual(deviceId
        ? ["open", "read", "resume", "read"]
        : ["open", "read", "resume", "sync", "read"]);
      expect(requests.at(-1)).toMatchObject({ cursor: replay.length, sessionId });
      expect([...cache.values()].join("")).not.toContain("old prompt");
      second.detach();
      await closeTerminal(target);
      expect(requests.at(-1)).toEqual({ op: "close", sessionId });
      expect(savedTerminal(target)).toBeUndefined();
    } finally {
      globalThis.fetch = priorFetch;
      if (priorStorage) Object.defineProperty(globalThis, "sessionStorage", priorStorage);
      else Reflect.deleteProperty(globalThis, "sessionStorage");
    }
  });
}

test("losing a local PTY drops queued input and requires explicit reconnect, with no cloud fallback", async () => {
  const priorFetch = globalThis.fetch;
  const target = { token: "local", tabId: "a", deviceId: "mac" };
  const requests: string[] = [];
  const pending = Promise.withResolvers<Response>();
  let online = true;
  globalThis.fetch = (async (_url: string, init: RequestInit) => {
    const { op } = JSON.parse(String(init.body));
    requests.push(op);
    if (op === "open") return online ? Response.json({ sessionId: crypto.randomUUID() })
      : Response.json({ error: "本地电脑离线" }, { status: 503 });
    if (op === "read") return pending.promise;
    if (op === "write") return Response.json({}, { status: 404 });
    return Response.json({});
  }) as typeof fetch;
  try {
    const first = shell(target);
    await first.ready;
    first.write("pwd\r");
    first.write("queued input");
    expect(await first.disconnected).toBe("终端会话已结束");
    expect(first.options.disableStdin).toBe(true);
    first.write("more input");
    expect(savedTerminal(target)).toBeUndefined();
    expect(requests).toEqual(["open", "read", "write", "close"]);
    online = false;
    expect(await shell(target).disconnected).toBe("本地电脑离线");
    expect(requests).toEqual(["open", "read", "write", "close", "open"]);
  } finally {
    pending.resolve(Response.json({}));
    globalThis.fetch = priorFetch;
  }
});

test("an interrupted long poll probes the same PTY and resumes at the last rendered byte", async () => {
  const before = globalThis.fetch;
  const target = { token: "drift", tabId: "a", deviceId: "mac" };
  const id = crypto.randomUUID();
  const requests: { op: string; sessionId?: string; cursor?: number; data?: string }[] = [];
  let count = 0;
  globalThis.fetch = (async (_url: string, init: RequestInit) => {
    const req = JSON.parse(String(init.body));
    requests.push(req);
    if (req.op === "open") return Response.json({ sessionId: id });
    if (req.op === "read") {
      if (++count === 1) return Response.json({ data: btoa("abc"), cursor: 3, exited: false });
      if (count === 2) throw new TypeError("connection lost");
      return new Promise<Response>(() => {});
    }
    return Response.json({});
  }) as typeof fetch;
  const live = shell(target);
  try {
    await live.recovering;
    expect(live.options.disableStdin).toBe(true);
    live.write("never send");
    await live.resumed;
    expect(live.options.disableStdin).toBe(false);
    expect(live.output).toEqual(["abc"]);
    expect(requests.at(-2)).toMatchObject({ op: "resize", sessionId: id });
    expect(requests.at(-1)).toMatchObject({ op: "read", cursor: 3, sessionId: id });
    live.write("pwd");
    expect(requests.at(-1)).toMatchObject({ op: "write", sessionId: id, data: btoa("pwd") });
    expect(requests.filter(r => r.op === "open")).toHaveLength(1);
    expect(requests.some(r => r.data === btoa("never send"))).toBe(false);
  } finally {
    live.detach();
    await closeTerminal(target);
    globalThis.fetch = before;
  }
});

test("a lost write is never retried and a single manual reconnect replaces an expired handle", async () => {
  const before = globalThis.fetch;
  const target = { token: "expired", tabId: "a", deviceId: "mac" };
  const ops: string[] = [];
  globalThis.fetch = (async (_url: string, init: RequestInit) => {
    const { op } = JSON.parse(String(init.body));
    ops.push(op);
    if (op === "open") return Response.json({ sessionId: crypto.randomUUID() });
    if (op === "read") return new Promise<Response>(() => {});
    if (op === "write") throw new TypeError("lost response");
    if (op === "resume") return Response.json({}, { status: 404 });
    return Response.json({});
  }) as typeof fetch;
  try {
    const first = shell(target);
    await first.ready;
    const old = savedTerminal(target)?.sessionId;
    first.write("pwd\r");
    first.write("queued\r");
    expect(await first.disconnected).toBe("终端连接中断");
    expect(first.options.disableStdin).toBe(true);
    const replacement = shell(target, true);
    await replacement.ready;
    expect(ops).toEqual(["open", "read", "write", "resume", "open", "read"]);
    expect(savedTerminal(target)?.sessionId).not.toBe(old);
    expect(replacement.options.disableStdin).toBe(false);
    replacement.detach();
  } finally {
    await closeTerminal(target);
    globalThis.fetch = before;
  }
});

test("an expired session detected on automatic recovery never opens another shell", async () => {
  const before = globalThis.fetch;
  const target = { token: "sleep", tabId: "a", deviceId: "mac" };
  const ops: string[] = [];
  globalThis.fetch = (async (_url: string, init: RequestInit) => {
    const { op } = JSON.parse(String(init.body));
    ops.push(op);
    if (op === "open") return Response.json({ sessionId: crypto.randomUUID() });
    return Response.json({}, { status: op === "read" ? 503 : 404 });
  }) as typeof fetch;
  try {
    const first = shell(target);
    expect(await first.disconnected).toBe("终端会话已结束");
    expect(savedTerminal(target)).toBeUndefined();
    expect(ops).toEqual(["open", "read", "resize", "close"]);
  } finally {
    globalThis.fetch = before;
  }
});
