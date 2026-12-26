import assert from "node:assert/strict";
import { createServer } from "node:http";
import { randomUUID } from "node:crypto";
import { once } from "node:events";
import { setTimeout as wait } from "node:timers/promises";

const model = "gpt-6.1-sol";
const marker = randomUUID();
let expectedHost;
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
    switch (++step) {
      case 1:
        assert(body.tools.some((t) => t.function.name === "Bash"));
        tool("Bash", {
          command:
            'hostname; test ! -e /var/run/docker.sock && test -z "$CHAT_API_KEY" && test -z "$FASTGPT_EXEC_TOKEN" && printf "' +
            marker +
            '" > result.txt',
        });
        break;
      case 2:
        assert(
          last.content.includes(expectedHost) &&
            last.content.includes("exit code: 0"),
          "wrong execution host",
        );
        tool("Read", { file_path: "/result.txt" });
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
    name: "Rust 端到端",
    files: {},
  });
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
      expectedHost = one.sandboxId;
      assert.notEqual(one.sandboxId, two.sandboxId);
      break;
    }
    await wait(300);
  }
  assert(expectedHost);
  console.log("PASS independent cloud hosts and cross-account denial");
  const events = await api("v2/chat/completions", a.token, msg, headers);
  for (const key of [
    "host_connected",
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
  assert.equal(step, 7);
  assert.deepEqual(failures, []);
  console.log("PASS plan mode rejects dynamic writes");
} finally {
  provider.close();
  provider.closeAllConnections();
}
