import { test, expect } from "bun:test";
import type { bridge } from "@server/bridge";
import { AgentTaskStore } from "./taskStore";

function fixture() {
  const id = crypto.randomUUID();
  const task = { id, status: "running", prompt: "work", createdAt: 1, updatedAt: 1 };
  const lease = crypto.randomUUID();
  const finished = Promise.withResolvers<Record<string, unknown>>();
  const calls: Record<string, unknown>[] = [];
  const client: typeof bridge = async <T>(path: string, userId: string, body: unknown): Promise<T> => {
    expect(path).toBe("/tasks");
    expect(userId).toBe("owner");
    expect(body).toMatchObject({ token: "project", chatId: "chat" });
    const value = body as Record<string, unknown>;
    calls.push(value);
    switch (value.action) {
      case "start":
        return { task, lease } as T;
      case "list":
        return [task] as T;
      case "finish":
        finished.resolve(value);
        return null as T;
      case "get":
        return (value.id === id ? { ...task, status: "completed" } : null) as T;
      case "cancel":
        return task as T;
      case "heartbeat":
        return { stop: true } as T;
      default:
        throw new Error("unexpected task request");
    }
  };
  return {
    calls,
    store: new AgentTaskStore("owner", "project", "chat", client),
    id,
    lease,
    finished: finished.promise,
  };
}

test("delegation returns immediately and only its private worker uses the lease", async () => {
  const { store, calls, id, lease, finished } = fixture();
  const gate = Promise.withResolvers<string>();
  const started = await store.start("work", () => gate.promise);
  expect(started.status).toBe("running");
  expect(started).not.toHaveProperty("lease");
  expect(calls).toHaveLength(1);
  gate.resolve("result");
  expect(await finished).toMatchObject({ id, lease, status: "completed", result: "result" });
  expect((await store.list())[0].id).toBe(id);
  expect((await store.wait(id)).status).toBe("completed");
  expect(await store.get("missing")).toBeUndefined();
});

test("cancellation is recorded before aborting the local worker", async () => {
  const { store, calls, finished } = fixture();
  const task = await store.start("cancel", async (signal) => {
    await new Promise<void>((resolve) => signal.addEventListener("abort", () => resolve(), { once: true }));
    return "stopped";
  });
  await store.cancel(task.id);
  expect(await finished).toMatchObject({ status: "cancelled", result: "stopped" });
  expect(calls.map((value) => value.action)).toEqual(["start", "cancel", "finish"]);
});

test("a remote cancellation reaches the runner on heartbeat", async () => {
  const { store, calls, id, lease, finished } = fixture();
  await store.start("cancel", async (signal) => {
    await new Promise<void>((resolve) => signal.addEventListener("abort", () => resolve(), { once: true }));
    throw new Error("stopped");
  });
  expect(await finished).toMatchObject({ status: "cancelled" });
  expect(calls[1]).toMatchObject({ action: "heartbeat", id, lease });
});

test("failed detached tasks account for completed model calls", async () => {
  const { store, finished } = fixture();
  const recorded = Promise.withResolvers<unknown>();
  await store.start(
    "detached",
    async (_, usage) => {
      usage(125);
      usage(75);
      throw new Error("final stream failed");
    },
    async (_, usage) => recorded.resolve(usage),
  );
  const usage = { calls: 2, totalTokens: 200 };
  expect(await recorded.promise).toEqual(usage);
  expect(await finished).toMatchObject({ status: "failed", usage });
});
