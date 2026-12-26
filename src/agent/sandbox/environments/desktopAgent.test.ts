import { verifyHostTurn } from "../verifyHostTurn";
import { expect, test } from "bun:test";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync } from "node:fs";
import { mkdtemp, mkdir, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { openTestBridge } from "@/server/localDevice/testBridge";
import { createSkillCatalog } from "../../skills/catalog";
import { createLocalDeviceExecutor, createLocalDeviceSandbox } from "./localDevice";
import { requireExecutionGrant } from "./desktopAgent";

const params = { userId: "owner", deviceId: "desktop", grantId: "lease", workspaceKey: "app" };

// With a built Rust host, exercise the exact TS -> Rust WebSocket -> Go -> Rust path.
// The only test doubles are ticket validation and the grant database.
const binary = process.env.BORE_HOST_TEST_BINARY;
if (binary) test("desktop restores binary files, preserves skills, exports changes and closes the host", async () => {
  const bridge = await openTestBridge();
  const root = await mkdtemp(join(tmpdir(), "bore-bridge-"));
  const peer = spawn("go", ["test", "-count=1", "-run", "^TestDesktopBridge$", "./internal/connector"], {
    cwd: "projects/local-device",
    env: {
      ...process.env,
      BORE_MODEL_BASE_URL: "",
      BORE_HOST_BINARY: resolve(binary),
      BORE_TEST_WEB_GATEWAY: bridge.url,
      BORE_TEST_BRIDGE_TOKEN: bridge.token,
      BORE_TEST_ROOT: root,
    },
    stdio: "inherit",
  });
  const finished = once(peer, "exit");
  const api = bridge.api;
  try {
    const deadline = Date.now() + 90_000;
    while (!(await api("status")).online) {
      if (Date.now() >= deadline || peer.exitCode !== null) throw new Error("test peer failed to connect");
      await delay(50);
    }
    const approved = await api("approve");
    expect(approved.workdir).toBe(root);
    const scope = { ...params, projectToken: params.workspaceKey };
    expect(await requireExecutionGrant(scope)).toEqual({ workdir: root });
    for (const patch of [{ deviceId: "other" }, { grantId: "other" }, { projectToken: "other" }, { workdir: "/elsewhere" }]) {
      await expect(requireExecutionGrant({ ...scope, ...patch })).rejects.toThrow("local_device_grant_unavailable");
    }
    await writeFile(join(root, "existing.txt"), "original");
    await mkdir(join(root, "skills/custom"), { recursive: true });
    await writeFile(join(root, "skills/custom/SKILL.md"), "---\nname: custom\ndescription: User skill\n---\nUser SOP");
    const workspace = await createLocalDeviceSandbox({
      ...params, workdir: root, runtimeFiles: {
        "/skills/custom/SKILL.md": { code: "must not overwrite" },
        "/skills/bundled/SKILL.md": { code: "---\nname: bundled\ndescription: Test bundled skill\n---\nRead references/example.txt" },
        "/skills/bundled/references/example.txt": { code: "reference contents" },
      },
    });
    try {
      const fs = workspace.fs;
      expect(await fs.readText("/skills/custom/SKILL.md")).toContain("User SOP");
      const skills = createSkillCatalog(workspace);
      expect((await skills.load("bundled"))?.references).toEqual(["references/example.txt"]);
      expect(await skills.readReference!("bundled", "references/example.txt")).toBe("reference contents");
      const bytes = Buffer.alloc(220000);
      for (let i = 0; i < bytes.length; i++) bytes[i] = i % 256;
      const filename = process.platform === "win32" ? "/quote' 空格.bin" : "/quote' tab\tline\n.bin";
      await fs.writeFile(filename, bytes);
      expect(await fs.readFile(filename)).toEqual(bytes);
      await fs.writeFile("/.aistudio/context/private.txt", "not published");
      await symlink(root, join(root, "cycle"), "junction");
      const entries = await fs.readdir("/");
      expect(entries.some(entry => entry.name === "cycle")).toBe(false);
      expect(entries.some(entry => entry.name === ".aistudio")).toBe(true);
      const changed = await workspace.exportProjectFiles();
      expect(Object.keys(changed)).toEqual([filename]);
      await verifyHostTurn(workspace);
      expect(changed[filename].code).toBe(`data:application/octet-stream;base64,${bytes.toString("base64")}`);
    } finally {
      await workspace.dispose();
    }
    const device = await createLocalDeviceExecutor({ ...params, projectToken: "app" });
    expect((await device.exec("echo desktop")).stdout.trim()).toBe("desktop");
    if (process.platform !== "win32") {
      // The Rust subprocess puts each tool in a distinct process group.
      // Aborting the outer lease must reap background grandchildren as well.
      const abort = new AbortController();
      const pending = device.exec("(sleep 1 && touch orphan) & touch ready && wait", { signal: abort.signal });
      const until = Date.now() + 5000;
      while (!existsSync(join(root, "ready")) && Date.now() < until) await delay(10);
      abort.abort();
      expect((await pending).code).toBe(130);
      expect(existsSync(join(root, "ready"))).toBe(true);
      await delay(1100);
      expect(existsSync(join(root, "orphan"))).toBe(false);
    }
  } finally {
    await api("disconnect").catch(() => {});
    await bridge.close();
    if (peer.exitCode === null) await finished;
    await rm(root, { recursive: true, force: true });
  }
}, 220_000);
