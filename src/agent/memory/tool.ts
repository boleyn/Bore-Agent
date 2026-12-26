import { defineTool, type ToolResult } from "../tools/types";
import { bridge } from "@server/bridge";

export const MemoryTool = defineTool<{
  action: "read" | "add" | "replace" | "remove";
  target?: "memory" | "user";
  content?: string;
  old_text?: string;
}>({
  name: "Memory",
  toolset: "memory",
  readOnly: true,
  isAvailable: ({ projectToken, sandbox }) => Boolean(projectToken) && sandbox?.kind !== "remote-vm",
  description:
    "Read or update persistent cross-session memory (project conventions, user preferences, environment facts). " +
    "Actions: read, add, replace, remove. Targets: 'memory' (project facts) or 'user' (user preferences).",
  parameters: {
    type: "object",
    properties: {
      action: { type: "string", enum: ["read", "add", "replace", "remove"] },
      target: { type: "string", enum: ["memory", "user"], description: "Defaults to 'memory'" },
      content: { type: "string", description: "Content to add/replace, or substring to remove" },
      old_text: { type: "string", description: "Substring to match when action='replace'" },
    },
    required: ["action"],
  },
  async handler(input, { userId, projectToken, permissionMode, isSubagent, sandbox, signal }) {
    if (!userId || !projectToken || sandbox.kind === "remote-vm") {
      return { content: "Local memory unavailable.", isError: true };
    }
    return bridge<ToolResult>("/memory", userId, { projectToken, permissionMode, subagent: !!isSubagent, cloud: false, input }, signal);
  },
});
