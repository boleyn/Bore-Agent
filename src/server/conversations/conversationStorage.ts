import { ObjectId } from "mongodb";

import { createDataId } from "@shared/chat/ids";
import type { ToolCall } from "../../types/conversation";
import { getMongoDb } from "../db/mongo";

export type ConversationMessage = {
  type?: "user" | "assistant" | "system" | "tool" | "progress";
  subtype?: string;
  uuid?: string;
  parent_uuid?: string;
  is_sidechain?: boolean;
  session_id?: string;
  timestamp?: string;
  message?: {
    role?: "user" | "assistant" | "system" | "tool";
    id?: string;
    content?: unknown;
    [key: string]: unknown;
  };
  meta?: Record<string, unknown>;
  role: "user" | "assistant" | "system" | "tool";
  content: unknown;
  /**
   * Message creation time (used for display like "刚刚/几分钟前/年月日").
   * Stored in DB as `time` and attached to the returned message payload.
   */
  time?: Date;
  id?: string;
  name?: string;
  tool_call_id?: string;
  tool_calls?: ToolCall[];
  additional_kwargs?: Record<string, unknown>;
  status?: "success" | "error";
  artifact?: unknown;
};

type ConversationSummary = {
  id: string;
  title: string;
  createdAt: string;
  updatedAt: string;
};

type Conversation = ConversationSummary & {
  messages: ConversationMessage[];
};

type ConversationMetaDoc = {
  _id: ObjectId;
  token: string;
  chatId: string;
  title?: string;
  customTitle?: string;
  top?: boolean;
  createTime?: Date;
  updateTime?: Date;
  deleteTime?: Date | null;
};

type ConversationItemDoc = {
  _id: ObjectId;
  token: string;
  chatId: string;
  dataId: string;
  time: Date;
  type?: "user" | "assistant" | "system" | "tool" | "progress";
  subtype?: string;
  uuid?: string;
  parent_uuid?: string;
  is_sidechain?: boolean;
  session_id?: string;
  timestamp?: string;
  message?: {
    role?: "user" | "assistant" | "system" | "tool";
    id?: string;
    content?: unknown;
    [key: string]: unknown;
  };
  meta?: Record<string, unknown>;
  role: ConversationMessage["role"];
  content: unknown;
  name?: string;
  tool_call_id?: string;
  tool_calls?: ToolCall[];
  additional_kwargs?: Record<string, unknown>;
  status?: "success" | "error";
  artifact?: unknown;
};

const META_COLLECTION = "conversations";
const ITEM_COLLECTION = "conversation_items";
const getMetaCollection = async () => {
  const db = await getMongoDb();
  const col = db.collection<ConversationMetaDoc>(META_COLLECTION);
  await Promise.all([
    col.createIndex({ token: 1, chatId: 1 }),
    col.createIndex({ token: 1, deleteTime: 1, top: -1, updateTime: -1 }),
  ]);
  return col;
};

const getItemCollection = async () => {
  const db = await getMongoDb();
  const col = db.collection<ConversationItemDoc>(ITEM_COLLECTION);
  await Promise.all([
    col.createIndex({ token: 1, chatId: 1, time: 1 }),
    col.createIndex({ token: 1, chatId: 1, dataId: 1 }),
  ]);
  return col;
};

const toDate = (value: unknown, fallback: Date) => {
  if (value instanceof Date && !Number.isNaN(value.getTime())) return value;
  if (typeof value === "string") {
    const parsed = new Date(value);
    if (!Number.isNaN(parsed.getTime())) return parsed;
  }
  return fallback;
};

const messageToDoc = ({
  token,
  chatId,
  message,
  time,
}: {
  token: string;
  chatId: string;
  message: ConversationMessage;
  time: Date;
}): ConversationItemDoc => ({
  _id: new ObjectId(),
  token,
  chatId,
  dataId:
    typeof message.id === "string" && message.id.trim().length > 0
      ? message.id
      : createDataId(),
  time,
  role: message.role,
  type: message.type,
  subtype: message.subtype,
  uuid: message.uuid,
  parent_uuid: message.parent_uuid,
  is_sidechain: message.is_sidechain,
  session_id: message.session_id,
  timestamp: message.timestamp,
  message: message.message,
  meta: message.meta,
  content: message.content,
  name: message.name,
  tool_call_id: message.tool_call_id,
  tool_calls: message.tool_calls,
  additional_kwargs: message.additional_kwargs,
  status: message.status,
  artifact: message.artifact,
});

const docToMessage = (doc: ConversationItemDoc): ConversationMessage => ({
  role: doc.role,
  type: doc.type,
  subtype: doc.subtype,
  uuid: doc.uuid,
  parent_uuid: doc.parent_uuid,
  is_sidechain: doc.is_sidechain,
  session_id: doc.session_id,
  timestamp: doc.timestamp,
  message: doc.message,
  meta: doc.meta,
  content: doc.content,
  time: doc.time,
  id: doc.dataId,
  name: doc.name,
  tool_call_id: doc.tool_call_id,
  tool_calls: doc.tool_calls,
  additional_kwargs: doc.additional_kwargs,
  status: doc.status,
  artifact: doc.artifact,
});

const summaryTitle = (doc: ConversationMetaDoc) =>
  (doc.customTitle || doc.title || "历史记录").trim() || "历史记录";

const toSummary = (doc: ConversationMetaDoc): ConversationSummary => {
  const now = new Date();
  const created = toDate(doc.createTime, now);
  const updated = toDate(doc.updateTime, created);

  return {
    id: doc.chatId,
    title: summaryTitle(doc),
    createdAt: created.toISOString(),
    updatedAt: updated.toISOString(),
  };
};

const getMetaByChatId = async (
  token: string,
  chatId: string,
) => {
  const col = await getMetaCollection();

  return col.findOne({
    token,
    chatId,
    deleteTime: null,
  });
};

const getConversationMessages = async (token: string, chatId: string) => {
  const itemCol = await getItemCollection();
  const itemDocs = await itemCol.find({ token, chatId }).sort({ time: 1, _id: 1 }).toArray();
  return itemDocs.map(docToMessage);
};

const ensureMetaByChatId = async ({
  token,
  chatId,
  title,
}: {
  token: string;
  chatId: string;
  title?: string;
}) => {
  const metaCol = await getMetaCollection();
  const now = new Date();
  const hasTitle = typeof title === "string";
  const nextTitle = hasTitle ? title.trim() || "历史记录" : "历史记录";
  await metaCol.updateOne(
    { token, chatId },
    {
      $set: {
        updateTime: now,
        deleteTime: null,
        ...(hasTitle ? { title: nextTitle } : {}),
      },
      $setOnInsert: {
        _id: new ObjectId(),
        token,
        chatId,
        ...(!hasTitle ? { title: nextTitle } : {}),
        customTitle: "",
        top: false,
        createTime: now,
      },
    },
    { upsert: true }
  );
};

export async function getConversation(token: string, id: string): Promise<Conversation | null> {
  const meta = await getMetaByChatId(token, id);
  if (!meta || !meta.chatId) return null;

  const messages = await getConversationMessages(token, meta.chatId);
  return {
    ...toSummary(meta),
    messages,
  };
}

export async function appendConversationMessages(
  token: string,
  id: string,
  messages: ConversationMessage[],
  title?: string,
  existingOnly = false,
): Promise<void> {
  if (messages.length === 0) return;

  const itemCol = await getItemCollection();
  if (existingOnly) {
    const meta = await getMetaCollection();
    const updated = await meta.updateOne({ token, chatId: id, deleteTime: null }, { $set: { updateTime: new Date() } });
    if (!updated.matchedCount) throw new Error("来源会话已删除");
  } else {
    await ensureMetaByChatId({ token, chatId: id, title });
  }
  const now = new Date();
  const docs = messages.map((message, index) =>
    messageToDoc({
      token,
      chatId: id,
      message,
      time: new Date(now.getTime() + index),
    })
  );
  const toSetPayload = (doc: ConversationItemDoc) => ({
    role: doc.role,
    ...(doc.type !== undefined ? { type: doc.type } : {}),
    ...(doc.subtype !== undefined ? { subtype: doc.subtype } : {}),
    ...(doc.uuid !== undefined ? { uuid: doc.uuid } : {}),
    ...(doc.parent_uuid !== undefined ? { parent_uuid: doc.parent_uuid } : {}),
    ...(doc.is_sidechain !== undefined ? { is_sidechain: doc.is_sidechain } : {}),
    ...(doc.session_id !== undefined ? { session_id: doc.session_id } : {}),
    content: doc.content,
    ...(doc.name !== undefined ? { name: doc.name } : {}),
    ...(doc.tool_call_id !== undefined ? { tool_call_id: doc.tool_call_id } : {}),
    ...(doc.tool_calls !== undefined ? { tool_calls: doc.tool_calls } : {}),
    ...(doc.additional_kwargs !== undefined ? { additional_kwargs: doc.additional_kwargs } : {}),
    ...(doc.status !== undefined ? { status: doc.status } : {}),
    ...(doc.artifact !== undefined ? { artifact: doc.artifact } : {}),
  });

  await itemCol.bulkWrite(
    docs.map((doc) => ({
      updateOne: {
        filter: {
          token,
          chatId: id,
          dataId: doc.dataId,
        },
        update: {
          $set: toSetPayload(doc),
          $setOnInsert: {
            _id: doc._id,
            token,
            chatId: id,
            dataId: doc.dataId,
            time: doc.time,
          },
        },
        upsert: true,
      },
    }))
  );
}

export async function updateConversationMessageAdditionalKwargs({
  token,
  chatId,
  messageId,
  additionalKwargs,
}: {
  token: string;
  chatId: string;
  messageId: string;
  additionalKwargs: Record<string, unknown>;
}): Promise<boolean> {
  const meta = await getMetaByChatId(token, chatId);
  if (!meta?.chatId) return false;
  if (!messageId || typeof messageId !== "string") return false;
  if (!additionalKwargs || typeof additionalKwargs !== "object" || Array.isArray(additionalKwargs)) {
    return false;
  }

  const itemCol = await getItemCollection();
  const result = await itemCol.updateOne(
    { token, chatId, dataId: messageId },
    {
      $set: {
        additional_kwargs: additionalKwargs,
      },
    }
  );

  if ((result.modifiedCount ?? 0) > 0) {
    const metaCol = await getMetaCollection();
    await metaCol.updateOne(
      { token, chatId },
      {
        $set: {
          updateTime: new Date(),
        },
      }
    );
    return true;
  }

  return false;
}
