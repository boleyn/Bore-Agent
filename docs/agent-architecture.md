[伯仁](../README.md) / 架构与 API

# 请求如何变成项目文件

![Bore 与可选 Hermes 的运行边界](images/runtime.svg)

Bore 用 TypeScript 实现请求编排、工具注册、技能发现与沙盒执行。网页工作台使用项目权限，模型负责选择工具，服务端负责校验权限和执行。需要运行 Python 插件时，把对外 API 接到独立的 Hermes 实例。

## 一次文件交付

```mermaid
sequenceDiagram
    participant U as 工作台
    participant G as Bore 网关
    participant A as Agent 循环
    participant S as 沙盒
    participant F as 对象存储
    U->>G: 项目、会话、消息
    G->>G: 检查身份和项目权限
    G->>A: 建立本轮工具集与上下文
    loop 直到完成或中断
        A->>A: 请求模型，检查工具参数与权限
        opt 需要用户确认
            A-->>U: 澄清问题或执行方案
            U->>G: 回答或审批
            G->>A: 继续或取消
        end
        opt 允许执行的文件操作
            A->>S: 写入项目文件
            S-->>A: 返回工具结果
        end
    end
    A-->>G: 回复与本轮文件变化
    G->>F: 保存可导出的文件
    G-->>U: 返回成果事件和文件卡片
```

图中展示开启对象存储的网页执行流程。消息正文、工具事件与文件内容分别处理。排查“回复正常但没有文件”时，先核对工具实际返回的路径，再检查导出过滤、对象存储与读取权限。

## 模块边界

| 目录 | 排查入口 | 负责的行为 |
| --- | --- | --- |
| [前端](../src/features/chat/components/) | ChatPanelView、ChatItem | 输入、交互卡片、文件预览和历史渲染 |
| [HTTP 接口](../src/server/chat/completions/) | handleChat、listModels | 身份、模型、请求格式与流式输出 |
| [网关](../src/agent/gateway/) | session、modelConnection | 加载模型、沙盒与插件，处理交互和资源清理 |
| [主循环](../src/agent/app/) | agentLoop、history | 组织消息、调用模型、继续或停止执行 |
| [工具](../src/agent/tools/) | registry、builtins | 能力过滤、参数校验与实际调用 |
| [技能](../src/agent/skills/)与[插件](../src/agent/plugins/) | catalog、runtime | 发现技能，注册和释放按请求启用的插件 |
| [上下文](../src/agent/context/) | budget、artifacts、transcript | 预算估算、归档与重放 |
| [执行环境](../src/agent/sandbox/) | environments | 在云电脑与本机目录间统一文件和命令操作 |

## Hermes API

[接入指南](hermes-migration.md)给出了默认模式与原生模式的路由对照、请求示例及回退步骤。以下为接口约束。

### 默认 Bore 模式

保持 `HERMES_API_ORIGIN` 和 `HERMES_API_KEY` 为空。Bore 使用自己的账号和项目权限。请求会运行项目工具并可能保存文件变更。客户端负责传入对话历史，项目文件和跨轮记忆仍按工作区配置处理。

- `GET /v1/models` 列出当前账号的模型 ID。请使用返回的实际 ID。
- `POST /v1/chat/completions` 需要 Bore 登录凭证和有权访问的项目或技能 token。请求体包含 `model`、`messages` 和可选的 `stream`。消息支持 system、user、assistant，内容为字符串，最后一条必须为非空用户消息。
- 默认返回 JSON。流式请求返回 `chat.completion.chunk` 和结束标记 `[DONE]`。内部思考、文件快照和工具结果不会作为独立事件发给客户端。需要交互审批的操作不会自动批准。
- 默认模式仅支持文本聊天。Responses、Runs 和原生会话需要启用官方网关。额外请求字段、X-Hermes-Session-Id 和 X-Hermes-Session-Key 会被拒绝。网页的计划审批、会话续接及成果事件继续使用 `/api/v2/chat/completions`。

### 原生转发模式

| 接口 | 能力 |
| --- | --- |
| `/v1/models`、`/v1/capabilities`、`/v1/skills`、`/v1/toolsets` | 查询模型、能力、技能和工具组 |
| `/v1/chat/completions`、`/v1/responses` | 文本流、会话头、响应查询与删除、previous_response_id 续接 |
| `/v1/runs` | 创建、查询、订阅事件、停止、审批、澄清与处理未知结果 |
| `/api/sessions`、`/api/jobs` | 原生会话、历史、分支和定时任务 |
| `/health`、`/health/detailed`、`/api/model/options` | 运行状态与模型选项 |

`src/agent/gateway/hermes.ts` 按路径和方法转发 JSON 请求，限制请求体为 16 MB。保留流式事件、会话头和幂等键，客户端断开时取消上游请求。不转发 Bore 的 Cookie 和项目凭证。网关不可用时返回错误，避免意外切换运行环境。原生请求使用 Hermes 的工作目录和会话存储，不会自动同步 Bore 项目文件。选择的模型及 Hermes 版本决定具体功能支持。

Python 插件由官方进程加载。将可信插件放入该实例 HERMES_HOME 下的 plugins 目录，按[插件文档](https://github.com/NousResearch/hermes-agent/blob/main/apps/docs/content/en/user-guide/features/plugins.md)在 config.yaml 的 plugins.enabled 中显式启用并重启 Hermes。

## 扩展一个能力

在受信任的服务端模块声明 `AgentPlugin`，加入[静态清单](../src/agent/plugins/builtins.ts)。以下示意省略了工具定义与资源初始化。

```ts
const plugin: AgentPlugin = {
  manifest: { id: "reports", version: "1.0.0", description: "Reports" },
  setup(ctx) {
    ctx.registerTool(reportTool);
    ctx.registerSkill({ name: "summary", content: skillMarkdown });
    ctx.registerPrompt(tools => tools.has("report") ? "Use report for reports." : undefined);
    ctx.onDispose(() => resource.close());
  },
};
```

`defaultEnabled` 未设置的扩展需要显式启用。项目上传文件不能成为 Node 可执行插件。静态清单让 Next.js 能追踪并打包所有代码依赖。当前 skill 贡献入口用于说明正文；需要脚本的内置技能通过 `skills/` 资源目录挂载。

```env
AGENT_PLUGINS={"enabled":["reports"],"disabled":["web"]}
```

MCP 服务器由用户在插件页添加或导入，启用后只加载当前账号安装的 MCP。

禁用优先于启用；重复工具名（不区分大小写）、无效 manifest、未知插件 ID、缺失必要环境变量会显式报错。初始化失败会释放已获取的插件资源。每轮都有独立 registry，不影响其他项目或会话。

## 插件与技能

插件页显示内置工具和当前账号自己的插件。用户通过表单或压缩包安装 MCP 后，服务端按账号保存配置。响应会省略认证凭据，运行时仅为当前账号发现已安装且启用的工具。插件详情的「测试连接」使用同一套工具发现逻辑。

MCP 服务使用公开 HTTPS 上的 Streamable HTTP。连接层校验并固定公网地址，保留原域名的 TLS 校验。系统 DNS 只返回 Fake IP 时，通过 HTTPS DNS 复查域名后重新校验公网地址。压缩包只读取配置清单，其中文件不会作为 Node 模块执行。

创建插件从新对话里的 `plugin-creator` 技能开始。该技能基于 OpenAI 公开的脚手架，并附有伯仁安装包生成脚本。技能以运行时名称发送，界面保留标签在正文中的位置。停用的内置技能会从候选和内置运行时目录中移除。

插件与技能状态默认写入进程目录下的 `data/`，可用 `AISTUDIO_CUSTOMIZATION_DIR` 指定持久化目录。Docker Compose 默认挂载 `data/customization/`。

## 工具与提示词一致性

同一能力策略同时用于工具列表与 dispatch：plan 模式不执行写工具，子代理不继续委派，不可用工具不执行，已取消调用不进入 handler。Memory 支持 plan 中读取，但禁止修改。MCP 只有显式 readOnlyHint 才可在 plan 中调用。

技能目录汇总当前项目 `/skills`、启用的内置技能、本轮选中的自定义技能及插件提供的技能。技能按名称大小写归一匹配，同名项目技能优先于内置技能。云电脑将内置技能脚本放在公共工作区，Bore 从会话技能目录加载技能说明。

## 连接器

```sh
bun run connector:build
AISTUDIO_CONNECTOR_ROOT=/absolute/path/to/workspace \
AISTUDIO_CONNECTOR_TOKEN="${AISTUDIO_CONNECTOR_TOKEN:?Set a connector token first}" \
.aistudio/bin/aistudio-connector
```

默认监听 `127.0.0.1:8787`；可通过 `AISTUDIO_CONNECTOR_HOST`、`AISTUDIO_CONNECTOR_PORT` 配置地址。调用方需要使用服务端可达的地址和匹配的令牌。桌面配对走另一条路径，见[连接器手册](../projects/local-device/HANDBOOK.md)。

连接器目录是实际本机目录。内置技能只补充不存在的资源，不覆盖已有文件。每轮记录挂载目录基线，回传本轮修改的可导出文件；既有文件不会因挂载而全部同步到项目。Write/Edit 的变更实时推送，Bash 生成的文件在回合结束时导出。协议版本、token 与路径边界在连接器验证。停止通过带请求 ID 的取消 RPC 终止命令进程组，不依赖 HTTP 断连推断。

## 验证

```sh
bun run typecheck
bun run lint
bun test src projects
bun run build
```

测试覆盖插件生命周期、权限过滤、MCP 工具发现、会话审批、连接器、文件归档及协议转换。Next.js 的生产构建也会检查类型。涉及模型或存储的改动，请再执行[文件回读测试](../README.md#快速启动)。涉及桌面授权时，另行验证真实设备上的授权、目录选择和取消。
