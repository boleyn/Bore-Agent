import {
  createConnectorSandbox,
  createHostWorkspace,
} from "./environments/connector";
import { createLocalDeviceSandbox } from "./environments/localDevice";
import { HostDirFileSystem } from "./environments/hostDirFs";
import { openLocalHost } from "./environments/stdio";
import { openCloudHost, userWorkspaceKey, withWorkspaceLock } from "./environments/remoteVm";
import { toReadableProjectDir, toSafeSegment } from "./paths";
import type { CreateSandboxInput, Sandbox, SandboxKind } from "./types";
import { prepareAgentSandboxWorkspace } from "./workspace";

export * from "./types";
export * from "./paths";
export { excludeProjectOverrides } from "./runtimeFiles";

/** 默认沙盒类型：AGENT_SANDBOX_MODE=remote-vm|local，未配置时生产用 remote-vm，开发用 local */
export const resolveSandboxKind = (requested?: SandboxKind): SandboxKind => {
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
      input.connector?.userId &&
      (!hostUserId || input.connector.userId === hostUserId)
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
    if (hostUserId || !input.connector?.url)
      throw new Error(
        "connector sandbox requires a device grant or a standalone connector URL",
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
  if (kind === "local") {
    const prepared = await withWorkspaceLock(hostWorkspaceKey, () =>
      prepareAgentSandboxWorkspace({
        baseCwd: process.cwd(),
        workspaceIdentity: hostWorkspaceKey,
        projectSubdir: readableDir ? "projects/" + readableDir : undefined,
        projectFiles: input.projectFiles,
        runtimeFiles: input.runtimeFiles,
      }),
    );
    const fs = new HostDirFileSystem(prepared.projectRoot);
    const local = await createHostWorkspace(openLocalHost(prepared.projectRoot), {
      workspaceKey: hostWorkspaceKey, local: true, runtimeFiles: input.runtimeFiles,
    });
    return { ...local, exportProjectFiles: () => fs.exportTextFiles() };
  }
  if (!readableDir) throw new Error("Missing cloud host directory");
  const host = await openCloudHost(hostUserId, projectKey, readableDir);
  return createHostWorkspace(host, {
    workspaceKey: hostWorkspaceKey,
    runtimeFiles: input.runtimeFiles,
    cloud: { directory: readableDir, projectFiles: input.projectFiles },
  });
};
