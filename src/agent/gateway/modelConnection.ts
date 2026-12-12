import type { UserModelConfig } from "@server/auth/userModelConfig";
import { getContextWindowForModel } from "../app/context";
import {
  getChatModelCatalog,
  getChatModelProfile,
} from "@server/aiProxy/catalogStore";
import type { AgentModelConnection } from "../app/modelClient";
import { getAgentRuntimeConfig } from "../app/config";

/** Resolve both system-catalog and user-owned models before acquiring run resources. */
export async function resolveModelConnection(
  model: string,
  override?: AgentModelConnection,
): Promise<AgentModelConnection | undefined> {
  if (override) return override;
  await getChatModelCatalog();
  const profile = getChatModelProfile(model);
  if (!profile) return;
  const config = getAgentRuntimeConfig();
  const protocol =
    typeof profile.protocol === "string"
      ? profile.protocol.toLowerCase()
      : "openai";
  if (
    protocol !== "openai" &&
    protocol !== "anthropic" &&
    protocol !== "google"
  )
    throw new Error(`Unsupported model protocol: ${protocol}`);
  const baseURL =
    typeof profile.baseUrl === "string" && profile.baseUrl.trim()
      ? profile.baseUrl.trim()
      : config.baseUrl;
  const apiKey =
    typeof profile.key === "string" && profile.key.trim()
      ? profile.key.trim()
      : config.apiKey;
  if (!baseURL || !apiKey) {
    if (protocol === "openai" && !baseURL && apiKey) return;
    throw new Error("模型连接配置不完整，请设置 Base URL 和 API Key。");
  }
  return {
    protocol,
    baseURL,
    apiKey,
    maxContext:
      typeof profile.maxContext === "number" ? profile.maxContext : undefined,
    maxTemperature:
      typeof profile.maxTemperature === "number"
        ? profile.maxTemperature
        : undefined,
    reasoning: profile.reasoning === true,
    vision: profile.vision === true,
  };
}

export function getConfiguredContextWindow(model: string): number {
  const configured = getChatModelProfile(model)?.maxContext;
  return typeof configured === "number" &&
    Number.isFinite(configured) &&
    configured > 0
    ? Math.floor(configured)
    : getContextWindowForModel(model);
}

/** User profiles must never inherit server credentials or silently switch channels. */
export function userModelConnection(
  model: string,
  channel: string,
  profiles: readonly UserModelConfig[],
): AgentModelConnection | undefined {
  if (channel && channel !== "user") return;
  const profile = profiles.find((entry) => entry.id === model);
  if (!profile) {
    if (channel === "user") throw new Error("所选的用户模型不存在，请重新选择。");
    return;
  }
  const protocol = (profile.protocol || "openai").toLowerCase();
  if (protocol !== "openai" && protocol !== "anthropic" && protocol !== "google") {
    throw new Error("模型配置使用了不支持的协议。");
  }
  const endpoint = profile.baseUrl && URL.canParse(profile.baseUrl) ? new URL(profile.baseUrl) : null;
  if (!endpoint || !["http:", "https:"].includes(endpoint.protocol) ||
      endpoint.username || endpoint.password || endpoint.search || endpoint.hash || !profile.key?.trim()) {
    throw new Error("请在模型配置中填写有效的 Base URL 和 API Key。");
  }
  const { maxContext, maxTemperature, reasoning, vision } = profile;
  return {
    protocol,
    baseURL: endpoint.href.replace(/\/$/, ""),
    apiKey: profile.key,
    maxContext, maxTemperature, reasoning, vision,
  };
}
