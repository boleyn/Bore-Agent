// A single public Rust listener, with two private loopback services.
import { spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { existsSync } from "node:fs";
import { resolve } from "node:path";

const dev = process.argv.includes("--dev");
const internal = randomBytes(32).toString("hex");
const viewer = randomBytes(32).toString("hex");
const rust = process.env.BORE_SERVER_BINARY ||
  ["/usr/local/bin/bore-server", resolve("target/server/bore-server"), resolve("target/debug/bore-server")]
    .find(path => existsSync(path) && (!dev || path.endsWith("debug/bore-server")));
if (!rust) throw new Error("Run cargo build --locked --profile server -p bore-server first");
const renderer = Object.fromEntries(["PATH","HOME","LANG","TMPDIR","TMP","TEMP","NEXT_TELEMETRY_DISABLED"]
  .map(k => [k, process.env[k]]));
const env = { ...process.env, NODE_ENV: dev ? "development" : "production", BORE_INTERNAL_TOKEN: internal };

const children = new Set();
let stopping = false;
function stop(exitCode) {
  if (stopping) return;
  stopping = true;
  process.exitCode = exitCode;
  for (const child of children) child.kill("SIGTERM");
  setTimeout(() => { for (const child of children) child.kill("SIGKILL"); }, 6000).unref();
}
function run(command, args, env) {
  const child = spawn(command, args, { env, stdio: "inherit" });
  children.add(child);
  child.on("error", err => { console.error(err.message); stop(1); });
  child.once("exit", code => { children.delete(child); stop(code || 1); });
}
for (const signal of ["SIGINT", "SIGTERM"]) process.on(signal, () => stop(0));

run(process.execPath, ["node_modules/next/dist/bin/next", ...(dev ? ["dev","--webpack"] : ["start"]), "-H","127.0.0.1","-p","3001"], {
  ...renderer, NODE_ENV: env.NODE_ENV, NEXT_DIST_DIR: dev ? ".next-dev" : ".next", BORE_VIEW_TOKEN: viewer,
});
if (dev) run(process.execPath, ["scripts/build-integrations.mjs", "--watch"], renderer);
run(process.execPath, [...(dev ? ["--watch"] : []), "dist/integrations.cjs"], {
  ...env, AGENT_SANDBOX_EXEC_URL: "http://127.0.0.1:8093/sandbox/exec", AGENT_SANDBOX_EXEC_TOKEN: internal,
});
run(rust, [], {
  ...env, BORE_VIEW_TOKEN: viewer, BORE_MANAGED: "1",
  BORE_LISTEN: env.BORE_LISTEN || (dev ? "127.0.0.1" : "0.0.0.0") + ":" + (env.PORT || 3000),
});
