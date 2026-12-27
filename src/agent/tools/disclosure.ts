import { bridge } from "@server/bridge";
import disclosure from "../../../crates/bore-agent/src/disclosure.json";
import type { JsonSchema, ToolContext, ToolResult } from "./types";
import { ToolRegistry } from "./registry";

type Access = Pick<ToolContext, "sandbox" | "projectToken" | "permissionMode" | "isSubagent">;
const core = new Set(disclosure.core);

// Only metadata visible to this turn may leave the gateway. Remote MCP
// sessions stay here and their deferred schemas are loaded on demand.
export function toolCatalog(registry: ToolRegistry, access: Access, source?: string) {
  const tools = registry.available(access).filter((tool) =>
    source ? tool.toolset === "mcp" && tool.name.startsWith(`mcp__${source}__`) : tool.toolset !== "mcp",
  ).map(({ name, description, toolset, parameters, instructionSkills }) => ({
    name, description, toolset, parameters, instructionSkills,
  }));
  return {
    tools,
    sources: access.isSubagent ? [] : registry.sourceManifest(),
    cloud: access.sandbox?.kind === "remote-vm",
    semantic: process.env.BORE_TOOL_EMBEDDINGS_ENABLED === "1",
  };
}

// Current hosts answer local searches themselves. Older connectors and
// remote providers use the same Rust catalog through the private endpoint.
async function search(registry: ToolRegistry, ctx: ToolContext, args: unknown) {
  if (!ctx.userId) throw new Error("Missing tool search identity");
  const catalog = toolCatalog(registry, ctx);
  const result = await bridge<ToolResult | { loadSource: string }>(
    "/catalog", ctx.userId, { catalog, args }, ctx.signal,
  );
  if (!("loadSource" in result)) return result;
  const source = result.loadSource;
  if (!catalog.sources.some(({ id }) => id === source)) throw new Error("Unavailable plugin source");
  ctx.signal?.throwIfAborted();
  await registry.loadSource(source);
  return bridge<ToolResult>("/catalog", ctx.userId, {
    catalog: toolCatalog(registry, ctx, source), args, loaded: true,
  }, ctx.signal);
}

// Keep the gateway's own dispatch and model allowlist independent of any
// host-supplied schemas. A connector cannot register tools on the server.
export function createToolDisclosure(registry: ToolRegistry, access: Access): ToolRegistry {
  const exposed = new ToolRegistry();
  for (const tool of registry.available(access)) {
    if (core.has(tool.name)) exposed.register({
      ...tool,
      description: tool.description + (tool.instructionSkills?.length
        ? ` Before use, load these instruction skills with ${access.sandbox?.kind === "remote-vm" ? "skill_view" : "Skill"}: ${tool.instructionSkills.join(", ")}.`
        : ""),
    });
  }
  exposed.register({
    ...disclosure.search,
    parameters: disclosure.search.parameters as JsonSchema,
    toolset: "discovery", readOnly: true,
    handler: (args, ctx) => search(registry, ctx, args),
  });
  exposed.register({
    ...disclosure.invoke,
    parameters: disclosure.invoke.parameters as JsonSchema,
    toolset: "discovery", readOnly: true,
    handler: (args: { tool_name: string; arguments: Record<string, unknown> }, ctx) =>
      registry.dispatch(args.tool_name, args.arguments, ctx),
  });
  return exposed;
}
