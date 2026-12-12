import type { NextApiRequest, NextApiResponse } from "next";
import { handleChat } from "@server/chat/completions/handleChat";

export default function handler(req: NextApiRequest, res: NextApiResponse) {
  return handleChat(req, res, "workspace");
}
