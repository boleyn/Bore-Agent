import { chatUploadSegment as toSafeSegment } from "@/shared/chat/attachmentPath";
import { normalizeStorageKey } from "@server/storage/s3";

const CHAT_UPLOAD_ROOT = "chat_uploads";

const getTokenUploadPrefix = (token: string) => `${CHAT_UPLOAD_ROOT}/${toSafeSegment(token)}`;

const getChatUploadRoot = (token: string, chatId: string) =>
  `${getTokenUploadPrefix(token)}/${toSafeSegment(chatId)}/.files`;

export const assertChatScopedStoragePath = ({
  storagePath,
  token,
  chatId,
}: {
  storagePath: string;
  token: string;
  chatId?: string;
}) => {
  const normalizedPath = normalizeStorageKey(storagePath);
  const expectedPrefix = chatId
    ? `${getChatUploadRoot(token, chatId)}/`
    : `${getTokenUploadPrefix(token)}/`;
  if (!normalizedPath.startsWith(expectedPrefix)) {
    throw new Error("无权限访问该文件");
  }
  return normalizedPath;
};
