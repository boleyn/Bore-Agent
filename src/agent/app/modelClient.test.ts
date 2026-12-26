import { afterEach, expect, test } from "bun:test";
import { createAgentModelClient } from "./modelClient";

const savedToken = process.env.BORE_INTERNAL_TOKEN;
const savedFetch = globalThis.fetch;
const profile = { id: "selected", channel: "system" as const, maxContext: null, temperature: 0.2, recursionLimit: 24, memoryEnabled: true };
const messages = [{ role: "user" as const, content: "Hello" }];

afterEach(() => {
  if (savedToken === undefined) delete process.env.BORE_INTERNAL_TOKEN;
  else process.env.BORE_INTERNAL_TOKEN = savedToken;
  globalThis.fetch = savedFetch;
});

test("both model channels stream through the account-scoped Rust broker", async () => {
  process.env.BORE_INTERNAL_TOKEN = "fixture-internal";
  const requests: Request[] = [];
  globalThis.fetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
    const req = new Request(input, init);
    requests.push(req);
    const body = await req.clone().json() as { stream?: boolean };
    expect(body.stream).toBe(true);
    return new Response('data: {"choices":[{"delta":{"content":"Hi"}}]}\n\ndata: [DONE]\n\n', {
      headers: { "content-type": "text/event-stream" },
    });
  }) as typeof fetch;
  for (const channel of ["user", "system"] as const) {
    const client = createAgentModelClient({ ...profile, channel }, "account");
    const chunks = [];
    for await (const chunk of await client.stream({ model: "overridden", messages, stream: true })) {
      chunks.push(chunk.choices[0].delta.content);
    }
    expect(chunks).toEqual(["Hi"]);
  }
  expect(requests).toHaveLength(2);
  for (const [index, req] of requests.entries()) {
    expect(req.url).toBe("http://127.0.0.1:8093/model/chat/completions");
    expect(req.redirect).toBe("error");
    expect(req.headers.get("x-bore-internal")).toBe("fixture-internal");
    expect(req.headers.get("x-bore-user")).toBe("account");
    expect(req.headers.get("x-bore-channel")).toBe(index === 0 ? "user" : "system");
    expect(req.headers.get("authorization")).toBe("Bearer internal");
    const payload = await req.text();
    expect(JSON.parse(payload).model).toBe("selected");
    expect(payload).not.toContain("fixture-internal");
  }
});

test("a missing workbench identity cannot fall through to direct credentials", () => {
  process.env.BORE_INTERNAL_TOKEN = "fixture-internal";
  expect(() => createAgentModelClient(profile, "")).toThrow("用户身份");
  delete process.env.BORE_INTERNAL_TOKEN;
  expect(() => createAgentModelClient(profile, "account")).toThrow("服务");
});
