import { requestToolService } from "../toolService";
import { defineTool, type ToolResult } from "../types";

export const WebFetchTool = defineTool<{ url: string; prompt?: string }>({
  name: "WebFetch",
  toolset: "web",
  readOnly: true,
  description: "Fetch a public HTTP/HTTPS URL and extract readable text/Markdown content.",
  parameters: {
    type: "object",
    properties: {
      url: { type: "string", description: "Public http(s) URL to fetch" },
      prompt: { type: "string", description: "Optional focus hint for what to look for" },
    },
    required: ["url"],
  },
  async handler(input, { signal }) {
    const response = await requestToolService("web-fetch", { url: input.url }, signal);
    if (!response.ok) return { content: `WebFetch HTTP ${response.status}`, isError: true };
    return await response.json() as ToolResult;
  },
});

export const WebSearchTool = defineTool<{ query: string }>({
  name: "WebSearch",
  toolset: "web",
  readOnly: true,
  isAvailable: () => process.env.BORE_WEB_SEARCH_ENABLED === "1",
  description: "Search the web using the configured search endpoint (WEB_SEARCH_API_URL).",
  parameters: {
    type: "object",
    properties: {
      query: { type: "string", description: "Search query" },
    },
    required: ["query"],
  },
  async handler(input, { signal }) {
    if (process.env.BORE_WEB_SEARCH_ENABLED !== "1") return { content: "WebSearch is not configured.", isError: true };
    const response = await requestToolService("web-search", { query: String(input.query || "") }, signal);
    if (!response.ok) return { content: `WebSearch HTTP ${response.status}`, isError: true };
    const data = await response.json();
    return { content: typeof data === "string" ? data : JSON.stringify(data, null, 2) };
  },
});
