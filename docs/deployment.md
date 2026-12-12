[伯仁](../README.md) / 部署与排错

# 选择运行环境

| 方式 | 访问地址 | 需要自己准备 |
| --- | --- | --- |
| [本地联调](../compose.local.yaml) | [127.0.0.1:18367](http://127.0.0.1:18367/login) | Docker Compose、模型服务 |
| [本机开发](#本机开发) | [localhost:3000](http://localhost:3000/login) | Node、Bun、MongoDB、对象存储、执行环境、模型服务 |
| [独立存储部署](../docker-compose.yml) | 宿主机端口 18367 | Docker Compose、外部 MongoDB、S3 兼容存储、模型服务 |

两套 Compose 都占用宿主机的 18367 端口。切换前请先停止当前这一套。

## 本地联调

首次启动按 [README](../README.md#快速启动) 生成 `.env.bore-local`。凭据保存在本地，这个文件已被 Git 和 Docker 构建上下文排除。不要把它上传到仓库或粘贴进工单。

```mermaid
flowchart LR
    UI["浏览器"] -->|"18367"| Web["web · Next.js"]
    UI -->|"14568 · 签名链接"| Store["storage · S3rver"]
    Web -->|"账号与会话"| DB["mongo · MongoDB 8"]
    Web -->|"执行命令"| Box["sandbox · Bash"]
    Web -->|"快照和附件"| Store
    Web -->|"模型请求"| Model["外部模型服务"]
```

Web 与存储容器共享网络命名空间，让浏览器和签名客户端都能使用 `127.0.0.1:14568`。两个对外端口都只绑定回环地址。S3rver 用于本地测试，精简沙盒也未安装完整的 Python 工具链。

| 日常操作 | 命令 |
| --- | --- |
| 检查配置，无密钥输出 | `./local-docker.sh config --quiet` |
| 检查服务 | `./local-docker.sh ps` |
| 查看最近日志 | `./local-docker.sh logs --tail=60 web sandbox` |
| 修改应用或沙盒代码后构建 | `./local-docker.sh build web sandbox` |
| 启动或应用环境变量变化 | `./local-docker.sh up -d --no-build --wait` |
| 停止并保留数据卷 | `./local-docker.sh down` |

在 Windows 上可用 Git Bash，或以 `docker compose --env-file .env.bore-local -f compose.local.yaml` 替换命令中的 `./local-docker.sh`。独立执行 `docker compose up` 会使用另一套部署文件。

## 本机开发

使用 [.nvmrc](../.nvmrc) 指定的 Node.js 和 Bun 1.3.10。

```sh
nvm install
nvm use
bun install --frozen-lockfile
test -e .env || cp .env.example .env
```

在 `.env` 填写下表中的变量，启动 `bun run dev`。使用本机 HTTP 时，将 `AUTH_COOKIE_SECURE` 设为 `false`。生成的开发文件放在 `.next-dev`，生产构建放在 `.next`。

| 用途 | 配置 |
| --- | --- |
| 用户与项目 | `MONGODB_URI`、独立生成的 `JWT_SECRET` |
| 文件与快照 | `STORAGE_S3_ENDPOINT`、`STORAGE_ACCESS_KEY_ID`、`STORAGE_SECRET_ACCESS_KEY`、`STORAGE_PUBLIC_BUCKET`、`STORAGE_PRIVATE_BUCKET`。提前创建存储桶 |
| 远端执行 | `AGENT_SANDBOX_EXEC_URL` 指向可达的 `/exec`，`AGENT_SANDBOX_EXEC_TOKEN` 与沙盒的 `FASTGPT_EXEC_TOKEN` 一致 |
| 直连模型 | `OPENAI_BASE_URL` 含 `/v1`，`CHAT_API_KEY` 只填密钥 |
| AIProxy | `AIPROXY_API_ENDPOINT` 不含 `/v1`，配合 `AIPROXY_API_TOKEN`。直连时清空这两个变量 |

## 模型配置

先检查当前环境实际使用的目录。模型条目里的 `baseUrl` 和密钥可以覆盖通用配置。目录内的 `keyEnv` 应填写环境变量名。已有模型 ID、上游地址与凭据要相互匹配。

- 本地联调挂载 [local-models.json](../config/local-models.json)，默认选择 `gpt-6.1-sol`，另一项为 `gpt-6.1-terra`。模型是否可用取决于上游服务。
- [常规 Compose](../docker-compose.yml) 显式指定 [config.json](../config/config.json)。部署前检查其中的地址、模型 ID 和 `keyEnv`，尤其是已有条目自带的地址。配置第三方密钥前先确认目标服务可信。
- 个人模型通过「头像 → 模型配置 → 新增模型」管理。先测试连接，再保存。测试通过后仍需单独验证工具调用和文件写入。

## 独立存储部署

`docker-compose.yml` 启动 Web 和沙盒。将 [.env.example](../.env.example) 复制为 `.env`，完成上面的配置。容器内的 `localhost` 指向容器自身，外部数据库与存储需要使用容器可达的地址。

```sh
docker compose -f docker-compose.yml config --quiet
docker compose -f docker-compose.yml up -d --build
docker compose -f docker-compose.yml ps
```

- Web 映射 `18367:3000`，沙盒映射 `18080:8080` 和 `18091:8091`。上线前收紧端口暴露范围，特别是执行接口。为浏览器入口和模型请求启用 HTTPS。
- 备份 MongoDB、对象存储和挂载目录。插件与技能配置位于 `data/customization`，沙盒工作区位于 `data/sandboxes`。若需要持久化本地生成的站点产物，另行挂载 `/app/data/published-sites`。
- 如需原生会话、Runs 或 Python 插件，按 [Hermes 接入](hermes-migration.md) 配置独立服务。仅使用网页不需要此步骤。

## 按症状排查

| 现象 | 先检查 | 再验证 |
| --- | --- | --- |
| 登录页打不开 | 查看四个服务的状态，确认端口未被另一套 Compose 占用 | `curl -fsS -o /dev/null http://127.0.0.1:18367/login` |
| 模型在列表里却无法回答 | 对照实际可用的地址、端口、模型 ID 与密钥，检查是否有目录覆盖 | 在设置中测试模型，再发送普通问候和流式请求 |
| 能回答但写不出文件 | 确认使用执行模式、模型支持工具调用、沙盒健康 | 新建空项目写入 `check.md` 并刷新回读 |
| 文件预览或上传失败 | 查看存储服务和桶配置，核对签名地址、端口、CORS 来源 | 从工作台打开文件卡片，避免把带签名的链接贴入日志 |
| 默认模式访问 Runs 返回 404 | 检查 `HERMES_API_ORIGIN` 是否实际注入 Web 容器 | 按接入指南检查 `/v1/capabilities` |

分享日志前移除 Cookie、令牌、签名链接和请求正文。只有确认需要清空数据时才删除卷。
