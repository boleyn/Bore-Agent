import { getMongoDb } from "../db/mongo";

type DeviceRecord = {
  deviceId: string;
  teamId: string;
  memberId: string;
  revoked: boolean;
};

export type GrantRecord = {
  grantId: string;
  teamId: string;
  memberId: string;
  appId: string;
  sourceTarget: string;
  chatId: string;
  deviceId: string;
  version: number;
  expiresAt: number;
  revoked: boolean;
  locallyApproved: boolean;
  capabilities: Array<"exec" | "browser">;
  browserMode?: "dedicated" | "sharedTab";
  workdir: string;
  createdAt: Date;
  purgeAt?: Date;
};

// Pairing, device management and index creation belong to bore-server.
// Extensions only inspect the owner and maintain browser grants.
async function grants() {
  return (await getMongoDb()).collection<GrantRecord>("local_device_grants");
}

export async function findDevice(deviceId: string): Promise<DeviceRecord | null> {
  const devices = (await getMongoDb()).collection<DeviceRecord>("local_devices");
  return devices.findOne({ deviceId }, { projection: { deviceId: 1, teamId: 1, memberId: 1, revoked: 1 } });
}

export async function findGrant(grantId: string): Promise<GrantRecord | null> {
  return (await grants()).findOne({ grantId });
}

export async function listGrantsForScope(input: {
  userId: string;
  appId: string;
  deviceId?: string;
}): Promise<GrantRecord[]> {
  return (await grants())
    .find({
      teamId: input.userId,
      memberId: input.userId,
      appId: input.appId,
      ...(input.deviceId ? { deviceId: input.deviceId } : {}),
      revoked: false,
    })
    .sort({ createdAt: -1 })
    .toArray();
}

export async function upsertGrant(record: GrantRecord): Promise<void> {
  await (await grants()).updateOne(
    { grantId: record.grantId },
    { $set: record },
    { upsert: true },
  );
}

export async function markGrantRevoked(grantId: string, userId: string): Promise<GrantRecord | null> {
  return (await grants()).findOneAndUpdate(
    { grantId, teamId: userId, memberId: userId },
    { $set: { revoked: true }, $inc: { version: 1 } },
    { returnDocument: "after" },
  );
}
