import { bridge, bridgeResponse } from "@server/bridge";
import type { HostChannel, HostFrame } from "../types";

export function userWorkspaceKey(userId: string) {
  if (!/^[0-9a-f]{24}$/.test(userId)) throw new Error("Cloud sandbox requires an authenticated user ID");
  return `user-${userId}`;
}

// The Rust gateway authorizes the project and holds the lease until this
// response is closed. The worker never receives the sandbox manager token.
export async function openCloudHost(userId: string, token: string, directory: string): Promise<HostChannel> {
  const controller = new AbortController();
  const startup = setTimeout(() => controller.abort(), 35_000);
  const response = await bridgeResponse("/sandbox/lease", userId, { token, directory }, controller.signal)
    .finally(() => clearTimeout(startup));
  const lease = response.headers.get("x-bore-lease");
  if (!lease || !response.body) {
    controller.abort();
    throw new Error("Cloud lease unavailable");
  }
  const reader = response.body.getReader();
  const closed = (async () => {
    try {
      while (!(await reader.read()).done) { /* lease heartbeat */ }
    } catch {
      // The worker may cancel the open request while waiting for a heartbeat.
    } finally {
      controller.abort();
    }
  })();

  return {
    serial: false,
    async exchange(message) {
      const request = message.frame as HostFrame | undefined;
      const timeout = request?.op === "exec" ? Math.min(Number(request.timeoutMs || 120000), 600000) + 5000 : 60000;
      const signal = AbortSignal.any([controller.signal, AbortSignal.timeout(timeout)]);
      const data = await bridge<HostFrame>("/sandbox/agent", userId, { lease, message }, signal);
      if (!data || data.ok === false) throw new Error(String(data?.error || "bore_host_error"));
      return data;
    },
    async close() {
      await reader.cancel().catch(() => {});
      await closed;
    },
  };
}

// Serialize mirror hydration and checkpoint writes for the same user.
const pending = new Map<string, Promise<void>>();
export async function withWorkspaceLock<T>(
  key: string,
  run: () => Promise<T>,
): Promise<T> {
  const previous = pending.get(key);
  let unlock!: () => void;
  const current = new Promise<void>((resolve) => {
    unlock = resolve;
  });
  pending.set(key, current);
  await previous;
  try {
    return await run();
  } finally {
    unlock();
    if (pending.get(key) === current) pending.delete(key);
  }
}
