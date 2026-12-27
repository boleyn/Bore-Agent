[伯仁](../README.md) / 部署与排错

# 选择运行环境

| 方式 | 访问地址 | 需要自己准备 |
| --- | --- | --- |
| [本地联调](../compose.local.yaml) | [127.0.0.1:18367](http://127.0.0.1:18367/login) | Docker Compose、模型服务 |
| [本机开发](#本机开发) | [localhost:3000](http://localhost:3000/login) | Rust、Node、Bun、MongoDB、对象存储、执行环境、模型服务 |
| [独立存储部署](../docker-compose.yml) | 宿主机端口 18367 | Docker Compose、外部 MongoDB、S3 兼容存储、模型服务 |

两套 Compose 都占用宿主机的 18367 端口。切换前请先停止当前这一套。

已有部署可直接查看[升级顺序](#从旧版执行器升级)、[发布 CLI 和配置反向代理](#发布-cli-和配置反向代理)、[文件与终端验收](#文件与终端验收)和[故障排查](#按症状排查)。

## 本地联调

首次启动按 [README](../README.md#快速启动) 生成 `.env.bore-local`。凭据保存在本地，这个文件已被 Git 和 Docker 构建上下文排除。不要把它上传到仓库或粘贴进工单。

```mermaid
flowchart LR
    UI["浏览器"] -->|"18367"| Web["web · bore-server · Rust"]
    Web --> Render["Next.js 页面"]
    Render -->|"仅服务端渲染数据 · 8093"| Web
    UI -->|"14568 · 签名链接"| Store["storage · S3rver"]
    Web -->|"账号与会话"| DB["mongo · MongoDB 8"]
    Web -->|"已认证用户 ID"| Box["sandbox · bore-manager"]
    A["账号 A · bore-host + Hermes"] -->|"主动注册 · 独立长连接"| Box
    B["账号 B · bore-host + Hermes"] -->|"主动注册 · 独立长连接"| Box
    A --> VA[("用户 A 的持久卷")]
    B --> VB[("用户 B 的持久卷")]
    Web -->|"快照和附件"| Store
    Web -->|"模型请求"| Model["外部模型服务"]
```

Web 与存储容器共享网络命名空间，让浏览器和签名客户端都能使用 `127.0.0.1:14568`。两个对外端口都只绑定回环地址。S3rver 用于本地测试。两套沙盒镜像都内置 Python 3.14 和官方 Hermes Agent。常规部署另带系统 Python、文档及科学计算工具。

| 日常操作 | 命令 |
| --- | --- |
| 检查配置，无密钥输出 | `./local-docker.sh config --quiet` |
| 检查服务 | `./local-docker.sh ps` |
| 查看最近日志 | `./local-docker.sh logs --tail=60 web sandbox` |
| 修改应用或沙盒代码后构建 | `./local-docker.sh build web sandbox` |
| 启动或应用环境变量变化 | `./local-docker.sh up -d --no-build --wait` |
| 停止并保留数据卷 | `./local-docker.sh down` |

若构建时有容器显示 `OOMKilled`，先用 `./local-docker.sh ps -a` 检查现有服务。用 `./local-docker.sh start` 启动原容器。为 Docker 分配更多内存，或先执行 `./local-docker.sh build sandbox`，完成后再执行 `./local-docker.sh build web`，减少并发编译。

在 Windows 上可用 Git Bash，或以 `docker compose --env-file .env.bore-local -f compose.local.yaml` 替换命令中的 `./local-docker.sh`。独立执行 `docker compose up` 会使用另一套部署文件。

## 服务进程与健康检查

[Rust 启动器](../crates/bore-server/src/supervisor.rs)通过 `bore-server serve` 启动生产服务。开发模式使用 `bore-server serve --dev`。它从当前目录的 `.env` 补充未设置的环境变量。在仓库根目录可使用[本机开发命令](#本机开发)完成构建与启动。

| 进程 | 容器内地址 | 职责 |
| --- | --- | --- |
| `bore-server` | `:3000` | 对外 HTTP 与 WebSocket 入口。处理账号、项目、会话、模型、终端、设备、网盘、技能、插件管理、资料空间、站点、定时任务和 Hermes 路由 |
| Next.js | `127.0.0.1:3001` | 渲染工作台和静态资源。服务端页面向 Rust 请求[页面数据](../crates/bore-server/src/views.rs) |
| `bore-server` 页面数据 | `127.0.0.1:8093` | 仅开放 `POST /view/{name}`，使用专用凭据为 Next.js 服务端渲染提供数据 |

[会话、模型和工具调度](../crates/bore-server/src/gateway/)都在 Rust 服务进程中完成。启动器仅托管 Next.js 渲染进程，为它生成临时通信凭证，并按白名单传递环境变量。MongoDB、对象存储、平台模型和调度器的服务凭据由 Rust 服务读取。只向用户开放统一入口，保留回环端口供服务内部通信。本地联调另在 `127.0.0.1:14568` 提供 S3rver，供浏览器访问签名链接。

```sh
curl -fsS http://127.0.0.1:18367/health/ready
./local-docker.sh logs --tail 60 web sandbox
```

健康检查验证 MongoDB 和登录页渲染，返回 `runtime: bore-server` 和 `hostProtocol: 2`。模型及用户云电脑可用性需要另行检查。完整验证使用下方的 Docker 验收脚本。

### 后台任务与持久化

- [定时任务](../crates/bore-server/src/operations/schedules/worker.rs)由 Rust 服务从 MongoDB 领取。任务使用系统模型将文字结果写回会话，不调用外部工具。运行失败或记录持续处于执行状态超过十分钟时会暂停。恢复前核对会话，避免重复执行。
- [后台委派](../crates/bore-server/src/tasks.rs)使用 MongoDB 的 `agent_tasks` 保存状态和结果。同一部署同时运行最多 8 项，每个会话最多 2 项。执行期间定期检查取消请求，租约持续 60 秒。失联后，下次检查会把过期任务标记为 `interrupted`。系统不会自动重试，请先核对工作区的实际变更。
- 如需保留旧版委派历史，请在重建前备份 Web 容器中的 `/app/.aistudio/agent-tasks/`。本地 Compose 的 `runtime` 卷保留此目录。独立存储部署需自行将备份恢复到新容器的相同路径。访问历史时，Rust 会按账号、项目和会话读取原文件，将已结束的记录迁入 MongoDB。
- [回收站](../crates/bore-server/src/library/trash.rs)启动时检查一次，此后每小时检查。删除满 30 天的资料条目会被清理。旧记录缺少删除日期时，从补录日期起计算。父目录要等子项清理完成后才能删除。
- 静态站点产物可从项目文件重新构建。请优先备份 MongoDB、S3 存储桶、用户工作卷和自定义配置，另行保管 `JWT_SECRET` 等长期凭据。

## 每个用户一台云电脑

两套 Compose 都使用单机 Docker 调度。请使用支持 Engine API 1.47 和卷子目录挂载的 Linux Docker Engine。只有调度服务挂载 Docker 管理套接字，管理权限很高。将其部署在受信任的专用 Docker 环境中，禁止向公网映射管理接口。参阅 [Docker 安全说明](https://docs.docker.com/engine/security/) 和 [卷子目录挂载](https://docs.docker.com/engine/storage/volumes/#mount-a-volume-subdirectory)。

- 注册或登录时等待云电脑就绪，最多等待三秒。超时返回 `allocating` 并在后台继续，重试耗尽后返回或显示暂不可用。执行任务时再次确认实例可用。用户 ID 取自服务端认证。项目和子任务复用同一容器，项目文件分别放在 `/home/user/projects/项目名/`。账号内不同项目共享权限。
- 每轮云端请求由 `bore-host` 启动官方 `AIAgent`。解释器、Hermes 源码和依赖由镜像提供。用户卷上的 `.hermes/memories/` 保存个人偏好和分项目的记忆。历史检索直接读取 MongoDB。桌面项目继续用 Rust 智能体，无需在用户电脑上安装 Python。
- 调度器 `bore-manager` 为每位用户建立独立的 Unix 套接字。执行容器只读挂载自己的控制目录，启动后由 `bore-host worker` 主动连接 `/run/worker/manager.sock` 并注册。调度器校验进程 UID 和工作区身份，健康检查通过后才返回 `ready`。执行容器无需开放端口，也没有 Docker 套接字或调度器令牌。
- 同一条 HTTP/2 长连接并行承载对话、文件操作与取消请求。双方通过 PING 检测连接，断开后执行容器自动重新注册。心跳不会续租或阻止空闲回收。断线前已经发出的命令不会自动重放，重新提交前请先检查工作区，避免重复写入。
- 每台云电脑使用独立的主机名空间。终端和设备页均显示 `bore@bore-cloud`，调度器仍按账号和容器 ID 区分实例。系统用户 `bore` 的 UID 和 GID 均为 1000，主目录仍是 `/home/user`，旧项目可直接使用。
- **宿主插件**　云电脑在每轮开始时读取当前账号的 `~/.config/bore/mcp.json`。把程序和依赖装在用户卷上，使用独立环境以免改动 Hermes。CLI 连接器按需设置 `BORE_HOST_MCP_CONFIG`。见[安装与权限](agent-architecture.md#在云电脑或连接器运行插件)。
- **云电脑内的 root 权限**。用户可以运行 `sudo 命令` 或 `sudo -i`，输入 `exit` 返回普通用户。以 `bore` 执行的智能体命令、脚本也可免密提权，运行外部项目或插件前请确认来源。执行容器关闭 Docker 的特权模式，保留 sudo、进程和文件管理所需的[有限能力](https://docs.docker.com/engine/containers/run/#runtime-privilege-and-linux-capabilities)。`/home` 以外的系统改动（包括通过 apt 安装的软件）在容器回收重建后丢失。请用普通用户编辑项目，以免生成仅 root 可读写的文件。
- 每个执行容器默认使用 1 核 CPU、2 GiB 内存、256 个进程上限。工作容器之间关闭桥接网络直接互通。外网访问仍开启，可用 `BORE_MAX_WORKERS` 设置同时运行的容器上限，默认 64。公网部署还需按实际容量配置资源并限制出站流量。
- [Rust 网关](../crates/bore-server/src/cloud/workspace.rs)为每个任务和终端分别持有租约，每 30 秒续期一次，120 秒未续期就失效。任务完成、取消或客户端断开时，网关释放对应的任务租约。未执行任务时退出登录会移除容器。空闲默认 30 分钟后回收，巡检间隔最长一分钟。通过 `USER_CLOUD_HOST_IDLE_MS` 修改空闲时长。设备状态查询不会唤醒实例。查看云电脑最近文件和预览会访问真实工作卷，可能唤醒休眠的实例。
- 回收后用户工作卷保留。智能体直接操作工作卷。启动任务时只补齐缺失的项目文件，正常结束后将当前项目同步到 Web 镜像并尝试归档到 S3。缓存、工具配置等未进入快照的文件需单独备份工作卷。用户卷以 `-home` 结尾，使用 `docker volume ls --filter label=bore.worker.scope` 查看。不要清理休眠用户的卷或随意更换 Compose 项目名。
- 调度与执行协议同步升级到 v2，Web 和调度服务需一起重建。配置单个 Web 实例和单个调度服务，工作区镜像锁在 Web 进程内。同一用户可并行运行多个会话，宿主处理每个会话的工具顺序，Rust 网关按用户和项目目录串行写入归档。请避免两个会话同时编辑同一文件。

### 从旧版执行器升级

1. **保留数据。** 备份 MongoDB、对象存储、用户工作卷、配置和旧版下载包。保持 Compose 项目名、卷名和原有密钥不变。已按用户分卷的部署继续使用原卷。仍在用共享卷 `bore-local_workspaces` 时，先看[旧版本地工作区迁移](#旧版本地工作区迁移)。
2. **准备下载包。** 需要连接本机时，先按下方[发布步骤](#发布-cli-和配置反向代理)放好 CLI。只使用网页云电脑的用户无需安装 CLI。
3. **同步升级服务。** 终端和实时文件依赖同一版本的 Web 与沙盒。重启前等任务结束并保存终端工作。重启会结束原 Shell，刷新网页只能恢复标签。根据部署方式选用下表中的服务名。

| 部署方式 | Web | 沙盒 | 升级命令 |
| --- | --- | --- | --- |
| 本地联调 | `web` | `sandbox` | 使用下方脚本 |
| 独立存储 | `nextjs-ai-studio` | `agent-sandbox` | 按[独立存储部署](#独立存储部署)重建两项服务 |

本地联调在仓库根目录运行以下命令。

```sh
./local-docker.sh build web sandbox
./projects/agent-sandbox/check-isolation.sh
./projects/agent-sandbox/check-web.sh
./local-docker.sh up -d --no-build --wait
curl -fsS http://127.0.0.1:18367/health/ready
```

两项检查只操作临时环境。验收范围见[宿主验证](agent-architecture.md#验证)。构建时需要获取 Rust 依赖、GitHub 上的 Hermes 源码及 Python 包。运行 Compose 无需在宿主机安装 Rust、Python 或 Hermes。旧 `MEMORY.md` 和 `USER.md` 仅按项目导入，升级前请保留原工作区备份，详见[旧记忆导入](hermes-migration.md#已有部署)。

云电脑使用真实的 `/home/user` 主目录。服务启动时会给旧项目分配可读目录名，首次唤醒云电脑时会在原卷内迁移用户主目录。首次查看实时文件、打开终端或执行任务时，都可能触发旧项目目录原位改名。项目 ID、聊天历史、记忆和旧对象存储的键保持不变。若同一卷的新旧目录同时存在，迁移会停止。请先核对两个目录的文件并备份，再移开重名目录。

同一账号首次创建「周报」时使用 `/home/user/projects/周报`，再次创建时使用 `周报-2`。目录在创建时确定，后续修改项目标题不会移动文件。删除项目后保留该目录的占用记录，避免新项目读到旧文件。

### 旧版本地工作区迁移

使用默认项目名时，在原 Docker 上下文执行以下命令。导入工具只读挂载 `bore-local_workspaces`，逐用户复制并比对。已存在的目标卷会跳过。若导入中断，重新启动前先核对未完成的卷。新部署无需导入。

```sh
./local-docker.sh build web sandbox
./local-docker.sh stop web sandbox
node projects/agent-sandbox/migrate-local.mjs
./local-docker.sh up -d --no-build --wait
```

独立存储部署继续使用原有的 `data/sandboxes` 作为 Web 镜像。上线前备份原目录，未纳入文件快照的环境配置需另外迁移至对应用户卷。

## 发布 CLI 和配置反向代理

Docker 构建不会自动生成各平台的下载包。按 [CLI 构建表](../projects/local-device/DEVELOPMENT.md#构建单文件)在相应构建机上运行 `sh scripts/build-cli.sh`。Mac 先配置[固定签名身份](../projects/local-device/DEVELOPMENT.md#macos-升级签名)。构建机和服务器分开时，只复制要发布的二进制文件，保留表中的文件名。

| 位置 | Apple 芯片 Mac 示例 |
| --- | --- |
| 部署主机的仓库目录 | `.aistudio/device-downloads/bore-darwin-arm64` |
| Web 容器内的只读挂载 | `/app/public/downloads/bore-darwin-arm64` |
| 浏览器访问路径 | `/downloads/bore-darwin-arm64` |

首次添加某个架构的文件后，启动或重启 Web，让 Next.js 重新索引静态资源。下载目录对外开放，请勿放入私钥、签名配置、凭据或备份。

**使用反向代理时**，将下列请求转发到同一个 Web 服务。浏览器和 CLI 使用相同的外部地址。远程部署使用 HTTPS。

| 请求 | 代理配置与验收 |
| --- | --- |
| `POST /api/core/localDevice/discovery` | 保留外部 `Host` 和非默认端口。HTTPS 入口设置 `X-Forwarded-Proto: https`，返回的 `gatewayUrl` 应为相同主机和端口的 `wss://…/local-device/connect` |
| `/local-device/connect` | 支持 WebSocket 升级，转发 `Authorization`、`X-Bore-Agent`、`X-Bore-Directory`、`X-Bore-Pty`、`X-Bore-Files` 和 `X-FastGPT-Clock` |
| `POST /api/core/sandbox/terminal`、`GET /api/code` | 保留认证信息、终端的 `X-Project-Token` 和文件接口的查询参数。允许终端长轮询，不缓存用户文件 |
| `HEAD` 和 `GET /downloads/bore-*` | 网页先用 HEAD 检查再下载。应直接返回 200 和非空二进制文件，避免重定向到登录页或返回 HTML、JSON |

以下命令在部署主机的仓库根目录执行。按实际入口和已发布架构调整变量。回环 HTTP 的网关地址使用 `ws://`。最后一条命令没有输出且退出码为 0，表示下载内容与发布文件一致。

```sh
base=http://127.0.0.1:18367
name=bore-darwin-arm64
curl -fsS -X POST "$base/api/core/localDevice/discovery"
curl -fsSI "$base/downloads/$name"
curl -fsS "$base/downloads/$name" | cmp - ".aistudio/device-downloads/$name"
```

**更新已配对设备。** 先保存工作，在运行 `bore connect` 的终端按 Ctrl+C，按[安装手册](../projects/local-device/HANDBOOK.md#下载)替换程序，再在原项目目录运行 `bore connect .`，核对账号和路径后输入 `yes`。正常升级不要执行 `bore disconnect`，它会清除配对。旧桌面客户端迁移到 Rust CLI 时才需要重新配对。

## 文件与终端验收

分别在云电脑和已配对设备上打开一个测试项目。点「＋ → 终端」，在新打开的 Shell 中运行以下命令。使用空目录或确认 `bore-check.txt` 不存在，避免覆盖已有文件。

```sh
(set -C; { uname -s; hostname; pwd -P; } > bore-check.txt) && cat bore-check.txt
```

| 项目 | 终端与「＋ → 文件 → 最近生成或修改」中的预览应一致 |
| --- | --- |
| 云电脑 | `Linux`、`bore-cloud`、`/home/user/projects/项目目录名` |
| 已配对设备 | 运行 `bore connect` 的主机系统、主机名和项目授权路径。Mac 的系统名是 `Darwin` |

1. 确认上一步成功创建了测试文件。在原终端执行 `echo BORE-OK >> bore-check.txt`。切回预览，应看到新增的一行。刷新网页后再核对已选标签和终端记录。
2. 只删除刚创建的测试文件，运行 `unlink bore-check.txt`。刷新文件列表后该文件应消失。云端「已归档输出」是另存的历史副本，不能用来判断当前磁盘内容。
3. 如果使用设备连接，可在测试设备停止 `bore connect` 后刷新。工作台应提示本机离线，不会切换到云端。重新连接后点「启动新会话」恢复输入。

列表始终以项目根目录为准。在终端中 `cd` 不会切换文件面板的根目录。可见范围、自动刷新和大小限制见[工作台指南](workspace.md#查找项目最近生成的文件)。

## 本机开发

使用 [.nvmrc](../.nvmrc) 指定的 Node.js、Bun 1.3.10 和 Rust 1.94。本机配对测试使用 Unix 伪终端。

```sh
nvm install
nvm use
bun install --frozen-lockfile
cargo build --locked -p bore-host -p bore-server
test -e .env || cp .env.example .env
```

在 `.env` 填写下表中的变量，启动 `bun run dev`。使用本机 HTTP 时，将 `AUTH_COOKIE_SECURE` 设为 `false`。生成的开发文件放在 `.next-dev`，生产构建放在 `.next`。修改 Rust 代码后需要重新构建并重启服务。在仓库根目录运行生产模式时，使用以下命令。

```sh
cargo build --locked --profile server -p bore-server
bun run build
bun run start
```

| 用途 | 配置 |
| --- | --- |
| 用户与项目 | `MONGODB_URI`、独立生成的 `JWT_SECRET` |
| 文件与快照 | `STORAGE_S3_ENDPOINT`、`STORAGE_ACCESS_KEY_ID`、`STORAGE_SECRET_ACCESS_KEY`、`STORAGE_PUBLIC_BUCKET`、`STORAGE_PRIVATE_BUCKET`。提前创建存储桶。默认使用路径式地址，可设置 `STORAGE_S3_FORCE_PATH_STYLE=false` 使用存储桶子域名 |
| 远端执行 | `AGENT_SANDBOX_EXEC_URL` 指向可达的管理器 `/exec`，网关从同一地址派生 `/agent` 和租约接口，`AGENT_SANDBOX_EXEC_TOKEN` 与沙盒的 `FASTGPT_EXEC_TOKEN` 一致 |
| 直连模型 | `OPENAI_BASE_URL` 含 `/v1`，`CHAT_API_KEY` 只填密钥 |
| AIProxy | `AIPROXY_API_ENDPOINT` 不含 `/v1`，配合 `AIPROXY_API_TOKEN`。直连时清空这两个变量 |
| 记忆 | `AI_MEMORY_ENABLED` 默认为 `1`。设为 `0` 并重建 Web 容器可关闭长期记忆和跨会话检索。已有数据保留 |

开发模式默认监听 `127.0.0.1:3000`，生产模式默认监听 `0.0.0.0:3000`。可用 `PORT` 修改端口，或用 `BORE_LISTEN` 指定完整监听地址。设置 `BORE_SERVER_BINARY` 可让 `bun run start` 使用自定义路径的 Rust 二进制。

## 模型配置

先检查当前环境实际使用的目录。模型条目里的 `baseUrl` 和密钥可以覆盖通用配置。目录内的 `keyEnv` 应填写环境变量名。已有模型 ID、上游地址与凭据要相互匹配。

- 本地联调挂载 [local-models.json](../config/local-models.json)，默认选择 `gpt-6.1-sol`，另一项为 `gpt-6.1-terra`。模型是否可用取决于上游服务。
- [常规 Compose](../docker-compose.yml) 显式指定 [config.json](../config/config.json)。部署前检查其中的地址、模型 ID 和 `keyEnv`，尤其是已有条目自带的地址。配置第三方密钥前先确认目标服务可信。
- 个人模型通过「头像 → 模型配置 → 新增模型」管理。先测试连接，再保存。测试通过后仍需单独验证工具调用和文件写入。

## 独立存储部署

`docker-compose.yml` 启动 Web 和沙盒。将 [.env.example](../.env.example) 复制为 `.env`，完成上面的配置。容器内的 `localhost` 指向容器自身，外部数据库与存储需要使用容器可达的地址。

```sh
docker compose -f docker-compose.yml config --quiet
docker compose -f docker-compose.yml up -d --build --wait
docker compose -f docker-compose.yml ps
```

- Web 映射 `18367:3000`，调度服务仅在 Compose 内部提供 8091 端口。为浏览器入口和模型请求启用 HTTPS。
- 备份 MongoDB、对象存储和挂载目录。平台插件与技能配置位于 `data/customization`，用户工作区、本地 MCP 配置及 Hermes 记忆位于每个账号独立的 Docker 工作卷。桌面会话的项目记忆保存在 Web 容器的 `/app/.aistudio/projects`。独立存储部署将此目录挂载到 `project-memory` 卷，升级时需保留原目录中的记忆文件。若需要持久化本地生成的站点产物，另行挂载 `/app/data/published-sites`。
- 只有外部客户端需要独立的原生会话、Runs 或 Python 插件时，才需按[对外 HTTP 接口](hermes-migration.md#对外-http-接口)配置额外的网关。其凭据和工作目录与网页项目分开。

设置 `STORAGE_S3_CONNECT_IP` 时，Rust 通过指定 IP 访问 HTTPS 存储端点，使用原域名校验证书和生成签名。此设置仅影响服务端连接。浏览器直接访问签名链接时，仍需能解析并访问原域名。`STORAGE_S3_MAX_RETRIES` 延续原有配置含义，默认每个可重试请求总共尝试 3 次。

## 按症状排查

| 现象 | 先检查 | 再验证 |
| --- | --- | --- |
| 登录页打不开 | 查看四个服务的状态，确认端口未被另一套 Compose 占用 | `curl -fsS -o /dev/null http://127.0.0.1:18367/login` |
| 模型在列表里却无法回答 | 对照实际可用的地址、端口、模型 ID 与密钥，检查是否有目录覆盖 | 在设置中测试模型，再发送普通问候和流式请求 |
| 能回答但写不出文件 | 确认使用执行模式、模型支持工具调用、沙盒健康 | 新建空项目写入 `check.md` 并刷新回读 |
| 云电脑升级后无法就绪 | 检查 Web 和沙盒是否已一起重建，核对[镜像中的 Hermes 模块](hermes-migration.md#确认镜像) | 在「我的设备」查看连接状态，检查沙盒日志 |
| 找不到记忆或旧会话 | 检查 `AI_MEMORY_ENABLED`、当前账号与云项目 | 核对记忆目标，搜索另一个会话中出现过的原文 |
| 下载 CLI 显示暂不可用 | 检查架构、只读挂载和 Web 用户的读取权限 | 按[下载检查](#发布-cli-和配置反向代理)核对 HEAD 和 GET |
| Mac 每次升级都弹出密码框 | 检查是否混用了临时签名和正式构建包 | 在构建机运行 `sh scripts/check-cli-signing.sh`，区分[钥匙串授权和共享目录确认](../projects/local-device/HANDBOOK.md#在-mac-上升级) |
| 终端能用但「最近生成或修改」不可用 | 云端核对 Web 和沙盒是否同步升级。本机确认重启了新版 CLI，代理保留 `X-Bore-Files` | 用[文件与终端验收](#文件与终端验收)检查项目目录及实时预览 |
| 终端重启后无法输入 | 检查项目所在的主机连接，确认原 Shell 是否已结束 | 连接恢复后点「启动新会话」，先核对上条命令是否已执行 |
| 归档预览或附件上传失败 | 查看存储服务和桶配置，核对签名地址、端口、CORS 来源 | 从工作台打开文件卡片，避免把带签名的链接贴入日志 |
| 站点构建失败或没有封面 | 检查项目入口、静态资源、Node.js 和锁定的 esbuild、sharp 依赖 | 在仓库根目录执行 `cargo test --locked -p bore-server compiler_and_thumbnail_cli -- --ignored` |
| 默认模式访问 Runs 返回 404 | 检查 `HERMES_API_ORIGIN` 是否实际注入 Web 容器 | 按接入指南检查 `/v1/capabilities` |

分享日志前移除 Cookie、令牌、签名链接和请求正文。只有确认需要清空数据时才删除卷。
