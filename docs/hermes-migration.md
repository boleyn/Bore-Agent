[伯仁](../README.md) / [架构](agent-architecture.md) / Hermes 接入

# 先确定谁来执行请求

如果只需要在伯仁项目内生成文件，保留默认配置。需要原生 Responses、Runs 或 Python 插件时，再把对外入口指向独立的 Hermes Agent。网页始终使用 Bore 的项目、审批和成果事件。

![实线为默认路径，虚线为原生转发路径](images/runtime.svg)

| 入口 | 默认 Bore | 开启原生转发后 |
| --- | --- | --- |
| `/api/v2/chat/completions` | 网页工作台 | 不变 |
| `/api/v1/models`、`/api/v1/chat/completions` | Bore 文本接口 | 不变 |
| `/v1/models`、`/v1/chat/completions` | Bore 文本接口 | Hermes |
| `/v1/responses`、`/v1/runs` | 未启用 | Hermes |
| `/api/sessions`、`/api/jobs` | 未启用 | Hermes |

## 1　验证默认路径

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

## 2　按需启用原生网关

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

## 3　验收与回退

| 检查 | 预期 |
| --- | --- |
| 从网页打开原项目 | 仍可预览该项目的已有文件 |
| 原生请求使用错误密钥 | 返回 401 |
| 请求未列入白名单的原生路径 | 返回 404 |
| 使用上一个响应的 ID 续接 | 在上游支持时由 Hermes 处理 `previous_response_id` |
| 网关配置错误或无法访问 | 客户端看到错误，避免切换到另一套执行环境 |

回退时清空 Bore 端的两个 Hermes 变量并重启 Web，再验证第一步。已有原生会话保留在原实例中。

本次验证使用 [Hermes 源码版本 f3325ca7](https://github.com/NousResearch/hermes-agent/tree/f3325ca7cb4d83de562638e01afdd47b3063e464)。独立进程接入测试覆盖响应续接、Runs 事件、幂等键、会话及插件钩子，模型回复由测试服务提供。真实模型联调在 Bore 默认模式完成。完整路由以[白名单](../src/agent/gateway/hermes.ts)与[网关测试](../src/agent/gateway/hermes.test.ts)为准。
