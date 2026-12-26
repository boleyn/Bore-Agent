import { expect, test } from "bun:test";
import { contextIdentity, replayCheckpoint, type ContextCheckpoint } from "./transcript";

test("cross-turn replay preserves prior tool protocol and prefix; changed environments invalidate it", () => {
  const identity = contextIdentity({ model: "sol", permission: "default" });
  const checkpoint: ContextCheckpoint = { version: 1, identity, messages: [
    { role: "user", content: "first" },
    { role: "assistant", content: null, tool_calls: [{ id: "a", type: "function", function: { name: "Read", arguments: '{}' } }] },
    { role: "tool", tool_call_id: "a", content: "observed" },
    { role: "assistant", content: "done" },
  ] };
  const before = JSON.stringify(checkpoint.messages);
  const current = [{ role: "user" as const, content: "second" }];
  const replay = replayCheckpoint(checkpoint, identity, current, []);
  expect(JSON.stringify(replay.slice(0, -1))).toBe(before);
  expect(replay.at(-1)).toEqual(current[0]);
  expect(replayCheckpoint(checkpoint, "changed", current, current)).toBe(current);
  expect(replayCheckpoint({ ...checkpoint, messages: [checkpoint.messages[2]] }, identity, current, current)).toBe(current);
});
