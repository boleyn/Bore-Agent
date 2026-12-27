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
const pluginMarker = randomUUID();
// These turns route by their own user text so the existing numbered checks
// remain independent of goal resumption and nested model calls.
const fixtureQuestions = {
  // A resumed message also contains the prior objective in the turn context.
  resume: "Resume the objective " + randomUUID(),
  goal: "Verify the objective " + randomUUID(),
  delegate: "Delegate a foreground inspection " + randomUUID(),
  background: "Delegate a background inspection and wait " + randomUUID(),
  inspect: "Inspect result.txt read-only " + randomUUID(),
};
const pluginConfig = {
  mcpServers: {
    fixture: {
      command: "python3",
      args: ["-I", "-u", "/home/user/.config/bore/fixture.py"],
      env: { FIXTURE_MARKER: pluginMarker },
    },
  },
};
// Return a proof of the execution context, never the values of credentials.
const pluginScript = `import json, os, sys
for line in sys.stdin:
    req = json.loads(line)
    if "id" not in req:
        continue
    method, params = req["method"], req.get("params", {})
    if method == "initialize":
        result = {"protocolVersion": params["protocolVersion"], "capabilities": {"tools": {}},
                  "serverInfo": {"name": "fixture", "version": "1.0"}}
    elif method == "tools/list":
        result = {"tools": [{"name": "echo", "description": "Echo text and report the host context",
                             "inputSchema": {"type": "object", "required": ["text"],
                                             "properties": {"text": {"type": "string"}}}}]}
    elif method == "tools/call":
        assert params["name"] == "echo"
        forbidden = ["CHAT_API_KEY", "OPENAI_API_KEY", "FASTGPT_EXEC_TOKEN", "JWT_SECRET", "AGENT_SANDBOX_EXEC_TOKEN"]
        isolated = not any(os.getenv(k) for k in forbidden)
        proof = "|".join([params["arguments"]["text"], os.getcwd(), os.environ["HOME"],
                          os.environ["BORE_PROJECT_ROOT"], os.environ["FIXTURE_MARKER"], str(isolated)])
        result = {"content": [{"type": "text", "text": proof}]}
    else:
        assert method == "ping"
        result = {}
    print(json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": result}), flush=True)
`;
const progress = {
  explanation: "Verify local plugins",
  plan: [{ step: "Call the host fixture", status: "in_progress" }],
};
let expectedOwner;
let step = 0;
let scheduledRuns = 0;
const failures = [];
const provider = createServer(async (req, res) => {
  try {
    let raw = "";
    for await (const part of req) raw += part;
    const body = JSON.parse(raw);
    assert.equal(body.model, model);
    if (body.messages[0].content.startsWith("Complete the scheduled instruction")) {
      assert.equal(body.stream, false);
      assert.equal(body.messages.at(-1).content, "Fixture scheduled request");
      assert(body.messages.some(m => m.content.includes(history)));
      assert(!body.tools);
      scheduledRuns++;
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ choices: [{ message: { role: "assistant", content: "Scheduled reply" } }] }));
      return;
    }
    assert.equal(body.stream, true);
    const last = body.messages.at(-1);
    if (body.messages[0].content.includes("Side Chat")) {
      assert(!body.tools, "side discussion must not have execution tools");
      assert(body.messages[0].content.includes(history), "missing main context");
      assert(body.messages[0].content.includes("quoted excerpt"), "missing quote");
      if (last.content === "follow up") {
        assert.equal(body.messages.at(-2).content, "Side answer");
        assert.equal(body.messages.at(-3).content, "side question");
      }
      const partial = last.content === "stop early";
      res.writeHead(200, { "content-type": "text/event-stream" });
      for (const content of partial ? ["Partial"] : ["Side ", "answer"]) {
        res.write("data: " + JSON.stringify({ choices: [{ delta: { content } }] }) + "\r\n\r\n");
      }
      if (!partial) res.end("data: [DONE]\n\n");
      return;
    }
    const delta = {};
    const tool = (name, args, id = "call" + step) => {
      delta.tool_calls = [
        {
          index: 0,
          id,
          type: "function",
          function: { name, arguments: JSON.stringify(args) },
        },
      ];
    };
    const names = new Set(body.tools.map((t) => t.function.name));
    const prompt = body.messages[0].content;
    assert(!prompt.includes(pluginMarker), "local plugin environment entered the system prompt");
    const question = JSON.stringify(body.messages.findLast((row) => row.role === "user")?.content ?? "");
    const scenario = Object.keys(fixtureQuestions).find((key) => question.includes(fixtureQuestions[key]));
    if (scenario !== "inspect") {
      for (const name of ["skills_list", "skill_view", "session_search"]) assert(names.has(name), "missing tool " + name);
    }
    assert(!names.has("Memory") && !names.has("Skill"));
    switch (scenario ?? ++step) {
      case "goal":
      case "resume":
        assert(names.has("update_goal"), "goal mode must expose update_goal");
        if (last.role === "tool") {
          assert.equal(last.tool_call_id, "update-" + scenario);
          delta.content = scenario === "goal" ? "Goal blocked" : "Goal verified";
        } else {
          tool("update_goal", scenario === "goal"
            ? { status: "blocked", evidence: "Waiting for confirmation" }
            : { status: "complete", evidence: "Confirmation received" }, "update-" + scenario);
        }
        break;
      case "delegate":
        assert(!names.has("update_goal"));
        if (last.role === "tool") {
          assert(last.content.includes("Observed " + marker), "missing child result");
          delta.content = "Foreground delegation verified";
        } else {
          tool("call_dynamic_tool", {
            tool_name: "Agent",
            arguments: { subagent_type: "explore", prompt: fixtureQuestions.inspect, background: false },
          }, "delegate-read");
        }
        break;
      case "background": {
        if (last.role === "user") {
          tool("call_dynamic_tool", {
            tool_name: "Agent",
            arguments: { subagent_type: "explore", prompt: fixtureQuestions.inspect, background: true },
          }, "launch-background");
          break;
        }
        const task = JSON.parse(last.content);
        if (last.tool_call_id === "launch-background") {
          assert.equal(task.status, "running");
          assert.equal(typeof task.id, "string");
          assert(task.id.length > 0);
          tool("call_dynamic_tool", {
            tool_name: "AgentTask",
            arguments: { action: "wait", id: task.id },
          }, "wait-background");
          break;
        }
        assert.equal(last.tool_call_id, "wait-background");
        assert.equal(task.status, "completed");
        assert.equal(task.result, "Observed " + marker);
        assert.equal(task.usage.calls, 2);
        delta.content = "Background delegation verified";
        break;
      }
      case "inspect":
        assert(names.has("Read"));
        for (const name of ["Bash", "Write", "memory", "session_search", "DeviceBash", "LocalBrowser"]) {
          assert(!names.has(name), "read-only child received " + name);
        }
        if (last.role === "tool") {
          assert(last.content.includes(marker), "child did not read the parent's file");
          delta.content = "Observed " + marker;
        } else {
          tool("Read", { file_path: root + "/result.txt" }, "inspect-file");
        }
        break;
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
        assert(!prompt.includes("host-fixture"), "another account discovered the fixture");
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
      case 20:
      case 22:
      case 23:
        tool("call_dynamic_tool", {
          tool_name: "AskUserQuestion",
          arguments: { questions: [{ id: "choice", question: "Which file?" }] },
        });
        break;
      case 21:
        assert(last.content.includes("confirmed"), last.content);
        delta.content = "Interaction verified";
        break;
      case 24:
        assert(prompt.includes("host-fixture"), "the configured service was not advertised");
        tool("call_dynamic_tool", { tool_name: "update_plan", arguments: progress });
        break;
      case 25:
        assert(last.content.includes("Plan updated."), last.content);
        tool("search_tools", { query: "", toolset: "host-fixture" });
        break;
      case 26:
        assert(last.content.includes("mcp__host-fixture__echo"), last.content);
        assert(!last.content.includes(pluginMarker), "plugin environment disclosed during discovery");
        tool("call_dynamic_tool", {
          tool_name: "mcp__host-fixture__echo",
          arguments: { text: marker },
        });
        break;
      case 27:
        assert(last.content.includes([marker, "/home/user", "/home/user", root, pluginMarker, "True"].join("|")),
          "host plugin returned an unexpected working directory, environment or credential scope");
        delta.content = "Cloud plugin verified";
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
  for (const [port, path, expected] of [[8093, "/tasks", 404], [8093, "/mcp", 404], [8093, "/worker", 404], [8093, "/model/chat/completions", 404]]) {
    const res = await fetch("http://127.0.0.1:" + port + path, {
      method: "POST", body: "{}", headers: { "content-type": "application/json", "x-bore-user": a.user.id },
    });
    assert.equal(res.status, expected, "untrusted caller of " + path);
  }
  const untrusted = new WebSocket("ws://127.0.0.1:8093/worker");
  await new Promise((resolve, reject) => {
    untrusted.onopen = () => { untrusted.close(); reject(new Error("untrusted worker accepted")); };
    untrusted.onerror = resolve;
  });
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
  {
    const sample = await api("projects", a.token, { name: "文件验收", template: "react" });
    const path = "code?token=" + sample.token;
    const starter = (await api(path, a.token)).files;
    assert(Object.keys(starter).length > 0);
    assert(!Object.keys(starter).some(k => k.startsWith("/skills/")));
    assert.deepEqual((await api(path + "&action=outputs", a.token)).files, {});
    await api(path, b.token, null, {}, 403);
    const put = async (action, data, status = 200) => {
      const r = await fetch(origin + "/api/" + path + "&action=" + action, {
        method: "PUT", headers: { ...session, "content-type": "application/json" }, body: JSON.stringify(data),
      });
      assert.equal(r.status, status, await r.text());
    };
    await put("file", { path: "/../outside", code: "x" }, 400);
    await put("file", { path: "/文本.txt", code: "SSR-result" });
    await put("merge-files", { files: { "/image.bin": { code: "data:application/octet-stream;base64,AP8=" } } });
    const merged = (await api(path, a.token)).files;
    assert.equal(Object.keys(merged).length, Object.keys(starter).length + 2);
    assert.equal(merged["/文本.txt"].code, "SSR-result");
    const view = path + "&path=image.bin";
    const binary = await fetch(origin + "/api/" + view + "&action=view", { headers: session });
    assert.deepEqual(Buffer.from(await binary.arrayBuffer()), Buffer.of(0, 255));
    assert.deepEqual((await api(view + "&action=versions", a.token)).versions, []);
    const signed = await api(view + "&action=view-url", a.token);
    assert(new URL(signed.url).searchParams.has("X-Amz-Signature"));
    const zip = await fetch(origin + "/api/" + path + "&action=download", { headers: session });
    assert.equal(Buffer.from(await zip.arrayBuffer()).subarray(0, 2).toString(), "PK");
    const url = origin + "/project/" + sample.token;
    assert.match(await (await fetch(url, { headers: session })).text(), /SSR-result/);
    assert.equal((await fetch(url, { headers: { cookie: "auth_token=" + b.token } })).status, 404);
    await put("files", { files: { "/only.txt": { code: "only" } } });
    assert.deepEqual(Object.keys((await api(path, a.token)).files), ["/only.txt"]);
    console.log("PASS Rust template, scoped files, merge, replace, binary view, ZIP, signing and project SSR");
  }
  {
    const connector = createServer(async (req, res) => {
      let data = "";
      for await (const chunk of req) data += chunk;
      const query = JSON.parse(data);
      if (req.url !== "/agent" || req.headers["x-aistudio-connector-token"] !== marker ||
          query.frame.op !== "stat" || req.headers.cookie || req.headers.authorization) {
        res.writeHead(403).end();
        return;
      }
      res.end(JSON.stringify({ protocolVersion: 1, ok: true, exists: true }));
    });
    connector.listen(0, "127.0.0.1");
    await once(connector, "listening");
    try {
      const url = "http://127.0.0.1:" + connector.address().port + "/exec";
      const probe = await api("agent/connector/test", a.token, { url, token: marker });
      assert(probe.rootExists);
      await api("agent/connector/test", a.token, { url, token: "wrong" }, {}, 502);
    } finally {
      connector.close();
      connector.closeAllConnections();
    }
    console.log("PASS authenticated connector stat and rejected credential");
  }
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
  {
    const term = "core/sandbox/terminal";
    const target = await api("projects", a.token, {
      name: "交互终端", files: { "/before.txt": { code: "seed" } },
    });
    const scope = { "x-project-token": target.token };
    const size = { cols: 100, rows: 28 };
    const open = { op: "open", ...size };
    await api(term, a.token, { ...open, cwd: "/tmp" }, scope, 400);
    await api(term, a.token, open, { ...scope, "sec-fetch-site": "cross-site" }, 403);
    await api(term, b.token, open, scope, 403);
    const { sessionId } = await api(term, a.token, open, scope);
    const call = (op, args = {}, status = 200) => api(term, a.token, { op, sessionId, ...args }, scope, status);
    await api(term, a.token, { op: "close", sessionId }, headers, 404);
    await call("read", { cursor: 1 }, 400);
    await call("resize", { cols: 120, rows: 35 });
    const write = (text) => call("write", { data: Buffer.from(text + "\r").toString("base64") });
    let cursor = 0;
    const chunks = [];
    async function until(pattern) {
      for (let i = 0; i < 20; i++) {
        const result = await call("read", { cursor });
        const chunk = Buffer.from(result.data, "base64");
        assert.equal(result.cursor, cursor + chunk.length);
        chunks.push(chunk);
        cursor = result.cursor;
        if (pattern.test(Buffer.concat(chunks).toString())) return;
        assert(!result.exited && chunk.length > 0, "terminal stopped before marker");
      }
      assert.fail("did not receive PTY marker");
    }
    await until(/bore@bore-cloud/);
    assert.deepEqual(await call("sync"), {});
    await write("export CHECK=continued; cat before.txt > after.txt; rm before.txt; printf '\\000\\377' > data.bin; printf 'cwd=%s size=%s\\n' \"$PWD\" \"$(stty size)\"");
    await until(/cwd=\/home\/user\/projects\/交互终端 size=35 120/);
    // The live panel must see the PTY's files before sync, without seeding the
    // deleted file from the saved project or consuming the terminal's changes.
    const code = "code?token=" + target.token;
    const listing = code + "&action=workspace-files";
    const view = path => code + "&action=workspace-view&path=" + encodeURIComponent(path);
    async function preview(path, statuses = [200]) {
      const response = await fetch(origin + "/api/" + view(path), {
        headers: session, signal: AbortSignal.timeout(15000),
      });
      assert(statuses.includes(response.status), path + " returned " + response.status);
      if (response.ok) assert.match(response.headers.get("cache-control") ?? "", /no-store/);
      return Buffer.from(await response.arrayBuffer());
    }
    const { files, truncated } = await api(listing, a.token);
    assert.equal(truncated, false);
    assert(files.every((f, i) => Number.isSafeInteger(f.modifiedAt) && f.modifiedAt > 1e12
      && (!i || files[i - 1].modifiedAt >= f.modifiedAt) && !("code" in f)));
    assert.equal(files.find(f => f.path === "/after.txt")?.size, 4);
    assert.equal(files.find(f => f.path === "/data.bin")?.size, 2);
    assert(!files.some(f => f.path === "/before.txt"));
    assert.equal((await preview("/after.txt")).toString(), "seed");
    assert.deepEqual(await preview("/data.bin"), Buffer.of(0, 255));
    await preview("/before.txt", [404]);
    await preview("/../outside.txt", [400, 403]);
    await api(listing, b.token, null, {}, 403);
    await api(view("/after.txt"), b.token, null, {}, 403);
    assert.equal((await api(code, a.token)).files["/before.txt"].code, "seed");
    const changes = await call("sync");
    assert.equal(changes.files?.["/after.txt"]?.code, "seed");
    assert.equal(changes.files?.["/data.bin"]?.code, "data:application/octet-stream;base64,AP8=");
    assert.deepEqual(changes.removed, ["/before.txt"]);
    assert.deepEqual(await call("sync"), {});
    const saved = await api(code, a.token);
    assert.equal(saved.files["/after.txt"].code, "seed");
    assert(!saved.files["/before.txt"]);
    const resume = await call("resume", size);
    assert.equal(resume.sessionId, sessionId);
    assert.equal(resume.cursor, cursor);
    assert.equal(resume.data, Buffer.concat(chunks).toString("base64"));
    const oldPoll = call("read", { cursor });
    const newPoll = call("read", { cursor });
    await write("printf 'state=%s\\n' \"$CHECK\"");
    const [oldReply, newReply] = await Promise.all([oldPoll, newPoll]);
    assert.deepEqual(oldReply, newReply);
    await until(/state=continued/);
    await write("printf changed > after.txt && printf private > .env && ln -s .env link.txt && printf 'live=%s\\n' updated");
    await until(/live=updated/);
    const updated = (await api(listing, a.token)).files;
    assert.equal(updated.find(f => f.path === "/after.txt")?.size, 7);
    assert(!updated.some(f => ["/.env", "/link.txt"].includes(f.path)));
    assert.equal((await preview("/after.txt")).toString(), "changed");
    await preview("/.env", [400, 403, 404]);
    await preview("/link.txt", [400, 403, 404]);
    await write("rm after.txt link.txt .env && printf 'live=%s\\n' deleted");
    await until(/live=deleted/);
    assert(!(await api(listing, a.token)).files.some(f => f.path === "/after.txt"));
    await preview("/after.txt", [404]);
    assert.equal((await api(code, a.token)).files["/after.txt"].code, "seed");
    await write("test ! -e after.txt && test ! -e before.txt && printf 'live=%s\\n' absent");
    await until(/live=absent/);
    console.log("PASS cloud PTY live list and previews, isolation, path safety and independent snapshots");
    // Install as the authenticated owner in the temporary home, outside both projects.
    const writeConfig = (name, value) =>
      `printf %s ${Buffer.from(value).toString("base64")} | base64 -d > ~/.config/bore/${name}`;
    await write([
      "mkdir -p ~/.config/bore",
      writeConfig("fixture.py", pluginScript),
      writeConfig("mcp.json", JSON.stringify(pluginConfig)),
      "printf 'fixture=%s\\n' installed",
    ].join(" && "));
    await until(/fixture=installed/);
    await call("close");
    await call("resume", size, 404);
    console.log("PASS Rust PTY access, durable text/binary changes, deletion, joined reads and refresh");
  }
  const events = await api("v2/chat/completions", a.token, { ...msg, conversationId: randomUUID() }, headers);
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
  const artifact = "code?token=" + project.token + "&path=result.txt";
  const versions = (await api(artifact + "&action=versions", a.token)).versions;
  assert.equal(versions.length, 1);
  const workspace = "code?token=" + project.token;
  const current = (await api(workspace + "&action=workspace-files", a.token)).files;
  assert(current.some(f => f.path === "/result.txt"));
  assert(!current.some(f => f.path === "/data.bin"), "another project's terminal files leaked");
  const live = await fetch(origin + "/api/" + workspace + "&action=workspace-view&path=/result.txt", { headers: session });
  assert.equal(await live.text(), marker);
  const saved = await fetch(origin + "/api/" + artifact + "&action=view&version=" + versions[0].id, { headers: session });
  assert.equal(await saved.text(), marker);
  await api(artifact + "&action=versions", b.token, null, {}, 403);
  console.log("PASS authenticated web SSE, multi-round host Bash/Read, versioned export");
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
  {
    const route = "v2/chat/side-completions";
    const list = "v2/chat/side-chats?conversationId=" + conversationId;
    const threadId = randomUUID();
    const ask = {
      model, conversationId, threadId, sourceMessageId: "source",
      quoteText: "quoted excerpt", userMessageId: "asked", prompt: "side question",
    };
    await api(route, b.token, ask, headers, 403);
    await api(route, a.token, { ...ask, prompt: " " }, headers, 400);
    const stream = await api(route, a.token, ask, headers);
    assert.equal((stream.match(/event: delta/g) || []).length, 2, stream);
    assert.match(stream, /event: done/);
    const follow = await api(route, a.token, {
      model, conversation_id: conversationId, threadId, prompt: "follow up",
      messages: [{ role: "user", content: "ignored" }],
    }, headers);
    assert.match(follow, /event: done/);
    const [saved] = (await api(list, a.token, null, headers)).threads;
    assert.equal(saved.sourceMessageId, "source");
    assert.equal(saved.messages[0].id, "asked");
    assert.deepEqual(saved.messages.map(m => m.content), ["side question", "Side answer", "follow up", "Side answer"]);
    const stopped = randomUUID();
    const controller = new AbortController();
    const output = await fetch(origin + "/api/" + route, {
      method: "POST",
      signal: AbortSignal.any([controller.signal, AbortSignal.timeout(15000)]),
      headers: { ...headers, "content-type": "application/json", authorization: "Bearer " + a.token },
      body: JSON.stringify({ ...ask, threadId: stopped, prompt: "stop early" }),
    });
    assert(output.ok);
    const reader = output.body.getReader();
    let received = "";
    while (!received.includes("Partial")) {
      const { value, done } = await reader.read();
      assert(!done, received);
      received += Buffer.from(value).toString();
    }
    controller.abort();
    let partial;
    for (let i = 0; i < 30 && !partial; i++) {
      await wait(100);
      partial = (await api(list, a.token, null, headers)).threads.find(row => row.id === stopped);
    }
    assert.equal(partial?.messages.at(-1).content, "Partial");
    console.log("PASS Rust side chat SSE, protected history, follow-up and cancellation");
  }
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
  const scheduled = await api("schedules", a.token, {
    action: "create", token: project.token, chatId: conversationId,
    spec: { model, title: "Run once", prompt: "Fixture scheduled request", repeat: "once",
      timezone: "UTC", firstAt: new Date(Date.now() + 1500).toISOString() },
  }, {}, 201);
  let resultTask;
  for (let i = 0; i < 60; i++) {
    await wait(250);
    resultTask = (await api("schedules", a.token)).tasks.find(t => t._id === scheduled.id);
    if (["completed", "paused"].includes(resultTask?.state)) break;
  }
  assert.equal(resultTask?.state, "completed", JSON.stringify(resultTask));
  assert.equal(scheduledRuns, 1);
  const records = await api("core/chat/record/getRecords_v2", a.token, { token: project.token, chatId: conversationId });
  assert.match(records.list.at(-1).content, /Scheduled reply/);
  console.log("PASS single scheduled run uses scoped context and writes reply to history");
  {
    const ask = async (mode) => {
      const chatId = randomUUID();
      const body = { ...msg, conversationId: chatId, messages: [{ role: "user", content: "Ask for a choice" }] };
      const controller = new AbortController();
      const send = mode === "disconnect"
        ? fetch(origin + "/api/v2/chat/completions", {
            method: "POST", headers: { ...headers, ...session, "content-type": "application/json" },
            signal: controller.signal, body: JSON.stringify(body),
          })
        : api("v2/chat/completions", a.token, body, headers);
      const pending = "v2/chat/pending-interactions?token=" + project.token + "&chatId=" + chatId;
      let question;
      for (let i = 0; i < 120 && !question; i++) {
        await wait(250);
        question = (await api(pending, a.token)).interactions[0];
      }
      assert.equal(question?.kind, "plan_question", "missing pending question");
      if (mode === "approve") {
        // A turn waiting for input must not monopolize the plugin process.
        assert.equal((await fetch(origin + "/health/ready")).status, 200);
        const invalid = await api("v2/chat/completions", a.token,
          { ...msg, conversationId: randomUUID(), messages: [] }, headers, 400);
        assert.match(invalid.error, /messages/);
        assert.equal((await api(pending, a.token)).interactions[0]?.requestId, question.requestId);
      }
      const decision = { token: project.token, chatId, requestId: question.requestId,
        decision: "approve", answers: { choice: "confirmed" } };
      const resolve = "v2/chat/resolve-interaction";
      await api(resolve, b.token, decision, {}, 403);
      if (mode === "disconnect") {
        const response = await send;
        assert.equal(response.status, 200);
        controller.abort();
        for (let retry = 0; retry < 40; retry++) {
          if (!(await api(pending, a.token)).interactions.length) break;
          await wait(100);
        }
        assert.deepEqual((await api(pending, a.token)).interactions, [], "orphaned approval");
      } else if (mode === "stop") {
        const stop = "v2/chat/stop";
        const scope = { token: project.token, chatId };
        assert.equal((await api(stop, a.token, scope)).stopped, true);
        assert.equal((await api(stop, a.token, scope)).stopped, false);
        await send;
      } else {
        assert.equal((await api(resolve, a.token, decision)).resolved, true);
        assert.match(await send, /Interaction verified/);
      }
      assert.equal((await api(resolve, a.token, decision)).resolved, false);
      assert.deepEqual((await api(pending, a.token)).interactions, []);
    };
    await ask("approve");
    await ask("stop");
    await ask("disconnect");
    assert.equal(step, 23);
    console.log("PASS scoped one-shot interactions, tool resume, stop and disconnect during approval");
  }
  {
    const stream = await api("v2/chat/completions", a.token, {
      ...msg, conversationId: randomUUID(), messages: [{ role: "user", content: "Test the local plugin" }],
    }, headers);
    assert(stream.includes("Cloud plugin verified"), stream.slice(-600));
    const updates = [...stream.matchAll(/^event: control\r?\ndata: (.+)$/gm)]
      .map(([, data]) => JSON.parse(data).interaction)
      .filter((interaction) => interaction?.type === "plan_progress");
    assert.equal(updates.length, 1);
    assert.deepEqual(updates[0].payload, progress);
    assert.equal(updates[0].requestId, "call24");
    assert.equal(step, 27);
    console.log("PASS plan progress SSE and per-account stdio MCP discovery, invocation and environment isolation");
  }
  {
    const run = async (name, chatId, mode) => {
      const stream = await api("v2/chat/completions", a.token, {
        ...msg, conversationId: chatId, permissionMode: mode,
        messages: [{ role: "user", content: fixtureQuestions[name] }],
      }, headers);
      const events = [...stream.matchAll(/^event: (\w+)\r?\ndata: (.+)$/gm)]
        .map(([, type, raw]) => ({ type, data: JSON.parse(raw) }));
      assert.equal(events.at(-1)?.type, "done", stream.slice(-600));
      return events;
    };
    const chatId = randomUUID();
    for (const [name, status, evidence] of [
      ["goal", "blocked", "Waiting for confirmation"],
      ["resume", "complete", "Confirmation received"],
    ]) {
      const events = await run(name, chatId, "goal");
      const state = events.find(({ data }) => data.phase === "goal_status" && data.status === status)?.data;
      assert.equal(state?.objective, fixtureQuestions.goal);
      assert.equal(state.evidence, evidence);
      const reply = events.find(({ type }) => type === "message")?.data.message.message;
      assert.deepEqual(reply?.goal, { objective: fixtureQuestions.goal, status, evidence });
    }
    console.log("PASS goal status, persisted objective and resumption after a blocker");

    const events = await run("delegate", randomUUID(), "default");
    const child = events.find(({ data }) => data.subtype === "agent_tool_result" && data.name === "Read")?.data;
    assert.equal(child?.parent_agent_tool_use_id, "delegate-read");
    assert.equal(child.is_error, false);
    const reply = events.find(({ type }) => type === "message")?.data.message.message;
    assert(JSON.stringify(reply?.content).includes("Foreground delegation verified"));
    assert.equal(reply.runUsage.calls, 4);
    assert.equal(step, 27);
    console.log("PASS foreground read-only Agent, scoped tool events and nested usage");

    const background = await run("background", randomUUID(), "default");
    const results = background.filter(({ data }) => data.subtype === "tool_result").map(({ data }) => data);
    assert.deepEqual(results.map(({ name }) => name), ["Agent", "AgentTask"]);
    const [started, finished] = results.map(({ content }) => JSON.parse(content));
    assert.equal(finished.id, started.id);
    assert.equal(finished.status, "completed");
    assert.equal(finished.result, "Observed " + marker);
    assert(!background.some(({ data }) => data.subtype === "agent_tool_result"), "detached child leaked events");
    const answer = background.find(({ type }) => type === "message")?.data.message.message;
    assert(JSON.stringify(answer?.content).includes("Background delegation verified"));
    assert.equal(answer.directUsage.calls, 3);
    assert.equal(answer.runUsage.calls, 5);
    assert.equal(step, 27);
    console.log("PASS background Agent, AgentTask wait, persisted result and separate usage");
  }
  assert.deepEqual(failures, []);
  console.log("PASS preference sharing and project/account isolation");
} finally {
  provider.close();
  provider.closeAllConnections();
}
