import { bridge } from "@server/bridge";
import type { ToolDefinition, ToolResult } from "../types";

type Prepared =
  | { result: ToolResult; control?: { interaction: { type: "plan_progress" } } }
  | { input: unknown; control: { interaction: { type: "plan_question" | "plan_approval" } } };

/** New hosts publish progress directly. Older connectors use the same Rust
 * implementation via /planning. Only the authenticated web run can approve. */
function planningTool(spec: Pick<ToolDefinition, "name" | "description" | "parameters">): ToolDefinition {
  return {
    ...spec, toolset: "planning", readOnly: true,
    async handler(input, { userId, toolUseId, signal, emit, requestInteraction }) {
      if (!userId) return { content: "Planning requires an authenticated session.", isError: true };
      const prepared = await bridge<Prepared>("/planning", userId, { name: spec.name, id: toolUseId, input }, signal);
      if (prepared.control) emit("control", prepared.control);
      if ("result" in prepared) return prepared.result;
      const decision = await requestInteraction(prepared.control.interaction.type, prepared.input);
      return decision?.toolResult ?? {
        content: "User interaction was cancelled before a response was received.", isError: true,
      };
    },
  };
}

export const TodoWriteTool = planningTool({
  name: "TodoWrite",
  description:
    "Create/update the task list for the current session. Send the full list each time. Keep exactly one item in_progress while working.",
  parameters: {
    type: "object",
    properties: {
      todos: {
        type: "array",
        items: {
          type: "object",
          properties: {
            content: { type: "string" },
            status: { type: "string", enum: ["pending", "in_progress", "completed"] },
            activeForm: { type: "string" },
          },
          required: ["content", "status"],
        },
      },
    },
    required: ["todos"],
  },
});

export const updatePlanTool = planningTool({
  name: "update_plan",
  description: "Update the visible execution plan. Each step has a status: pending, in_progress or completed.",
  parameters: {
    type: "object",
    properties: {
      explanation: { type: "string" },
      plan: {
        type: "array",
        items: {
          type: "object",
          properties: { step: { type: "string" }, status: { type: "string", enum: ["pending", "in_progress", "completed"] } },
          required: ["step", "status"],
        },
      },
    },
    required: ["plan"],
  },
});

export const AskUserQuestionTool = planningTool({
  name: "AskUserQuestion",
  description:
    "Ask the user one or more clarifying questions (optionally with single-select options and a free-text answer) and wait for the answers. Use only when truly blocked by ambiguity.",
  parameters: {
    type: "object",
    properties: {
      questions: {
        type: "array",
        items: {
          type: "object",
          properties: {
            id: { type: "string" },
            header: { type: "string" },
            question: { type: "string" },
            options: {
              type: "array",
              items: { type: "object", properties: { label: { type: "string" }, description: { type: "string" } }, required: ["label"] },
            },
          },
          required: ["question"],
        },
      },
    },
    required: ["questions"],
  },
});

export const ExitPlanModeTool = planningTool({
  name: "ExitPlanMode",
  description:
    "In plan mode: present the finished plan to the user and ask for approval to start implementing. Only call when the plan is complete.",
  parameters: {
    type: "object",
    properties: { plan: { type: "string", description: "The plan in markdown" } },
    required: ["plan"],
  },
});
