import type { z } from "zod";
import type { LocalDeviceBrowserActionSchema, LocalDeviceBrowserModeSchema } from "@/shared/localDevice/browser";
import { deviceRequest } from "./gateway";

export async function runLocalBrowser(input: {
  userId: string;
  projectToken: string;
  projectName?: string;
  chatId: string;
  deviceId: string;
  executionGrantId: string;
  operationKey: string;
  mode: z.infer<typeof LocalDeviceBrowserModeSchema>;
  action: z.infer<typeof LocalDeviceBrowserActionSchema>;
  signal?: AbortSignal;
}) {
  const { userId, projectToken, chatId, deviceId, executionGrantId, operationKey, mode, action, signal } = input;
  const result = await deviceRequest(userId, {
    op: "browser", projectToken, chatId, deviceId, grantId: executionGrantId, operationKey, mode, action,
  }, signal);
  return result.data;
}
