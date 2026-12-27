[伯仁](../README.md) / [架构](agent-architecture.md) / Hermes Agent

# 云电脑中的 Hermes Agent

新建云电脑项目即可使用官方 Hermes Agent。每轮请求都在当前账号的容器里启动 `AIAgent.run_conversation()`，由 Hermes 调用模型、选择工具并处理结果。Bore 沿用原有的项目权限、模型中继、审批和文件交付流程。从终端运行 `bore cloud` 时也会进入这个云项目。独立运行 `bore run` 或通过 `bore connect` 接入本机项目时，使用的是本机上的 Rust 智能体。

![按工作区选择运行时，虚线为可选的外部 HTTP 转发](images/runtime.svg)

## 确认镜像

本地和常规部署共用[安装脚本](../projects/agent-sandbox/install-hermes.sh)，构建时校验 [Hermes 源码版本 f3325ca7](https://github.com/NousResearch/hermes-agent/tree/f3325ca7cb4d83de562638e01afdd47b3063e464) 的归档校验和并使用上游 `uv.lock` 安装依赖。启动时由[宿主](../crates/bore-host/src/turn/hermes.rs)检查运行时路径。缺少解释器或入口文件的工作容器无法就绪。

完成[快速启动](../README.md#快速启动)后，用同一镜像创建一次性容器，在无网络、普通用户权限下检查实际加载的模块。此命令不挂载任何用户卷。

```sh
docker run --rm --network none --user 1000:1000 \
  -e HOME=/tmp -e HERMES_HOME=/tmp/.hermes bore-local:sandbox \
  /opt/hermes/venv/bin/python -I -c '
from pathlib import Path
from run_agent import AIAgent
from tools import memory_tool, skills_tool
print(Path("/opt/hermes/revision").read_text().strip())
print(AIAgent.__module__, memory_tool.__file__, skills_tool.__file__)'
```

这一步只验证镜像。再在网页发送一个需要调用工具的任务，确认项目能收到模型回复和工具结果。

## 技能与记忆

| 需求 | 工具 | 范围 |
| --- | --- | --- |
| 找到可用技能 | `skills_list` | 本轮授权的项目、内置、自定义与插件技能 |
| 阅读操作说明 | `skill_view` | 指定技能的 `SKILL.md` 和已随技能提供的参考文件 |
| 记住个人偏好 | `memory`，目标 `user` | 同账号的云项目共用，例如回复语言与报告格式 |
| 记住项目约定 | `memory`，目标 `memory` | 当前项目，例如指标定义与构建命令 |
| 找回说过的话 | `session_search` | 当前项目或技能下的其他有效会话 |

[共享的 Rust 解析器](../crates/bore-agent/src/skills.rs)处理本地 CLI 和云项目的技能说明及元数据。[Rust 技能目录](../crates/bore-server/src/skills/runtime.rs)按账号和项目列出可用技能。[Rust 网关](../crates/bore-server/src/gateway/knowledge.rs)按本轮权限组装技能清单。[云端 Rust 宿主](../crates/bore-host/src/turn/knowledge.rs)准备临时资源目录和持久记忆目录，官方 Hermes 读取技能说明、执行模型循环并管理长期记忆。

**技能按需加载。** 选择某项技能后，系统提示会要求模型先用 `skill_view` 阅读说明。技能文件只在本轮开放，读取说明不会自动安装依赖或执行其中的命令。计划模式和子代理可读取已有记忆，无法通过 `memory` 修改它。执行或目标模式下可要求智能体新增、纠正和删除记忆。记忆在下一轮重新载入。请勿保存密码或 API 密钥。

**技能对话里的文件交付。** 在独立技能对话中，回复通过 Markdown 链接或图片明确引用的 `sandbox:/` 文件，会由 [Rust 成果保存服务](../crates/bore-server/src/library/deliverables.rs)从本轮返回的文件中提取并写入资料空间。同一消息中重复出现的文件只保存一份。代码块中的示例链接不会触发保存。

**会话检索由 Rust 服务执行。** [会话检索模块](../crates/bore-server/src/recall.rs)按登录用户校验项目或技能的所有权，以普通文本查找用户和助手的可见消息。它跳过当前会话、已删除记录、隐藏消息、推理块、工具参数和结果。查询最多 120 个字符，默认返回 5 个会话，最多 10 个，每个会话提供最多 3 段匹配的摘录，每段最多 360 个字符。检索本身无需向量服务或额外模型调用，命中的摘录会作为工具结果进入当前对话。

**删除会话和删除记忆分别生效。** 删除旧会话后，后续检索不会再命中它。单独写入长期记忆的事实仍然保留。需要同时清除时，先在执行模式要求删除对应记忆，再删除会话。

### 在两个项目中验收

1. 在云项目 A 选择一个已启用的技能，请它先阅读说明，概述用途。查看 `skill_view` 的工具记录。
2. 在执行模式说「请把先写结论记为个人偏好。仅为这个项目记住超时阈值是 30 分钟」。确认记忆写入成功。另发一句「本周复盘编号是 晴空407，只作为本轮资料」。
3. 在 A 新建会话，询问报告格式和超时阈值。再请它用 `session_search` 检索「晴空407」，检查返回的会话标题和摘录。
4. 在同一账号的云项目 B 再试。个人偏好仍可用，项目 A 的阈值和历史不应出现在 B 的记忆与检索结果中。换一个账号重复验证，个人偏好也应隔离。

### 已有部署

备份 MongoDB 和各用户工作卷，按照[升级步骤](deployment.md#从旧版执行器升级)重建 Web 和沙盒。云电脑的 `HERMES_HOME` 位于当前用户卷的 `~/.hermes`。个人偏好写在 `memories/USER.md`，项目约定写在 `memories/projects/<项目标识的 SHA-256>/MEMORY.md`。同一账号的项目共享容器和系统用户，项目记忆按工具和提示词划分，运行 Shell 的代码仍有该账号的文件访问权限。

首次允许写入记忆的会话会尝试导入该项目的旧 `MEMORY.md` 和 `USER.md`。两者都只导入当前项目。旧文件保留，Hermes 拒绝的条目可从原文件核对。导入标记防止被遗忘的条目在下一轮重新出现。

在本地 `.env.bore-local` 或常规部署 `.env` 设置 `AI_MEMORY_ENABLED=0` 并重新创建 Web 容器，可停用记忆加载、写入、旧记忆导入与会话检索。默认值为 `1`。停用会保留已有记忆、正常聊天历史和技能。

## 对外 HTTP 接口

网页的云电脑项目已经使用 Hermes。`HERMES_API_ORIGIN` 与 `HERMES_API_KEY` 只用于给外部客户端另接一台独立的 Hermes HTTP 服务。常规使用可留空。

| 入口 | 默认路由 | 开启独立网关后 |
| --- | --- | --- |
| `/api/v2/chat/completions` | 网页工作台 | 不变 |
| `/api/v1/models`、`/api/v1/chat/completions` | Bore 文本接口 | 不变 |
| `/v1/models`、`/v1/chat/completions` | Bore 文本接口 | Hermes |
| `/v1/responses`、`/v1/runs` | 未启用 | Hermes |
| `/api/sessions`、`/api/jobs` | 未启用 | Hermes |

### 验证默认路径

使用测试账号和空项目。在运行 Web 的主机设置 `BORE_TOKEN` 与 `PROJECT_TOKEN`。前者是 Bore 登录凭据，后者标识该账号可以访问的项目。模型服务的 API Key 不能代替这两者。

```sh
BORE_URL=http://127.0.0.1:18367
curl -fsS -H "Authorization: Bearer $BORE_TOKEN" "$BORE_URL/v1/models"
curl -fsSN "$BORE_URL/v1/chat/completions" \
  -H "Authorization: Bearer $BORE_TOKEN" \
  -H "X-Project-Token: $PROJECT_TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"model":"gpt-6.1-sol","stream":true,"messages":[{"role":"user","content":"你好"}]}'
```

将模型 ID 换成第一步返回的可用模型。流式输出应包含 `chat.completion.chunk` 和 `[DONE]`。去掉 `stream` 可测试普通 JSON。默认路径由调用方传入文本历史，最后一条必须是非空用户消息。

### 按需启用独立网关

1. 参照 [Hermes API Server](https://github.com/NousResearch/hermes-agent/blob/main/apps/docs/content/en/user-guide/features/api-server.md) 在独立进程中配置模型，设置 `API_SERVER_ENABLED=true` 与随机生成的 `API_SERVER_KEY`，启动 `hermes gateway run`。
2. 在 Bore 服务端填写 `HERMES_API_ORIGIN` 与 `HERMES_API_KEY`。源站只含协议、主机和端口，例如同机进程用 `http://127.0.0.1:8642`。非回环地址使用 HTTPS。密钥与 Hermes 端一致。
3. 重启 Web。常规 Compose 读取 `.env`。本地联调的 `compose.local.yaml` 只转入列出的变量，需在 `web.environment` 中另行映射这两项。容器回环地址无法直接访问宿主机进程。
4. 使用受信任的服务端客户端执行下列检查。先查询能力，再创建一次测试响应。

```sh
curl -fsS "$BORE_URL/v1/capabilities" -H "Authorization: Bearer $HERMES_API_KEY"
curl -fsSN "$BORE_URL/v1/responses" \
  -H "Authorization: Bearer $HERMES_API_KEY" \
  -H 'Content-Type: application/json' \
  -d '{"input":"你好","stream":true}'
```

> **权限边界**　原生密钥代表整个 Hermes 实例。只向受信任的服务端调用方提供。不要下发给网页用户或写进 `NEXT_PUBLIC_*`。原生工作目录、会话、任务和 Python 插件由 Hermes 管理，Bore 不会自动迁移或同步项目文件。

### 网关验收与回退

| 检查 | 预期 |
| --- | --- |
| 从网页打开原项目 | 仍可预览该项目的已有文件 |
| 原生请求使用错误密钥 | 返回 401 |
| 请求未列入白名单的原生路径 | 返回 404 |
| 使用上一个响应的 ID 续接 | 在上游支持时由 Hermes 处理 `previous_response_id` |
| 网关配置错误或无法访问 | 客户端看到错误，避免切换到另一套执行环境 |

回退时清空 Bore 端的两个网关变量并重新创建 Web 容器，再验证默认路径。已有原生会话保留在独立实例中。云电脑里的 Hermes 继续运行。

Rust 网关的[白名单和测试](../crates/bore-server/src/hermes.rs)按请求方法与路径限制转发。云电脑运行时的入口与测试位于 [projects/hermes-runtime](../projects/hermes-runtime/)。
