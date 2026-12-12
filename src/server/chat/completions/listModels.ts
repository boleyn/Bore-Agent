import type { NextApiRequest, NextApiResponse } from "next";
import { getChatModelCatalog } from "@server/aiProxy/catalogStore";
import { requireAuth } from "@server/auth/session";
import { getUserModelConfigsFromUser } from "@server/auth/userModelConfig";

export default async function handler(req: NextApiRequest, res: NextApiResponse) {
  if (req.method !== "GET") {
    res.setHeader("Allow", "GET");
    return res.status(405).end();
  }
  const auth = await requireAuth(req, res);
  if (!auth) return;
  const catalog = await getChatModelCatalog();
  const ids = new Set([...getUserModelConfigsFromUser(auth.user), ...catalog.models].map(m => m.id));
  res.setHeader("Cache-Control", "private, no-store");
  res.json({
    object: "list",
    data: [...ids].map(id => ({ id, object: "model", created: 0, owned_by: "bore" })),
  });
}
