import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import type { NextApiRequest, NextApiResponse } from "next";
import type { CreateSandboxInput, HostFrame, Sandbox } from "@/agent/sandbox";
import type { ProjectData } from "@server/projects/projectStorage";
import { terminalHandler } from "@/integrations/routes/core/sandbox/terminal";

const project: ProjectData = {
  token: "project", userId: "owner", name: "demo", template: "react", createdAt: "", updatedAt: "",
  workspace: { kind: "remote-vm", directoryName: "云电脑连接测试" },
  files: { "/existing": { code: "old" }, "/remove": { code: "ok" }, "/oversize": { code: "ok" } },
};
const open = { op: "open", cols: 80, rows: 24 };
const bytes = Buffer.from([0, 255, 3, 10]).toString("base64");

function fixture(record: ProjectData = project, idleMs?: number) {
  const setups: CreateSandboxInput[] = [];
  const frames: HostFrame[] = [];
  const actions: string[] = [];
  const worker = {
    manifest: "initial", failOpen: false, failSync: false,
    read: async () => ({ data: bytes, exited: false }),
  };
  const handler = terminalHandler({
    getProject: async () => record,
    createSandbox: async (input) => {
      setups.push(input);
      let persisted = false;
      return {
        kind: "remote-vm", workspaceKey: "user-owner",
        host: {
          close: async () => {},
          exchange: async ({ op, frame }) => {
            assert.equal(op, "rpc");
            const message = frame as HostFrame;
            frames.push(message);
            const base = { ok: true, protocolVersion: 1 };
            switch (message.op) {
              case "manifest": return { ...base, files: [{ path: "/existing", hash: worker.manifest }] };
              case "pty_open":
                if (worker.failOpen) throw new Error("open failed");
                return { ...base, sessionId: randomUUID() };
              case "pty_read": return { ...base, ...await worker.read() };
              case "pty_resize": case "pty_write": case "pty_close": return base;
              default: assert.fail("unexpected op");
            }
          },
        },
        fs: { exists: async (path: string) => path === "/oversize" } as Sandbox["fs"],
        exportProjectFiles: async (): Promise<ProjectData["files"]> => persisted ? { "/existing": { code: "new" } } : project.files,
        exec: async () => assert.fail("unexpected command execution"),
        persist: async () => {
          if (worker.failSync) throw new Error("checkpoint failed");
          persisted = true;
          actions.push("persist");
        },
        dispose: async () => { actions.push("dispose"); },
      };
    },
    updateFile: async (_, path) => { actions.push("update " + path); },
    updateBinaryFile: async () => assert.fail("unexpected binary file"),
    deleteFile: async (_, path) => { actions.push("remove " + path); },
  }, idleMs);
  const post = async (body: unknown, headers: NextApiRequest["headers"] = {}) => {
    const trusted: NextApiRequest["headers"] = {
      "x-bore-user": "owner", "x-project-token": "project", "content-type": "application/json", ...headers,
    };
    const req = {
      method: "POST", body, headers: trusted,
    } as NextApiRequest;
    const result = { status: 200, body: {} as Record<string, unknown> };
    const res = {
      setHeader(name: string, value: string) {
        assert.equal(name, "Cache-Control");
        assert.equal(value, "private, no-store");
      },
      status(code: number) { result.status = code; return this; },
      json(value: Record<string, unknown>) { result.body = value; },
    } as NextApiResponse;
    await handler(req, res);
    return result;
  };
  return { setups, actions, frames, post, worker };
}

test("PTY open rejects invalid shapes, workspace overrides and non-cloud projects", async () => {
  const { post, setups } = fixture();
  assert.equal((await post(open, { "x-bore-user": "" })).status, 401);
  assert.equal((await post(open, { "sec-fetch-site": "cross-site" })).status, 403);
  for (const body of [
    { command: "pwd" }, { ...open, kind: "local" }, { ...open, cwd: "/tmp" }, { ...open, cols: 1 },
    { ...open, rows: 501 }, { op: "exec" }, { op: "read", sessionId: "invalid" },
    { op: "read", sessionId: randomUUID(), cursor: -1 },
    { op: "resume", sessionId: randomUUID(), cols: 80, rows: 0 },
  ]) assert.equal((await post(body)).status, 400);
  assert.equal(setups.length, 0);
  assert.equal((await fixture({ ...project, userId: "other" }).post(open)).status, 403);
  const workspace = { kind: "connector", deviceId: "test", grantId: "grant", workdir: "." } as const;
  assert.equal((await fixture({ ...project, workspace }).post(open)).status, 400);
});

test("PTY sessions bind every request to its owner and project and forward exact RPC payloads", async () => {
  const { post, setups, frames, actions } = fixture();
  const { sessionId } = (await post(open)).body;
  assert.equal(typeof sessionId, "string");
  assert.deepEqual(setups, [{
    kind: "remote-vm", hostUserId: "owner", workspaceKey: "project",
    projectDirectory: "云电脑连接测试", legacyProjectDirectory: undefined, projectFiles: project.files,
  }]);
  const read = { op: "read", sessionId };
  for (const headers of [{ "x-bore-user": "other" }, { "x-project-token": "other" }] as const) {
    assert.equal((await post(read, headers)).status, 404);
    assert.equal((await post({ ...open, op: "resume", sessionId }, headers)).status, 404);
    assert.equal((await post({ op: "close", sessionId }, headers)).status, 404);
  }
  for (const data of ["", "not-base64", Buffer.alloc(65537).toString("base64")])
    assert.equal((await post({ op: "write", sessionId, data })).status, 400);
  assert.deepEqual((await post({ op: "write", sessionId, data: bytes })).body, {});
  await post({ op: "resize", sessionId, cols: 120, rows: 50 });
  assert.deepEqual((await post(read)).body, { data: bytes, exited: false });
  assert.deepEqual(actions, []);
  await post({ op: "close", sessionId });
  assert.deepEqual(frames.filter(f => f.op !== "manifest"), [
    { op: "pty_open", cols: 80, rows: 24 }, { op: "pty_write", sessionId, data: bytes },
    { op: "pty_resize", sessionId, cols: 120, rows: 50 }, { op: "pty_read", sessionId },
    { op: "pty_close", sessionId },
  ]);
  assert.deepEqual(actions, ["dispose"]);
  assert.equal((await post(read)).status, 404);
  assert.equal((await post({ ...open, op: "resume", sessionId })).status, 404);
});

test("refresh replays completed bytes and joins the old PTY poll without opening a second shell", async () => {
  const { post, worker, frames, setups } = fixture();
  const { sessionId } = (await post(open)).body;
  const resume = { op: "resume", cols: 114, rows: 38, sessionId };
  const read = { op: "read", sessionId, cursor: 0 };
  const line = Buffer.from("云电脑\r\n");
  const first = line.subarray(0, 2).toString("base64");
  worker.read = async () => ({ data: first, exited: false });
  assert.equal((await post({ ...read, cursor: 1 })).status, 400);
  assert.deepEqual((await post(read)).body, { data: first, exited: false, cursor: 2 });
  const next = { data: line.subarray(2).toString("base64"), exited: false };
  let done!: () => void;
  worker.read = async () => {
    await new Promise<void>(resolve => { done = resolve; });
    return next;
  };
  const oldPage = post({ ...read, cursor: 2 });
  const restored = await post(resume);
  assert.deepEqual(restored.body, { sessionId, data: first, exited: false, cursor: 2 });
  const newPage = post({ ...read, cursor: restored.body.cursor });
  done();
  for (const reply of await Promise.all([oldPage, newPage]))
    assert.deepEqual(reply.body, { ...next, cursor: line.length });
  // Also cover an old poll completing *before* the refreshed page reads.
  assert.deepEqual((await post({ ...read, cursor: 2 })).body, { ...next, cursor: line.length });
  assert.deepEqual((await post(resume)).body, {
    sessionId, data: line.toString("base64"), exited: false, cursor: line.length,
  });
  assert.equal(setups.length, 1);
  assert.equal(frames.filter(f => f.op === "pty_read").length, 2);
  assert.deepEqual(frames.at(-1), { op: "pty_resize", sessionId, cols: 114, rows: 38 });
  await post({ op: "close", sessionId });
});

test("resume bounds PTY history, prefers a whole line and preserves the exit frame", async () => {
  const { post, worker, frames } = fixture();
  const { sessionId } = (await post(open)).body;
  const resume = { ...open, op: "resume", sessionId };
  const block = Buffer.alloc(65536, "a");
  block[8] = 10;
  worker.read = async () => ({ data: block.toString("base64"), exited: false });
  const read = { op: "read", sessionId };
  for (let i = 0; i < 8; i++) await post(read);
  worker.read = async () => ({ data: bytes, exited: true });
  const end = await post({ ...read, cursor: 524288 });
  assert.deepEqual(end.body, { data: bytes, exited: true, cursor: 524292 });
  const reply = await post(resume);
  const data = Buffer.concat([...Array(8).fill(block), Buffer.from(bytes, "base64")]);
  assert.deepEqual(reply.body, {
    sessionId, data: data.subarray(9).toString("base64"), cursor: data.length, exited: true,
  });
  assert.deepEqual((await post({ ...read, cursor: data.length })).body, {
    data: "", cursor: data.length, exited: true,
  });
  assert.equal(frames.filter(f => f.op === "pty_read").length, 9);
  assert.equal(frames.filter(f => f.op === "pty_resize").length, 0);
  await post({ op: "close", sessionId });
});

test("a chunk spanning the ring boundary stays byte-exact and long-line replay starts on a UTF-8 boundary", async () => {
  const { post, worker } = fixture();
  const { sessionId } = (await post(open)).body;
  const chunk = Buffer.from("界".repeat(21845)); // 65535 bytes
  const data = chunk.toString("base64");
  worker.read = async () => ({ data, exited: false });
  for (let i = 0; i < 9; i++) {
    const reply = await post({ op: "read", sessionId, cursor: i * chunk.length });
    assert.deepEqual(reply.body, { data, exited: false, cursor: (i + 1) * chunk.length });
  }
  const restored = await post({ ...open, op: "resume", sessionId });
  const expected = Buffer.from("界".repeat(Math.floor(524288 / 3)));
  assert.equal(restored.body.data, expected.toString("base64"));
  await post({ op: "close", sessionId });
});

test("a pending PTY read does not block writes, resize or close", async () => {
  const { post, worker } = fixture();
  const { sessionId } = (await post(open)).body;
  let done!: () => void;
  worker.read = async () => {
    await new Promise<void>(resolve => { done = resolve; });
    return { data: "", exited: true };
  };
  const reading = post({ op: "read", sessionId });
  assert.equal((await post({ op: "read", sessionId })).status, 409);
  assert.equal((await post({ op: "write", sessionId, data: bytes })).status, 200);
  assert.equal((await post({ op: "resize", sessionId, cols: 120, rows: 32 })).status, 200);
  assert.equal((await post({ op: "close", sessionId })).status, 200);
  done();
  assert.deepEqual((await reading).body, { data: "", exited: true });
});

test("open reserves a slot before asynchronous setup and close returns the slot", async () => {
  const { post, setups } = fixture();
  const results = await Promise.all(Array.from({ length: 9 }, () => post(open)));
  assert.equal(setups.length, 8);
  assert.equal(results.pop()?.status, 409);
  const close = ({ body }: typeof results[number]) => post({ op: "close", sessionId: body.sessionId });
  await close(results.pop()!);
  const next = await post(open);
  assert.equal(next.status, 200);
  await Promise.all([...results, next].map(close));
});

test("PTY sync skips unchanged manifests, retries errors and verifies removed files", async () => {
  const { post, actions, worker } = fixture();
  const { sessionId } = (await post(open)).body;
  const sync = { op: "sync", sessionId };
  assert.deepEqual((await post(sync)).body, {});
  worker.manifest = "new";
  worker.failSync = true;
  assert.ok((await post(sync)).body.warning);
  worker.failSync = false;
  assert.deepEqual((await post(sync)).body, { files: { "/existing": { code: "new" } }, removed: ["/remove"] });
  assert.deepEqual((await post(sync)).body, {});
  await post({ op: "close", sessionId });
  assert.deepEqual(actions, ["persist", "update /existing", "remove /remove", "dispose"]);
});

test("failed open and idle timeout release the cloud lease, checkpointing before disposal", async () => {
  const { post, actions, worker } = fixture(project, 20);
  worker.failOpen = true;
  assert.equal((await post(open)).status, 503);
  assert.deepEqual(actions, ["dispose"]);
  worker.failOpen = false;
  const { sessionId } = (await post(open)).body;
  worker.manifest = "new";
  await delay(60);
  assert.equal((await post({ op: "read", sessionId })).status, 404);
  assert.equal((await post({ ...open, op: "resume", sessionId })).status, 404);
  assert.deepEqual(actions, ["dispose", "persist", "update /existing", "remove /remove", "dispose"]);
});
