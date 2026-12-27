import assert from "node:assert/strict";
import { spyOn } from "bun:test";
import * as service from "@server/bridge";
import { runAgentLoop } from "../app/agentLoop";
import { ToolRegistry } from "../tools/registry";
import { ExitPlanModeTool } from "../tools/builtin/planningTools";
import { ReadTool, WriteTool } from "../tools/builtin/fileTools";
import type { Sandbox } from "./types";

// Exercise the real Rust process and the same relay as the chat endpoint.
// A Web-side implementation of either file handler makes this test fail.
export async function verifyHostTurn(sandbox: Sandbox) {
  // The standalone connector has no account database. Stub only the private
  // planning endpoint. The actual host must still request and await approval.
  const planning = spyOn(service, "bridge").mockImplementation(async <T>(path: string, userId: string, body: unknown) => {
    assert.equal(path, "/planning");
    assert.equal(userId, "owner");
    assert.deepEqual(body, { name: "ExitPlanMode", id: "call_1", input: { plan: "Create approved.txt" } });
    const payload = { action: "exit", description: "Create approved.txt" };
    return { input: payload, control: { interaction: { type: "plan_approval", requestId: "call_1", payload } } } as T;
  });
  try {
    await verifyApprovedWrite(sandbox);
  } finally {
    planning.mockRestore();
  }
}

async function verifyApprovedWrite(sandbox: Sandbox) {
  const registry = new ToolRegistry();
  const denyLocal = async (): Promise<never> => {
    throw new Error("Web executed a file tool");
  };
  registry.register({ ...ReadTool, handler: denyLocal });
  registry.register({ ...WriteTool, handler: denyLocal });
  registry.register(ExitPlanModeTool);
  let stage = 0;
  let approvals = 0;
  const seen: unknown[] = [];
  const result = await runAgentLoop({
    sandbox,
    registry,
    userId: "owner",
    permissionMode: "plan",
    maxIterations: 4,
    maxContext: 32000,
    model: "fixture",
    temperature: 0,
    messages: [{ role: "user", content: "Write the approved file." }],
    systemPrompt: "plan",
    executionPrompt: "execute",
    inputProjectPaths: new Set(),
    emit(event, data) {
      if (event === "stream_event") seen.push(data.subtype);
    },
    async requestInteraction(request) {
      assert.equal(request.kind, "plan_approval");
      assert.equal(request.toolName, "ExitPlanMode");
      assert.equal(await sandbox.fs.exists("/approved.txt"), false);
      approvals++;
      return { decision: "approve", toolResult: { content: "Approved." } };
    },
    client: {
      async stream({ messages }) {
        const tool = (name: string, args: Record<string, unknown>) => ({
          tool_calls: [
            {
              type: "function" as const,
              id: "call_" + stage,
              index: 0,
              function: { name, arguments: JSON.stringify(args) },
            },
          ],
        });
        const dynamic = (name: string, args: Record<string, unknown>) =>
          tool("call_dynamic_tool", { tool_name: name, arguments: args });
        let delta;
        switch (++stage) {
          case 1:
            delta = dynamic("ExitPlanMode", { plan: "Create approved.txt" });
            break;
          case 2:
            assert.equal(approvals, 1);
            assert.equal(messages[0].content, "execute");
            delta = dynamic("Write", {
              file_path: "/approved.txt",
              content: "宿主写入",
            });
            break;
          case 3:
            delta = tool("Read", { file_path: "/approved.txt" });
            break;
          default:
            assert.match(String(messages.at(-1)?.content), /宿主写入/);
            delta = { content: "done" };
        }
        return (async function* () {
          yield {
            id: "fixture",
            object: "chat.completion.chunk" as const,
            created: 0,
            model: "fixture",
            choices: [{ index: 0, delta, finish_reason: null }],
          };
        })();
      },
    },
  });
  assert.equal(result.permissionMode, "default");
  assert.equal(result.assistantText, "done");
  assert.equal(await sandbox.fs.readText("/approved.txt"), "宿主写入");
  assert(seen.includes("files_updated"));
  assert.equal(stage, 4);
}
