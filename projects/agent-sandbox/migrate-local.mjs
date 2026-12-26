// Offline import for compose.local.yaml only. The old volume is never modified.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";

const docker = (...args) =>
  execFileSync("docker", args, { encoding: "utf8" }).trim();
const image = "bore-local:sandbox";
const legacy = "bore-local_workspaces";
const scope =
  "bore-" +
  createHash("sha256")
    .update("bore-local_worker-control")
    .digest("hex")
    .slice(0, 12);
docker("volume", "inspect", legacy);
if (
  docker("ps", "-q", "--filter", "volume=" + legacy) ||
  docker("ps", "-q", "--filter", "volume=bore-local_worker-control")
) {
  throw Error("Stop the sandbox and Web services before importing");
}
const run = (...args) =>
  docker("run", "--rm", "--network", "none", "--user", "1000:1000", ...args);
const keys = run(
  "--mount",
  "type=volume,source=" + legacy + ",target=/legacy,readonly",
  image,
  "node",
  "-e",
  `for(const entry of require("fs").readdirSync("/legacy",{withFileTypes:true}))
  if(entry.isDirectory() && /^user-[a-f0-9]{24}$/.test(entry.name)) console.log(entry.name)`,
);
let count = 0;
for (const key of keys.split("\n").filter(Boolean)) {
  if (!/^user-[a-f0-9]{24}$/.test(key)) throw Error("Invalid workspace");
  const volume = scope + "-" + key + "-home";
  if (
    docker("volume", "ls", "--format", "{{.Name}}").split("\n").includes(volume)
  ) {
    console.log("Skipping existing volume", volume);
    continue;
  }
  docker(
    "volume",
    "create",
    "--label",
    "bore.worker.scope=" + scope,
    "--label",
    "bore.worker.owner=" + key,
    volume,
  );
  run(
    "--mount",
    "type=volume,source=" +
      legacy +
      ",volume-subpath=" +
      key +
      ",target=/legacy,readonly",
    "--mount",
    "type=volume,source=" + volume + ",target=/workspace",
    image,
    "sh",
    "-ec",
    'mkdir /workspace/import; cp -a --no-preserve=ownership /legacy/. /workspace/import/; diff -qr --no-dereference /legacy /workspace/import; mv /workspace/import "/workspace/$1"',
    "import",
    key,
  );
  count++;
}
console.log("Copied and verified", count, "user workspaces");
