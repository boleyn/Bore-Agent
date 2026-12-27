![Bore Agent · Plan / Execute / Deliver](docs/images/bore-agent.svg)

<h1 align="center">伯仁 · Bore Agent</h1>

<p align="center">
  采用 Rust 服务端的私有智能体工作台。每个账号一台云电脑，预装官方 Hermes Agent。<br>
  在对话里交代任务，在旁边打开终端、检查文件、编写文档或预览网页。
</p>

<p align="center">
  <a href="#快速启动">快速启动</a>　·　
  <a href="#右侧工作区">工作区</a>　·　
  <a href="docs/hermes-migration.md">技能与记忆</a>　·　
  <a href="docs/deployment.md">部署与升级</a>　·　
  <a href="#运行架构">运行架构</a>　·　
  <a href="docs/agent-architecture.md#hermes-api">API</a>
</p>

## 和智能体打开同一份文件

在云电脑中新建「周报」项目，试着发一条消息。

> 本周收到 100 条工单，其中 7 条首次响应超时。请计算超时率，把结论和计算过程写进项目根目录的「周报.md」，然后给我文件链接。

[![工作区示意图。左侧对话生成周报，右侧在同一项目目录里用终端核对文件内容。](docs/images/workspace.svg)](docs/images/workspace.svg)

点击回复里的文件链接可预览周报。要核对磁盘上的文件，在右侧点 **＋ → 终端**，运行 `pwd -P` 和 `cat 周报.md`。智能体的文件工具、Python 和交互式 Bash 都从同一项目目录开始工作。

第一次创建「周报」时，目录是 `/home/user/projects/周报`。同名项目依次使用 `周报-2`、`周报-3`。之后改项目标题，已有文件路径保持不变。

## 快速启动

下面用 Docker 在本机运行完整工作台。准备 Git、OpenSSL、Docker Compose 和一个支持工具调用的 OpenAI 兼容模型服务。macOS 和 Linux 均可使用，Docker 需要支持 Linux 容器、Engine API 1.47 和卷子目录挂载。

> [!IMPORTANT]
> 云电脑调度器需要访问 Docker 管理套接字，请在可信的 Docker 环境中部署。同一账号的项目共享容器和系统权限。用户和智能体都可以在容器里免密执行 `sudo`。已有部署请先[备份并检查迁移步骤](docs/deployment.md#从旧版执行器升级)。

### 1. 克隆并创建本地配置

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

### 2. 填写模型地址和密钥

打开刚生成的 `.env.bore-local`，保留已有的两个随机密钥，填好以下两项。

| 变量 | 填写内容 |
| --- | --- |
| `OPENAI_BASE_URL` | 容器内可访问的服务地址，包含 `/v1`，例如 `https://example.com/v1` |
| `CHAT_API_KEY` | 上游服务的 API 密钥，省略 `Bearer ` 前缀 |

本地默认模型为 `gpt-6.1-sol`。如果服务商提供其他模型，请同步更新[模型目录](config/local-models.json)和 [Compose 配置](compose.local.yaml)里的 `TOOL_CALL_MODEL`、`NORMAL_MODEL`。配置文件只保存在本机。

### 3. 启动并检查服务

```sh
./local-docker.sh config --quiet
./local-docker.sh build web sandbox
./local-docker.sh up -d --no-build --wait
./local-docker.sh ps
curl -fsS http://127.0.0.1:18367/health/ready
```

当 `web`、`sandbox`、`mongo`、`storage` 均显示 `healthy`，打开 **[本地工作台](http://127.0.0.1:18367/login)**，注册账号，在「我的设备」查看云电脑状态。镜像已包含 Hermes，无需单独启动模型网关。用上面的周报任务验证模型调用和文件写入，超时率应为 **7%**。

用 `./local-docker.sh down` 停止服务并保留数据卷。遇到问题可查看[部署与排错](docs/deployment.md)，其中也有外接 MongoDB 和 S3 的配置。

## 从终端使用 Bore

在工作台「设备 → 下载 CLI」选择当前系统对应的单文件程序。下载包需由管理员[单独构建并发布](docs/deployment.md#发布-cli-和配置反向代理)。Mac 版先配置[固定签名身份](projects/local-device/DEVELOPMENT.md#macos-升级签名)。本机执行、云端对话和设备共享分别选择，详见 [Bore CLI 手册](projects/local-device/HANDBOOK.md)。

| 场景 | 命令 | 工作位置 |
| --- | --- | --- |
| 读本地代码 | `bore run --read-only "项目如何测试"` | 当前目录，使用自己配置的模型 |
| 从终端用云电脑 | `bore login http://127.0.0.1:18367` → 网页确认 → `bore cloud` | 授权的云项目，使用工作台的模型和 Hermes |
| 从网页操作本机 | `bore connect .` → 粘贴邀请并确认 | 当前电脑，按 Ctrl+C 停止共享 |

登录码有效期 10 分钟，只在自己的工作台输入。云端授权有效期 7 天，使用 `bore logout` 或在网页撤销。登录不开放本机目录。连接本机时，Shell 具有当前系统用户权限。

## 右侧工作区

点击对话右上角的工作区按钮，点 **＋** 新建标签。想写文档，选「页面」。想看网站，直接在「搜索文件或输入 URL」中输入网址。

| 入口 | 可以做什么 |
| --- | --- |
| **侧边聊天** | 选中一段回复，另开线程追问，主对话保留原来的进度 |
| **终端** | 在项目所在的电脑打开交互式 Shell。云项目使用云端 Bash，本机项目使用 macOS 或 Linux 上的登录 Shell，同一工作区最多打开三个终端 |
| **页面** | 打开无标题文档，选用待办清单、项目跟踪表、周报或反馈跟踪表，插入图片和表格，自动保存到资料空间 |
| **文件** | 与终端使用同一台主机和项目目录，按名称或路径搜索、预览和下载最近修改的文件。云电脑项目另有归档和历史版本 |
| **网址** | 在标签里前进、后退、刷新或缩放。用「提出修改要求」框选区域，将位置和网址带到聊天草稿 |

**刷新后继续工作。** 同一浏览器标签页按项目和对话恢复打开的标签、选中项和分栏布局。网络断开后，终端最多等待五分钟，重连时可回放最近 512 KiB 输出。关闭终端标签会结束该 Shell。网页能否嵌入由网站决定，跨域网站内部的表单及跳转记录无法随工作区恢复。

查看[工作台指南](docs/workspace.md#右侧工作区)，了解如何把文档添加到对话、找回已保存的页面，以及哪些内容会随容器回收保留。

## 从计划到交付

任务明确时选「执行」。需要先定口径时选「计划」，等确认范围后再批准写入文件。需要多步检查的任务可以选「目标」。

| 计划 · 确认复盘渠道 | 执行 · 核对交付文件 |
| :--- | :--- |
| [![在澄清问题中选择在线客服](docs/images/plan-question.png)](docs/images/plan-question.png) | [![检查模板并打开下载入口](docs/images/chat-delivery.png)](docs/images/chat-delivery.png) |

*同一次客服周复盘任务的早期界面实录，点击图片查看大图。*

### 让下一次周报沿用约定

| 可以这样说 | 作用范围 |
| --- | --- |
| 「用我选中的周报技能，先读说明再整理数据。」 | 按需读取已授权技能的 `SKILL.md` 和参考文件 |
| 「记住我喜欢先看结论，再看明细。」 | 同一账号的云项目共用个人偏好 |
| 「仅在这个项目中记住，首次响应超过 30 分钟算超时。」 | 当前项目的长期记忆 |
| 「查找这个项目中以前讨论‘首次响应’的对话。」 | 搜索当前项目内其他有效会话的可见消息 |

删除会话后，已单独写入的长期记忆仍会保留。可在执行模式中要求更正或删除。详见[技能与记忆](docs/hermes-migration.md#技能与记忆)。

## 运行架构

[**bore-server**](crates/bore-server/src/main.rs) 用 Rust 和 Axum 处理所有对外 API，包括聊天流、工具审批、终端和设备连接。账号、会话、网盘、站点与定时任务由 Rust 服务读写 MongoDB 和对象存储。[Rust 会话网关](crates/bore-server/src/gateway/session.rs)在同一进程中组装上下文、请求模型、校验工具权限并推送进度。Next.js 负责渲染工作台，站点构建和缩略图生成按需调用 Node.js。

**本地插件跟着项目的执行位置走。** 打开「插件 → 云电脑插件」，可复制一个时钟示例。在云电脑安装服务后，Rust 宿主直接用该账号的 Python、Node.js 或原生程序启动 [MCP stdio 插件](docs/agent-architecture.md#在云电脑或连接器运行插件)。本机项目可由连接器单独启用。无需为用户插件重新构建 Web 镜像。

| 想了解的行为 | 对应代码 |
| --- | --- |
| 等待审批时关闭网页，任务如何取消 | [请求分发](crates/bore-server/src/gateway/dispatch.rs) · [停止与审批](crates/bore-server/src/gateway/runs.rs) |
| 刷新后，哪些会话内容能续接 | [消息与交付](crates/bore-server/src/gateway/chat.rs) · [检查点校验](crates/bore-server/src/history/transcript.rs) |
| 重新打开终端后，为什么还能接着工作 | [终端服务](crates/bore-server/src/terminal.rs) · [云电脑租约](crates/bore-server/src/cloud/workspace.rs) |
| 谁发现并启动本地插件 | [Rust 工具目录](crates/bore-agent/src/catalog.rs) · [宿主插件进程](crates/bore-host/src/turn/mcp.rs) |
| 工具如何读取已授权的资料 | [MCP 客户端](crates/bore-server/src/plugins/mcp.rs) · [网盘连接](crates/bore-server/src/connectors/) · [会话检索](crates/bore-server/src/recall.rs) |

![Rust 服务将项目任务送往云电脑上的 Hermes 或本机 Rust 智能体，外部客户端也可接入独立 Hermes 服务](docs/images/runtime.svg)

| 任务 | 执行位置 | 源码入口 |
| --- | --- | --- |
| 在云项目里生成周报 | Rust 调度器唤醒账号专属容器。宿主为本轮启动官方 Hermes Agent，项目文件和记忆保存在用户卷 | [调度器](crates/bore-manager/) · [宿主](crates/bore-host/) · [Hermes](projects/hermes-runtime/runner.py) |
| 编辑本机已有目录 | 配对[Bore CLI](projects/local-device/HANDBOOK.md)，由本机 Rust 智能体在授权目录中工作 | [Rust 智能体](crates/bore-agent/) · [独立 CLI](docs/agent-architecture.md#命令行独立运行) |
| 保存并分享成果 | Rust 服务将页面、会话和访问权限存入 MongoDB，将附件和项目快照写入 S3 兼容存储 | [资料空间](crates/bore-server/src/library.rs) · [站点与分享](crates/bore-server/src/share.rs) |

对外的 `/v1` 默认提供模型列表与文本对话。需要独立的 Hermes 会话、Runs 或 Python 插件时，可为外部客户端配置[独立 HTTP 网关](docs/hermes-migration.md#对外-http-接口)。该实例单独保存会话和文件。

## 开发与验证

按[本机开发步骤](docs/deployment.md#本机开发)准备 Rust 1.94、[Node.js 24](.nvmrc) 和 [Bun 1.3.10](package.json)。网页使用 Next.js 16、React 19、Tiptap 和 xterm.js。云端镜像通过[安装脚本](projects/agent-sandbox/install-hermes.sh)安装 Python 3.14 环境中的 Hermes 依赖并校验源码版本。

```sh
cargo test --locked --workspace
cargo build --locked -p bore-host
cargo test --locked -p bore-server compiler_and_thumbnail_cli -- --ignored
bun run typecheck
bun run lint
bun test src
bun run build
```

本机连接测试使用 Unix 伪终端启动真实的 Rust CLI，验证设备配对、子目录、文件分片读写、撤销与进程回收。详见[构建与验证](projects/local-device/DEVELOPMENT.md)。

```sh
export BORE_HOST_TEST_BINARY="$PWD/target/debug/bore-host"
cargo test --locked -p bore-server desktop_bridge -- --ignored
```

<details>
<summary><strong>Docker 验收</strong>　检查隔离、迁移、终端、对话和存储</summary>

先按快速启动构建本地镜像。下面的脚本创建临时容器和测试数据，结束后清理测试环境。第三项需要本机 Rust 工具链，使用临时 MongoDB 与 S3 服务验证存储、权限、分享和回收站。

```sh
./projects/agent-sandbox/check-isolation.sh
./projects/agent-sandbox/check-web.sh
./scripts/check-server.sh
```

</details>

| 文档 | 适合查阅 |
| --- | --- |
| [工作台指南](docs/workspace.md) | 项目、设备、模板、账号设置和交付流程 |
| [部署与排错](docs/deployment.md) | 容器权限、数据卷、升级、模型、存储和[文件与终端验收](docs/deployment.md#文件与终端验收) |
| [架构与 API](docs/agent-architecture.md) | 请求时序、终端重连、工具扩展和连接器 |
| [Hermes 运行与验收](docs/hermes-migration.md) | 运行时版本、技能、记忆隔离及网关配置 |
| [上下文管理](docs/context-engineering.md) | 预算计算、工具发现与归档恢复 |
| [Bore CLI 手册](projects/local-device/HANDBOOK.md) | 配对电脑、授权目录和本机执行 |

许可标注见 [package.json](package.json) 中的 Apache-2.0。
