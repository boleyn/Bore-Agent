import { expect, spyOn, test } from "bun:test";
import * as service from "@server/bridge";
import { ToolRegistry } from "./registry";
import { createToolDisclosure, toolCatalog } from "./disclosure";
import type { ToolContext } from "./types";
const context = { sandbox: {}, userId: "owner", permissionMode: "default", toolUseId: "test", emit() {}, requestInteraction: async () => null } as unknown as ToolContext;

test("instruction skill references accompany both core and deferred tools without SOP bodies", async () => {
  const registry = new ToolRegistry();
  for (const name of ["Read", "invoice"]) registry.register({ name, toolset: "fixture", description: "Fixture tool", instructionSkills: ["fixture:instructions-1"], parameters: { type: "object", properties: {} }, handler: async () => ({ content: "ok" }) });
  const disclosure = createToolDisclosure(registry, context);
  expect(disclosure.get("Read")?.description).toContain("fixture:instructions-1");
  const catalog = toolCatalog(registry, context);
  expect(catalog.tools[1].instructionSkills).toEqual(["fixture:instructions-1"]);
  expect(catalog.tools[1]).not.toHaveProperty("handler");
  expect(registry.get("Read")?.description).toBe("Fixture tool");
});

test("large catalogs keep constant wire schemas and dispatch exact tool names", async () => {
  const registry = new ToolRegistry();
  for (let i = 0; i < 1000; i++) registry.register({ name: `invoice_${i}`, toolset: "finance", description: "Read invoice", readOnly: true, parameters: { type: "object", properties: {} }, handler: async () => ({ content: String(i) }) });
  const disclosure = createToolDisclosure(registry, context);
  const before = JSON.stringify(disclosure.toOpenAITools(disclosure.available(context)));
  expect(disclosure.list().length).toBe(2);
  expect(toolCatalog(registry, context).tools.length).toBe(1000);
  expect((await disclosure.dispatch("call_dynamic_tool", { tool_name: "invoice_999", arguments: {} }, context)).content).toBe("999");
  expect(JSON.stringify(disclosure.toOpenAITools(disclosure.available(context)))).toBe(before);
});

test("discovery and generic execution cannot bypass plan or subagent restrictions", async () => {
  const registry = new ToolRegistry();
  registry.register({ name: "delete_invoice", toolset: "finance", description: "Delete invoice", parameters: { type: "object", properties: {} }, handler: async () => { throw new Error("must not execute"); } });
  const plan = { ...context, permissionMode: "plan" };
  const disclosure = createToolDisclosure(registry, plan);
  expect(toolCatalog(registry, plan).tools).toEqual([]);
  expect((await disclosure.dispatch("call_dynamic_tool", { tool_name: "delete_invoice", arguments: {} }, plan)).isError).toBe(true);
});

test("discovered tool arguments are validated before execution", async () => {
  const registry = new ToolRegistry();
  let executed = false;
  registry.register({ name: "invoice", toolset: "finance", description: "Read invoice", readOnly: true,
    parameters: { type: "object", properties: { id: { type: "integer", minimum: 1 }, state: { type: "string", enum: ["open"] } }, required: ["id"], additionalProperties: false },
    handler: async () => { executed = true; return { content: "ok" }; } });
  const exposed = createToolDisclosure(registry, context);
  for (const args of [{ id: "1" }, { id: -1 }, { id: 1, state: "closed" }, { id: 1, secret: true }]) {
    expect((await exposed.dispatch("call_dynamic_tool", { tool_name: "invoice", arguments: args }, context)).isError).toBe(true);
  }
  expect(executed).toBe(false);
  expect(toolCatalog(registry, context).tools[0].parameters.required).toEqual(["id"]);
});

test("overview stays offline and parallel scoped searches load one source once", async () => {
  const registry = new ToolRegistry();
  let connections = 0;
  registry.registerSource("books", "Library", async () => {
    connections++;
    registry.register({ name: "mcp__books__find", description: "Find books", toolset: "mcp",
      readOnly: true, parameters: { type: "object", properties: {} }, handler: async () => ({ content: "found" }) });
  });
  const exposed = createToolDisclosure(registry, context);
  expect(toolCatalog(registry, context).sources[0].id).toBe("books");
  expect(connections).toBe(0);
  const search = (args: Record<string, string>) => exposed.dispatch("search_tools", args, context);
  const bridge = spyOn(service, "bridge").mockImplementation(async <T>(path: string, owner: string, body: unknown) => {
    expect(path).toBe("/catalog");
    expect(owner).toBe("owner");
    const { loaded, catalog, args } = body as { loaded?: boolean; catalog: ReturnType<typeof toolCatalog>; args: {toolset:string} };
    if (!loaded) {
      expect(catalog.tools).toEqual([]);
      return { loadSource: args.toolset } as T;
    }
    return { content: JSON.stringify({ matches: catalog.tools }) } as T;
  });
  try {
    expect((await search({ query: "", toolset: "foreign" })).isError).toBe(true);
    const results = await Promise.all([search({ query: "", toolset: "books" }), search({ query: "find", toolset: "books" })]);
    expect(connections).toBe(1);
    for (const result of results) expect(JSON.parse(result.content).matches[0].name).toBe("mcp__books__find");
    // Loaded MCP schemas stay off the connector, including on later turns.
    expect(toolCatalog(registry, context).tools).toEqual([]);
  } finally {
    bridge.mockRestore();
  }
});

test("foreground and background children cannot discover or dispatch parent connections", async () => {
  const names = ["DeviceBash", "LocalBrowser", "mcp__fixture__read"];
  const calls: string[] = [];
  const registry = new ToolRegistry();
  const register = (name: string, toolset: string) => registry.register({
    name, toolset, description: name, readOnly: true,
    parameters: { type: "object", properties: {} },
    handler: async () => { calls.push(name); return { content: "ok" }; },
  });
  register("DeviceBash", "terminal");
  register("LocalBrowser", "browser");
  register("Bash", "terminal");
  let loads = 0;
  registry.registerSource("fixture", "External", async () => {
    loads++;
    register("mcp__fixture__read", "mcp");
  });
  // A fresh background session must not load a source. Foreground children
  // must still be denied after their parent has loaded it in the same registry.
  for (const loaded of [false, true]) {
    if (loaded) await registry.loadSource("fixture");
    const child = { ...context, isSubagent: true };
    const exposed = createToolDisclosure(registry, child);
    expect(registry.available(child).map(tool => tool.name)).toEqual(["Bash"]);
    expect(toolCatalog(registry, child).sources).toEqual([]);
    expect(toolCatalog(registry, child, "fixture").tools).toEqual([]);
    for (const name of names) {
      expect(exposed.get(name)).toBeUndefined();
      expect((await registry.dispatch(name.toUpperCase(), {}, child)).isError).toBe(true);
      expect((await exposed.dispatch("call_dynamic_tool", { tool_name: name, arguments: {} }, child)).isError).toBe(true);
    }
    expect(loads).toBe(Number(loaded));
    expect(calls).toEqual([]);
  }
  for (const name of names) expect((await registry.dispatch(name, {}, context)).content).toBe("ok");
  expect(calls).toEqual(names);
});
