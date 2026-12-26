import { ObjectId } from "mongodb";

import { getMongoDb } from "@server/db/mongo";
import type { SkillDetail, SkillListItem, SkillSourceType } from "@/types/skill";
import {
  buildFilesFromContent,
  ensureDescription,
  ensureName,
  ensureUserId,
  findSkillFilePath,
  normalizeSkillFiles,
  readFrontmatter,
  writeFrontmatter,
} from "./skillUtils";

type SkillDoc = {
  _id: ObjectId;
  token: string;
  userId: string;
  name: string;
  description: string;
  content: string;
  files?: Record<string, { code: string }>;
  sourceType: SkillSourceType;
  templateKey?: string;
  publishedAt?: string;
  publishedVersion?: string;
  createdAt: string;
  updatedAt: string;
};

type UpdateSkillInput = {
  name?: string;
  description?: string;
  content?: string;
  files?: Record<string, { code: string }>;
};

const COLLECTION = "skills";

const getCollection = async () => {
  const db = await getMongoDb();
  const coll = db.collection<SkillDoc>(COLLECTION);
  await coll.createIndex({ token: 1 }, { unique: true });
  await coll.createIndex({ userId: 1, updatedAt: -1 });
  return coll;
};

const toListItem = (doc: SkillDoc): SkillListItem => ({
  token: doc.token,
  name: doc.name,
  description: doc.description,
  sourceType: doc.sourceType,
  templateKey: doc.templateKey,
  publishedAt: doc.publishedAt,
  publishedVersion: doc.publishedVersion,
  fileCount: (() => {
    const files = normalizeSkillFiles(doc.files);
    const count = Object.keys(files).length;
    if (count > 0) return count;
    return doc.content?.trim() ? 1 : 0;
  })(),
  createdAt: doc.createdAt,
  updatedAt: doc.updatedAt,
});

const toDetail = (doc: SkillDoc): SkillDetail => ({
  ...toListItem(doc),
  content: doc.content,
  files: doc.files ? normalizeSkillFiles(doc.files) : undefined,
});

const findSkillDocForUser = async (token: string, userId: string) => {
  const coll = await getCollection();
  const doc = await coll.findOne({ token, userId });
  return doc;
};

export const getUserSkill = async ({
  token,
  userId,
}: {
  token: string;
  userId: string;
}): Promise<SkillDetail | null> => {
  const doc = await findSkillDocForUser(token.trim(), ensureUserId(userId));
  return doc ? toDetail(doc) : null;
};

export const updateUserSkill = async ({
  token,
  userId,
  updates,
}: {
  token: string;
  userId: string;
  updates: UpdateSkillInput;
}): Promise<SkillDetail | null> => {
  const safeToken = token.trim();
  const safeUserId = ensureUserId(userId);
  const current = await findSkillDocForUser(safeToken, safeUserId);
  if (!current) return null;

  const hasIncomingFiles = updates.files && typeof updates.files === "object";
  let nextFiles = hasIncomingFiles
    ? normalizeSkillFiles(updates.files)
    : normalizeSkillFiles(current.files);

  if (!hasIncomingFiles && Object.keys(nextFiles).length === 0) {
    nextFiles = buildFilesFromContent(current.name, current.content);
  }

  const skillFilePath = findSkillFilePath(nextFiles, current.name);
  const fileBackedContent = skillFilePath ? nextFiles[skillFilePath]?.code : "";
  let nextContent =
    typeof updates.content === "string" ? updates.content : fileBackedContent || current.content;

  if (typeof updates.content === "string" && skillFilePath) {
    nextFiles[skillFilePath] = { code: updates.content };
  }

  const parsed = readFrontmatter(nextContent || "");
  const nextName = ensureName(updates.name || parsed.name || current.name);
  const nextDescription = ensureDescription(updates.description || parsed.description || current.description);

  if (updates.name || updates.description) {
    nextContent = writeFrontmatter(nextContent, { name: nextName, description: nextDescription });
    if (skillFilePath) {
      nextFiles[skillFilePath] = { code: nextContent };
    }
  }

  const now = new Date().toISOString();
  const coll = await getCollection();
  await coll.updateOne(
    { token: safeToken, userId: safeUserId },
    {
      $set: {
        name: nextName,
        description: nextDescription,
        content: nextContent,
        files: normalizeSkillFiles(nextFiles),
        updatedAt: now,
      },
    }
  );

  return {
    token: safeToken,
    name: nextName,
    description: nextDescription,
    content: nextContent,
    files: normalizeSkillFiles(nextFiles),
    sourceType: current.sourceType,
    templateKey: current.templateKey,
    createdAt: current.createdAt,
    updatedAt: now,
  };
};
