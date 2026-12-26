import { randomUUID } from "node:crypto";
import { normalizeVirtualPath } from "../paths";
import type { ProjectFiles, Sandbox } from "../types";
import { ConnectorClient, createHostWorkspace, hostChannel } from "./connector";
import { openDesktopAgent, requireExecutionGrant } from "./desktopAgent";

// DeviceBash runs on a second computer. It needs one command, without seeding
// runtime files or scanning a project manifest on that device.
export const createLocalDeviceExecutor = async (
  params: Parameters<typeof requireExecutionGrant>[0],
): Promise<{ exec: Sandbox["exec"]; workdir: string }> => {
  const { workdir } = await requireExecutionGrant(params);
  const exec: Sandbox["exec"] = async (command, options = {}) => {
    let host;
    try {
      host = hostChannel(await openDesktopAgent(
        { ...params, workdir, workspaceKey: params.projectToken },
        options.signal,
      ));
      const data = await new ConnectorClient(host).call("exec", {
        command,
        cwd: normalizeVirtualPath(options.cwd || "/"),
        timeoutMs: Math.min(Math.max(options.timeoutMs ?? 120_000, 1000), 600_000),
        requestId: randomUUID(),
      });
      const output = (text: unknown) => String(text || "").split(`${workdir}/`).join("/");
      return {
        code: typeof data.code === "number" ? data.code : 1,
        stdout: output(data.stdout),
        stderr: output(data.stderr),
      };
    } catch (error) {
      return {
        code: options.signal?.aborted ? 130 : 126,
        stdout: "",
        stderr: error instanceof Error ? error.message : String(error),
      };
    } finally {
      await host?.close();
    }
  };
  return { exec, workdir };
};

export const createLocalDeviceSandbox = async (params: {
  workspaceKey: string;
  deviceId: string;
  grantId: string;
  userId: string;
  workdir?: string;
  runtimeFiles?: ProjectFiles;
}): Promise<Sandbox> => createHostWorkspace(await openDesktopAgent(params), params);
