import { expect, test } from "bun:test";
import type { Terminal } from "@xterm/xterm";
import { closeTerminal, connectTerminal, savedTerminal } from "./terminalSession";

test("refresh resumes the same shell, suppresses replies to old output and closes only on request", async () => {
  const priorStorage = Object.getOwnPropertyDescriptor(globalThis, "sessionStorage");
  const priorFetch = globalThis.fetch;
  const cache = new Map<string, string>();
  const sessionId = crypto.randomUUID();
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
  const start = () => {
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
    const detach = connectTerminal(terminal, "project", "a", {
      ready: ready.resolve, disconnected: ready.reject, updated() {},
    });
    return { detach, output, ready: ready.promise };
  };
  try {
    const first = start();
    await first.ready;
    first.detach();
    expect(savedTerminal("project", "a")).toEqual({ sessionId, cols: 114, rows: 39 });
    expect(savedTerminal("other", "a")).toBeUndefined();
    expect(savedTerminal("project", "b")).toBeUndefined();
    const second = start();
    await second.ready;
    expect(second.output).toEqual([replay.toString()]);
    expect(requests.map(r => r.op)).toEqual(["open", "read", "resume", "sync", "read"]);
    expect(requests.at(-1)).toMatchObject({ cursor: replay.length, sessionId });
    expect([...cache.values()].join("")).not.toContain("old prompt");
    second.detach();
    await closeTerminal("project", "a");
    expect(requests.at(-1)).toEqual({ op: "close", sessionId });
    expect(savedTerminal("project", "a")).toBeUndefined();
  } finally {
    globalThis.fetch = priorFetch;
    if (priorStorage) Object.defineProperty(globalThis, "sessionStorage", priorStorage);
    else Reflect.deleteProperty(globalThis, "sessionStorage");
  }
});
