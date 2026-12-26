import { createHash } from "node:crypto";
import type { ChatCompletionMessageParam } from "openai/resources/chat/completions";
import { conversationGroups } from "./budget";

export type ContextCheckpoint = {
  version: 1;
  goal?: import("../app/goal").SessionGoal;
  taskReceipts?: string[];
  identity: string;
  messages: ChatCompletionMessageParam[];
};
export const contextIdentity = (value: unknown) => createHash("sha256").update(JSON.stringify(value)).digest("hex");

/** A checkpoint is only accepted after the gateway verifies the persisted chat
 * fingerprint. Environment/permission/model changes invalidate replay as well. */
export function replayCheckpoint(checkpoint: ContextCheckpoint | undefined, identity: string, current: ChatCompletionMessageParam[], fallback: ChatCompletionMessageParam[]) {
  if (!checkpoint || checkpoint.version !== 1 || checkpoint.identity !== identity || !Array.isArray(checkpoint.messages)) return fallback;
  try { conversationGroups(checkpoint.messages); } catch { return fallback; }
  return [...checkpoint.messages, ...current];
}
