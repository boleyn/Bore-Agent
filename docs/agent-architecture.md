[伯仁](../README.md) / 架构与 API

# 请求如何变成项目文件

![云电脑使用官方 Hermes，桌面和 CLI 使用 Rust。独立 HTTP 网关按需启用](images/runtime.svg)

项目的执行位置决定智能体运行在哪台电脑。云项目由 Rust 调度器唤醒当前账号的容器，`bore-host` 为每轮请求启动一个官方 Hermes `AIAgent` 进程。本机项目和独立 CLI 使用 Rust 主循环。

[Rust 服务 `bore-server`](../crates/bore-server/src/main.rs) 统一处理工作台请求。Axum 管理账号、设备授权、模型调用、会话和文件存储。Next.js 渲染工作台，使用回环地址上的 `POST /view/{name}` 读取页面数据。站点发布时，Rust 按需调用 Node.js 打包项目和生成缩略图。Rust CLI 负责设备配对、终端确认和执行进程管理。

[请求分发](../crates/bore-server/src/gateway/dispatch.rs)为每轮对话分配独立的异步任务与有界事件队列。[聊天模块](../crates/bore-server/src/gateway/chat.rs)先校验设备访问、读取会话历史、组装本轮消息，再由[会话模块](../crates/bore-server/src/gateway/session.rs)选择执行环境并下发获准使用的工具。模型调用、平台工具、用户审批和消息保存都在 Rust 进程中协调。等待审批时，其他会话仍可继续运行。客户端断线或点击停止时，服务取消本轮任务并释放相关资源。

## 一次文件交付

```mermaid
sequenceDiagram
    participant U as 工作台
    participant G as bore-server · Rust
    participant C as 云调度器或CLI 连接器
    participant H as bore-host 与项目运行时
    participant M as 模型
    U->>G: 项目与消息
    G->>G: 验证账号、项目、设备授权
    G->>G: 加载历史和技能，筛选本轮可用工具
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
        opt 宿主插件
            H->>H: 按需启动本机 MCP 程序，经 stdio 发现和调用工具
        end
        H-->>G: 推送进度或请求平台工具和审批
        opt 平台工具
            G->>G: 校验参数与授权，需要时等待用户确认
            G-->>H: 返回工具结果
        end
        G-->>U: 显示进度和确认卡片
        opt 点击停止
            U->>G: 中止会话
            G->>C: cancel · 指定 runId
            C->>H: 结束任务和命令进程
        end
    end
    H-->>G: 消息、用量与文件变更
    G->>G: 保存会话消息和成果版本
    G-->>U: 展示回复与成果
```

### 云端的一轮请求

云电脑里的 Shell、Python 和文件工具共用真实项目目录。例如在「周报」项目中，`pwd -P` 返回 `/home/user/projects/周报`，`Read` 可以直接读取 `/home/user/projects/周报/check.txt` 或 `check.txt`。旧工具请求中的 `/check.txt` 仍可读取项目文件。编辑器和历史版本保留项目相对路径，网页会将本项目的绝对路径链接解析为对应文件。

1. `bore-host` 在项目目录启动镜像内的 `/opt/hermes/venv/bin/python -I -u /opt/bore/hermes-runtime/runner.py`。子进程只获得运行需要的环境，`HERMES_HOME` 指向当前账号的持久卷。
2. [Python 入口](../projects/hermes-runtime/runner.py)调用 `AIAgent.run_conversation`，传入本轮消息、历史、提示词和获准使用的工具。Hermes 决定何时请求模型、执行哪项工具及何时结束。模型客户端通过标准输入输出与 Rust 宿主交换消息，平台密钥留在 Web 服务。
3. Hermes 直接处理 `skills_list`、`skill_view` 和 `memory`。[Rust 宿主](../crates/bore-host/src/turn.rs)处理文件、命令、工具检索、计划进度和本机插件。涉及账号凭据或用户审批的操作交给网关。`session_search` 由 Web 侧带上已验证的账号、项目与会话信息，调用 Rust 会话检索模块查询 MongoDB。
4. [Rust 适配层](../crates/bore-host/src/turn/hermes/state.rs)管理回调、工具错误、用量、检查点和执行模式切换，并将状态、模型增量、工具结果和最终消息交给工作台。取消时终止本轮进程组。容器回收后，文件和记忆仍在用户卷中。

### 宿主协议

[Rust 网关](../crates/bore-server/src/cloud/agent.rs)先核对账号与项目或技能目录，再向调度器申请租约。会话直接持有租约，在提交宿主请求时填入已校验的工作区和真实目录。旧项目的迁移路径只取自项目记录。任务结束或取消后释放租约。

- **云电脑**通过内部 HTTP `POST /agent` 接收任务。管理器验证调度令牌和用户标识，通过执行容器主动建立的 HTTP/2 长连接转发。每个账号使用独立 Unix 套接字。浏览器无法指定容器或把执行位置改成 Web 服务器。工作卷保留文件、依赖与个人配置。任务开始补齐项目种子文件，结束时同步该项目快照并按配置保存到 S3。两次工具调用之间直接读写工作卷。
- **桌面**通过已授权的 WebSocket 会话分片传输。连接器启动 `bore-host stdio`，每行一条 JSON。一次会话复用同一进程，子任务有独立的 `runId`。设备暂停、授权撤销或失联会关闭进程。桌面进程占用一个执行槽，支持前台子任务及并行只读研究，独立后台委派限其他支持的宿主。
- **协议 v2** 使用 `protocolVersion`、`runId`、`op` 和可选的 `frame`。云端还绑定 `workspaceKey` 与 `projectDirectory`。操作包括 `start`、`next`、`cancel`、`rpc`。宿主通过 `model` 与 `more` 接收模型流，通过 `tool` 或 `parallel` 请求平台工具，返回 `poll`、`done` 或 `error`。工具审批由网关确认，计划模式在宿主再次检查写权限。旧版执行器不能运行新会话，请同时更新 Web、调度器和CLI 连接器。
- **平台能力**包括远程 HTTPS MCP、项目资料、计划审批、定时任务和额外设备访问。网页会话依赖网关，即使模型选择直连，进度、审批、计划和结果仍会经过工作台。需要离线于工作台运行时请使用 CLI。

[WebFetch](../crates/bore-server/src/models/web_fetch.rs) 单独在 Rust 服务中读取公开 HTTP 或 HTTPS 文档。每次跳转都重新检查目标地址，最多跟随 5 次跳转，总时限为 20 秒。响应正文和转换出的 Markdown 各限 8 MiB。搜索和语义检索的服务凭据也只由 [Rust 服务](../crates/bore-server/src/models/tool_services.rs)读取。

### 右侧工作区

浏览器按项目和对话把右侧工作区状态写入当前标签页的 `sessionStorage`。刷新时还原标签顺序、当前选择、分栏宽度、完整视图、收起状态、搜索输入和文件版本。[侧边聊天](../crates/bore-server/src/side_chat.rs)在服务端单独读写线程。浏览器按线程保留引用和输入草稿，刷新不会自动发送消息。

点击「页面」直接进入[富文本编辑器](../src/components/agent-workspace/WorkspacePages.tsx)。每个标签对应一份文档。空白页不占用资料空间，开始编辑或应用模板后会自动保存，也可以按 ⌘/Ctrl + S。点右上角头像可切换到资料空间中已有的页面。

- 页面以 Markdown 存储，支持清单、表格、标题、代码块和图片。在图片按钮中选择图片，或直接粘贴、拖入 JPEG、PNG、WebP 图片，编辑器会根据页面余量压缩图片。每页最多 500,000 个 UTF-16 代码单元，包含图片的编码。
- [页面状态](../src/components/agent-workspace/workspacePageState.ts)将未保存的草稿暂存在当前标签页中。恢复已保存的页面时会检查访问权限和版本。检测到冲突时保留草稿，用户可以另存副本，远端版本保持不变。

网页标签内的地址栏可直接输入网址。每个标签分别保留通过地址栏访问的前后各 25 条历史记录。点击「提出修改要求」可点选或拖选网页区域，工作区会将网页地址（不含查询参数和片段）以及相对位置写入聊天草稿，等待用户确认发送。当前站点的 `/login` 以隔离的只读表单预览，避免嵌套打开已登录的工作区。

打开普通 HTTPS 网页时，工作区通过[网页预览接口](../crates/bore-server/src/gateway/web_preview.rs)检查允许嵌入的响应头。服务端只向公开地址发起 HEAD 请求，地址不包含查询参数和片段，不转发用户凭据。检测到网站禁止嵌入时提供「复制网址」。服务端无法判断时，已知拒绝嵌入的 GitHub 站点会提示复制网址，其他网站由浏览器在隔离框架中直接加载并执行网站的安全策略。百度搜索脚本需要访问站点自身的 Cookie 和存储，只有跨域的 `https://www.baidu.com` 和 `https://baidu.com` 额外启用 `allow-same-origin`。工作区无法读取跨域网页内部跳转后的地址、表单或滚动位置。

### 项目文件

[实时文件接口](../crates/bore-server/src/projects/code.rs)通过 `GET /api/code` 的 `workspace-files` 和 `workspace-view` 操作列出最近文件、读取指定内容。[服务端](../crates/bore-server/src/devices/files.rs)根据登录用户和项目记录选择主机。

| 项目类型 | 读取路径 |
| --- | --- |
| 云电脑 `remote-vm` | 通过[云电脑连接](../crates/bore-server/src/cloud/workspace.rs)读取终端所在的项目目录。目录不存在时才用快照初始化。已有目录即使为空也直接读取 |
| 已配对设备 `connector` | 通过[项目目录授权](../crates/bore-server/src/devices/project.rs)向同一台设备发送请求。设备离线、授权被撤销或旧 CLI 未声明文件能力时返回错误 |

两种主机复用[文件筛选和分块读取](../crates/bore-host/src/device/files.rs)。列表只返回元数据，读取时每块最多 512 KiB。传输过程中发现大小或修改时间改变，服务端会中止这次预览。归档版本仍从对象存储读取。部署后按[文件与终端验收](deployment.md#文件与终端验收)检查。

### 项目终端

在右侧工作区点「＋」→「终端」，即可在当前项目目录打开交互式 Shell。云项目使用容器内的 Bash。本机项目使用已配对设备上的登录 Shell，例如 macOS 的 zsh。给对话临时添加另一台设备不会改变项目终端的位置。输入 `tty`、`pwd -P`、`stty size` 可以查看终端设备、真实路径和行列数。

- [终端组件](../src/components/agent-workspace/WorkspaceTerminal.tsx)使用 xterm.js 绘制输出，随面板大小调整行列数。每个工作区最多同时打开三个终端，各自保留当前目录和环境变量，共享同一账号的文件。
- [Rust 终端接口](../crates/bore-server/src/terminal.rs)将终端会话同时绑定到当前账号和项目，由对应主机[分配伪终端](../crates/bore-host/src/pty.rs)。键盘输入直接交给 Shell 执行，无需模型调用。云端 Bash 返回提示符时，工作区检查并同步项目文件变更。
- [本机终端](../crates/bore-server/src/devices/pty.rs)通过 CLI 的出站 WebSocket 复用项目设备授权。服务端校验账号、设备、项目、目录和授权版本，连接器只在获准目录启动 Shell。文件直接写入本机磁盘。命令以当前系统用户的权限运行，可以访问该用户有权读写的项目外路径。
- 刷新网页时，工作区按项目和对话恢复终端标签，重新连接原 Shell。当前目录、环境变量和前台任务都留在原进程。[回放缓冲区](../crates/bore-server/src/terminal/replay.rs)在服务端内存中为每个会话保留最近 512 KiB 的终端输出。浏览器按字节位置接收后续输出，回放历史时关闭输入，避免重复执行命令。
- 切换标签或收起工作区时，Shell 继续运行。点击终端标签的「×」会结束该会话。关闭网页或网络中断后，服务端等待五分钟，期间可以用原浏览器标签恢复连接。超时或服务重启后不能恢复原会话。断开 CLI 或撤销设备授权会结束对应的本机 Shell。重新连接后点「启动新会话」可打开新的 Shell，之前的命令不会自动重发。

## 模块边界

| 目录 | 排查入口 | 负责的行为 |
| --- | --- | --- |
| [前端](../src/features/chat/components/) | ChatPanelView、ChatItem | 输入、交互卡片、文件预览和历史渲染 |
| [Rust HTTP 服务](../crates/bore-server/src/main.rs) | auth、gateway、[views](../crates/bore-server/src/views.rs) | 路由、登录检查与服务端页面数据 |
| [会话](../crates/bore-server/src/history/)与[模型](../crates/bore-server/src/models/) | read、write、catalog、native | 历史、检查点、系统和个人模型配置、上游请求 |
| [项目](../crates/bore-server/src/projects/)与[存储](../crates/bore-server/src/storage.rs) | directories、sources、agent | 分配真实目录、读取项目文件、保存快照和版本 |
| [资料空间](../crates/bore-server/src/library/)与[站点](../crates/bore-server/src/share/) | pages、tools、artifact、publish、build | 页面协作、技能成果、文件快照、成员授权、克隆与发布 |
| [设备](../crates/bore-server/src/devices/)与[网盘](../crates/bore-server/src/connectors/) | grants、desktop、oauth、files | 设备授权、桌面命令、OAuth 和文件导入 |
| [后台任务](../crates/bore-server/src/jobs.rs) | schedules、trash | 到期任务领取与写回、资料空间回收站清理 |
| [后台委派](../crates/bore-server/src/tasks.rs) | [历史迁移](../crates/bore-server/src/tasks/legacy.rs) | MongoDB 原子领取执行名额、续租、取消与结果查询 |
| [请求分发](../crates/bore-server/src/gateway/dispatch.rs) | [会话初始化](../crates/bore-server/src/gateway/session.rs)、[消息与成果保存](../crates/bore-server/src/gateway/chat.rs) | 请求校验、会话生命周期、历史重放、SSE 与取消 |
| [宿主工具目录](../crates/bore-agent/src/catalog.rs)与[本地插件](../crates/bore-host/src/turn/mcp.rs) | catalog、planning、mcp | 按授权发现工具、发送计划进度、启动并回收本机服务 |
| [Hermes 云端运行时](../projects/hermes-runtime/) | runner、knowledge | 调用官方 AIAgent，绑定本轮工具、技能与记忆 |
| [会话检索](../crates/bore-server/src/recall.rs) | session_search | 校验用户和项目权限，检索其他会话中的可见文本 |
| [Rust 主循环](../crates/bore-agent/) | turn、context、checkpoint、model | 桌面、本机目录和 CLI 的工具轮次、历史压缩与用量统计 |
| [宿主进程](../crates/bore-host/) | main、turn、tools、workspace | 执行工具、文件访问、取消、命令行与连接器 |
| [命令行](../crates/bore-host/src/client.rs)与[设备桥接](../crates/bore-host/src/device.rs) | login、cloud、connect | 云项目授权、本机设备签名和前台连接 |
| [容器管理器](../crates/bore-manager/) | main、docker | 用户隔离、工作卷、租约及回收 |
| [宿主通信](../crates/bore-server/src/gateway/turn.rs) | [模型流](../crates/bore-server/src/gateway/inference.rs)、[交互审批](../crates/bore-server/src/gateway/runs.rs) | 分批传递模型响应、处理工具调用与审批 |
| [平台工具](../crates/bore-server/src/gateway/tools.rs) | [工具声明](../crates/bore-agent/src/definitions.json)、[权限与参数](../crates/bore-server/src/gateway/tools/manifest.rs) | 筛选能力、校验参数、调用平台服务 |
| [技能与记忆](../crates/bore-server/src/gateway/knowledge.rs) | [技能目录](../crates/bore-server/src/skills/runtime.rs)、[宿主目录](../crates/bore-host/src/turn/knowledge.rs) | 按用户、项目和模式生成本轮可用资源 |
| [上下文](../crates/bore-server/src/gateway/chat/messages.rs) | [历史指纹](../crates/bore-server/src/history/transcript.rs)、[宿主预算](../crates/bore-agent/src/context.rs) | 引用和附件、消息重放、预算估算与归档 |
| [执行环境](../crates/bore-server/src/gateway/workspace.rs) | [云电脑](../crates/bore-server/src/cloud/agent.rs)、[桌面](../crates/bore-server/src/devices/desktop.rs) | 打开工作区，传递宿主请求与文件变更 |


### 从项目到分享链接

1. **预览。** [发布接口](../crates/bore-server/src/share/publish.rs)校验项目所有者，创建链接。访问受限站点时，每次读取页面或静态资源都检查账号及站点成员权限。同一项目的预览链接共享成员设置。
2. **构建。** [Rust 构建器](../crates/bore-server/src/share/build.rs)读取项目文件并过滤内部目录和环境配置。静态 HTML 可直接发布。需要打包的项目通过一次性 [esbuild 适配器](../crates/bore-server/src/share/compiler.cjs)处理虚拟文件，封面缩略图通过 sharp 生成。子进程只继承 `PATH`，输入输出使用标准流。构建器不会执行项目的安装脚本。
3. **缓存与复制。** 产物按分享编号写入 `data/published-sites/`。成功构建可在项目版本不变时复用。可编辑链接允许登录用户复制项目，复制时分配新目录，保留源码和依赖声明，原设备授权、私有附件和聊天记录留在源项目。

单独分享[资料空间成果](../crates/bore-server/src/share/artifact.rs)时，文档随页面内容更新，文件保留生成分享时的快照。具体差异见[工作台指南](workspace.md#选一种分享方式)。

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

## 在云电脑或连接器运行插件

使用标准 MCP stdio 服务即可接入已安装的工具。Python、Node.js、编译好的二进制文件和其他运行时使用同一份配置格式。普通 HTTP 站点或仅向终端打印文字的 CLI 需要先提供 MCP 接口。

1. 在工作台的「插件 → 云电脑插件」复制示例命令，粘贴到云项目终端。它会创建无需额外依赖的时钟服务。已有服务时可直接使用其启动命令和参数。
2. 用 `bore` 账号把以下配置合并到 `~/.config/bore/mcp.json`。建议设为 `0600`。命令和参数分开写，使用绝对路径或 PATH 中的程序名。不会自动展开 `~`、变量或 Shell 表达式。

```json
{
  "mcpServers": {
    "clock": {
      "command": "python3",
      "args": ["-I", "-u", "/home/user/.config/bore/clock.py"]
    }
  }
}
```

3. 在下一轮执行模式中发送「请查找 host-clock 的工具并告诉我当前 UTC 时间」。宿主收到 `search_tools({"query":"","toolset":"host-clock"})` 后启动服务并获取工具列表。模型通过 `call_dynamic_tool` 调用 `mcp__host-clock__utc_now`。同一轮复用进程，结束或取消后回收。停用时为服务设置 `"disabled": true`。

| 范围 | 执行与授权 |
| --- | --- |
| 云电脑 | 每账号一份配置。以用户主目录作为工作目录，`BORE_PROJECT_ROOT` 指向本轮真实项目目录。依赖可安装在用户目录下的独立虚拟环境，或使用 `node` 加脚本绝对路径。 |
| CLI 连接器 | 在本机启动连接器前，将 `BORE_HOST_MCP_CONFIG` 指向授权项目之外的绝对文件路径。只对拥有执行权限的连接生效。Windows 需使用可执行文件，例如 `node.exe`。 |
| 进程权限 | 只安装可信服务。插件拥有执行账号的系统权限，云电脑内可使用 sudo。宿主只传入必要环境和显式配置的 `env`。工具描述、调用结果会进入模型上下文，应避免返回敏感数据。 |
| 本轮限制 | 需要启用 `mcp`。计划获批前及子智能体均不能启动本地服务。最多 8 个启用项，服务名只用字母、数字、短横线或下划线，不允许连续双下划线、末尾下划线或与远程来源重名。 |
| 平台权限 | HTTPS MCP 凭据、网盘授权与用户审批由 Rust 服务端管理。本地服务没有平台审批权。 |

## 添加平台工具

按工具要访问的数据选择执行位置。

| 工具需要什么 | 如何接入 |
| --- | --- |
| 已安装在用户电脑上的程序或依赖 | 在对应云电脑或CLI 连接器配置 [MCP stdio](#在云电脑或连接器运行插件) |
| 已提供公网 HTTPS 接口的 MCP 服务 | 由账号在「插件」中添加服务，Rust 服务端管理凭据和连接 |
| 工作台账号、审批、项目数据或平台密钥 | 在 Rust 网关实现受权限约束的平台工具 |
| 参考说明、示例或配套脚本 | 编写 `SKILL.md`，按项目挂载或加入 [skills/](../skills/) |

新增内置平台工具时，先在[工具清单](../crates/bore-agent/src/definitions.json)声明名称、工具组、说明和 JSON Schema，再检查[权限规则](../crates/bore-server/src/gateway/tools/manifest.rs)和[执行入口](../crates/bore-server/src/gateway/tools.rs)。用计划模式、执行模式与子代理分别验证工具可见性和实际调用权限。项目中的脚本只在已授权的执行环境里运行。

例如，要在部署中禁用网页工具，可给 Web 容器设置以下环境变量，再重建该容器。

```env
AGENT_PLUGINS={"disabled":["web"]}
```

## 插件与技能

在插件页填写公开 HTTPS 地址，或导入包含单个 MCP 服务的配置包。服务必须支持 Streamable HTTP。压缩包只用于读取配置清单，其中的脚本不会执行。

远程服务的「测试连接」和对话中的工具调用都由 [Rust MCP 客户端](../crates/bore-server/src/plugins/mcp.rs)执行。[网络层](../crates/bore-server/src/plugins/network.rs)拒绝私有或保留地址，固定校验过的公网 IPv4 地址，以原域名验证 TLS，并禁止重定向。只有系统 DNS 返回的所有 IPv4 地址都属于 Fake IP 网段 `198.18.0.0/15` 时，才通过 Cloudflare 的 HTTPS DNS 复查，复查结果也要通过公网地址校验。

1. 对话开始时，[工具目录](../crates/bore-server/src/gateway/tools/manifest.rs)只向宿主发布当前账号已安装并启用的服务标识及显示名称。
2. 首次检索该来源或调用已知工具时，Rust 建立会话，分页读取最多 100 个工具，返回工具说明、参数结构和临时句柄。服务地址、认证密钥和上游会话标识由 Rust 保管。
3. 每次调用都会复核账号、启用状态和连接配置。对话本轮结束时释放连接，异常中断留下的空闲连接会在 30 分钟后清理。

创建插件从新对话里的 `plugin-creator` 技能开始。该技能基于 OpenAI 公开的脚手架，并附有伯仁安装包生成脚本。技能以运行时名称发送，界面保留标签在正文中的位置。停用的内置技能会从候选和内置运行时目录中移除。

插件与技能状态默认写入进程目录下的 `data/`，可用 `AISTUDIO_CUSTOMIZATION_DIR` 指定持久化目录。[本地联调](../compose.local.yaml)把命名卷挂到 `/app/data`。[独立存储部署](../docker-compose.yml)将宿主机的 `data/customization/` 挂到 `/app/data/customization`。

## 工具与提示词一致性

工具列表和实际调用都要检查权限。计划模式禁止写工具和本地插件进程，远程 MCP 只有显式声明 `readOnlyHint` 才可调用。子代理不继续委派。云端计划模式和子代理可使用本轮记忆快照，无法调用 `memory` 修改内容。

技能目录汇总当前项目 `/skills`、启用的内置技能、当前账号的自定义技能。技能按名称大小写归一匹配，同名项目技能优先于内置技能。云电脑为每轮创建临时技能目录，Hermes 通过 `skills_list` 和 `skill_view` 读取已授权的说明及参考文件。读技能时关闭预处理，脚本执行仍要经过工具权限检查。作用范围和验收方法见[技能与记忆](hermes-migration.md#技能与记忆)。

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

`bore run` 支持 Read、Write、Edit、Glob、Grep 和 Bash，无需运行 Web、MongoDB 或 Docker。它会直接执行模型发起的操作，命令具有当前系统账号的权限。请选择可信模型和可安全修改的目录。需要硬隔离时请使用独立容器或低权限系统账号。

本地可以用 `--read-only` 限制工具。用 `bore skills` 查看当前项目的技能，再用 `bore run --skill <目录名>` 显式加载。工具声明和技能元数据解析由 CLI 与网关共用。

## 命令行登录云端

执行 `bore login <工作台地址>`，在 `/account/devices` 输入短期码并选择云项目。登录状态用 `bore status` 查看。`bore cloud` 通过专用的 `/api/cli/chat` 接口提交文本历史，复用云端授权检查、模型和官方 Hermes。CLI 不在本机再启动一轮智能体。退出可用 `bore logout`。详见[授权时序](../projects/local-device/DEVELOPMENT.md#两类授权)。

## 连接器

在网页「设备 → 连接电脑」生成邀请，执行 `bore connect <目录>`，粘贴链接并在终端批准账号和目录。见[CLI 开发与打包](../projects/local-device/DEVELOPMENT.md)。桌面和 HTTP 目录连接器默认使用平台模型。配置 `BORE_MODEL_BASE_URL` 后会改为宿主直连，`BORE_MODEL_NAME` 可覆盖模型名。宿主环境变量必须在启动连接器前设置。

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
cargo test --locked -p bore-server compiler_and_thumbnail_cli -- --ignored
bun run typecheck
bun run lint
bun test src
# 设备连接测试需要 Unix 伪终端和上面构建的 Rust 宿主。
export BORE_HOST_TEST_BINARY="$PWD/target/debug/bore-host"
cargo test --locked -p bore-server desktop_bridge -- --ignored
./local-docker.sh build web sandbox
docker run --rm --network none --user 1000:1000 \
  -e HOME=/tmp -e HERMES_HOME=/tmp/.hermes bore-local:sandbox \
  /opt/hermes/venv/bin/python -I -m unittest discover -s /opt/bore/hermes-runtime
./projects/agent-sandbox/check-isolation.sh
./projects/agent-sandbox/check-web.sh
./scripts/check-server.sh
```

| 验证项 | 主要覆盖范围 |
| --- | --- |
| `desktop_bridge` | 用临时 Rust 服务和 CLI 检查本机连接会话，从项目根目录运行，按上面命令配置宿主路径 |
| `compiler_and_thumbnail_cli` | 本机 Node.js、esbuild 与 sharp，验证打包、非法导入及缩略图处理。先安装锁定的 JS 依赖 |
| Python 单元测试 | 在无网络的临时容器中加载官方 Hermes，模拟模型响应并验证多轮工具、技能和记忆 |
| [check-isolation.sh](../projects/agent-sandbox/check-isolation.sh) | 云电脑隔离、回收、持久化、权限和取消 |
| [check-web.sh](../projects/agent-sandbox/check-web.sh) | 注册两个临时账号，检查网页 SSE、宿主命令、云端终端与实时文件一致性、跨账号拒绝、接口回读、计划模式写保护、目标续接与前台只读委派 |
| [check-server.sh](../scripts/check-server.sh) | 在临时 MongoDB 和 S3 环境检查 Rust 服务。覆盖历史、检索、目录迁移、网盘、定时任务、后台委派、资料空间、过期清理、站点与分享 |
