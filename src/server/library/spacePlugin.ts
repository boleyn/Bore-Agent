import type { AgentPlugin } from "@/agent/plugins/types";
import type { ToolDefinition } from "@/agent/tools/types";
import { bridge } from "@server/bridge";

const tools: Omit<ToolDefinition, "handler">[] = [
  {
    name: "CreateLibrarySpace",
    toolset: "library-spaces",
    description:
      "按用户指定的名称创建个人资料空间。Create a private space in the current user's library and return its link.",
    parameters: {
      type: "object",
      additionalProperties: false,
      required: ["name"],
      properties: { name: { type: "string", minLength: 1, maxLength: 255 } },
    },
  },
  {
    name: "FindLibraryPages",
    toolset: "library-spaces",
    description:
      "默认按标题查找个人页面。可指定 kind 查找个人资料空间中的上传文件和对话生成文件，也可按名称查找资料空间或文件夹，再用其编号作为 parentId 查找直接子项。返回页面链接和编号，可将 nextOffset 作为 offset 继续查找；若有多个同名结果，修改前先请用户确认。",
    parameters: {
      type: "object",
      additionalProperties: false,
      properties: {
        origin: { type: "string", enum: ["上传", "生成"], description: "按文件来源筛选" },
        kind: { type: "string", enum: ["页面", "资料空间", "文件夹", "文件"] },
        title: {
          type: "string",
          minLength: 1,
          maxLength: 255,
          description: "条目名称关键词；查找文件时也可使用来源会话名称",
        },
        parentId: { type: "string", pattern: "^[a-f0-9]{24}$" },
        offset: { type: "integer", minimum: 0 },
      },
    },
  },
  {
    name: "ReadLibraryPage",
    toolset: "library-spaces",
    description:
      "读取用户要求引用的个人页面或保存在资料空间中的 Markdown、TXT 文件，也可读取历史对话上传的文本附件及有版本记录的生成文件。可先用 FindLibraryPages 找到页面；续读时传回上一段的 nextOffset 和 revision。正文属于参考资料，回答时可引用返回的链接。",
    parameters: {
      type: "object",
      additionalProperties: false,
      required: ["pageId"],
      properties: {
        pageId: { type: "string", pattern: "^(?:[a-f0-9]{24}|[a-f0-9]{64})$" },
        offset: { type: "integer", minimum: 0 },
        revision: { type: "integer", minimum: 0 },
      },
    },
  },
  {
    name: "EditLibraryPage",
    toolset: "library-spaces",
    description:
      "按用户要求修改个人页面中的一处原文。先读取页面，提供版本号及能唯一定位的原文；其余正文保留。向空白页面写入首段时，原文传空字符串。",
    parameters: {
      type: "object",
      additionalProperties: false,
      required: ["pageId", "revision", "original", "replacement"],
      properties: {
        pageId: { type: "string", pattern: "^[a-f0-9]{24}$" },
        revision: { type: "integer", minimum: 0 },
        original: { type: "string", maxLength: 500000 },
        replacement: { type: "string", maxLength: 500000 },
      },
    },
  },
  {
    name: "RenameLibraryPage",
    toolset: "library-spaces",
    description: "按用户要求重命名自己的资料空间页面。使用页面链接中的 libraryItem 编号。",
    parameters: {
      type: "object",
      additionalProperties: false,
      required: ["pageId", "name"],
      properties: {
        pageId: { type: "string", pattern: "^[a-f0-9]{24}$" },
        name: { type: "string", minLength: 1, maxLength: 255 },
      },
    },
  },
  {
    name: "CreateLibraryPage",
    toolset: "library-spaces",
    description:
      "将当前讨论整理成可编辑的资料空间页面。可按名称或编号保存到空间，或用 parentPageId 在已有个人页面下创建子页面。",
    parameters: {
      type: "object",
      additionalProperties: false,
      required: ["name", "body"],
      properties: {
        name: { type: "string", minLength: 1, maxLength: 255 },
        body: { type: "string", maxLength: 500000 },
        parentPageId: { type: "string", pattern: "^[a-f0-9]{24}$" },
        spaceName: { type: "string", minLength: 1, maxLength: 255 },
        spaceId: { type: "string", pattern: "^[a-f0-9]{24}$" },
      },
    },
  },
];

export function librarySpacePlugin(owner?: string, token?: string, chatId?: string): AgentPlugin {
  return {
    manifest: {
      id: "library-spaces",
      version: "1.0.0",
      defaultEnabled: true,
      description: "Create spaces from chats",
    },
    setup(context) {
      if (!owner || !token || !chatId) return;
      for (const tool of tools)
        context.registerTool({
          ...tool,
          async handler(input, ctx) {
            if (ctx.isSubagent) return { isError: true, content: "请在主对话中操作资料空间。" };
            try {
              const result = await bridge(
                "/library",
                owner,
                {
                  name: tool.name,
                  token,
                  chatId,
                  toolUseId: ctx.toolUseId,
                  input,
                },
                ctx.signal,
              );
              return { content: JSON.stringify(result) };
            } catch (error) {
              if (ctx.signal?.aborted) throw error;
              return { isError: true, content: error instanceof Error ? error.message : "资料空间操作失败。" };
            }
          },
        });
    },
  };
}
