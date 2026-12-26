export const AGENT_SANDBOX_PROTOCOL_VERSION = 2;

export const getExecEndpoint = () => ({
  url: (
    process.env.AGENT_SANDBOX_EXEC_URL || "http://agent-sandbox:8091/exec"
  ).trim(),
  token: (process.env.AGENT_SANDBOX_EXEC_TOKEN || "").trim(),
});

// Serialize mirror hydration and checkpoint writes for the same user.
const pending = new Map<string, Promise<void>>();
export async function withWorkspaceLock<T>(
  key: string,
  run: () => Promise<T>,
): Promise<T> {
  const previous = pending.get(key);
  let unlock!: () => void;
  const current = new Promise<void>((resolve) => {
    unlock = resolve;
  });
  pending.set(key, current);
  await previous;
  try {
    return await run();
  } finally {
    unlock();
    if (pending.get(key) === current) pending.delete(key);
  }
}
