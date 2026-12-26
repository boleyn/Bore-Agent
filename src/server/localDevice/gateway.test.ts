import { expect, test } from "bun:test";
import { WebSocket } from "ws";
import { runLocalBrowser } from "./browser";
import { openTestBridge } from "./testBridge";

if (process.env.BORE_HOST_TEST_BINARY) test("Rust bridge renews the scoped browser grant and cancels an active operation", async () => {
  const bridge = await openTestBridge();
  const socket = new WebSocket(bridge.url, {
    headers: { authorization: `Bearer ${bridge.token}`, "x-fastgpt-browser": "v1" },
  });
  const receive = () => new Promise<any>(resolve => {
    socket.once("message", (data: Buffer) => resolve(JSON.parse(data.toString())));
  });
  try {
    const welcome = await receive();
    const reply = (payload: object) => socket.send(JSON.stringify({ version: 1, epoch: welcome.epoch, ...payload }));
    const next = async () => {
      const renewal = await receive();
      expect(renewal.type).toBe("grant_renew");
      expect(renewal.leaseExpiresAt).toBeLessThanOrEqual(Date.now() + 50_000);
      reply({ type: "grant_result", requestId: renewal.requestId, grantId: renewal.grantId, grant: renewal.grant });
      return receive();
    };
    const run = (signal?: AbortSignal) => runLocalBrowser({
      userId: "owner", deviceId: "desktop", projectToken: "app", chatId: "chat",
      executionGrantId: "lease", operationKey: "test-key", mode: "dedicated", action: { action: "snapshot" }, signal,
    });
    const first = next();
    const result = run();
    const request = await first;
    expect(request).toMatchObject({ type: "browser_start", browserRequest: {
      grantId: "browser", grantVersion: 1, browserAction: { action: "snapshot" },
    } });
    reply({ type: "browser_result", requestId: request.requestId, operationId: request.operationId, browserResult: { content: "fixture" } });
    expect(await result).toEqual({ content: "fixture" });

    const controller = new AbortController();
    const second = next();
    const failure = run(controller.signal).catch(error => error);
    const pending = await second;
    expect(pending.operationId).toEqual(request.operationId);
    const cancelled = receive();
    controller.abort();
    expect(await cancelled).toMatchObject({ type: "browser_cancel", requestId: pending.requestId, operationId: pending.operationId });
    expect(await failure).toBeInstanceOf(Error);
  } finally {
    socket.terminate();
    await bridge.close();
  }
}, 180_000);
