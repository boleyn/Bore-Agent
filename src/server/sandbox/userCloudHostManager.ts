import { randomUUID } from "node:crypto";
import {
  AGENT_SANDBOX_PROTOCOL_VERSION,
  getExecEndpoint,
} from "@/agent/sandbox/environments/remoteVm";
import type { CloudHostStatus } from "@shared/sandbox/cloudHostStatus";

export function userWorkspaceKey(userId: string) {
  if (!/^[0-9a-f]{24}$/.test(userId))
    throw new Error("Cloud sandbox requires an authenticated user ID");
  return `user-${userId}`;
}

type Host = { status: CloudHostStatus; sandboxId?: string };
async function control(
  userId: string,
  action: "ensure" | "finish",
  lease?: string,
): Promise<Host> {
  const { url, token } = getExecEndpoint();
  if (!token) throw new Error("Sandbox manager token missing");
  const response = await fetch(new URL(action, url), {
    method: "POST",
    headers: {
      "content-type": "application/json",
      "x-fastgpt-exec-token": token,
    },
    body: JSON.stringify({
      workspaceKey: userWorkspaceKey(userId),
      protocolVersion: AGENT_SANDBOX_PROTOCOL_VERSION,
      lease,
    }),
    signal: AbortSignal.timeout(30000),
  });
  if (!response.ok)
    throw new Error(`Sandbox manager ${action} failed (${response.status})`);
  const host = (await response.json()) as Host;
  if (action === "ensure" && (!host.sandboxId || host.status !== "ready"))
    throw new Error("User sandbox not ready");
  return host;
}

// Each concurrent turn owns a renewable lease. A crashed Web process cannot
// keep a worker alive forever. Broker restarts are repaired on the next renewal.
export async function acquireCloudHost(userId: string) {
  const lease = randomUUID();
  await control(userId, "ensure", lease);
  let renewal: Promise<unknown> | undefined;
  const timer = setInterval(() => {
    if (!renewal)
      renewal = control(userId, "ensure", lease)
        .catch((error) => console.warn("Sandbox lease renewal failed", error))
        .finally(() => {
          renewal = undefined;
        });
  }, 30000);
  timer.unref();
  return async () => {
    clearInterval(timer);
    await renewal;
    await control(userId, "finish", lease).catch((error) =>
      console.warn("Sandbox lease release failed", error),
    );
  };
}
