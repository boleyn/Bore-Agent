![Bore Agent — Plan / Execute / Deliver](docs/images/bore-agent.svg)

<h1 align="center">伯仁 · Bore Agent</h1>
<p align="center">可私有部署的智能体工作台。每个账号都有一台预装 Hermes Agent 的云电脑。</p>
<p align="center">
  <a href="#快速启动">快速启动</a> ·
  <a href="docs/workspace.md">工作台指南</a> ·
  <a href="docs/deployment.md">部署与排错</a> ·
  <a href="docs/agent-architecture.md">架构与 API</a> ·
  <a href="docs/hermes-migration.md">Hermes 与记忆</a>
</p>

## 从一句需求到一份文件

> 帮我做一份客服首次响应超时的周复盘模板。先问我统计哪些渠道，等我确认方案后再保存 Markdown。超时阈值留空。

在「计划」模式发出这条消息。伯仁会先列出待确认的问题。选好渠道、批准方案后，就可以在对话里打开文件，检查内容，或者下载给团队使用。

| 01　确认范围 | 02　检查交付 |
| :--- | :--- |
| [![选择在线客服作为复盘渠道](docs/images/plan-question.png)](docs/images/plan-question.png) | [![查看生成的模板与文件下载入口](docs/images/chat-delivery.png)](docs/images/chat-delivery.png) |
| 选择「在线客服」，也可以补充自己的答案。 | 复核渠道与待填阈值，打开 Markdown 模板。 |

*上图为项目已有的任务实录，点击可看大图。新版工具栏与截图略有不同。*

## 快速启动

> 每位用户使用独立的 Docker 容器和持久卷。调度服务需要 Docker 管理权限。旧版本升级前请阅读[环境要求与工作区迁移](docs/deployment.md#每个用户一台云电脑)。

需要 Git、Docker Compose、OpenSSL 和一个支持工具调用的 OpenAI 兼容模型。下面的命令适用于 macOS 或 Linux。首次构建会下载依赖和容器镜像。

**1. 克隆仓库，生成本地配置。** 在同一终端执行。已有配置会保留。

```sh
git clone https://github.com/boleyn/Bore-Agent.git
cd Bore-Agent
if [ ! -e .env.bore-local ]; then
  (umask 077
   printf 'JWT_SECRET=%s\nAGENT_SANDBOX_EXEC_TOKEN=%s\n' \
     "$(openssl rand -hex 32)" "$(openssl rand -hex 32)" > .env.bore-local
   printf 'OPENAI_BASE_URL=\nCHAT_API_KEY=\n' >> .env.bore-local)
fi
```

**2. 填写模型连接。** 在 `.env.bore-local` 中填写 `OPENAI_BASE_URL`（含 `/v1`，例如 `https://example.com/v1`）和 `CHAT_API_KEY`。默认模型是 `gpt-6.1-sol`。使用其他模型时，同步修改[模型目录](config/local-models.json)和 [Compose](compose.local.yaml) 中的 `TOOL_CALL_MODEL`、`NORMAL_MODEL`。

**3. 启动四个服务。**

```sh
./local-docker.sh build web sandbox
./local-docker.sh up -d --no-build --wait
./local-docker.sh ps
```

打开 [本地工作台](http://127.0.0.1:18367/login)，注册账号，新建项目，选择「云电脑」。本地 Compose 会在本机 Docker 中启动你的专属沙盒。镜像已包含官方 Hermes Agent，无需另外启动 Hermes 服务。

> **试运行**　请在项目里创建 `check.md`，标题为「伯仁联调」，正文写出 37 × 19 的结果，并给出文件链接。

点开文件，应该看到 **37 × 19 = 703**。刷新页面后再打开一次，确认项目和文件都已保存。停止服务用 `./local-docker.sh down`，数据卷会保留。

## 选择工作方式

| 你想做什么 | 入口 | 能得到什么 |
| --- | --- | --- |
| 任务明确，直接生成文件 | 执行 | 工具执行记录、文件预览和下载 |
| 先讨论口径，再动手 | 计划 | 澄清问题、可审阅的方案与批准入口 |
| 多步完成并检查结果 | 目标 | 持续跟进的目标、验证记录或阻塞原因 |
| 追问回复中的一小段 | 选中文字 → 侧边聊天 | 独立的追问记录，保留主对话 |
| 复用团队流程 | 技能与插件 | 按需加载的操作说明，以及 MCP 服务提供的工具 |
| 延续云电脑上的工作 | 新建对话 | 沿用个人偏好和当前项目的约定，按关键词查找项目内的旧对话 |

例如，在执行模式下说「请记住我喜欢先看结论。仅在这个项目中，响应超时指超过 30 分钟」。下一次生成周报时，同账号其他云项目也可以采用先写结论的格式，超时阈值只用于当前项目。参见[技能、记忆与历史检索](docs/hermes-migration.md#技能与记忆)。

## 系统如何运行

![Bore 根据项目位置调度云端 Hermes 或本机 Rust，外部 API 可选接独立 Hermes 服务](docs/images/runtime.svg)

**智能体跟着项目运行。** 云电脑中的官方 [Hermes Agent](https://github.com/NousResearch/hermes-agent/tree/f3325ca7cb4d83de562638e01afdd47b3063e464) 负责每轮推理和工具调度。Rust 宿主负责连接、权限检查、执行命令和读写项目文件。选择已配对的本机目录时，桌面连接器运行 Rust 智能体。网页上可以查看执行位置、批准计划和停止任务。

```mermaid
flowchart LR
    UI["网页工作台"] <-->|登录、API、事件| W["bore-server · Rust"]
    W -->|页面| N["Next.js"]
    W <-->|插件与工具| J["Node.js 扩展进程"]
    W <-->|用户租约| M["bore-manager"]
    H["云电脑 · bore-host"] -->|主动注册 · HTTP/2| M
    D["桌面连接器"] -->|授权后主动连接 · WebSocket| W
    D <-->|stdio| L["本机目录 · bore-host"]
    H <-->|每轮启动| A["Hermes AIAgent · Python"]
    H --- C[("用户工作卷")]
    A --- C
    L --- F[("本机文件")]
```

注册或登录后，服务端唤醒当前账号的专属容器并挂载持久卷。容器主动注册并通过健康检查后，设备页显示「已就绪」。容器回收后，用户文件和 Hermes 记忆留在原卷中。桌面连接器首次使用需要在本机配对并授权目录。

HTTP 入口和设备连接由 Rust 处理。Next.js 负责网页渲染。对话事件适配、第三方 SDK、外部网盘和站点打包等功能由独立的 Node.js 进程提供。[运行边界与健康检查](docs/deployment.md#服务进程与健康检查)说明了各进程的依赖。

本机也能[独立运行 CLI](docs/agent-architecture.md#命令行独立运行)。网页默认通过网关使用平台模型，平台密钥留在 Web 服务。桌面与本机目录连接器也可使用宿主自己的模型配置。

对外的 `/v1` 默认提供 Bore 模型列表与文本对话。希望外部客户端使用 Responses、Runs 或独立的 Python 插件时，可以另接 Hermes 网关。该实例单独保存会话和文件，网页项目继续在原设备运行。

| 继续阅读 | 内容 |
| --- | --- |
| [工作台指南](docs/workspace.md) | 项目、设备、账号设置、插件和文件分享 |
| [部署与排错](docs/deployment.md) | 本地联调、独立存储、模型配置与常见故障 |
| [架构与 API](docs/agent-architecture.md) | 请求示例、工具扩展和连接器 |
| [Hermes 运行与验收](docs/hermes-migration.md) | 验证云电脑、技能和记忆，按需接入独立 HTTP 网关 |
| [上下文管理](docs/context-engineering.md) | 预算计算、工具发现与归档恢复 |
| [桌面连接器手册](projects/local-device/HANDBOOK.md) | 配对电脑、授权目录和执行任务 |

## 开发与验证

服务端、调度器和智能体宿主使用 Rust 2024 edition，Docker 构建采用 Rust 1.94。[云端运行时](projects/hermes-runtime/)使用 Python 3.14，Hermes 源码版本与依赖见[镜像安装脚本](projects/agent-sandbox/install-hermes.sh)。网页和扩展进程使用 Node.js 24、Bun 1.3.10、Next.js 16 和 React 19。具体版本见 [Node 版本文件](.nvmrc)、[依赖清单](package.json)与[锁文件](bun.lock)。按[本机开发步骤](docs/deployment.md#本机开发)配置环境后运行以下命令。

```sh
cargo test --locked --workspace
cargo build --locked -p bore-host
bun run typecheck
bun run lint
bun test src projects
# 构建本地 Docker 镜像后，可用一次性数据库和对象存储验证接口
./scripts/check-server.sh
bun run build
```

[前端对话](src/features/chat/) · [Hermes 云端运行时](projects/hermes-runtime/) · [Rust 智能体与宿主](crates/) · [服务端 API](crates/bore-server/src/) · [扩展进程](src/integrations/) · [插件](src/agent/) · [沙盒与设备](projects/) · [内置技能](skills/)

许可标注见 [package.json](package.json) 中的 Apache-2.0。
