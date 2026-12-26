import { setTimeout as delay } from "node:timers/promises";
import { bridge } from "@server/bridge";

type Usage = { calls: number; totalTokens: number };
type AgentTaskRecord = {
  id: string;
  prompt: string;
  status: "running" | "completed" | "failed" | "cancelled" | "interrupted";
  createdAt: number;
  updatedAt: number;
  leaseUntil?: number;
  usage?: Usage;
  result?: string;
};

// Only active abort handles live here. Rust owns scope checks, admission,
// leases, cancellation across workers and durable task records.
const controllers = new Map<string, AbortController>();

export class AgentTaskStore {
  constructor(
    private readonly owner: string,
    private readonly token: string,
    private readonly chatId: string,
    private readonly request = bridge,
  ) {}

  private call<T>(action: string, fields: object = {}, signal?: AbortSignal) {
    return this.request<T>(
      "/tasks",
      this.owner,
      { token: this.token, chatId: this.chatId, action, ...fields },
      signal,
    );
  }

  async get(id: string) {
    return (await this.call<AgentTaskRecord | null>("get", { id })) ?? undefined;
  }

  list() {
    return this.call<AgentTaskRecord[]>("list");
  }

  async start(
    prompt: string,
    runner: (
      signal: AbortSignal,
      onUsage: (tokens: number) => void,
    ) => Promise<string | { text: string; usage: Usage }>,
    recordUsage?: (id: string, usage: Usage) => Promise<void>,
  ): Promise<AgentTaskRecord> {
    const { task, lease } = await this.call<{ task: AgentTaskRecord; lease: string }>("start", { prompt });
    const { id } = task;
    const controller = new AbortController();
    controllers.set(id, controller);
    const timer = setTimeout(() => controller.abort(), 10 * 60 * 1000);
    const heartbeatStop = new AbortController();
    const heartbeat = (async () => {
      while (!controller.signal.aborted) {
        await delay(1000, undefined, { signal: heartbeatStop.signal });
        const signal = AbortSignal.any([heartbeatStop.signal, AbortSignal.timeout(5000)]);
        const { stop } = await this.call<{ stop: boolean }>("heartbeat", { id, lease }, signal);
        if (stop) controller.abort();
      }
    })().catch((error) => {
      if (!heartbeatStop.signal.aborted) {
        console.error("agent_task_heartbeat_failed", error);
        controller.abort();
      }
    });

    // This worker survives the parent request. Never re-run it to recover a
    // missing response, since a tool can have already written project files.
    void (async () => {
      let status: AgentTaskRecord["status"] = "completed";
      let usage: Usage | undefined;
      let result: string;
      try {
        const output = await runner(controller.signal, (tokens) => {
          usage ??= { calls: 0, totalTokens: 0 };
          usage.calls++;
          usage.totalTokens += tokens;
        });
        if (typeof output !== "string") usage = output.usage;
        result = typeof output === "string" ? output : output.text;
      } catch (error) {
        status = "failed";
        result = error instanceof Error ? error.message : String(error);
      }
      heartbeatStop.abort();
      await heartbeat;
      clearTimeout(timer);
      controllers.delete(id);
      if (controller.signal.aborted) status = "cancelled";
      try {
        await this.call("finish", { id, lease, status, usage, result: result.slice(0, 6000).toWellFormed() });
      } catch (error) {
        console.error("agent_task_persist_failed", error);
      }
      if (usage && recordUsage) {
        try {
          await recordUsage(id, usage);
        } catch (error) {
          console.error("background_usage_event_failed", id, error);
        }
      }
    })();
    return task;
  }

  async wait(id: string, signal?: AbortSignal) {
    for (;;) {
      signal?.throwIfAborted();
      const task = await this.call<AgentTaskRecord | null>("get", { id }, signal);
      if (!task) throw new Error("task_not_found");
      if (task.status !== "running") return task;
      await delay(300, undefined, { signal });
    }
  }

  async cancel(id: string) {
    const task = await this.call<AgentTaskRecord>("cancel", { id });
    if (task.status === "running") controllers.get(id)?.abort();
    return task;
  }
}
