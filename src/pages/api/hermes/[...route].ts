import type { NextApiRequest, NextApiResponse } from "next";
import { forwardHermes } from "@/agent/gateway/hermes";
import { handleChat } from "@server/chat/completions/handleChat";
import listModels from "@server/chat/completions/listModels";

export const config = { api: { bodyParser: { sizeLimit: "16mb" }, responseLimit: false } };

export default async function handler(req: NextApiRequest, res: NextApiResponse) {
  const parts = req.query.route;
  if (!Array.isArray(parts)) return res.status(404).end();
  if (process.env.HERMES_API_ORIGIN) return forwardHermes(req, res, parts);
  switch (parts.join("/")) {
    case "v1/models": return listModels(req, res);
    case "v1/chat/completions": return handleChat(req, res, "hermes");
    default: return res.status(404).json({ error: "Native Hermes API is disabled" });
  }
}
