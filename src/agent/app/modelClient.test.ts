import { expect, test } from "bun:test";
import { createAgentModelClient, type AgentModelClient } from "./modelClient";

const messages = [
  { role: "system" as const, content: "Be brief." },
  { role: "user" as const, content: "Hello" },
];

async function requestLocalModel<T>(
  protocol: "anthropic" | "google",
  model: string,
  response: Response,
  run: (client: AgentModelClient) => Promise<T>,
) {
  const requests: { path: string; body: unknown }[] = [];
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    async fetch(request: Request) {
      requests.push({ path: new URL(request.url).pathname, body: await request.json() });
      return response;
    },
  });
  try {
    const client = createAgentModelClient(model, { protocol, baseURL: server.url.origin, apiKey: "test-key" });
    const result = await run(client);
    expect(requests).toHaveLength(1);
    return { ...requests[0], result };
  } finally {
    server.stop(true);
  }
}

test("Anthropic converts instructions and returns a tool call with usage", async () => {
  const model = "claude-test";
  const response = Response.json({
    id: "msg_test",
    content: [{ type: "tool_use", id: "call_test", name: "lookup", input: { text: "Hello" } }],
    stop_reason: "tool_use",
    usage: { input_tokens: 7, output_tokens: 3 },
  });
  const { path, body, result } = await requestLocalModel("anthropic", model, response, client =>
    client.complete({
      model, messages, max_tokens: 64,
      tools: [{ type: "function", function: { name: "lookup", parameters: { type: "object" } } }],
    }));
  expect(path).toBe("/v1/messages");
  expect(body).toMatchObject({
    model, max_tokens: 64, system: "Be brief.",
    messages: [{ role: "user", content: [{ type: "text", text: "Hello" }] }],
    tools: [{ name: "lookup", input_schema: { type: "object" } }],
  });
  expect(result.model).toBe(model);
  expect(result.choices[0].finish_reason).toBe("tool_calls");
  expect(result.choices[0].message.tool_calls).toEqual([
    { id: "call_test", type: "function", function: { name: "lookup", arguments: '{"text":"Hello"}' } },
  ]);
  expect(result.usage).toEqual({ prompt_tokens: 7, completion_tokens: 3, total_tokens: 10 });
});

test("Google uses the selected model and maps token limits in both directions", async () => {
  const model = "gemini-test";
  const response = Response.json({
    candidates: [{ content: { role: "model", parts: [{ text: "Hi" }] }, finishReason: "MAX_TOKENS" }],
    usageMetadata: { promptTokenCount: 4, candidatesTokenCount: 1, totalTokenCount: 5 },
  });
  const { path, body, result } = await requestLocalModel("google", model, response, client =>
    client.complete({ model, messages, max_tokens: 1 }));
  expect(path).toEndWith(`/models/${model}:generateContent`);
  expect(body).toMatchObject({
    systemInstruction: { parts: [{ text: "Be brief." }] },
    contents: [{ role: "user", parts: [{ text: "Hello" }] }],
    generationConfig: { maxOutputTokens: 1 },
  });
  expect(result.model).toBe(model);
  expect(result.choices[0]).toMatchObject({ message: { role: "assistant", content: "Hi" }, finish_reason: "length" });
  expect(result.usage).toEqual({ prompt_tokens: 4, completion_tokens: 1, total_tokens: 5 });
});

test("Anthropic streaming preserves text order and the final stop reason", async () => {
  const model = "claude-stream-test";
  const events = [
    { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "你" } },
    { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "好" } },
    { type: "message_delta", delta: { stop_reason: "end_turn" }, usage: { output_tokens: 2 } },
    { type: "message_stop" },
  ];
  const response = new Response(events.map(event => `event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`).join(""), {
    headers: { "content-type": "text/event-stream" },
  });
  const { body, result } = await requestLocalModel("anthropic", model, response, async client => {
    const chunks = [];
    for await (const chunk of await client.stream({ model, messages, stream: true })) chunks.push(chunk);
    return chunks;
  });
  expect(body).toMatchObject({ model, stream: true });
  expect(result.map(chunk => chunk.choices[0].delta.content).join("")).toBe("你好");
  expect(result.at(-1)).toMatchObject({ model, choices: [{ finish_reason: "stop" }] });
});
