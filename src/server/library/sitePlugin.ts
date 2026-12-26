import type { AgentPlugin } from "@/agent/plugins/types";
import type { ToolDefinition } from "@/agent/tools/types";
import { bridge } from "@server/bridge";

const tools: Omit<ToolDefinition, "handler">[] = [
  {
    name: "get_site_status",
    toolset: "site",
    readOnly: true,
    description:
      "查询当前项目的站点发布、访问权限与静态构建结果。Inspect this project's share URL, access and build status.",
    parameters: { type: "object", additionalProperties: false, properties: {} },
  },
  {
    name: "publish_site",
    toolset: "site",
    description:
      "构建并发布当前项目的静态站点，已发布时复用现有链接。Build and publish this project as a hosted static site.",
    parameters: {
      type: "object",
      additionalProperties: false,
      properties: {
        force: { type: "boolean", description: "Return the link even if the build fails. Defaults to false." },
      },
    },
  },
  {
    name: "unpublish_site",
    toolset: "site",
    description:
      "取消发布，移除分享链接、短链、域名绑定与静态产物，保留源码。Unpublish the current project's site.",
    parameters: { type: "object", additionalProperties: false, properties: {} },
  },
  {
    name: "ConnectSitePlugin",
    toolset: "site-connections",
    description: "为已发布的站点登记 Google Drive 插件。Visitors authorize Google Drive separately.",
    parameters: {
      type: "object",
      additionalProperties: false,
      required: ["id"],
      properties: { id: { type: "string", enum: ["google-drive"] } },
    },
  },
];

export function siteConnectionsPlugin(owner?: string, projectToken?: string): AgentPlugin {
  return {
    manifest: {
      id: "site-connections",
      version: "1.0.0",
      defaultEnabled: true,
      description: "Inspect and publish static sites and manage site plugin connections",
    },
    setup(context) {
      if (!owner || !projectToken) return;
      for (const tool of tools)
        context.registerTool({
          ...tool,
          async handler(input, ctx) {
            if (ctx.isSubagent) return { isError: true, content: "请在主对话中操作站点。" };
            const timeout = AbortSignal.timeout(90000);
            try {
              const data = await bridge<{ note: string; error?: string }>(
                "/site",
                owner,
                { name: tool.name, projectToken, input },
                ctx.signal ? AbortSignal.any([ctx.signal, timeout]) : timeout,
              );
              if (tool.name === "ConnectSitePlugin") return { content: data.note };
              return { content: JSON.stringify(data), isError: Boolean(data.error) };
            } catch (error) {
              if (ctx.signal?.aborted) throw error;
              return { isError: true, content: error instanceof Error ? error.message : "站点操作失败。" };
            }
          },
        });
    },
  };
}
