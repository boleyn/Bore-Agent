![Bore Agent · Plan / Execute / Deliver](docs/images/bore-agent.svg)

<h1 align="center">伯仁 · Bore Agent</h1>

<p align="center">
  可私有部署的智能体工作台。每个账号一台云电脑，预装官方 Hermes Agent。<br>
  在对话里交代任务，在旁边打开终端、检查文件、编写文档或预览网页。
</p>

<p align="center">
  <a href="#快速启动">快速启动</a>　·　
  <a href="#右侧工作区">工作区</a>　·　
  <a href="docs/hermes-migration.md">技能与记忆</a>　·　
  <a href="docs/deployment.md">部署与升级</a>　·　
  <a href="docs/agent-architecture.md">架构与 API</a>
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

## 右侧工作区

点击对话右上角的工作区按钮，点 **＋** 新建标签。想写文档，选「页面」。想看网站，直接在「搜索文件或输入 URL」中输入网址。

| 入口 | 可以做什么 |
| --- | --- |
| **侧边聊天** | 选中一段回复，另开线程追问，主对话保留原来的进度 |
| **终端** | 在云电脑中运行交互式 Bash，同一工作区最多打开三个终端 |
| **页面** | 打开无标题文档，选用待办清单、项目跟踪表、周报或反馈跟踪表，插入图片和表格，自动保存到资料空间 |
| **文件** | 按文件名或项目路径搜索，查看文件预览，切换已有版本 |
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

![Bore 工作台按项目选择云端 Hermes 或本机 Rust 智能体，外部客户端可另接独立 Hermes 服务](docs/images/runtime.svg)

- **云电脑项目**　注册或登录后，Rust 调度器唤醒账号专属容器。`bore-host` 主动连接调度器，每轮启动[官方 Hermes AIAgent](projects/hermes-runtime/runner.py)推理并调度工具。项目文件与记忆保存在用户工作卷。
- **本机项目**　通过[桌面连接器](projects/local-device/HANDBOOK.md)配对并授权目录后，由本机的 Rust 智能体读写文件。也可[独立运行 CLI](docs/agent-architecture.md#命令行独立运行)。
- **Web 服务**　Rust 处理 HTTP、身份、设备连接和模型中继，Next.js 渲染工作台，Node.js 扩展进程处理对话事件、插件和第三方 SDK。使用平台模型时，模型密钥留在 Web 服务。
- **对外 API**　`/v1` 默认提供模型列表与文本对话。可以为外部客户端接入[独立 Hermes HTTP 网关](docs/hermes-migration.md#对外-http-接口)，该实例单独保存会话和文件。

## 开发与验证

按[本机开发步骤](docs/deployment.md#本机开发)准备 Rust 1.94、[Node.js 24](.nvmrc) 和 [Bun 1.3.10](package.json)。网页使用 Next.js 16、React 19、Tiptap 和 xterm.js。云端镜像通过[安装脚本](projects/agent-sandbox/install-hermes.sh)安装 Python 3.14 环境中的 Hermes 依赖并校验源码版本。

```sh
cargo test --locked --workspace
cargo build --locked -p bore-host
bun run typecheck
bun run lint
bun test src projects
bun run build
```

要连同桌面连接器一起验证，请先安装 [Go 工具链](projects/local-device/go.mod)。在仓库根目录执行 `BORE_HOST_TEST_BINARY="$PWD/target/debug/bore-host" bun test src projects`，会额外检查设备授权、文件同步和浏览器操作取消。详见[桌面连接器开发指南](projects/local-device/DEVELOPMENT.md)。

<details>
<summary><strong>Docker 验收</strong>　检查隔离、迁移、终端、对话和存储</summary>

先按快速启动构建本地镜像。下面的脚本创建临时容器和测试数据，结束后清理测试环境。第三项还需本机 Rust 工具链。

```sh
./projects/agent-sandbox/check-isolation.sh
./projects/agent-sandbox/check-web.sh
./scripts/check-server.sh
```

</details>

| 文档 | 适合查阅 |
| --- | --- |
| [工作台指南](docs/workspace.md) | 项目、设备、模板、账号设置和交付流程 |
| [部署与排错](docs/deployment.md) | 容器权限、数据卷、升级、模型和存储配置 |
| [架构与 API](docs/agent-architecture.md) | 请求时序、终端重连、工具扩展和连接器 |
| [Hermes 运行与验收](docs/hermes-migration.md) | 运行时版本、技能、记忆隔离及网关配置 |
| [上下文管理](docs/context-engineering.md) | 预算计算、工具发现与归档恢复 |
| [桌面连接器手册](projects/local-device/HANDBOOK.md) | 配对电脑、授权目录和本机执行 |

许可标注见 [package.json](package.json) 中的 Apache-2.0。
