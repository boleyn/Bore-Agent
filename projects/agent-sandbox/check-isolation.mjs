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
  lease = randomUUID(),
  secondLease = randomUUID();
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

async function checkLegacyHome() {
  const result = await exec(
    a,
    `set -e
     test "$(stat -c %u:%a "$HOME/legacy")" = 1000:640
     test "$(stat -c %u:%a "$HOME/.hermes/legacy")" = 1000:600
     cat "$HOME/legacy" "$HOME/.hermes/legacy"`,
  );
  assert.equal(result, "preserved\nprivate");
}

async function checkProjectHome(key) {
  const project = "我的 项目";
  const expected = "/home/user/projects/" + project;
  const projectToken = randomBytes(16).toString("hex");
  const legacyProjectDirectory = project + "-" + projectToken;
  if (key === a) {
    await exec(
      key,
      `mkdir -p 'projects/${legacyProjectDirectory}/.git' &&
       echo preserved > 'projects/${legacyProjectDirectory}/.git/config'`,
    );
  }
  const { agent } = turn(key, project);
  const seeded = await agent("rpc", {
    op: "seed",
    projectToken,
    legacyProjectDirectory,
    files: [],
  });
  assert.equal(seeded.runtime, "hermes");
  assert.equal(seeded.projectRoot, expected);
  if (key === a) {
    const git = await agent("rpc", { op: "read", path: "/.git/config" });
    assert.equal(
      Buffer.from(git.contentBase64, "base64").toString(),
      "preserved\n",
    );
    await exec(key, `test ! -e 'projects/${legacyProjectDirectory}'`);
  }
  // Check inside the interpreter as well as the shell. Rewriting command
  // text or stdout cannot substitute for a real home and working directory.
  const result = await agent("rpc", {
    op: "exec",
    command: `set -e
pwd -P
python3 -I - <<'PY'
import os, pwd
home = os.path.join("/", "home", "user")
assert os.environ["USER"] == os.environ["LOGNAME"] == pwd.getpwuid(os.getuid()).pw_name == "bore"
assert os.uname().nodename == "bore-cloud"
assert os.environ["HOME"] == pwd.getpwuid(os.getuid()).pw_dir == home
assert os.getcwd() == os.path.join(home, "projects", "${project}")
print(os.getcwd())
PY`,
  });
  assert.equal(result.code, 0, result.stderr);
  assert.equal(result.stdout.trim(), expected + "\n" + expected);
}

function turn(key, projectDirectory) {
  const runId = randomUUID();
  const events = [];
  const agent = (op, frame) =>
    call(key, "agent", { runId, projectDirectory, op, frame });
  const receive = async (expected, op, frame) => {
    // Cold Python imports can take several polls on small Docker VMs.
    const deadline = Date.now() + 60_000;
    for (;;) {
      const data = await agent(op, frame);
      events.push(...(data.events || []));
      if (data.type !== "poll") {
        assert.equal(data.type, expected, data.error);
        return data;
      }
      assert(Date.now() < deadline, "Timed out waiting for Hermes " + expected);
      op = "next";
      frame = undefined;
    }
  };
  return { agent, receive, events, runId };
}

// The model stream is scripted. The manager, worker, Hermes and tools are real.
async function checkAgent() {
  const projectDirectory = "one";
  const { agent, receive, events, runId } = turn(a, projectDirectory);
  const input = {
    model: "isolation-test",
    chatId: randomUUID(),
    projectToken: randomBytes(16).toString("hex"),
    messages: [
      { role: "user", content: "Use the marker skill and save the result." },
    ],
    skills: [
      {
        name: "marker",
        source: "project",
        description: "Save a marker.",
        content: "Write one to marker.txt.",
      },
    ],
    tools: [
      {
        type: "function",
        function: {
          name: "Write",
          description: "Write a file",
          parameters: {
            type: "object",
            properties: {
              file_path: { type: "string" },
              content: { type: "string" },
            },
            required: ["file_path", "content"],
          },
        },
      },
    ],
    hostTools: ["Write"],
  };
  async function reply(delta, finish) {
    const id = "chatcmpl-" + randomUUID();
    const chunk = (delta, finish_reason = null) => ({
      id,
      object: "chat.completion.chunk",
      created: Math.floor(Date.now() / 1000),
      model: input.model,
      choices: [{ index: 0, delta, finish_reason }],
    });
    await receive("more", "next", {
      chunks: [chunk({ role: "assistant", ...delta })],
      done: false,
    });
    return receive(finish === "stop" ? "done" : "model", "next", {
      chunks: [chunk({}, finish)],
      done: true,
    });
  }
  async function tool(name, args) {
    const id = "call_" + randomUUID();
    const tool_calls = [
      {
        index: 0,
        id,
        type: "function",
        function: { name, arguments: JSON.stringify(args) },
      },
    ];
    const next = await reply({ tool_calls }, "tool_calls");
    const message = next.body.messages.at(-1);
    assert.equal(message.role, "tool");
    assert.equal(message.tool_call_id, id);
    return message.content;
  }
  const { body } = await receive("model", "start", input);
  assert.equal(body.stream, true);
  const skill = input.skills[0];
  assert(body.messages[0].content.includes(skill.description));
  assert(!body.messages[0].content.includes(skill.content));
  const names = body.tools.map((t) => t.function.name);
  for (const name of ["Write", "skills_list", "skill_view", "memory"])
    assert(names.includes(name), "Missing tool " + name);
  assert.match(
    await tool("skill_view", { name: "marker" }),
    /Write one to marker\.txt/,
  );
  const projectFact = "The marker file contains one.";
  const userFact = "I prefer short replies.";
  for (const [target, content] of [
    ["memory", projectFact],
    ["user", userFact],
  ]) {
    const saved = await tool("memory", {
      target,
      operations: [{ action: "add", content }],
    });
    assert.equal(JSON.parse(saved).success, true);
  }
  const path = "/marker.txt";
  await tool("Write", {
    file_path: "/home/user/projects/" + projectDirectory + path,
    content: "one",
  });
  const done = await reply({ content: "saved" }, "stop");
  assert.equal(done.result.assistantText, "saved");
  const summary = events.find((e) => e.data.phase === "session_summary");
  assert.equal(summary?.data.runtime, "hermes");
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
  // Start fresh interpreters and chats. Even the same project token on a
  // different user's machine must not expose either memory file.
  for (const [key, project] of [
    [a, "one"],
    [a, "two"],
    [b, "one"],
  ]) {
    const chat = turn(key, project);
    const model = await chat.receive("model", "start", {
      ...input,
      chatId: randomUUID(),
      projectToken:
        project === "one"
          ? input.projectToken
          : randomBytes(16).toString("hex"),
      skillsEnabled: false,
    });
    const prompt = model.body.messages[0].content;
    assert(!prompt.includes(skill.description));
    assert(!model.body.tools.some((t) => t.function.name === "skill_view"));
    assert.equal(prompt.includes(projectFact), key === a && project === "one");
    assert.equal(prompt.includes(userFact), key === a);
    assert.equal((await chat.agent("cancel")).type, "cancelled");
  }
  console.log(
    "PASS: Hermes streaming, skill lookup, project and user memory isolation",
  );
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
  for (const key of [a, b]) {
    await exec(
      key,
      'for dir in /tmp/bore-hermes-* /tmp/bore-skills-*; do test ! -d "$dir" || exit 1; done',
    );
  }
  console.log("PASS: host-native tool execution, project RPC, cancellation");
}

for (let i = 0; i < 50; i++) {
  if (
    await fetch("http://127.0.0.1:8091/health").then(
      (r) => r.ok,
      () => false,
    )
  )
    break;
  await wait(100);
}
if (process.env.TEST_RECONNECT === "prepare") {
  await call(a, "ensure", { lease });
  await checkLegacyHome();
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
    assert.equal(host.runtime, "hermes");
    await checkLegacyHome();
    console.log("PASS: existing home, worker reconnect after manager restart");
  }
  const denied = await fetch("http://127.0.0.1:8091/ensure", {
    method: "POST",
  });
  assert.equal(denied.status, 401);
  await call("default", "ensure", {}, 400);
  await call(a, "exec", { protocolVersion: 1 }, 409);
  const [first, same, second] = await Promise.all([
    call(a, "ensure", { lease }),
    call(a, "ensure"),
    call(b, "ensure", { lease: secondLease }),
  ]);
  assert.equal(first.sandboxId, same.sandboxId);
  assert.notEqual(first.sandboxId, second.sandboxId);
  for (const host of [first, same, second]) {
    assert.equal(host.runtime, "hermes");
    assert.equal(host.username, "bore");
    assert.equal(host.hostname, "bore-cloud");
  }
  if (process.env.BORE_MAX_WORKERS === "2")
    await call(user(), "ensure", {}, 503);
  const [one, two] = await Promise.all(
    [a, b].map((key, i) =>
      exec(
        key,
        'set -e; test "$(id -u)" = 1000; test ! -e /var/run/docker.sock; test -z "$FASTGPT_EXEC_TOKEN"; ' +
          'test "$(whoami)@$(hostname)" = bore@bore-cloud; test "$(sudo -n -i id -u 2>&1)" = 0; ' +
          `sudo -n sh -ec 'test ! -e /var/run/docker.sock; test ! -w /run/worker; test ! -e /run/bore; test -w /root'; ` +
          "test -S /run/worker/manager.sock; test ! -e /run/worker/exec.sock; test ! -w /run/worker; " +
          "mkdir -p projects/one projects/two; cd projects/one; echo " +
          i +
          ' > "$HOME/.config/marker"; readlink /proc/self/ns/uts',
      ),
    ),
  );
  // The same friendly hostname must still live in separate UTS namespaces.
  assert.match(one, /^uts:\[\d+\]$/);
  assert.match(two, /^uts:\[\d+\]$/);
  assert.notEqual(one, two);
  for (const [i, key] of [a, b].entries()) {
    assert.equal(
      await exec(key, 'cd projects/two && cat "$HOME/.config/marker"'),
      String(i),
    );
    assert.equal(await exec(key, "ls -1 /home"), "user");
    await checkProjectHome(key);
  }
  console.log(
    "PASS: bore@bore-cloud, sandbox sudo, isolated UTS and home volumes, concurrent reuse",
  );
  await exec(
    a,
    "set -e; mkdir -p /skills/test /.files; cd /skills/test; " +
      'test "$PWD" = "$HOME/skills/test"; echo ok > "/.files/test"; ' +
      'test "$(cat "$HOME/.files/test")" = ok; ' +
      'test "https://example.org/skills/test" = "https://example.org/"skills/test',
  );
  await checkAgent();
  await call(b, "finish", { lease: secondLease });
  await call(a, "release");
  await wait(2 * idle + 700);
  assert.equal((await call(a, "status")).sandboxId, first.sandboxId);
  assert.equal((await call(b, "status")).status, "sleeping");
  assert.equal(await exec(b, 'cat "$HOME/.config/marker"'), "1");
  assert.notEqual((await call(b, "status")).sandboxId, second.sandboxId);
  await checkProjectHome(b);
  console.log(
    "PASS: active lease, idle eviction, new container with persistent home",
  );
} finally {
  await call(a, "finish", { lease });
  await Promise.all([a, b].map((key) => call(key, "release")));
}
