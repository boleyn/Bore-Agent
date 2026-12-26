import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import path from "node:path";
import type { HostChannel, HostFrame } from "../types";

// Explicit development mode only. The authenticated chat endpoint never selects
// this process and its environment does not inherit the web server's secrets.
export function openLocalHost(root: string, relayOnly = false): HostChannel {
  const binary = path.resolve(
    process.env.BORE_HOST_BINARY ||
      process.env.CONNECTOR_TEST_BINARY ||
      (process.platform === "win32"
        ? "target/debug/bore-host.exe"
        : "target/debug/bore-host"),
  );
  const child = spawn(binary, ["stdio"], {
    cwd: root,
    env: {
      NODE_ENV: process.env.NODE_ENV,
      ...Object.fromEntries(
        [
          "PATH",
          "HOME",
          "TMPDIR",
          "TEMP",
          "SystemRoot",
          "USERPROFILE",
          "LANG",
          ...(relayOnly
            ? []
            : ["BORE_MODEL_BASE_URL", "BORE_MODEL_KEY", "BORE_MODEL_NAME"]),
        ].map((key) => [key, process.env[key]]),
      ),
    },
    stdio: ["pipe", "pipe", "inherit"],
  });
  let failure: Error | undefined;
  const lines = createInterface({ input: child.stdout })[
    Symbol.asyncIterator
  ]();
  child.stdin.on("error", (error) => {
    failure = error;
  });
  child.on("error", (error) => {
    failure = error;
  });
  const closed = new Promise<void>((resolve) =>
    child.once("close", () => resolve()),
  );
  return {
    serial: true,
    async exchange(frame) {
      if (failure) throw failure;
      child.stdin.write(JSON.stringify(frame) + "\n");
      const line = await lines.next();
      if (line.done) throw failure || new Error("bore-host disconnected");
      return JSON.parse(line.value) as HostFrame;
    },
    async close() {
      child.stdin.end();
      child.kill("SIGTERM");
      await closed;
    },
  };
}
