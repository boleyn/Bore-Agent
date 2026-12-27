import { expect, spyOn, test } from "bun:test";
import * as service from "@server/bridge";
import { createMcpPlugin } from "./builtins";
import { PluginRuntime } from "./runtime";
import { createToolDisclosure } from "../tools/disclosure";
import type { ToolContext } from "../tools/types";

test("MCP lazy registration uses the authenticated bridge and releases the handle", async () => {
  const seen: unknown[] = [];
  const bridge = spyOn(service, "bridge").mockImplementation(async <T>(path: string, owner: string, body: unknown) => {
    expect(owner).toBe("owner");
    if (path === "/catalog") {
      const {loaded,args,catalog} = body as {loaded?:boolean; args:{toolset?:string}; catalog:{tools:{name:string}[]}};
      if (loaded) {
        expect(catalog.tools.map(t=>t.name)).toEqual(["mcp__fixture__second"]);
        return {content:"matched second"} as T;
      }
      return (args.toolset ? {loadSource:args.toolset} : {content:"browse"}) as T;
    }
    expect(path).toBe("/mcp");
    seen.push(body);
    const { op } = body as { op: string };
    if (op === "open") return {
      handle: "opaque",
      tools: ["first", "second"].map(name => ({
        name, description: "test tool", readOnly: name === "second",
        parameters: {
          type: "object",
          properties: { text: { type: "string" } },
          required: ["text"],
          additionalProperties: false,
        },
      })),
    } as T;
    return { content: "from second page" } as T;
  });
  try {
    const runtime = await PluginRuntime.create([createMcpPlugin([{ name: "fixture" }], "owner")]);
    try {
      const registry = runtime.registry;
      const context = { userId: "owner", permissionMode: "plan", signal: new AbortController().signal } as ToolContext;
      const discovery = createToolDisclosure(registry, context);
      await discovery.dispatch("search_tools", { query: "" }, context);
      expect(seen).toEqual([]);
      const found = await discovery.dispatch("search_tools", { query: "second", toolset: "fixture" }, context);
      expect(found.content).toBe("matched second");
      expect(registry.list().map((tool) => tool.name)).toEqual(["mcp__fixture__first", "mcp__fixture__second"]);
      expect(registry.get("mcp__fixture__first")?.parameters.additionalProperties).toBe(false);
      expect((await registry.dispatch("mcp__fixture__first", { text: "write" }, context)).isError).toBe(true);
      expect((await registry.dispatch("mcp__fixture__second", { extra: true }, context)).isError).toBe(true);
      const result = await registry.dispatch("mcp__fixture__second", { text: "from second page" }, context);
      expect(result.content).toBe("from second page");
      expect(bridge.mock.calls.at(-1)?.[3]).toBe(context.signal);
    } finally {
      await runtime.dispose();
    }
    expect(seen).toEqual([
      { op: "open", plugin: "fixture" },
      { op: "call", handle: "opaque", tool: "second", arguments: { text: "from second page" }, plan: true },
      { op: "close", handle: "opaque" },
    ]);
  } finally {
    bridge.mockRestore();
  }
});
