import { builtinTools } from "../tools/builtins";
import { bridge } from "@server/bridge";
import type { JsonSchema, ToolResult } from "../tools/types";
import type { AgentPlugin } from "./types";

/** Static imports allow Next.js to trace every bundled implementation. */
export const builtinPlugins: AgentPlugin[] = [
  ...new Set(builtinTools.map((tool) => tool.toolset)),
].map((toolset) => ({
  manifest: {
    id: toolset,
    version: "1.0.0",
    description: `Built-in ${toolset} tools`,
    defaultEnabled: true,
  },
  setup(context) {
    for (const tool of builtinTools.filter(
      (item) => item.toolset === toolset,
    )) {
      context.registerTool(
        tool as import("../tools/types").ToolDefinition<any>,
      );
    }
  },
}));

export type McpServerConfig = { name: string; displayName?: string };
type McpSource = {
  handle: string;
  tools: { name: string; description: string; readOnly: boolean; parameters: JsonSchema }[];
};

/** The worker knows only the source labels and opaque per-run handles. */
export const createMcpPlugin = (configs: McpServerConfig[], userId: string): AgentPlugin => ({
  manifest: {
    id: "mcp",
    version: "1.0.0",
    description: "Configured MCP servers",
    defaultEnabled: true,
  },
  setup(context) {
    for (const { name, displayName } of configs) {
      context.registerSource(name, displayName || name, async () => {
        const { handle, tools } = await bridge<McpSource>("/mcp", userId, { op: "open", plugin: name });
        context.onDispose(() => bridge<void>("/mcp", userId, { op: "close", handle }));
        for (const tool of tools) {
          context.registerTool({
            ...tool,
            name: `mcp__${name}__${tool.name}`,
            toolset: "mcp",
            description: tool.description || `MCP tool ${tool.name} from ${name}`,
            handler(input, ctx) {
              return bridge<ToolResult>("/mcp", userId, {
                op: "call", handle, tool: tool.name, arguments: input, plan: ctx.permissionMode === "plan",
              }, ctx.signal);
            },
          });
        }
      });
    }
  },
});
