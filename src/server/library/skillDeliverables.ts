import { bridge } from "@server/bridge";

export function saveLinkedSkillFiles(
  owner: string,
  token: string,
  chatId: string,
  messageId: string,
  reply: string,
  files: Record<string, { code: string }>,
) {
  return bridge<string[]>("/library/deliverables", owner, { token, chatId, messageId, reply, files });
}
