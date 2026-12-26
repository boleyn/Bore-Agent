import { createHostWorkspace } from "./environments/connector";
import { describe, expect, test } from "bun:test";
import { openCloudHost, userWorkspaceKey, withWorkspaceLock } from "./environments/remoteVm";
import { createSandbox } from "./index";

describe("user cloud computers", () => {
  const owner = "0123456789abcdef01234567";

  test("remote workspaces cannot fall back to project names or a default user", async () => {
    expect(userWorkspaceKey(owner)).toBe("user-" + owner);
    for (const hostUserId of [
      undefined,
      "",
      "default",
      "../other",
      owner + "/",
    ]) {
      await expect(
        createSandbox({
          kind: "remote-vm",
          workspaceKey: "project",
          hostUserId,
        }),
      ).rejects.toThrow("authenticated user ID");
    }
    await expect(
      createSandbox({
        kind: "remote-vm",
        workspaceKey: "project",
        hostUserId: owner,
        projectDirectory: "../../other",
      }),
    ).rejects.toThrow("Invalid project directory");
  });

  test("managed accounts cannot select arbitrary HTTP connectors or another identity", async () => {
    for (const connector of [
      { url: "http://127.0.0.1:8093" },
      { deviceId: "device", grantId: "grant", userId: "other" },
    ]) {
      await expect(createSandbox({
        kind: "connector", workspaceKey: "project", hostUserId: owner, connector,
      })).rejects.toThrow("device grant");
    }
  });

  test("a failed command releases its user queue without blocking other users", async () => {
    const events: string[] = [];
    let unblock!: () => void;
    const gate = new Promise<void>((resolve) => {
      unblock = resolve;
    });
    const a = withWorkspaceLock("a", async () => {
      events.push("a1");
      await gate;
      throw new Error("failure");
    });
    const next = withWorkspaceLock("a", async () => {
      events.push("a2");
    });
    await withWorkspaceLock("b", async () => {
      events.push("b");
    });
    expect(events).toEqual(["a1", "b"]);
    unblock();
    await expect(a).rejects.toThrow("failure");
    await next;
    expect(events).toEqual(["a1", "b", "a2"]);
  });
});

test("a pre-Hermes cloud worker is rejected and its lease released before inference", async () => {
  let released = false;
  await expect(createHostWorkspace({
    exchange: async () => ({ protocolVersion: 1, ok: true }),
    close: async () => { released = true; },
  }, {
    workspaceKey: "demo",
    cloud: { directory: "demo" },
  })).rejects.toThrow("Hermes Agent");
  expect(released).toBe(true);
});

test("the cloud worker only exchanges frames through a live Rust lease", async () => {
  const original = globalThis.fetch;
  const saved = process.env.BORE_INTERNAL_TOKEN;
  let released = false;
  const owner = "0123456789abcdef01234567";
  try {
    process.env.BORE_INTERNAL_TOKEN = "broker";
    globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
      const request = new Request(input, init);
      expect(request.headers.get("x-bore-user")).toBe(owner);
      expect(request.headers.get("x-bore-internal")).toBe("broker");
      expect(request.headers.get("x-fastgpt-exec-token")).toBeNull();
      expect(request.redirect).toBe("error");
      if (request.url.endsWith("/lease")) {
        expect(await request.json()).toEqual({ token: "project", directory: "文件" });
        return new Response(new ReadableStream({ cancel() { released = true; } }), { headers: { "x-bore-lease": "lease" } });
      }
      expect(request.url).toBe("http://127.0.0.1:8093/sandbox/agent");
      expect(await request.json()).toEqual({ lease: "lease", message: { op: "rpc" } });
      return Response.json({ ok: true });
    }) as typeof fetch;
    const channel = await openCloudHost(owner, "project", "文件");
    expect(await channel.exchange({ op: "rpc" })).toEqual({ ok: true });
    expect(released).toBe(false);
    await channel.close();
    expect(released).toBe(true);
  } finally {
    globalThis.fetch = original;
    if (saved === undefined) delete process.env.BORE_INTERNAL_TOKEN;
    else process.env.BORE_INTERNAL_TOKEN = saved;
  }
});
