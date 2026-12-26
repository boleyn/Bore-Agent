import { WebSocket } from "ws";
import { deviceEndpoint, deviceRequest } from "@/server/localDevice/gateway";
import type { HostChannel, HostFrame } from "../types";

export const requireExecutionGrant = async (params: {
  projectToken: string;
  deviceId: string;
  grantId: string;
  userId: string;
  workdir?: string;
}) => {
  const { userId, projectToken, deviceId, grantId, workdir } = params;
  const result = await deviceRequest(userId, { op: "workdir", projectToken, deviceId, grantId, workdir });
  if (!result.workdir) throw new Error("local_device_grant_unavailable");
  return { workdir: result.workdir };
};

// One internal socket per desktop agent. Closing it also cancels a command
// still running on the native host. Failed writes are never replayed.
export async function openDesktopAgent(
  params: { deviceId: string; grantId: string; workdir?: string; userId: string; workspaceKey: string },
  signal?: AbortSignal,
): Promise<HostChannel> {
  signal?.throwIfAborted();
  const { url, headers } = deviceEndpoint(params.userId);
  const ws = new WebSocket(url.replace(/^http:/, "ws:"), { headers });
  const closed = new Promise<void>(resolve => ws.once("close", () => resolve()));
  let pending: { resolve: (frame: HostFrame) => void; reject: (error: Error) => void } | undefined;
  const stop = () => ws.close();
  const fail = (message: string) => {
    pending?.reject(new Error(message));
    pending = undefined;
    stop();
  };
  signal?.addEventListener("abort", stop, { once: true });
  ws.once("close", () => {
    signal?.removeEventListener("abort", stop);
    pending?.reject(new Error("agent_session_closed"));
    pending = undefined;
  });
  ws.on("error", () => fail("agent_unavailable"));
  ws.on("message", (data: Buffer) => {
    try {
      const frame = JSON.parse(data.toString()) as { ready?: boolean; error?: string; data?: HostFrame };
      if (frame.error) return fail(frame.error);
      if (!pending || (!frame.ready && !frame.data)) return fail("agent_frame_invalid");
      pending.resolve(frame.data ?? {});
      pending = undefined;
    } catch {
      fail("agent_frame_invalid");
    }
  });
  const send = (frame: HostFrame, opening = false) => new Promise<HostFrame>((resolve, reject) => {
    if (pending) return reject(new Error("device_busy"));
    if (!opening && ws.readyState !== WebSocket.OPEN) return reject(new Error("agent_session_closed"));
    const text = JSON.stringify(frame);
    pending = { resolve, reject };
    if (opening) ws.once("open", () => ws.send(text));
    else ws.send(text);
  });
  const { workspaceKey: projectToken, deviceId, grantId, workdir } = params;
  await send({ projectToken, deviceId, grantId, workdir }, true);
  return {
    close() { stop(); return closed; },
    exchange(frame) { return send(frame); },
  };
}
