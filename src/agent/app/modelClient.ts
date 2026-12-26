import OpenAI from "openai";
import type {
  ChatCompletionChunk, ChatCompletionCreateParamsStreaming,
} from "openai/resources/chat/completions";

export type AgentModelProfile = {
  id: string;
  channel: "user" | "system";
  maxContext: number | null;
  temperature: number;
  recursionLimit: number;
  memoryEnabled: boolean;
};

export type AgentModelClient = {
  stream: (body: ChatCompletionCreateParamsStreaming, signal?: AbortSignal) => Promise<AsyncIterable<ChatCompletionChunk>>;
};

// Every protocol uses the Rust broker. The integration worker never needs the
// provider URL, API key, or write access to the user's model configuration.
export function createAgentModelClient(profile: AgentModelProfile, userId: string): AgentModelClient {
  const token = process.env.BORE_INTERNAL_TOKEN;
  if (!token || !userId) throw new Error("模型请求缺少服务或用户身份。");
  const client = new OpenAI({
    baseURL: "http://127.0.0.1:8093/model",
    apiKey: "internal",
    maxRetries: 0,
    timeout: Number.parseInt(process.env.API_TIMEOUT_MS || "600000", 10),
    organization: null,
    project: null,
    fetch: (input, init) => {
      const headers = new Headers(init?.headers);
      headers.set("x-bore-internal", token);
      headers.set("x-bore-user", userId);
      headers.set("x-bore-channel", profile.channel);
      return fetch(input, { ...init, headers, redirect: "error" });
    },
  });
  return {
    stream: (body, signal) => client.chat.completions.create({ ...body, model: profile.id }, { signal }),
  };
}
