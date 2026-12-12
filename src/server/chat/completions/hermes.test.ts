import { expect, test } from "bun:test";
import type { NextApiResponse } from "next";
import { createHermesOutput, hermesRequest } from "./hermes";

function capture(stream: boolean) {
  const frames: string[] = [];
  const res = {
    write(value: string) { frames.push(value); },
    json(value: unknown) { frames.push(JSON.stringify(value)); },
  } as unknown as NextApiResponse;
  return { frames, emit: createHermesOutput(res, "demo", stream) };
}

test("stateless chat accepts history, defaults to JSON and rejects workspace controls", () => {
  const body = { model: "demo", messages: [
    { role: "user", content: "一" }, { role: "assistant", content: "二" }, { role: "user", content: "三" },
  ] };
  expect(hermesRequest.parse(body).stream).toBe(false);
  expect(hermesRequest.safeParse({ ...body, messages: body.messages.slice(0, 2) }).success).toBe(false);
  expect(hermesRequest.safeParse({ ...body, sandboxKind: "local" }).success).toBe(false);
  expect(hermesRequest.safeParse({ ...body, conversation_id: "other" }).success).toBe(false);
});

const message = { message: { message: { content: [
  { type: "text", text: "你好" }, { type: "tool_result", content: "private" },
] } } };

test("SSE has one completion ID, no internal events, no duplicate final text and a terminator", () => {
  const { emit, frames } = capture(true);
  emit("stream_event", { subtype: "thinking_delta", text: "private" });
  emit("stream_event", { subtype: "files_updated", files: { secret: "private" } });
  emit("stream_event", { subtype: "text_delta", text: "你好" });
  emit("message", message);
  emit("done", {});
  expect(frames.pop()).toBe("data: [DONE]\n\n");
  const chunks = frames.map(frame => JSON.parse(frame.slice(6)));
  expect(new Set(chunks.map(c => c.id)).size).toBe(1);
  expect(chunks.map(c => c.choices[0].delta)).toEqual([{ role: "assistant" }, { content: "你好" }, {}]);
  expect(chunks.at(-1).choices[0].finish_reason).toBe("stop");
});

test("JSON returns just assistant text after successful persistence", () => {
  const { emit, frames } = capture(false);
  emit("message", message);
  expect(frames).toHaveLength(0);
  emit("done", {});
  expect(JSON.parse(frames[0]).choices[0].message).toEqual({ role: "assistant", content: "你好" });
});

test("SSE execution errors do not report a successful stop or expose runtime details", () => {
  const { emit, frames } = capture(true);
  emit("error", { message: "private" });
  expect(frames.join("")).not.toContain("private");
  expect(frames.join("")).not.toContain('"stop"');
  expect(frames.at(-1)).toContain("[DONE]");
});
