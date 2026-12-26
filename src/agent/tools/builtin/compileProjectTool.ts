import { bridge } from "@server/bridge";
import { defineTool } from "../types";

export const compileProjectTool = defineTool<{ includeLogs?: boolean; includeEvents?: boolean; limit?: number }>({
  name: "compile_project",
  toolset: "project",
  readOnly: true,
  isAvailable: ({ projectToken }) => Boolean(projectToken),
  description:
    "Read normalized Sandpack compile status/errors for the current project with noise-filtered recent logs/events. " +
    "For frontend preview/compile, MUST use compile_project instead of starting dev servers via Bash.",
  parameters: {
    type: "object",
    properties: {
      includeLogs: { type: "boolean", description: "Whether to return console logs. Defaults to true." },
      includeEvents: { type: "boolean", description: "Whether to return compile events. Defaults to true." },
      limit: { type: "number", description: "Max number of logs/events/errors to return (1-200, default 30)." },
    },
  },
  async handler(input, { projectToken, userId, signal }) {
    if (!userId || !projectToken) {
      return {
        content: JSON.stringify({
          ok: false,
          message: "Project context is unavailable in this runtime. compile_project only works in project-backed sessions.",
        }),
      };
    }

    const result = await bridge("/project", userId, {
      action: "compile", token: projectToken, options: input,
    }, signal);
    return { content: JSON.stringify(result) };
  },
});
