import { createHostWorkspace } from "./environments/connector";
import { describe, expect, test } from "bun:test";
import { userWorkspaceKey } from "@server/sandbox/userCloudHostManager";
import { withWorkspaceLock } from "./environments/remoteVm";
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
    close: async () => {},
  }, {
    workspaceKey: "demo",
    cloud: {
      files: [], checkpoint: async () => {}, exportFiles: async () => ({}),
      release: async () => { released = true; },
    },
  })).rejects.toThrow("Hermes Agent");
  expect(released).toBe(true);
});
