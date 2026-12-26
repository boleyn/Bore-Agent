import { expect, test } from "bun:test";
import { searchTools } from "./semanticSearch";
import type { ToolDefinition } from "./types";

test("hybrid search recovers a semantic match and survives provider failure", async () => {
  const tools = ["ledger", "warehouse"].map(name => ({
    name, description: name, toolset: "business", parameters: { type: "object", properties: {} },
    handler: async () => ({ content: "" }),
  } satisfies ToolDefinition));
  let failing = false;
  let requests = 0;
  const original = globalThis.fetch;
  const saved = process.env.BORE_TOOL_EMBEDDINGS_ENABLED;
  const token = process.env.BORE_INTERNAL_TOKEN;
  globalThis.fetch = (async (url: RequestInfo | URL, init?: RequestInit) => {
    const request = new Request(url, init);
    expect(request.url).toBe("http://127.0.0.1:8093/model/embeddings");
    expect(request.headers.get("x-bore-internal")).toBe("fixture");
    expect(request.headers.has("authorization")).toBe(false);
    requests++;
    if (failing) return new Response("", { status: 503 });
    const { input } = await request.json() as { input: string[] };
    return Response.json({ data: input.map((text, index) => ({ index, embedding: text.includes("warehouse") ? [0, 1] : [1, 0] })) });
  }) as typeof fetch;
  try {
    process.env.BORE_TOOL_EMBEDDINGS_ENABLED = "1";
    process.env.BORE_INTERNAL_TOKEN = "fixture";
    expect((await searchTools(tools, "财务账本"))[0].tool.name).toBe("ledger");
    expect(requests).toBe(2);
    await searchTools(tools, "查看账目");
    expect(requests).toBe(3);
    failing = true;
    expect((await searchTools(tools, "warehouse inventory"))[0].tool.name).toBe("warehouse");
  } finally {
    globalThis.fetch = original;
    if (saved === undefined) delete process.env.BORE_TOOL_EMBEDDINGS_ENABLED;
    else process.env.BORE_TOOL_EMBEDDINGS_ENABLED = saved;
    if (token === undefined) delete process.env.BORE_INTERNAL_TOKEN;
    else process.env.BORE_INTERNAL_TOKEN = token;
  }
});
