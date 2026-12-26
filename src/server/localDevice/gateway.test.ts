import { expect, test } from "bun:test";
import { AGENT_CHUNK_BYTES, AgentRequestSchema, AgentResultSchema } from "./protocol";
import { createLocalDeviceGateway } from "./gateway";
import { openTestBridge } from "./testBridge";

const target = { teamId: "team", memberId: "member", deviceId: "device" };
const query = { operationId: "operation", grantId: "grant", grantVersion: 1 };
const record = { operationId: "operation", grantId: "grant", digest: "a".repeat(64), deadline: Date.now() + 60_000, updatedAt: Date.now(), status: "completed" };

test("execution and query payloads remain separate from strict identity validation", async () => {
  const requests: any[] = [];
  const gateway = createLocalDeviceGateway(async body => {
    requests.push(body);
    return Response.json({ data: (body as any).action === "output" ? { events: [], next: 0, gap: false, done: true, truncated: false } : record });
  });
  await gateway.execute({ ...target, operation: { ...query, command: "printf ok", workdir: "/tmp", timeoutMs: 1000, deadline: record.deadline } });
  await gateway.query({ ...target, query });
  await gateway.cancel({ ...target, query });
  await gateway.output({ ...target, outputQuery: { ...query, after: 0, limit: 1 } });
  expect(requests.map(r => r.action)).toEqual(["execute", "query", "cancel", "output"]);
  for (const request of requests) {
    expect(request.principal).toEqual({ teamId: "team", memberId: "member" });
    expect(request.deviceId).toBe("device");
  }
  expect(() => gateway.query({ ...target, query, extraIdentity: "forged" } as any)).toThrow();
  expect(() => gateway.query({ ...target, query: { ...query, grantVersion: 0 } })).toThrow();
  expect(requests).toHaveLength(4);
});

test("agent frames separate control from bounded binary chunks", () => {
  const data = Buffer.alloc(AGENT_CHUNK_BYTES).toString("base64");
  const oversized = Buffer.alloc(AGENT_CHUNK_BYTES + 1).toString("base64");
  const write = { ...query, op: "write", seq: 1, data, final: false };
  expect(AgentRequestSchema.safeParse(write).success).toBe(true);
  expect(AgentResultSchema.safeParse({ data, more: true }).success).toBe(true);
  for (const input of [
    { ...query, op: "open", seq: 0, workdir: "/tmp" },
    { ...query, op: "open", seq: 1 },
    { ...write, op: "close" },
    { ...write, data: oversized },
    { ...write, data: "invalid!" },
    { ...write, final: undefined },
  ]) {
    expect(AgentRequestSchema.safeParse(input).success).toBe(false);
  }
  expect(AgentResultSchema.safeParse({ more: true }).success).toBe(false);
  expect(AgentResultSchema.safeParse({ data: oversized }).success).toBe(false);
});

test("browser operations forward the authenticated scope and stop on abort", async () => {
  const controller = new AbortController();
  const browserOperation = { ...query, deadline: Date.now() + 10_000, browserAction: { action: "snapshot" as const } };
  let request: object | undefined;
  const gateway = createLocalDeviceGateway((body, signal) => {
    request = body;
    return new Promise((_, reject) => signal.addEventListener("abort", () => reject(signal.reason)));
  });
  const pending = gateway.executeBrowser({ ...target, browserOperation }, controller.signal);
  expect(request).toEqual({
    action: "browser_execute", principal: { teamId: target.teamId, memberId: target.memberId },
    deviceId: target.deviceId, browserOperation,
  });
  controller.abort();
  await expect(pending).rejects.toThrow("execution_outcome_unknown");
  await expect(gateway.executeBrowser({ ...target, browserOperation: { ...browserOperation, deadline: 1 } }))
    .rejects.toThrow("operation_expired_or_invalid_deadline");
});

if (process.env.BORE_HOST_TEST_BINARY) test("Rust gateway scopes browser connections and forwards cancellation", async () => {
  const { WebSocket } = await import("ws");
  const target = { teamId: "owner", memberId: "owner", deviceId: "desktop" };
  const bridge = await openTestBridge();
  const socket = new WebSocket(bridge.url, {
    headers: { authorization: `Bearer ${bridge.token}`, "x-fastgpt-browser": "v1" },
  });
  const receive = () => new Promise<any>(resolve => {
    socket.once("message", (data: Buffer) => resolve(JSON.parse(data.toString())));
  });
  try {
    const welcome = await receive();
    const gateway = bridge.api;
    const principal = { teamId: target.teamId, memberId: target.memberId };
    expect(await gateway.presence({ ...principal, deviceIds: [target.deviceId] })).toEqual([
      { deviceId: target.deviceId, online: true, browserSupported: true },
    ]);
    await expect(gateway.agent({ ...target, agentRequest: { ...query, op: "open", seq: 0 } }))
      .rejects.toThrow("agent_unavailable");
    const browserOperation = {
      ...query, deadline: Date.now() + 10_000, browserAction: { action: "snapshot" as const },
    };
    await expect(gateway.executeBrowser({ ...target, memberId: "other", browserOperation }))
      .rejects.toThrow("device_owner_mismatch");

    const start = receive();
    const result = gateway.executeBrowser({ ...target, browserOperation });
    const request = await start;
    expect(request).toMatchObject({ type: "browser_start", operationId: query.operationId, browserRequest: browserOperation });
    socket.send(JSON.stringify({
      version: 1, epoch: welcome.epoch, type: "browser_result",
      requestId: request.requestId, operationId: query.operationId, browserResult: { content: "fixture" },
    }));
    expect(await result).toEqual({ content: "fixture" });

    const controller = new AbortController();
    const nextStart = receive();
    const pending = gateway.executeBrowser({ ...target, browserOperation }, controller.signal);
    const failure = pending.catch(error => error);
    const next = await nextStart;
    const cancelled = receive();
    controller.abort();
    expect(await cancelled).toMatchObject({ type: "browser_cancel", requestId: next.requestId, operationId: query.operationId });
    expect(await failure).toMatchObject({ message: "execution_outcome_unknown" });
  } finally {
    socket.terminate();
    await bridge.close();
  }
}, 180_000);
