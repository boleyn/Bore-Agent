[伯仁](../README.md) / 架构与 API

# 请求如何变成项目文件

![云电脑使用官方 Hermes，桌面和 CLI 使用 Rust。独立 HTTP 网关按需启用](images/runtime.svg)

项目的执行位置决定智能体运行在哪台电脑。云项目由 Rust 调度器唤醒当前账号的容器，`bore-host` 为每轮请求启动一个官方 Hermes `AIAgent` 进程。桌面连接器、本机目录连接器和独立 CLI 继续使用 Rust 主循环。

Rust 服务 `bore-server` 处理登录、权限、模型中继、设备连接和业务数据。Next.js 渲染网页。Node.js 扩展进程承担网页对话事件、审批交互、第三方 SDK 和插件。桌面连接器用 Go 处理设备配对、本地确认、进程生命周期和跨平台打包。

## 一次文件交付

```mermaid
sequenceDiagram
    participant U as 工作台
    participant G as bore-server 与扩展进程
    participant C as 云调度器或桌面连接器
    participant H as bore-host 与项目运行时
    participant M as 模型
    U->>G: 项目与消息
    G->>G: 验证账号、项目、设备授权
    G->>C: 获取用户租约或打开授权目录
    C->>H: start · 上下文和可用工具
    alt 云电脑
        H->>H: 启动 Hermes AIAgent，加载本轮技能和记忆
    else 本机目录
        H->>H: 使用 Rust 主循环
    end
    loop 运行到完成、失败或取消
        alt 使用平台模型
            H->>G: model · 请求正文
            G->>M: 附加平台凭据
            M-->>G: 模型流
            G-->>H: next · 分批传递增量
        else 本机宿主直连
            H->>M: 使用本机配置
            M-->>H: 模型流
        end
        H->>H: 解析工具调用、检查权限、读写文件或执行命令
        H-->>G: 推送进度或请求插件和审批
        G-->>U: 显示进度和确认卡片
        opt 点击停止
            U->>G: 中止会话
            G->>C: cancel · 指定 runId
            C->>H: 结束任务和命令进程
        end
    end
    H-->>G: 消息、用量与文件变更
    G-->>U: 展示回复与成果
```

### 云端的一轮请求

云电脑里的 Shell、Python 和文件工具共用真实项目目录。例如在「周报」项目中，`pwd -P` 返回 `/home/user/projects/周报`，`Read` 可以直接读取 `/home/user/projects/周报/check.txt` 或 `check.txt`。旧工具请求中的 `/check.txt` 仍可读取项目文件。编辑器和历史版本保留项目相对路径，网页会将本项目的绝对路径链接解析为对应文件。

1. `bore-host` 在项目目录启动镜像内的 `/opt/hermes/venv/bin/python -I -u /opt/bore/hermes-runtime/runner.py`。子进程只获得运行需要的环境，`HERMES_HOME` 指向当前账号的持久卷。
2. [Python 入口](../projects/hermes-runtime/runner.py)调用 `AIAgent.run_conversation`，传入本轮消息、历史、提示词和获准使用的工具。Hermes 决定何时请求模型、执行哪项工具及何时结束。模型客户端通过标准输入输出与 Rust 宿主交换消息，平台密钥留在 Web 服务。
3. Hermes 直接处理 `skills_list`、`skill_view` 和 `memory`。文件、命令、审批与平台工具通过宿主执行。`session_search` 由 Web 侧带上已验证的账号、项目与会话信息，在 Rust 内部接口检索 MongoDB。
4. 宿主将状态、模型增量、工具结果和最终消息交给工作台。取消时终止本轮进程组。容器回收后，文件和记忆仍在用户卷中。

### 宿主协议

- **云电脑**通过内部 HTTP `POST /agent` 接收任务。管理器验证调度令牌和用户标识，通过执行容器主动建立的 HTTP/2 长连接转发。每个账号使用独立 Unix 套接字。浏览器无法指定容器或把执行位置改成 Web 服务器。工作卷保留文件、依赖与个人配置。任务开始补齐项目种子文件，结束时同步该项目快照并按配置保存到 S3。两次工具调用之间直接读写工作卷。
- **桌面**通过已授权的 WebSocket 会话分片传输。连接器启动 `bore-host stdio`，每行一条 JSON。一次会话复用同一进程，子任务有独立的 `runId`。设备暂停、授权撤销或失联会关闭进程。桌面进程占用一个执行槽，支持前台子任务及并行只读研究，独立后台委派限其他支持的宿主。
- **协议 v2** 使用 `protocolVersion`、`runId`、`op` 和可选的 `frame`。云端还绑定 `workspaceKey` 与 `projectDirectory`。操作包括 `start`、`next`、`cancel`、`rpc`。宿主通过 `model` 与 `more` 接收模型流，通过 `tool` 或 `parallel` 请求平台工具，返回 `poll`、`done` 或 `error`。工具审批由网关确认，计划模式在宿主再次检查写权限。旧版执行器不能运行新会话，请同时更新 Web、调度器和桌面连接器。
- **平台能力**包括 MCP、项目资料、计划审批、定时任务和额外设备访问。网页会话依赖网关，即使模型选择直连，进度、审批、计划和结果仍会经过工作台。需要离线于工作台运行时请使用 CLI。

### 右侧工作区

浏览器按项目和对话把右侧工作区状态写入当前标签页的 `sessionStorage`。刷新时还原标签顺序、当前选择、分栏宽度、完整视图、收起状态、搜索输入和文件版本。侧边聊天按线程保留引用和输入草稿，刷新不会自动发送消息。

点击「页面」直接进入[富文本编辑器](../src/components/agent-workspace/WorkspacePages.tsx)。每个标签对应一份文档。空白页不占用资料空间，开始编辑或应用模板后会自动保存，也可以按 ⌘/Ctrl + S。点右上角头像可切换到资料空间中已有的页面。

- 页面以 Markdown 存储，支持清单、表格、标题、代码块和图片。在图片按钮中选择图片，或直接粘贴、拖入 JPEG、PNG、WebP 图片，编辑器会根据页面余量压缩图片。每页最多 500,000 个 UTF-16 代码单元，包含图片的编码。
- [页面状态](../src/components/agent-workspace/workspacePageState.ts)将未保存的草稿暂存在当前标签页中。恢复已保存的页面时会检查访问权限和版本。检测到冲突时保留草稿，用户可以另存副本，远端版本保持不变。

网页标签内的地址栏可直接输入网址。每个标签分别保留通过地址栏访问的前后各 25 条历史记录。点击「提出修改要求」可点选或拖选网页区域，工作区会将网页地址（不含查询参数和片段）以及相对位置写入聊天草稿，等待用户确认发送。当前站点的 `/login` 以隔离的只读表单预览，避免嵌套打开已登录的工作区。

打开普通 HTTPS 网页时，工作区通过[网页预览接口](../crates/bore-server/src/gateway/web_preview.rs)检查允许嵌入的响应头。服务端只向公开地址发起 HEAD 请求，地址不包含查询参数和片段，不转发用户凭据。检测到网站禁止嵌入时提供「复制网址」。服务端无法判断时，已知拒绝嵌入的 GitHub 站点会提示复制网址，其他网站由浏览器在隔离框架中直接加载并执行网站的安全策略。百度搜索脚本需要访问站点自身的 Cookie 和存储，只有跨域的 `https://www.baidu.com` 和 `https://baidu.com` 额外启用 `allow-same-origin`。工作区无法读取跨域网页内部跳转后的地址、表单或滚动位置。

### 云电脑终端

在右侧工作区点「＋」→「终端」，即可在当前项目目录打开交互式 Bash。提示符里的用户名和主机名来自云电脑，标签名跟随当前目录。输入 `tty`、`pwd -P`、`stty size` 可以查看终端设备、真实路径和行列数。

- [终端组件](../src/components/agent-workspace/WorkspaceTerminal.tsx)使用 xterm.js 绘制输出，随面板大小调整行列数。每个工作区最多同时打开三个终端，各自保留当前目录和环境变量，共享同一账号的文件。
- [终端接口](../src/integrations/routes/core/sandbox/terminal.ts)通过网关校验账号和项目，再由[云端宿主](../crates/bore-host/src/pty.rs)分配伪终端。键盘输入直接交给 Shell 执行，无需模型调用。Bash 返回提示符时，工作区检查并同步项目文件变更。
- 刷新网页时，工作区按项目和对话恢复终端标签，重新连接原 Shell。当前目录、环境变量和前台任务都留在原进程。服务端在内存中为每个会话保留最近 512 KiB 的终端输出。浏览器按字节位置接收后续输出，回放历史时关闭输入，避免重复执行命令。
- 切换标签或收起工作区时，Shell 继续运行。点击终端标签的「×」会结束该会话。关闭网页或网络中断后，服务端等待五分钟，期间可以用原浏览器标签恢复连接。超时或服务重启后不能恢复原会话，项目文件仍在云电脑的持久卷里。

## 模块边界

| 目录 | 排查入口 | 负责的行为 |
| --- | --- | --- |
| [前端](../src/features/chat/components/) | ChatPanelView、ChatItem | 输入、交互卡片、文件预览和历史渲染 |
| [Rust HTTP 服务](../crates/bore-server/src/) | main、auth、gateway、models、history | 统一入口、会话校验、权限控制、模型转发、历史记录 |
| [扩展进程](../src/integrations/) | runtime、routes、views | 扩展接口、对话事件适配和站点预览 |
| [网关](../src/agent/gateway/) | session、modelConnection | 加载模型、沙盒与插件，处理交互和资源清理 |
| [Hermes 云端运行时](../projects/hermes-runtime/) | runner、knowledge | 调用官方 AIAgent，绑定本轮工具、技能与记忆 |
| [会话检索](../crates/bore-server/src/recall.rs) | POST /recall | 校验用户和项目权限，检索其他会话中的可见文本 |
| [Rust 主循环](../crates/bore-agent/) | turn、context、checkpoint、model | 桌面、本机目录和 CLI 的工具轮次、历史压缩与用量统计 |
| [宿主进程](../crates/bore-host/) | main、turn、tools、workspace | 执行工具、文件访问、取消、命令行与连接器 |
| [容器管理器](../crates/bore-manager/) | main、docker | 用户隔离、工作卷、租约及回收 |
| [会话转发](../src/agent/app/agentLoop.ts) | runAgentLoop | 中继模型、插件和审批请求，分发网页事件 |
| [工具](../src/agent/tools/) | registry、builtins | 能力过滤、参数校验与实际调用 |
| [技能](../src/agent/skills/)与[插件](../src/agent/plugins/) | catalog、runtime | 发现技能，注册和释放按请求启用的插件 |
| [上下文](../src/agent/context/) | budget、artifacts、transcript | 预算估算、归档与重放 |
| [执行环境](../src/agent/sandbox/) | environments | 在云电脑与本机目录间统一文件和命令操作 |

## Hermes API

[运行与验收指南](hermes-migration.md)说明了如何验证云端 Agent 和可选的独立 HTTP 服务。以下配置只控制对外接口。

### 默认 Bore 文本接口

保持 `HERMES_API_ORIGIN` 和 `HERMES_API_KEY` 为空。Bore 使用自己的账号和项目权限。请求会运行项目工具并可能保存文件变更。客户端负责传入对话历史，项目文件和跨轮记忆仍按工作区配置处理。

- `GET /v1/models` 列出当前账号的模型 ID。请使用返回的实际 ID。
- `POST /v1/chat/completions` 需要 Bore 登录凭证和有权访问的项目或技能 token。请求体包含 `model`、`messages` 和可选的 `stream`。消息支持 system、user、assistant，内容为字符串，最后一条必须为非空用户消息。
- 默认返回 JSON。流式请求返回 `chat.completion.chunk` 和结束标记 `[DONE]`。内部思考、文件快照和工具结果不会作为独立事件发给客户端。需要交互审批的操作不会自动批准。
- 默认模式仅支持文本聊天。Responses、Runs 和原生会话需要启用官方网关。额外请求字段、X-Hermes-Session-Id 和 X-Hermes-Session-Key 会被拒绝。网页的计划审批、会话续接及成果事件继续使用 `/api/v2/chat/completions`。

### 可选的独立 Hermes 网关

| 接口 | 能力 |
| --- | --- |
| `/v1/models`、`/v1/capabilities`、`/v1/skills`、`/v1/toolsets` | 查询模型、能力、技能和工具组 |
| `/v1/chat/completions`、`/v1/responses` | 文本流、会话头、响应查询与删除、previous_response_id 续接 |
| `/v1/runs` | 创建、查询、订阅事件、停止、审批、澄清与处理未知结果 |
| `/api/sessions`、`/api/jobs` | 原生会话、历史、分支和定时任务 |
| `/health`、`/health/detailed`、`/api/model/options` | 运行状态与模型选项 |

`crates/bore-server/src/hermes.rs` 按路径和方法转发 JSON 请求，限制请求体为 16 MB。保留流式事件、会话头和幂等键，客户端断开时取消上游请求。不转发 Bore 的 Cookie 和项目凭证。网关不可用时返回错误，避免意外切换运行环境。原生请求使用 Hermes 的工作目录和会话存储，不会自动同步 Bore 项目文件。选择的模型及 Hermes 版本决定具体功能支持。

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

`defaultEnabled` 未设置的扩展需要显式启用。项目上传文件不能成为 Node 可执行插件。静态清单让扩展进程可在构建期打包插件依赖。当前 skill 贡献入口用于说明正文；需要脚本的内置技能通过 `skills/` 资源目录挂载。

```env
AGENT_PLUGINS={"enabled":["reports"],"disabled":["web"]}
```

MCP 服务器由用户在插件页添加或导入，启用后只加载当前账号安装的 MCP。

禁用优先于启用；重复工具名（不区分大小写）、无效 manifest、未知插件 ID、缺失必要环境变量会显式报错。初始化失败会释放已获取的插件资源。每轮都有独立 registry，不影响其他项目或会话。

## 插件与技能

插件页显示内置工具和当前账号自己的插件。用户通过表单或压缩包安装 MCP 后，服务端按账号保存配置。响应会省略认证凭据，运行时仅为当前账号发现已安装且启用的工具。

MCP 服务使用公开 HTTPS 上的 Streamable HTTP。插件详情的「测试连接」由 [Rust 服务](../crates/bore-server/src/plugins/mcp.rs)执行，拒绝保留地址。[运行时连接](../src/agent/mcp/importedTransport.ts)会校验并固定公网地址，保留原域名的 TLS 校验。系统 DNS 只返回代理的 Fake IP 时，运行时通过 HTTPS DNS 复查域名后重新校验公网地址。压缩包只读取配置清单，其中文件不会作为 Node 模块执行。

创建插件从新对话里的 `plugin-creator` 技能开始。该技能基于 OpenAI 公开的脚手架，并附有伯仁安装包生成脚本。技能以运行时名称发送，界面保留标签在正文中的位置。停用的内置技能会从候选和内置运行时目录中移除。

插件与技能状态默认写入进程目录下的 `data/`，可用 `AISTUDIO_CUSTOMIZATION_DIR` 指定持久化目录。[本地联调](../compose.local.yaml)把命名卷挂到 `/app/data`。[独立存储部署](../docker-compose.yml)将宿主机的 `data/customization/` 挂到 `/app/data/customization`。

## 工具与提示词一致性

工具列表和实际调用都要检查权限。计划模式禁止写工具，MCP 只有显式声明 `readOnlyHint` 才可调用。子代理不继续委派。云端计划模式和子代理可使用本轮记忆快照，无法调用 `memory` 修改内容。

技能目录汇总当前项目 `/skills`、启用的内置技能、当前账号的自定义技能及插件提供的技能。技能按名称大小写归一匹配，同名项目技能优先于内置技能。云电脑为每轮创建临时技能目录，Hermes 通过 `skills_list` 和 `skill_view` 读取已授权的说明及参考文件。读技能时关闭预处理，脚本执行仍要经过工具权限检查。作用范围和验收方法见[技能与记忆](hermes-migration.md#技能与记忆)。

## 命令行独立运行

先构建二进制，随后进入目标目录。模型地址需包含 `/v1`，可通过本机密钥管理器注入 `BORE_MODEL_KEY`。示例使用本机的 OpenAI 兼容服务和示例模型名，请换成实际已部署的模型。

```sh
cargo build --locked --release -p bore-host
BORE="$PWD/target/release/bore-host"
export BORE_MODEL_BASE_URL=http://127.0.0.1:8000/v1
export BORE_MODEL_NAME=local-model
cd /path/to/project
"$BORE" run '列出项目入口和测试命令，生成一份运行说明'
```

CLI 支持 Read、Write、Edit、Glob、Grep 和 Bash，无需运行 Web、MongoDB 或 Docker。它会直接执行模型发起的操作，命令具有当前系统账号的权限。请选择可信模型和可安全修改的目录。需要硬隔离时请使用独立容器或低权限系统账号。

## 连接器

普通用户在网页「我的设备」完成桌面配对，创建项目时选择本机并批准目录。见[桌面连接器开发与打包](../projects/local-device/DEVELOPMENT.md)。桌面和 HTTP 目录连接器默认使用平台模型。配置 `BORE_MODEL_BASE_URL` 后会改为宿主直连，`BORE_MODEL_NAME` 可覆盖模型名。宿主环境变量必须在启动连接器前设置。

需要通过内部 SDK 连接本机目录时，可启动独立 HTTP 连接器。请先在安全环境中设置 `AISTUDIO_CONNECTOR_TOKEN`。

```sh
bun run connector:build
AISTUDIO_CONNECTOR_ROOT=/absolute/path/to/workspace \
AISTUDIO_CONNECTOR_TOKEN="${AISTUDIO_CONNECTOR_TOKEN:?Set a connector token first}" \
target/release/bore-host connector
```

默认监听 `127.0.0.1:8787`，可通过 `AISTUDIO_CONNECTOR_HOST` 和 `AISTUDIO_CONNECTOR_PORT` 配置。令牌持有人可以访问挂载目录并调用宿主工具。请限制访问者，跨机使用受保护的传输。设置 `AISTUDIO_CONNECTOR_ALLOW_EXEC=false` 会拒绝运行智能体和命令，仍允许带令牌的文件操作。

文件工具以授权目录为虚拟根，拒绝越界和符号链接。Shell 继承本机用户的系统权限，目录授权只设置其工作目录。启动时补齐缺失的内置技能，保留现有技能。宿主计算可导出文件的摘要，网页只导出本轮新增或修改的内容。自动比对上限为 2,000 个文件、合计 32 MiB、单文件 2 MiB。目录清单不完整时跳过批量导出。模型主动读取的内容、工具结果和显式修改的文件仍可进入会话。

## 验证

```sh
cargo test --locked --workspace
cargo build --locked -p bore-host
bun run typecheck
bun run lint
# 包含桌面通道测试，需要 Go。省略 BORE_HOST_TEST_BINARY 可跳过这部分。
BORE_HOST_TEST_BINARY="$PWD/target/debug/bore-host" bun test src projects
./local-docker.sh build web sandbox
docker run --rm --network none --user 1000:1000 \
  -e HOME=/tmp -e HERMES_HOME=/tmp/.hermes bore-local:sandbox \
  /opt/hermes/venv/bin/python -I -m unittest discover -s /opt/bore/hermes-runtime
./projects/agent-sandbox/check-isolation.sh
./projects/agent-sandbox/check-web.sh
```

Python 测试在禁用网络的临时容器里加载官方 Hermes，使用模拟的模型响应验证多轮工具调用、技能和记忆。`check-isolation.sh` 检查隔离、容器回收、持久化、权限和取消。`check-web.sh` 启动 Rust 网关、Next.js、扩展进程、MongoDB、S3 兼容存储和沙盒，注册两个临时账号，验证网页 SSE、真实宿主命令、跨账号拒绝、接口回读和计划模式写保护。脚本退出时清理自己的测试资源。
