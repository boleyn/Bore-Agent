import assert from "node:assert/strict";
import { createServer } from "node:http";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { setTimeout as wait } from "node:timers/promises";

const model = "gpt-6.1-sol";
const marker = randomUUID();
const projectName = "云电脑 测试";
const root = "/home/user/projects/" + projectName;
const personal = "Personal-" + randomUUID();
const fact = "Fact-" + randomUUID();
const history = "History-" + randomUUID();
const conversationId = randomUUID();
const manual = "Manual-" + randomUUID();
let expectedOwner;
let step = 0;
const failures = [];
const provider = createServer(async (req, res) => {
  try {
    let raw = "";
    for await (const part of req) raw += part;
    const body = JSON.parse(raw);
    assert.equal(body.model, model);
    assert.equal(body.stream, true);
    const last = body.messages.at(-1);
    const delta = {};
    const tool = (name, args) => {
      delta.tool_calls = [
        {
          index: 0,
          id: "call" + step,
          type: "function",
          function: { name, arguments: JSON.stringify(args) },
        },
      ];
    };
    const names = new Set(body.tools.map((t) => t.function.name));
    const prompt = body.messages[0].content;
    for (const name of ["skills_list", "skill_view", "session_search"]) assert(names.has(name), "missing tool " + name);
    assert(!names.has("Memory") && !names.has("Skill"));
    switch (++step) {
      case 1:
        assert(body.tools.some((t) => t.function.name === "Bash"));
        assert(prompt.includes(root));
        assert(!prompt.includes("virtual absolute paths"));
        tool("Bash", {
          command:
            'whoami; hostname; pwd -P; test "$BORE_WORKSPACE_KEY" = "' + expectedOwner +
            '" && test ! -e /var/run/docker.sock && test -z "$CHAT_API_KEY" && test -z "$FASTGPT_EXEC_TOKEN" && printf "' +
            marker +
            '" > result.txt',
        });
        break;
      case 2:
        assert(
          last.content.includes("bore\nbore-cloud\n") &&
            last.content.split("\n").includes(root) &&
            last.content.includes("exit code: 0"),
          "wrong execution host",
        );
        tool("Read", { file_path: root + "/result.txt" });
        break;
      case 3:
        assert(last.content.includes(marker));
        delta.content = "Host verified";
        break;
      case 4:
        tool("Read", { file_path: "/result.txt" });
        break;
      case 5:
        assert(last.content.includes(marker), "missing file after reconnect");
        delta.content = "Read verified";
        break;
      case 6:
        assert(!names.has("memory"));
        assert(!body.tools.some((t) => t.function.name === "Bash"));
        tool("call_dynamic_tool", {
          tool_name: "Write",
          arguments: { file_path: "/blocked.txt", content: "blocked" },
        });
        break;
      case 7:
        assert.match(last.content, /read.only|disabled/i);
        delta.content = "Plan verified";
        break;
      case 8:
        assert(names.has("memory"));
        assert(prompt.includes("bore-notes") && !prompt.includes(manual));
        tool("skills_list", {});
        break;
      case 9:
        assert(last.content.includes("bore-notes"));
        tool("skill_view", { name: "bore-notes", file_path: "" });
        break;
      case 10:
        assert(last.content.includes(manual));
        tool("memory", { target: "memory", operations: [{ action: "add", content: fact }] });
        break;
      case 11:
        assert.equal(JSON.parse(last.content).success, true);
        tool("memory", { target: "user", operations: [{ action: "add", content: personal }] });
        break;
      case 12:
        assert.equal(JSON.parse(last.content).success, true);
        delta.content = "Memory saved";
        break;
      case 13:
        assert(prompt.includes(fact) && prompt.includes(personal));
        assert(!prompt.includes(history));
        tool("session_search", { query: history });
        break;
      case 14:
        assert(last.content.includes(conversationId) && last.content.includes(history), last.content);
        delta.content = "Recall verified";
        break;
      case 15:
        assert(prompt.includes(root + "-2"));
        assert(prompt.includes(personal) && !prompt.includes(fact));
        assert(prompt.includes("bore-notes"));
        tool("session_search", { query: history });
        break;
      case 16:
        assert.deepEqual(JSON.parse(last.content).results, []);
        delta.content = "Project boundary verified";
        break;
      case 17:
        assert(prompt.includes(root) && !prompt.includes(root + "-2"));
        assert(!prompt.includes(personal) && !prompt.includes(fact) && !prompt.includes("bore-notes"));
        delta.content = "Account boundary verified";
        break;
      case 18:
        assert(body.messages.some((row) => row.role === "user" && JSON.stringify(row.content).includes(history)));
        assert(body.messages.some((row) => row.role === "assistant" && row.content === "Memory saved"));
        assert(prompt.includes(fact) && prompt.includes(personal));
        tool("session_search", { query: history });
        break;
      case 19:
        assert.deepEqual(JSON.parse(last.content).results, []);
        delta.content = "Current thread excluded";
        break;
      default:
        throw Error("unexpected model call");
    }
    res.writeHead(200, { "content-type": "text/event-stream" });
    const chunk = {
      id: "test",
      object: "chat.completion.chunk",
      created: 0,
      model,
      choices: [{ index: 0, delta, finish_reason: null }],
    };
    res.write("data: " + JSON.stringify(chunk) + "\n\n");
    await wait(35);
    res.write(
      "data: " +
        JSON.stringify({
          ...chunk,
          choices: [
            {
              index: 0,
              delta: {},
              finish_reason: delta.content ? "stop" : "tool_calls",
            },
          ],
          usage: { prompt_tokens: 10, completion_tokens: 5, total_tokens: 15 },
        }) +
        "\n\n",
    );
    res.end("data: [DONE]\n\n");
  } catch (e) {
    failures.push(e);
    console.error(e.message);
    res.writeHead(400);
    res.end("mock assertion failed");
  }
});
provider.listen(18754, "127.0.0.1");
await once(provider, "listening");
async function api(path, auth, data, extra = {}, status = 200) {
  const response = await fetch("http://127.0.0.1:3000/api/" + path, {
    method: data ? "POST" : "GET",
    signal: AbortSignal.timeout(90000),
    headers: {
      "content-type": "application/json",
      ...(auth ? { authorization: "Bearer " + auth } : {}),
      ...extra,
    },
    body: data ? JSON.stringify(data) : undefined,
  });
  assert.equal(response.headers.get("x-bore-server"), "rust");
  const text = await response.text();
  if (status === 200)
    assert(response.ok, path + " " + response.status + " " + text.slice(-300));
  else assert.equal(response.status, status);
  return response.headers.get("content-type")?.includes("event-stream")
    ? text
    : JSON.parse(text);
}
const credentials = () => ({ username: "bore-host-" + randomUUID(), password: randomUUID() });
const origin = "http://127.0.0.1:3000";
try {
  const login = credentials();
  const a = await api("auth/register", null, login);
  const b = await api("auth/register", null, credentials());
  for (const account of [a, b]) {
    assert.match(account.host.status, /^(ready|allocating)$/);
    assert.equal((await api("auth/me", account.token)).user.id, account.user.id);
  }
  const again = await api("auth/login", null, login);
  assert.equal(again.user.id, a.user.id);
  if (a.host.status === "ready") assert.equal(again.host.sandboxId, a.host.sandboxId);
  const session = { cookie: "auth_token=" + again.token };
  const ready = await fetch(origin + "/health/ready");
  assert.equal((await ready.json()).runtime, "bore-server");
  for (const path of ["/account", "/projects", "/devices"]) {
    const page = await fetch(origin + path, { headers: session, redirect: "manual" });
    assert.equal(page.status, 200, path);
    assert.match(await page.text(), /__NEXT_DATA__/);
  }
  assert.equal((await fetch(origin + "/account", { redirect: "manual" })).status, 307);
  assert.equal((await fetch(origin + "/_bore/ready")).status, 404);
  assert((await api("v1/models", a.token)).data.some(entry => entry.id === model));
  assert(!JSON.stringify(await api("chat/models", a.token)).includes("local-fixture"));
  console.log("PASS Rust login, warm-up, cookie SSR, redirects, private routes and model list");
  const project = await api("projects", a.token, {
    name: projectName,
    files: {},
  });
  assert.equal(project.workspace.directoryName, projectName);
  assert((await api("projects", a.token)).some(p => p.token === project.token));
  assert(!(await api("projects", b.token)).some(p => p.token === project.token));
  const headers = { "x-project-token": project.token };
  const msg = {
    model,
    stream: true,
    messages: [{ role: "user", content: "Test the host." }],
  };
  await api("v2/chat/completions", b.token, msg, headers, 403);
  const host = async (person) =>
    (await api("core/sandbox/hostStatus", person.token)).host;
  for (let retry = 0; retry < 30; retry++) {
    const one = await host(a),
      two = await host(b);
    if (one.status === "ready" && two.status === "ready") {
      assert.equal(one.runtime, "hermes");
      assert.equal(two.runtime, "hermes");
      expectedOwner = "user-" + a.user.id;
      assert.equal(one.username, "bore");
      assert.equal(one.hostname, "bore-cloud");
      assert.notEqual(one.sandboxId, two.sandboxId);
      break;
    }
    await wait(300);
  }
  assert(expectedOwner);
  console.log("PASS independent cloud hosts and cross-account denial");
  const events = await api("v2/chat/completions", a.token, msg, headers);
  for (const key of [
    "host_connected",
    '"runtime":"hermes"',
    "tool_result",
    "Host verified",
    "files_updated",
    marker,
  ]) {
    assert(events.includes(key), "missing " + key + ": " + events.slice(-600));
  }
  console.log("PASS authenticated web SSE, multi-round host Bash/Read, export");
  const result = await api(
    "v1/chat/completions",
    a.token,
    { ...msg, stream: false },
    headers,
  );
  assert.equal(result.choices[0].message.content, "Read verified");
  console.log("PASS Hermes text route reopens saved host file");
  const plan = await api(
    "v2/chat/completions",
    a.token,
    { ...msg, permissionMode: "plan" },
    headers,
  );
  assert(plan.includes("Plan verified"), plan.slice(-600));
  console.log("PASS plan mode rejects dynamic writes and excludes memory writes");
  await api("skills", a.token, {
    name: "bore-notes", description: "Internal notebook", content: "Use the notebook code " + manual,
  }, {}, 201);
  const turn = async (who, token, options, reply) => {
    const events = await api("v2/chat/completions", who.token,
      { ...msg, conversationId: randomUUID(), ...options }, { "x-project-token": token });
    assert(events.includes(reply), events.slice(-600));
  };
  await turn(a, project.token, {
    conversationId, selectedSkills: ["bore-notes"],
    messages: [{ role: "user", content: "Record this test " + history }],
  }, "Memory saved");
  await turn(a, project.token, {}, "Recall verified");
  console.log("PASS native skill discovery, loading, memory and project conversation recall");
  const other = await api("projects", a.token, { name: projectName, files: {} });
  const foreign = await api("projects", b.token, { name: projectName, files: {} });
  assert.equal(other.workspace.directoryName, projectName + "-2");
  assert.equal(foreign.workspace.directoryName, projectName);
  await turn(a, other.token, {}, "Project boundary verified");
  await turn(b, foreign.token, {}, "Account boundary verified");
  await turn(a, project.token, { conversationId }, "Current thread excluded");
  assert.equal(step, 19);
  assert.deepEqual(failures, []);
  console.log("PASS preference sharing and project/account isolation");
} finally {
  provider.close();
  provider.closeAllConnections();
}
