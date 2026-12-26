import { randomUUID } from "node:crypto";
import { createLocalDeviceGateway } from "@/server/localDevice/gateway";
import { AGENT_CHUNK_BYTES } from "@/server/localDevice/protocol";
import { findGrant } from "@/server/localDevice/store";
import type { HostChannel, HostFrame } from "../types";
import { withExecutionLease } from "./executionLease";

const maxLineBytes = 32 * 1024 * 1024;
export const requireExecutionGrant = async (params: {
  projectToken: string;
  deviceId: string;
  grantId: string;
  userId: string;
  workdir?: string;
}) => {
  const grant = await findGrant(params.grantId);
  if (
    !grant ||
    grant.grantId !== params.grantId ||
    grant.revoked ||
    !grant.locallyApproved ||
    !grant.workdir ||
    grant.teamId !== params.userId ||
    grant.memberId !== params.userId ||
    grant.browserMode ||
    grant.appId !== params.projectToken ||
    !grant.capabilities.includes("exec") ||
    Boolean(grant.expiresAt && grant.expiresAt <= Date.now()) ||
    (params.workdir !== undefined && grant.workdir !== params.workdir) ||
    grant.deviceId !== params.deviceId
  ) {
    throw new Error("local_device_grant_unavailable");
  }

  return grant;
};

export async function openDesktopAgent(
  params: { deviceId: string; grantId: string; workdir?: string; userId: string; workspaceKey: string },
  signal?: AbortSignal,
): Promise<HostChannel> {
  const grant = await requireExecutionGrant({ ...params, projectToken: params.workspaceKey });
  const gateway = createLocalDeviceGateway();
  const { teamId, memberId, deviceId, appId, chatId, sourceTarget, grantId, version, expiresAt, workdir } = grant;
  const target = { teamId, memberId, deviceId };
  const identity = { grantId, grantVersion: version, operationId: randomUUID() };
  let seq = 0;
  const controller = new AbortController();
  const parent = signal ? AbortSignal.any([signal, controller.signal]) : controller.signal;
  const send = (op: "open" | "close" | "write" | "pull", active?: AbortSignal, data?: Buffer, final?: boolean) =>
    gateway.agent({ ...target, agentRequest: {
      ...identity, op, seq: seq++, ...(data && { data: data.toString("base64"), final }),
    } }, active);

  // One lease covers the entire child lifetime, including time spent waiting
  // for an approval or model reply. A closed transport must never retry a turn.
  let ready!: (lease: AbortSignal) => void;
  let failed!: (reason: unknown) => void;
  const opened = new Promise<AbortSignal>((resolve, reject) => { ready = resolve; failed = reject; });
  const lifetime = withExecutionLease(
    (until, live) => gateway.controlGrant({
      action: "grant_renew",
      grant: { ...target, appId, chatId, sourceTarget, grantId, version, expiresAt, workdir, revoked: false },
      leaseExpiresAt: expiresAt ? Math.min(until, expiresAt) : until,
    }, live),
    async live => {
      try {
        await send("open", live);
        live.throwIfAborted();
        ready(live);
        await new Promise<void>(resolve => live.addEventListener("abort", () => resolve(), { once: true }));
      } finally {
        // Closing uses a separate request, including when the in-flight write was cancelled.
        await send("close").catch(() => {});
      }
    },
    parent,
  ).catch(failed);

  const lease = await opened;
  const close = async () => { controller.abort(); await lifetime; };
  let writing = false;
  return {
    close,
    async exchange(frame) {
      lease.throwIfAborted();
      if (writing) throw new Error("device_busy");
      writing = true;
      try {
        const line = Buffer.from(JSON.stringify(frame));
        if (line.length > maxLineBytes) throw new Error("agent_frame_too_large");
        let result;
        for (let start = 0; start < line.length; start += AGENT_CHUNK_BYTES) {
          const end = Math.min(start + AGENT_CHUNK_BYTES, line.length);
          result = await send("write", lease, line.subarray(start, end), end === line.length);
        }
        lease.throwIfAborted();
        const chunks: Buffer[] = [];
        let total = 0;
        while (result?.data) {
          const bytes = Buffer.from(result.data, "base64");
          total += bytes.length;
          if (total > maxLineBytes) throw new Error("agent_frame_too_large");
          chunks.push(bytes);
          if (!result.more) {
            const reply: unknown = JSON.parse(Buffer.concat(chunks).toString("utf8"));
            if (reply && typeof reply === "object" && !Array.isArray(reply)) return reply as HostFrame;
            break;
          }
          result = await send("pull", lease);
        }
        throw new Error("agent_frame_invalid");
      } catch (error) {
        await close();
        if (error instanceof SyntaxError) throw new Error("agent_frame_invalid");
        throw error;
      } finally {
        writing = false;
      }
    },
  };
}
