import { bridge } from "@server/bridge";
import type { InteractionTransport } from "../app/agentLoop";
import type { InteractionDecision } from "../tools/types";

export const createWebInteractionTransport =
  ({ userId, token, chatId, runId }: { userId: string; token: string; chatId: string; runId?: string }): InteractionTransport =>
  async ({ kind, toolName, toolUseId, input, signal }) => {
    if (!runId || signal?.aborted) return null;
    try {
      return await bridge<InteractionDecision | null>("/interaction", userId, {
        token, chatId, runId, interaction: { kind, toolName, toolUseId, input },
      }, signal);
    } catch {
      // A cancelled or replaced run must never implicitly approve an action.
      return null;
    }
  };
