import { createHash } from "node:crypto";
import type { NextApiRequest, NextApiResponse } from "next";
import { z } from "zod";
import { createSandbox, type Sandbox } from "@/agent/sandbox";
import { ConnectorClient } from "@/agent/sandbox/environments/connector";
import { deleteFile, getProject, updateBinaryFile, updateFile } from "@server/projects/projectStorage";
import { TerminalReplay } from "@server/sandbox/terminalReplay";

export const config = { api: { bodyParser: { sizeLimit: "96kb" } } };

const size = { cols: z.int().min(2).max(1000), rows: z.int().min(1).max(500) };
const sessionId = z.uuidv4();
const bytes = z.base64().min(1).refine(data => Buffer.byteLength(data, "base64") <= 65536);
const expired = { error: "终端会话已结束，请重新打开" };
const limit = { error: "请先关闭一个终端" };
const request = z.discriminatedUnion("op", [
  z.strictObject({ op: z.literal("open"), ...size }),
  z.strictObject({ op: z.literal("resume"), sessionId, ...size }),
  z.strictObject({ op: z.literal("read"), sessionId, cursor: z.int().nonnegative().optional() }),
  z.strictObject({ op: z.literal("write"), sessionId, data: bytes }),
  z.strictObject({ op: z.literal("resize"), sessionId, ...size }),
  z.strictObject({ op: z.literal("sync"), sessionId }),
  z.strictObject({ op: z.literal("close"), sessionId }),
]);

type Files = Record<string, { code: string }>;
type Changes = { files?: Files; removed?: string[]; warning?: string };
type Session = {
  userId: string;
  token: string;
  sandbox: Sandbox;
  rpc: ConnectorClient;
  timer: NodeJS.Timeout;
  replay: TerminalReplay;
  exited: boolean;
  reading?: Promise<void>;
  syncing?: Promise<Changes>;
  stored: Set<string>;
  hashes: Map<string, string>;
  manifest?: string;
};

const digest = (data: string) => createHash("sha256").update(data).digest("hex");
const index = (files: Files) => new Map(Object.entries(files).map(([path, file]) => [path, digest(file.code)]));

// Check the worker's small content manifest before performing a full dump and
// S3 checkpoint. Truncated manifests must never be treated as unchanged.
async function fingerprint(rpc: ConnectorClient) {
  const { files, truncated } = await rpc.call("manifest");
  return !truncated && Array.isArray(files) ? digest(JSON.stringify(files)) : undefined;
}

export function terminalHandler(
  storage = { getProject, createSandbox, deleteFile, updateBinaryFile, updateFile },
  idleMs = 5 * 60_000,
) {
  const sessions = new Map<string, Session>();
  const counts = new Map<string, number>();

  function release(userId: string) {
    const remaining = (counts.get(userId) ?? 1) - 1;
    if (remaining) counts.set(userId, remaining);
    else counts.delete(userId);
  }

  async function checkpoint(session: Session): Promise<Changes> {
    const { sandbox, rpc, token, hashes, stored } = session;
    const manifest = await fingerprint(rpc);
    if (manifest && manifest === session.manifest) return {};
    await sandbox.persist();
    const after = await sandbox.exportProjectFiles();
    const next = index(after);
    const files: Files = {};
    const removed: string[] = [];
    for (const [path, file] of Object.entries(after)) {
      if (hashes.get(path) === next.get(path)) continue;
      const binary = /^data:application\/octet-stream;base64,([A-Za-z0-9+/=]+)$/.exec(file.code);
      if (binary) await storage.updateBinaryFile(token, path, Buffer.from(binary[1], "base64"));
      else await storage.updateFile(token, path, file.code);
      stored.add(path);
      files[path] = file;
    }
    // The export is size-limited. Confirm deletions on the live filesystem.
    for (const path of hashes.keys()) {
      if (!stored.has(path) || next.has(path) || await sandbox.fs.exists(path)) continue;
      await storage.deleteFile(token, path);
      stored.delete(path);
      removed.push(path);
    }
    session.hashes = next;
    session.manifest = manifest;
    return { files, removed };
  }

  function sync(session: Session): Promise<Changes> {
    return session.syncing ??= checkpoint(session)
      .catch(() => ({ warning: "项目文件未能完整同步，请检查云电脑中的文件。" }))
      .finally(() => { session.syncing = undefined; });
  }

  async function close(id: string, session: Session) {
    if (!sessions.delete(id)) return {};
    clearTimeout(session.timer);
    const pending = session.syncing;
    try {
      await session.rpc.call("pty_close", { sessionId: id }).catch(() => {});
      const previous = await pending;
      const final = await sync(session);
      return previous?.files && !final.files && !final.warning ? previous : final;
    } finally {
      release(session.userId);
      await session.sandbox.dispose();
    }
  }

  return async function handler(req: NextApiRequest, res: NextApiResponse) {
    res.setHeader("Cache-Control", "private, no-store");
    // The Rust gateway authenticates the request, verifies project access,
    // strips caller-supplied identity headers and injects the trusted owner.
    const userId = req.headers["x-bore-user"];
    const token = req.headers["x-project-token"];
    if (typeof userId !== "string" || !userId || typeof token !== "string" || !token)
      return res.status(401).json({ error: "请登录并选择一个云电脑项目" });
    if (req.headers["content-type"]?.split(";")[0].trim() !== "application/json" ||
        ["cross-site", "same-site"].includes(String(req.headers["sec-fetch-site"])))
      return res.status(403).json({ error: "请求来源无效" });
    const body = request.safeParse(req.body);
    if (req.method !== "POST" || !body.success) return res.status(400).json({ error: "终端请求无效" });
    const input = body.data;
    try {
      if (input.op === "open") {
        const count = counts.get(userId) ?? 0;
        if (count >= 8) return res.status(409).json(limit);
        counts.set(userId, count + 1);
        let sandbox: Sandbox | undefined;
        let opened = false;
        try {
          const project = await storage.getProject(token);
          if (!project || project.userId !== userId) return res.status(403).json({ error: "无权访问该项目" });
          const workspace = project.workspace;
          if (workspace?.kind !== "remote-vm" || !workspace.directoryName)
            return res.status(400).json({ error: "终端仅支持云电脑项目" });
          if (res.destroyed) return;
          sandbox = await storage.createSandbox({
            kind: "remote-vm",
            hostUserId: userId,
            workspaceKey: token,
            projectDirectory: workspace.directoryName,
            legacyProjectDirectory: workspace.legacyDirectoryName,
            projectFiles: project.files,
          });
          if (sandbox.kind !== "remote-vm" || !sandbox.host) throw new Error("missing_cloud_host");
          const rpc = new ConnectorClient(sandbox.host);
          const hashes = index(await sandbox.exportProjectFiles());
          const manifest = await fingerprint(rpc);
          if (res.destroyed) return;
          const result = await rpc.call("pty_open", { cols: input.cols, rows: input.rows });
          const id = sessionId.parse(result.sessionId);
          if (sessions.has(id)) throw new Error("duplicate_session");
          const session: Session = {
            userId, token, sandbox, rpc, hashes, manifest, stored: new Set(Object.keys(project.files)),
            replay: new TerminalReplay(), exited: false,
            timer: setTimeout(() => { void close(id, session).catch(() => {}); }, idleMs).unref(),
          };
          sessions.set(id, session);
          opened = true;
          if (res.destroyed) {
            await close(id, session);
            return;
          }
          return res.json({ sessionId: id });
        } finally {
          if (!opened) {
            release(userId);
            await sandbox?.dispose();
          }
        }
      }

      const id = input.sessionId;
      const session = sessions.get(id);
      if (!session || session.userId !== userId || session.token !== token)
        return res.status(404).json(expired);
      session.timer.refresh();
      switch (input.op) {
        case "close": return res.json(await close(id, session));
        case "sync": return res.json(await sync(session));
        case "resume": {
          if (!session.exited) {
            await session.rpc.call("pty_resize", { sessionId: id, cols: input.cols, rows: input.rows });
          }
          if (!sessions.has(id)) return res.status(404).json(expired);
          const { replay, exited } = session;
          return res.json({ sessionId: id, data: replay.since(0), exited, cursor: replay.cursor });
        }
        case "read": {
          const { replay } = session;
          const from = input.cursor ?? replay.cursor;
          if (from > replay.cursor) return res.status(400).json({ error: "终端读取位置无效" });
          if (input.cursor === undefined && session.reading)
            return res.status(409).json({ error: "正在读取终端输出" });
          // A reload can leave an old long poll alive. Join it, or return its
          // buffered result if it completed between resume and this request.
          if (from === replay.cursor && !session.exited) {
            session.reading ??= session.rpc.call("pty_read", { sessionId: id })
              .then(({ data, exited }) => {
                if (typeof data !== "string") throw new Error("invalid_pty_frame");
                replay.append(data);
                session.exited = exited === true;
              })
              .finally(() => { session.reading = undefined; });
            await session.reading;
          }
          if (res.destroyed) return;
          const output = { data: replay.since(from), exited: session.exited };
          return res.json(input.cursor === undefined ? output : { ...output, cursor: replay.cursor });
        }
        case "write":
          await session.rpc.call("pty_write", { sessionId: id, data: input.data });
          return res.json({});
        case "resize":
          await session.rpc.call("pty_resize", { sessionId: id, cols: input.cols, rows: input.rows });
          return res.json({});
      }
    } catch (err) {
      if (res.destroyed) return;
      const reason = err instanceof Error ? err.message : "";
      if (reason === "pty_limit") return res.status(409).json(limit);
      if (reason === "pty_not_found" || reason === "run_not_found" || reason === "pty_closed")
        return res.status(404).json(expired);
      res.status(503).json({ error: "终端连接中断，请重新打开" });
    }
  };
}

export default terminalHandler();
