import { expect, spyOn, test } from "bun:test";
import * as service from "@server/bridge";
import { TodoWriteTool, ExitPlanModeTool } from "./builtin/planningTools";
import type { ToolContext } from "./types";

test("legacy plan progress never requests approval and a cancelled approval stays denied", async () => {
  const progress = { interaction: { type: "plan_progress", requestId: "t", payload: { plan: [] } } };
  const approval = { interaction: { type: "plan_approval", requestId: "t", payload: { action: "exit" } } };
  const preparedInput = { action: "exit", plan: "Review" };
  const bridge = spyOn(service, "bridge").mockImplementation(async <T>(path: string, userId: string, body: unknown) => {
    expect(path).toBe("/planning");
    expect(userId).toBe("owner");
    const { id, name } = body as { id: string; name: string };
    expect(id).toBe("t");
    if (name === "TodoWrite") return { result: { content: "Gateway progress" }, control: progress } as T;
    expect(name).toBe("ExitPlanMode");
    return { control: approval, input: preparedInput } as T;
  });
  const events: unknown[] = [];
  const ctx: ToolContext = {
    sandbox: {} as ToolContext["sandbox"], toolUseId: "t", userId: "owner", permissionMode: "plan",
    emit: (event, data) => events.push([event, data]),
    async requestInteraction(kind, input) {
      events.push([kind, input]);
      return null;
    },
  };
  try {
    expect(await TodoWriteTool.handler({ todos: [] }, ctx)).toEqual({ content: "Gateway progress" });
    expect(events).toEqual([["control", progress]]);
    expect((await ExitPlanModeTool.handler({ plan: "Review" }, ctx)).isError).toBe(true);
    expect(events.slice(1)).toEqual([["control", approval], ["plan_approval", preparedInput]]);
    ctx.requestInteraction = async () => ({ decision: "reject", toolResult: { content: "Gateway rejection", isError: true } });
    expect(await ExitPlanModeTool.handler({ plan: "Review" }, ctx)).toEqual({ content: "Gateway rejection", isError: true });
  } finally {
    bridge.mockRestore();
  }
});
