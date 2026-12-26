import { ObjectId } from "mongodb";
import { getMongoDb } from "../db/mongo";
import type { UserModelConfig } from "./userModelConfig";

export type UserDoc = {
  _id: ObjectId;
  username: string;
  passwordHash: string;
  displayName?: string;
  contact?: string;
  avatar?: string;
  primaryModel?: string;
  customModels?: UserModelConfig[];
  provider?: "password" | "feishu";
  feishuEmail?: string;
  feishuOpenId?: string;
  feishuUnionId?: string;
  createdAt: Date;
  updatedAt: Date;
};

const COLLECTION = "users";

const getUsersCollection = async () => {
  const db = await getMongoDb();
  return db.collection<UserDoc>(COLLECTION);
};

export const findUserByUsername = async (username: string) => {
  const users = await getUsersCollection();
  return users.findOne({ username });
};

export const findUserById = async (id: string) => {
  const users = await getUsersCollection();
  return users.findOne({ _id: new ObjectId(id) });
};
