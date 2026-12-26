import { spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { createLocalDeviceGateway } from "./gateway";

// This opt-in bridge only exists in bore-server's Rust test binary. The Go
// peer and the simulated browser connection share its ephemeral loopback URL.
export async function openTestBridge() {
  const token = randomBytes(32).toString("base64url");
  const child = spawn("cargo", [
    "test", "--locked", "-q", "-p", "bore-server", "devices::socket::fixture::desktop_bridge",
    "--", "--exact", "--ignored", "--nocapture",
  ], {
    env: { ...process.env, BORE_TEST_BRIDGE_TOKEN: token },
    stdio: ["pipe", "pipe", "inherit"],
  });
  const lines = createInterface({ input: child.stdout });
  const closed = once(child, "close");
  const close = async () => {
    child.stdin.end();
    await closed;
  };
  try {
    const port = await Promise.race([
      new Promise<number>(resolve => {
        lines.on("line", line => {
          const match = line.match(/BRIDGE_PORT=(\d+)/);
          if (match) resolve(Number(match[1]));
        });
      }),
      closed.then(() => { throw new Error("Rust desktop fixture did not start"); }),
    ]);
    const api = createLocalDeviceGateway((body, signal) => fetch(`http://127.0.0.1:${port}/device`, {
      method: "POST", signal, redirect: "error",
      headers: { "content-type": "application/json", "x-bore-internal": token },
      body: JSON.stringify(body),
    }));
    return { api, url: `ws://127.0.0.1:${port}/local-device/connect`, token, close };
  } catch (error) {
    await close().catch(() => {});
    throw error;
  }
}
