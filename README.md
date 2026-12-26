![Bore Agent — Plan / Execute / Deliver](docs/images/bore-agent.svg)

<h1 align="center">伯仁 · Bore Agent</h1>
<p align="center">一个可以私有部署的智能体工作台。把需求、对话和交付文件放在同一个项目里。</p>
<p align="center">
  <a href="#快速启动">快速启动</a> ·
  <a href="docs/workspace.md">工作台指南</a> ·
  <a href="docs/deployment.md">部署与排错</a> ·
  <a href="docs/agent-architecture.md">架构与 API</a> ·
  <a href="docs/hermes-migration.md">接入 Hermes</a>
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

打开 [本地工作台](http://127.0.0.1:18367/login)，注册账号，新建项目，选择「云电脑」。在本地 Compose 中，云电脑对应本机 Docker 里的沙盒。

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

## 系统如何运行

![请求路径。工作台由 Bore 处理，外部 API 可选接独立 Hermes 实例](docs/images/runtime.svg)

**智能体跟着项目运行。** 创建项目时选择云电脑或已配对的本机目录。网页显示执行位置，可以发送任务、批准计划和停止运行。Rust 智能体在所选设备上查找文件、调用命令、处理工具结果并决定下一轮请求。每个账号有一台独立的云电脑，账号内的多个项目可以复用已安装的工具。

```mermaid
flowchart LR
    UI["网页工作台"] <-->|登录、API、事件| W["bore-server · Rust"]
    W -->|页面| N["Next.js"]
    W <-->|插件与工具| J["Node.js 扩展进程"]
    W <-->|用户租约| M["bore-manager"]
    H["云电脑 · bore-host"] -->|主动注册 · HTTP/2| M
    D["桌面连接器"] -->|授权后主动连接 · WebSocket| W
    D <-->|stdio| L["本机目录 · bore-host"]
    H --- C[("用户工作卷")]
    L --- F[("本机文件")]
```

注册或登录后，服务端为当前账号唤醒专属工作卷和预装好 `bore-host` 的容器。容器主动注册并通过健康检查后，设备页显示“已就绪”。退出登录或空闲回收会释放容器，用户文件留在原卷中。桌面连接器首次使用需要在本机配对并授权目录。

HTTP 入口和设备连接由 Rust 处理。Next.js 负责网页渲染。对话事件适配、第三方 SDK、外部网盘和站点打包等功能由独立的 Node.js 进程提供。[运行边界与健康检查](docs/deployment.md#服务进程与健康检查)说明了各进程的依赖。

本机也能[独立运行 CLI](docs/agent-architecture.md#命令行独立运行)。网页默认通过网关使用平台模型，平台密钥留在 Web 服务。桌面与本机目录连接器也可使用宿主自己的模型配置。

默认的 `/v1` 提供模型列表与文本对话。需要 Responses、Runs 或 Python 插件时，可接入独立的 Hermes Agent 服务。两边的会话和文件各自保存。

| 继续阅读 | 内容 |
| --- | --- |
| [工作台指南](docs/workspace.md) | 项目、设备、账号设置、插件和文件分享 |
| [部署与排错](docs/deployment.md) | 本地联调、独立存储、模型配置与常见故障 |
| [架构与 API](docs/agent-architecture.md) | 请求示例、工具扩展和连接器 |
| [Hermes 接入与验收](docs/hermes-migration.md) | 选择运行时、检查凭据与验证流式输出 |
| [上下文管理](docs/context-engineering.md) | 预算计算、工具发现与归档恢复 |
| [桌面连接器手册](projects/local-device/HANDBOOK.md) | 配对电脑、授权目录和执行任务 |

## 开发与验证

服务端、调度器和智能体宿主使用 Rust 2024 edition，Docker 构建采用 Rust 1.94。网页和扩展进程使用 Node.js 24、Bun 1.3.10、Next.js 16 和 React 19。具体版本见 [Node 版本文件](.nvmrc)、[依赖清单](package.json)与[锁文件](bun.lock)。按[本机开发步骤](docs/deployment.md#本机开发)配置环境后运行：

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

[前端对话](src/features/chat/) · [Rust 智能体与宿主](crates/) · [服务端 API](crates/bore-server/src/) · [扩展进程](src/integrations/) · [插件](src/agent/) · [沙盒与设备](projects/) · [内置技能](skills/)

许可标注见 [package.json](package.json) 中的 Apache-2.0。
