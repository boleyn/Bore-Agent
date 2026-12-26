import {
  createConnectorSandbox,
  createHostWorkspace,
  httpHost,
} from "./environments/connector";
import { createLocalDeviceSandbox } from "./environments/localDevice";
import { HostDirFileSystem } from "./environments/hostDirFs";
import { openLocalHost } from "./environments/stdio";
import {
  applySandboxWorkspaceSnapshot,
  collectSandboxWorkspaceSnapshot,
} from "./snapshot";
import {
  acquireCloudHost,
  userWorkspaceKey,
} from "@server/sandbox/userCloudHostManager";
import { getExecEndpoint, withWorkspaceLock } from "./environments/remoteVm";
import { toReadableProjectDir, toSafeSegment } from "./paths";
import type { CreateSandboxInput, Sandbox, SandboxKind } from "./types";
import { prepareAgentSandboxWorkspace } from "./workspace";

export * from "./types";
export * from "./paths";
export {
  collectSystemSkillFiles,
  excludeProjectOverrides,
} from "./runtimeFiles";

const delay = (ms: number) =>
  new Promise<void>((resolve) => setTimeout(resolve, ms));

const withRetry = async (
  fn: () => Promise<void>,
  attempts = 3,
  baseDelayMs = 150,
) => {
  let lastError: unknown;
  for (let attempt = 1; attempt <= attempts; attempt += 1) {
    try {
      await fn();
      return;
    } catch (error) {
      lastError = error;
      if (attempt < attempts) await delay(baseDelayMs * attempt);
    }
  }
  throw new Error(
    `agent_sandbox_persist_failed_after_${attempts}_attempts: ${
      lastError instanceof Error ? lastError.message : String(lastError)
    }`,
  );
};

/** 默认沙盒类型：AGENT_SANDBOX_MODE=remote-vm|local，未配置时生产用 remote-vm，开发用 local */
const resolveSandboxKind = (requested?: SandboxKind): SandboxKind => {
  if (requested) return requested;
  const env = (process.env.AGENT_SANDBOX_MODE || "").trim().toLowerCase();
  if (env === "local" || env === "remote-vm" || env === "connector") return env;
  return process.env.NODE_ENV === "production" ? "remote-vm" : "local";
};

/** 创建工作空间沙盒（Hermes: tools/environments 工厂） */
export const createSandbox = async (
  input: CreateSandboxInput,
): Promise<Sandbox> => {
  const kind = resolveSandboxKind(input.kind);
  const projectKey = toSafeSegment(input.workspaceKey);
  const hostUserId =
    typeof input.hostUserId === "string" ? input.hostUserId.trim() : "";

  if (kind === "connector") {
    if (
      input.connector?.deviceId &&
      input.connector?.grantId &&
      input.connector?.userId
    ) {
      return createLocalDeviceSandbox({
        workspaceKey: projectKey,
        deviceId: input.connector.deviceId,
        grantId: input.connector.grantId,
        workdir: input.connector.workdir,
        userId: input.connector.userId,
        runtimeFiles: input.runtimeFiles,
      });
    }
    if (!input.connector?.url)
      throw new Error(
        "connector sandbox requires connector.url or deviceId+grantId",
      );
    return createConnectorSandbox({
      workspaceKey: projectKey,
      url: input.connector.url,
      token: input.connector.token,
      runtimeFiles: input.runtimeFiles,
    });
  }

  // 每用户绑定一台云主机（user-<userId>），各个项目作为主机内 projects/<可读项目名> 文件夹共享 CLI / 依赖 / skills
  const hostWorkspaceKey =
    kind === "remote-vm"
      ? userWorkspaceKey(hostUserId)
      : hostUserId
        ? toSafeSegment(`user-${hostUserId}`)
        : projectKey;
  const readableDir = hostUserId
    ? (input.projectDirectory ??
      toReadableProjectDir(input.projectName, projectKey))
    : undefined;
  if (
    readableDir &&
    (/[\\/]/.test(readableDir) || readableDir === "." || readableDir === "..")
  ) {
    throw new Error("Invalid project directory");
  }
  const legacy = kind === "remote-vm" ? input.legacyProjectDirectory : undefined;
  if (legacy !== undefined && (
    !/^[0-9a-f]{32}$/i.test(projectKey) || /[\\/\0]/.test(legacy) ||
    (legacy !== projectKey && !legacy.endsWith(`-${projectKey}`)) || legacy === readableDir
  )) throw new Error("Invalid legacy project directory");
  // Keep historical backup keys stable. Only the live user volume is renamed,
  // so an upgrade never needs to copy or delete a project's S3 objects.
  const projectSubdir = readableDir ? `projects/${legacy ?? readableDir}` : undefined;

  const prepared = await withWorkspaceLock(hostWorkspaceKey, () =>
    prepareAgentSandboxWorkspace({
      baseCwd: process.cwd(),
      workspaceIdentity: hostWorkspaceKey,
      projectSubdir,
      projectFiles: input.projectFiles,
      runtimeFiles: input.runtimeFiles,
    }),
  );
  const fs = new HostDirFileSystem(prepared.projectRoot);
  if (kind === "local") {
    const local = await createHostWorkspace(
      openLocalHost(prepared.projectRoot),
      {
        workspaceKey: hostWorkspaceKey,
        local: true,
        runtimeFiles: input.runtimeFiles,
      },
    );
    return {
      ...local,
      persist: () =>
        withWorkspaceLock(hostWorkspaceKey, () =>
          withRetry(prepared.persistToS3),
        ),
      exportProjectFiles: () => fs.exportTextFiles(),
    };
  }

  const { url, token } = getExecEndpoint();
  if (!readableDir || !token)
    throw new Error("Missing cloud host directory or credentials");
  const host = httpHost(url, token, {
    workspaceKey: hostWorkspaceKey,
    projectDirectory: readableDir,
  });
  const { files } = await withWorkspaceLock(hostWorkspaceKey, () =>
    collectSandboxWorkspaceSnapshot(prepared.projectRoot),
  );
  return createHostWorkspace(host, {
    workspaceKey: hostWorkspaceKey,
    runtimeFiles: input.runtimeFiles,
    cloud: {
      files,
      migration: legacy ? { legacyProjectDirectory: legacy, projectToken: projectKey } : undefined,
      release: await acquireCloudHost(hostUserId),
      async checkpoint(snapshot) {
        await withWorkspaceLock(hostWorkspaceKey, async () => {
          await applySandboxWorkspaceSnapshot(prepared.projectRoot, snapshot, {
            preserveExcludedPaths: true,
          });
          await withRetry(prepared.persistToS3);
        });
      },
      exportFiles: () => fs.exportTextFiles(),
    },
  });
};
