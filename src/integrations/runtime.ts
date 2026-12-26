import { WebSocket } from "ws";
import { handleChat } from "@server/chat/completions/handleChat";

const token = process.env.BORE_INTERNAL_TOKEN;
if (!token) throw new Error("BORE_INTERNAL_TOKEN required");
const headers = { "x-bore-internal": token };

// Claim one turn per connection. Replenish the idle connection before doing
// any work so concurrent turns have independent cancellation and backpressure.
function standby() {
  const socket = new WebSocket("ws://127.0.0.1:8093/worker", {
    headers, maxPayload: 17 << 20, perMessageDeflate: false,
  });
  const controller = new AbortController();
  let assigned = false;
  let finished = false;
  socket.on("error", () => socket.terminate());
  socket.once("close", () => {
    if (!assigned) setTimeout(standby, 500);
    else if (!finished) controller.abort();
  });
  const send = (name: string, data: unknown) => {
    if (controller.signal.aborted || socket.readyState !== WebSocket.OPEN) return;
    if (socket.bufferedAmount > 16 << 20) {
      controller.abort();
      socket.terminate();
      return;
    }
    socket.send(JSON.stringify([name, data]));
    if (name === "done" || name === "error" || name === "invalid") finished = true;
  };
  socket.once("message", async (raw: Buffer) => {
    assigned = true;
    standby();
    try {
      const { userId, ...run } = JSON.parse(raw.toString("utf8"));
      if (typeof userId !== "string" || !/^[0-9a-f]{24}$/.test(userId)) throw new Error("Invalid user");
      const invalid = await handleChat(run, userId, controller.signal, () => send("start", null), send);
      if (invalid) send("invalid", invalid);
    } catch (error) {
      if (!controller.signal.aborted) console.error("Plugin session failure", error instanceof Error ? error.name : "unknown");
    } finally {
      socket.close();
    }
  });
}

standby();
