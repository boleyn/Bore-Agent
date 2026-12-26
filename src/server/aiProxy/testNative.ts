// Private SDK adapter. The gateway authenticates the account and resolves
// the saved credential before requesting a fixed, non-streaming probe.
import type { NextApiRequest, NextApiResponse } from "next";
import { createNativeChatCompletion } from "@/ai/llm/request";
import { requireAuth } from "@server/auth/session";

export default async function testNative(req: NextApiRequest, res: NextApiResponse) {
  if (req.method !== "POST" || !process.env.BORE_INTERNAL_TOKEN ||
      req.headers["x-bore-internal"] !== process.env.BORE_INTERNAL_TOKEN) {
    return res.status(404).end();
  }
  if (!(await requireAuth(req, res))) return;
  const model = req.body?.model;
  const protocol = model?.protocol?.toLowerCase();
  if (!["anthropic", "google"].includes(protocol) || !model?.key || !model?.baseUrl || !model?.id) {
    return res.status(400).json({ error: "模型配置不完整" });
  }
  try {
    const result = await createNativeChatCompletion({
      protocol,
      apiKey: model.key,
      baseURL: model.baseUrl,
      body: {
        model: model.id,
        stream: false,
        temperature: 0,
        max_tokens: 32,
        messages: [{ role: "user", content: "Reply with OK." }],
      },
      timeout: 20000,
    });
    const text = !result.isStreamResponse && result.response?.choices?.[0]?.message?.content;
    const output = typeof text === "string" ? text.replaceAll(model.key, "[redacted]") : "";
    return res.status(200).json({ success: true, message: "模型测试通过", output });
  } catch {
    return res.status(502).json({ success: false, error: "模型测试失败，请检查服务器地址和认证设置。" });
  }
}
