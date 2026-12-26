import { randomUUID } from "node:crypto";
import {
  decodeDataUrlToBuffer,
  encodeProjectFile,
  isExportableProjectPath,
} from "../paths";
import type { HostChannel, HostFrame, ProjectFiles } from "../types";
import type {
  SandboxSnapshotFile,
  SandboxWorkspaceSnapshot,
} from "../snapshot";
import { normalizeVirtualPath } from "../paths";
import type {
  Sandbox,
  SandboxDirEntry,
  SandboxExecOptions,
  SandboxExecResult,
  SandboxFileSystem,
} from "../types";

export const CONNECTOR_PROTOCOL_VERSION = 2;

type CloudScope = { workspaceKey: string; projectDirectory: string };
type CloudMirror = {
  files: SandboxSnapshotFile[];
  migration?: { legacyProjectDirectory: string; projectToken: string };
  checkpoint(snapshot: SandboxWorkspaceSnapshot): Promise<void>;
  exportFiles: Sandbox["exportProjectFiles"];
  release(): Promise<void>;
};

export function httpHost(
  url: string,
  token?: string,
  scope?: CloudScope,
): HostChannel {
  const endpoint = new URL(url);
  endpoint.pathname = endpoint.pathname.replace(/\/(exec)?$/, "") + "/agent";
  if (endpoint.protocol !== "http:" && endpoint.protocol !== "https:")
    throw new Error("Invalid connector URL");
  return {
    serial: false,
    async exchange(frame) {
      const request = frame.frame as HostFrame | undefined;
      const timeout =
        request?.op === "exec"
          ? Math.min(Number(request.timeoutMs || 120000), 600000) + 5000
          : 60000;
      const response = await fetch(endpoint, {
        method: "POST",
        redirect: "error",
        signal: AbortSignal.timeout(timeout),
        headers: {
          "content-type": "application/json",
          ...(token
            ? {
                [scope ? "x-fastgpt-exec-token" : "x-aistudio-connector-token"]:
                  token,
              }
            : {}),
        },
        body: JSON.stringify({
          ...frame,
          ...scope,
          protocolVersion: CONNECTOR_PROTOCOL_VERSION,
        }),
      });
      const data = (await response
        .json()
        .catch(() => null)) as HostFrame | null;
      if (!response.ok || !data || data.ok === false) {
        throw new Error(
          String(data?.error || "bore_host_http_" + response.status),
        );
      }
      return data;
    },
    async close() {},
  };
}

// Desktop and CLI use a line-oriented stdio channel shared by all child turns.
// Only the individual frame is serialized. A pending approval never holds the queue.
export function hostChannel(raw: HostChannel): HostChannel {
  let tail = Promise.resolve();
  return {
    serial: raw.serial !== false,
    close: () => raw.close(),
    exchange(frame) {
      const send = async () => {
        const response = await raw.exchange({
          ...frame,
          protocolVersion: CONNECTOR_PROTOCOL_VERSION,
        });
        if (response.ok === false)
          throw new Error(String(response.error || "host_error"));
        return response;
      };
      if (raw.serial === false) return send();
      const next = tail.then(send);
      tail = next.then(
        () => {},
        () => {},
      );
      return next;
    },
  };
}

export class ConnectorClient {
  private readonly host: HostChannel;
  constructor(host: HostChannel | string, token?: string) {
    this.host = typeof host === "string" ? httpHost(host, token) : host;
  }
  async call(op: string, payload: HostFrame = {}) {
    const data = await this.host.exchange({
      runId: randomUUID(),
      op: "rpc",
      frame: { op, ...payload },
    });
    if (data.ok !== true || data.protocolVersion !== 1)
      throw new Error("connector_rpc_version_mismatch");
    return data;
  }
}

class ConnectorFileSystem implements SandboxFileSystem {
  constructor(private readonly client: ConnectorClient) {}

  async readFile(virtualPath: string) {
    const data = await this.client.call("read", {
      path: normalizeVirtualPath(virtualPath),
    });
    return Buffer.from(String(data.contentBase64 || ""), "base64");
  }
  async readText(virtualPath: string) {
    return (await this.readFile(virtualPath)).toString("utf8");
  }
  async writeFile(virtualPath: string, content: string | Buffer) {
    const buffer =
      typeof content === "string" ? Buffer.from(content, "utf8") : content;
    await this.client.call("write", {
      path: normalizeVirtualPath(virtualPath),
      contentBase64: buffer.toString("base64"),
    });
  }
  async exists(virtualPath: string) {
    return (await this.stat(virtualPath)) !== null;
  }
  async stat(virtualPath: string) {
    const data = await this.client.call("stat", {
      path: normalizeVirtualPath(virtualPath),
    });
    if (!data.exists) return null;
    return {
      type:
        data.type === "directory" ? ("directory" as const) : ("file" as const),
      size: Number(data.size || 0),
      mtimeMs: Number(data.mtimeMs || 0),
    };
  }
  async readdir(virtualPath: string): Promise<SandboxDirEntry[]> {
    const data = await this.client.call("readdir", {
      path: normalizeVirtualPath(virtualPath),
    });
    return Array.isArray(data.entries)
      ? (data.entries as SandboxDirEntry[])
      : [];
  }
  async remove(virtualPath: string) {
    await this.client.call("remove", {
      path: normalizeVirtualPath(virtualPath),
    });
  }
  async mkdir(virtualPath: string) {
    await this.client.call("mkdir", {
      path: normalizeVirtualPath(virtualPath),
    });
  }
}

export async function createHostWorkspace(
  raw: HostChannel,
  params: {
    workspaceKey: string;
    runtimeFiles?: ProjectFiles;
    cloud?: CloudMirror;
    local?: boolean;
  },
): Promise<Sandbox> {
  const host = hostChannel(raw);
  const client = new ConnectorClient(host);
  const fs = new ConnectorFileSystem(client);
  const cloud = params.cloud;
  const manifest = async () => {
    const data = await client.call("manifest");
    if (!Array.isArray(data.files)) throw new Error("invalid_manifest");
    if (data.truncated) return null; // Never guess which unindexed files were present.
    return new Map<string, string>(
      data.files.map(({ path, hash }) => [path, hash]),
    );
  };
  const dispose = async () => {
    try {
      await host.close();
    } finally {
      await cloud?.release();
    }
  };
  let projectRoot: string | undefined;
  let before: Awaited<ReturnType<typeof manifest>> = null;
  try {
    const runtime = Object.entries(params.runtimeFiles || {}).map(
      ([path, file]) => {
        const code = file.code || "";
        return {
          path,
          contentBase64: (
            decodeDataUrlToBuffer(code) ?? Buffer.from(code)
          ).toString("base64"),
        };
      },
    );
    const seeded = await client.call("seed", { files: cloud?.files || [], runtime, ...cloud?.migration });
    if (cloud && seeded.runtime !== "hermes") {
      throw new Error("云电脑未加载 Hermes Agent，请更新沙盒镜像。");
    }
    if (cloud) {
      if (typeof seeded.projectRoot !== "string" || !seeded.projectRoot.startsWith("/home/user/projects/"))
        throw new Error("云电脑未返回有效项目路径，请更新沙盒镜像。");
      projectRoot = seeded.projectRoot;
    } else before = await manifest();
  } catch (error) {
    await dispose();
    throw error;
  }
  return {
    kind: cloud ? "remote-vm" : params.local ? "local" : "connector",
    workspaceKey: params.workspaceKey,
    projectRoot,
    fs,
    host,
    async exec(
      command: string,
      options: SandboxExecOptions = {},
    ): Promise<SandboxExecResult> {
      if (options.signal?.aborted)
        return { code: 130, stdout: "", stderr: "cancelled" };
      const requestId = randomUUID();
      let cancellation: Promise<unknown> | undefined;
      const cancel = () => {
        cancellation = (
          host.serial ? host.close() : client.call("cancel", { requestId })
        ).catch(() => {});
      };
      options.signal?.addEventListener("abort", cancel, { once: true });
      try {
        const data = await client.call("exec", {
          requestId,
          command,
          cwd: normalizeVirtualPath(options.cwd || "/"),
          timeoutMs: options.timeoutMs ?? 120_000,
        });
        return {
          code: typeof data.code === "number" ? data.code : 1,
          stdout: String(data.stdout || ""),
          stderr: String(data.stderr || ""),
        };
      } catch (error) {
        if (!cancellation) cancel();
        return {
          code: options.signal?.aborted ? 130 : 126,
          stdout: "",
          stderr: error instanceof Error ? error.message : String(error),
        };
      } finally {
        options.signal?.removeEventListener("abort", cancel);
        await cancellation;
      }
    },

    async persist() {
      if (!cloud) return;
      const snapshot = await client.call("dump");
      await cloud.checkpoint({
        files: snapshot.files as SandboxSnapshotFile[],
      });
    },
    async exportProjectFiles() {
      if (cloud) return cloud.exportFiles();
      const files: Record<string, { code: string }> = {};
      if (!before) return files;
      const after = await manifest();
      if (!after) return files;
      for (const [name, hash] of after) {
        if (before.get(name) === hash || !isExportableProjectPath(name))
          continue;
        const bytes = await fs.readFile(name);
        if (bytes.length <= 2 * 1024 * 1024)
          files[name] = { code: encodeProjectFile(bytes) };
      }
      return files;
    },
    dispose,
  };
}

export function createConnectorSandbox(params: {
  workspaceKey: string;
  url: string;
  token?: string;
  runtimeFiles?: ProjectFiles;
}) {
  return createHostWorkspace(httpHost(params.url, params.token), params);
}
