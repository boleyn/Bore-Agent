import { expect, test } from "bun:test";
import { conversationGroups, requestTokens } from "./budget";
import { mkdtemp, readdir, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { ChatCompletionMessageParam } from "openai/resources/chat/completions";
import type { Sandbox } from "../sandbox/types";
import { openLocalHost } from "../sandbox/environments/stdio";
import { hostChannel } from "../sandbox/environments/connector";
import { runAgentLoop } from "../app/agentLoop";
import { ToolRegistry } from "../tools/registry";

const stored = new Map<string, string>();
const base = { model: "test", maxContext: 8192, systemPrompt: "system" };
async function prepareContext(messages: ChatCompletionMessageParam[]) {
  const root = await mkdtemp(join(tmpdir(), "bore-context-"));
  const host = hostChannel(openLocalHost(root, true));
  let prompt: ChatCompletionMessageParam[] = [];
  let compacted = false;
  try {
    await runAgentLoop({
      ...base,
      messages,
      sandbox: { host } as Sandbox,
      registry: new ToolRegistry(),
      permissionMode: "default",
      inputProjectPaths: new Set(),
      maxIterations: 1,
      temperature: 0,
      emit(_, data) {
        if (data.subtype === "compact_boundary") compacted = true;
      },
      requestInteraction: async () => null,
      client: {
        async complete() {
          throw Error("unexpected request");
        },
        async stream(body) {
          if (!body.tools) throw Error("summary unavailable");
          prompt = body.messages.slice(1);
          return (async function* () {
            yield {
              id: "fixture",
              object: "chat.completion.chunk" as const,
              created: 0,
              model: "test",
              choices: [
                { index: 0, delta: { content: "ok" }, finish_reason: null },
              ],
            };
          })();
        },
      },
    });
    const dir = join(root, ".aistudio/context");
    stored.clear();
    for (const name of await readdir(dir).catch(() => []))
      stored.set(name, await readFile(join(dir, name), "utf8"));
    return { messages: prompt, compacted };
  } finally {
    await host.close();
    await rm(root, { recursive: true, force: true });
  }
}

const call: ChatCompletionMessageParam = {
  role: "assistant",
  content: null,
  tool_calls: [
    {
      id: "a",
      type: "function",
      function: { name: "Read", arguments: '{"file_path":"/a"}' },
    },
    {
      id: "b",
      type: "function",
      function: { name: "Read", arguments: '{"file_path":"/b"}' },
    },
  ],
};
const round: ChatCompletionMessageParam[] = [
  call,
  { role: "tool", tool_call_id: "a", content: "A" },
  { role: "tool", tool_call_id: "b", content: "B" },
];

test("budget includes schema, system and tool call arguments", () => {
  expect(requestTokens("long ".repeat(1000), [], [])).toBeGreaterThan(1000);
  const huge = {
    ...call,
    tool_calls: [
      {
        id: "x",
        type: "function",
        function: { name: "Write", arguments: "x ".repeat(2000) },
      },
    ],
  } as ChatCompletionMessageParam;
  expect(requestTokens("", [], [huge])).toBeGreaterThan(2000);
});
test("tool rounds are atomic and orphan results are rejected", () => {
  expect(conversationGroups(round)).toHaveLength(1);
  expect(() => conversationGroups(round.slice(1))).toThrow("orphan");
  expect(() => conversationGroups(round.slice(0, 2))).toThrow("incomplete");
});
test("ordinary turns remain byte-identical", async () => {
  const messages: ChatCompletionMessageParam[] = [
    { role: "user", content: "hello" },
    ...round,
  ];
  const result = await prepareContext(messages);
  expect(result.messages).toEqual(messages);
  expect(result.compacted).toBe(false);
});
test("long single-turn runs archive complete rounds and keep pending results and latest request", async () => {
  const messages: ChatCompletionMessageParam[] = [
    { role: "user", content: "retain this goal" },
  ];
  for (let i = 0; i < 30; i++)
    messages.push({
      role: "assistant",
      content: `old reasoning ${i} `.repeat(200),
    });
  messages.push(...round);
  const result = await prepareContext(messages);
  expect(result.compacted).toBe(true);
  expect(result.messages.slice(-3)).toEqual(round);
  expect(result.messages.some((m) => m.content === "retain this goal")).toBe(
    true,
  );
  expect(result.messages[0].role).toBe("user");
  expect(
    [...stored.values()].some((s) => s.includes('"tool_call_id":"b"')),
  ).toBe(true);
});
test("one oversized message is bounded rather than bypassing compression", async () => {
  const result = await prepareContext([
    { role: "user", content: "中文 data ".repeat(10000) },
  ]);
  expect(result.compacted).toBe(true);
  expect(requestTokens(base.systemPrompt, [], result.messages)).toBeLessThan(
    base.maxContext,
  );
});

test("successive compactions preserve a previous user constraint even when summarization is offline", async () => {
  const constraint =
    "Only modify docs/releases and quote the exact release ID.";
  const history: ChatCompletionMessageParam[] = [
    { role: "user", content: constraint },
  ];
  const filler: ChatCompletionMessageParam = {
    role: "assistant",
    content: "large observation ".repeat(5000),
  };
  const one = await prepareContext([
    ...history,
    filler,
    { role: "user", content: "Check release 41." },
  ]);
  const two = await prepareContext([
    ...one.messages,
    filler,
    { role: "user", content: "Continue." },
  ]);
  expect(two.compacted).toBe(true);
  expect(two.messages[0].content).toContain(constraint);
  expect(two.messages.at(-1)?.content).toBe("Continue.");
});

test("completed discovery can be recovered while the current user request stays intact", async () => {
  const content = "detailed schema ".repeat(3000);
  const messages: ChatCompletionMessageParam[] = [
    { role: "user", content: "Find the tool" },
    {
      role: "assistant",
      content: null,
      tool_calls: [
        {
          id: "search",
          type: "function",
          function: { name: "search_tools", arguments: "{}" },
        },
      ],
    },
    { role: "tool", tool_call_id: "search", content },
    { role: "assistant", content: "Found it." },
    { role: "user", content: "New task" },
  ];
  const result = await prepareContext(messages);
  expect(result.messages[2].content).toContain(
    "Earlier discovery result archived",
  );
  expect([...stored.values()]).toContain(content);
  expect(result.messages.at(-1)).toEqual(messages.at(-1));
});
