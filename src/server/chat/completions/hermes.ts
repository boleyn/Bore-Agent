import { randomUUID } from "node:crypto";
import type { NextApiResponse } from "next";
import { z } from "zod";
import type { SdkStreamEventName } from "@shared/network/sdkStreamEvents";
import type { SdkMessage } from "@shared/chat/sdkMessages";

export const hermesRequest = z.object({
  model: z.string().trim().min(1),
  stream: z.boolean().default(false),
  messages: z.array(z.object({
    role: z.enum(["system", "user", "assistant"]),
    content: z.string(),
  }).strict()).min(1).refine(messages => {
    const last = messages.at(-1);
    return last?.role === "user" && !!last.content.trim();
  }),
}).strict();

// Keep tool arguments, file snapshots, and thinking events inside the workspace.
export function createHermesOutput(res: NextApiResponse, model: string, stream: boolean) {
  const id = "chatcmpl-" + randomUUID();
  const created = Math.floor(Date.now() / 1000);
  const base = { id, created, model };
  const send = (data: unknown) => res.write("data: " + JSON.stringify(data) + "\n\n");
  const chunk = (delta: Record<string, string>, finish_reason: "stop" | null = null) =>
    send({ ...base, object: "chat.completion.chunk", choices: [{ index: 0, delta, finish_reason }] });
  let text = "";
  let emitted = false;
  if (stream) chunk({ role: "assistant" });
  return (event: SdkStreamEventName, data: Record<string, unknown>) => {
    if (event === "stream_event" && data.subtype === "text_delta" && typeof data.text === "string") {
      if (stream && data.text) {
        chunk({ content: data.text });
        emitted = true;
      }
    } else if (event === "message") {
      const content = (data.message as SdkMessage)?.message?.content;
      if (typeof content === "string") text = content;
      else if (Array.isArray(content)) text = content.flatMap(b => b.type === "text" ? [b.text] : []).join("");
    } else if (event === "done") {
      if (stream) {
        if (!emitted && text) chunk({ content: text });
        chunk({}, "stop");
        res.write("data: [DONE]\n\n");
      } else {
        res.json({ ...base, object: "chat.completion", choices: [
          { index: 0, message: { role: "assistant", content: text }, finish_reason: "stop" },
        ] });
      }
    } else if (event === "error") {
      const error = { message: "Agent execution failed", type: "server_error" };
      if (stream) {
        send({ error });
        res.write("data: [DONE]\n\n");
      } else res.status(500).json({ error });
    }
  };
}
