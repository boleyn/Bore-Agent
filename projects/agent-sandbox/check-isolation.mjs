// Run in a disposable manager via ./projects/agent-sandbox/check-isolation.sh.
import assert from "node:assert/strict";
import { randomBytes, randomUUID } from "node:crypto";
import { setTimeout as wait } from "node:timers/promises";

const idle = Number(process.env.USER_CLOUD_HOST_IDLE_MS);
assert(
  idle >= 1000 && idle <= 10000,
  "Use a temporary manager with a 1–10 second idle timeout",
);
const user = () => "user-" + randomBytes(12).toString("hex");
const a = process.env.TEST_WORKSPACE || user(),
  b = user(),
  lease = randomUUID();
async function call(key, action, extra = {}, expected = 200) {
  const r = await fetch("http://127.0.0.1:8091/" + action, {
    method: "POST",
    headers: { "x-fastgpt-exec-token": process.env.FASTGPT_EXEC_TOKEN },
    body: JSON.stringify({ protocolVersion: 2, workspaceKey: key, ...extra }),
  });
  const data = await r.json();
  assert.equal(r.status, expected, JSON.stringify(data.error));
  return data;
}
async function exec(key, command) {
  const data = await call(key, "exec", {
    command,
    snapshot: { files: [] },
    preservePersistentState: true,
    timeoutMs: 5000,
  });
  assert.equal(data.code, 0, data.stderr);
  return data.stdout.trim();
}

// Exercise the worker's tool loop without an external model or any API key.
async function checkAgent() {
  const runId = randomUUID();
  const projectDirectory = "one";
  const agent = (op, frame) =>
    call(a, "agent", { runId, projectDirectory, op, frame });
  const receive = async (op, frame) => {
    let data = await agent(op, frame);
    for (let i = 0; data.type === "poll" && i < 5; i++)
      data = await agent("next");
    return data;
  };
  const input = {
    model: "isolation-test",
    messages: [{ role: "user", content: "write a marker" }],
    tools: [{ type: "function", function: { name: "Write" } }],
    hostTools: ["Write"],
  };
  const reply = (delta, finish_reason) =>
    receive("next", {
      chunks: [{ choices: [{ delta, finish_reason }] }],
      done: true,
    });
  assert.equal((await receive("start", input)).type, "model");
  const path = "/marker.txt";
  const tool = {
    id: "call_write",
    type: "function",
    function: {
      name: "Write",
      arguments: JSON.stringify({ file_path: path, content: "one" }),
    },
  };
  const afterTool = await reply({ tool_calls: [tool] }, "tool_calls");
  assert.equal(afterTool.type, "model");
  assert.equal(afterTool.body.messages.at(-1).role, "tool");
  const done = await reply({ content: "saved" }, "stop");
  assert.equal(done.type, "done");
  assert.equal(done.result.assistantText, "saved");
  const marker = await agent("rpc", { op: "read", path });
  assert.equal(Buffer.from(marker.contentBase64, "base64").toString(), "one");
  const stat = { runId, op: "rpc", frame: { op: "stat", path } };
  assert.equal(
    (await call(b, "agent", { ...stat, projectDirectory })).exists,
    false,
  );
  assert.equal(
    (await call(a, "agent", { ...stat, projectDirectory: "two" })).exists,
    false,
  );
  await call(a, "agent", { ...stat, projectDirectory: "../two" }, 400);
  assert.equal((await receive("start", input)).type, "model");
  assert.equal((await agent("cancel")).type, "cancelled");
  const requestId = randomUUID();
  const longCommand = agent("rpc", {
    op: "exec",
    command: "touch running && sleep 5",
    requestId,
  });
  let running = false;
  for (let i = 0; i < 30 && !running; i++) {
    await wait(30);
    running = (await agent("rpc", { op: "stat", path: "/running" })).exists;
  }
  assert.equal(running, true);
  await agent("rpc", { op: "cancel", requestId });
  assert.equal((await longCommand).code, 130);
  console.log("PASS: host-native tool execution, project RPC, cancellation");
}

for (let i = 0; i < 50; i++) {
  if (await fetch("http://127.0.0.1:8091/health").then(r => r.ok, () => false))
    break;
  await wait(100);
}
if (process.env.TEST_RECONNECT === "prepare") {
  await call(a, "ensure", { lease });
  assert.equal(await exec(a, 'cat "$HOME/legacy"'), "preserved");
  process.exit(0);
}
try {
  if (process.env.TEST_RECONNECT) {
    let host;
    for (let i = 0; i < 50; i++) {
      host = await call(a, "status");
      if (host.status === "ready") break;
      await wait(100);
    }
    assert.equal(host.sandboxId, process.env.TEST_RECONNECT);
    assert.equal(await exec(a, 'cat "$HOME/legacy"'), "preserved");
    console.log("PASS: existing home, worker reconnect after manager restart");
  }
  const denied = await fetch("http://127.0.0.1:8091/ensure", { method: "POST" });
  assert.equal(denied.status, 401);
  await call("default", "ensure", {}, 400);
  await call(a, "exec", { protocolVersion: 1 }, 409);
  const [first, same, second] = await Promise.all([
    call(a, "ensure", { lease }),
    call(a, "ensure"),
    call(b, "ensure"),
  ]);
  assert.equal(first.sandboxId, same.sandboxId);
  assert.notEqual(first.sandboxId, second.sandboxId);
  if (process.env.BORE_MAX_WORKERS === "2")
    await call(user(), "ensure", {}, 503);
  const [one, two] = await Promise.all(
    [a, b].map((key, i) =>
      exec(
        key,
        'set -e; test "$(id -u)" = 1000; test ! -e /var/run/docker.sock; test -z "$FASTGPT_EXEC_TOKEN"; ' +
          "test -S /run/worker/manager.sock; test ! -e /run/worker/exec.sock; test ! -w /run/worker; " +
          "mkdir -p projects/one projects/two; cd projects/one; echo " +
          i +
          ' > "$HOME/.config/marker"; hostname',
      ),
    ),
  );
  assert.notEqual(one, two);
  for (const [i, key] of [a, b].entries()) {
    assert.equal(
      await exec(key, 'cd projects/two && cat "$HOME/.config/marker"'),
      String(i),
    );
    assert.equal(await exec(key, "ls -1 /workspace"), key);
  }
  console.log(
    "PASS: separate user containers, independent homes, concurrent reuse",
  );
  await exec(
    a,
    'set -e; mkdir -p /skills/test /.files; cd /skills/test; ' +
      'test "$PWD" = "$HOME/skills/test"; echo ok > "/.files/test"; ' +
      'test "$(cat "$HOME/.files/test")" = ok; ' +
      'test "https://example.org/skills/test" = "https://example.org/"skills/test',
  );
  await checkAgent();
  await call(a, "release");
  await wait(2 * idle + 700);
  assert.equal((await call(a, "status")).sandboxId, first.sandboxId);
  assert.equal((await call(b, "status")).status, "sleeping");
  assert.equal(await exec(b, 'cat "$HOME/.config/marker"'), "1");
  assert.notEqual((await call(b, "status")).sandboxId, second.sandboxId);
  console.log(
    "PASS: active lease, idle eviction, new container with persistent home",
  );
} finally {
  await call(a, "finish", { lease });
  await Promise.all([a, b].map((key) => call(key, "release")));
}
