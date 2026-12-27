[伯仁](../README.md) / [架构](agent-architecture.md) / 上下文管理

# 长对话如何继续工作

以复盘报告为例，命令可以产生几万行明细，但下一步通常只需要统计结果和几条样本。Bore 保留原始输出的读取路径，让当前请求只携带必要的内容。

## 云电脑如何使用上下文

[Rust 会话服务](../crates/bore-server/src/history/write.rs)按当前账号、项目和会话读写消息与检查点。重试时用消息编号定位原记录，保留原有顺序。[Rust 会话网关](../crates/bore-server/src/gateway/chat.rs)把本轮问题、引用、图片和已保存的历史整理为模型消息，云电脑将消息交给 Hermes `AIAgent`。每轮只在提示词中列出可用技能及摘要。模型可以通过 `skills_list` 查看目录，用 `skill_view` 读取具体说明和参考文件。选中的技能会在提示词里点名。

启用记忆时，Hermes 在每轮开始时读取个人偏好和当前项目的事实。需要查找其他对话的原话时，`session_search` 通过 [Rust 检索接口](../crates/bore-server/src/recall.rs)检索同一项目下其他会话的可见文本。它无需为每条消息建立向量索引。使用范围、删除与迁移见[技能与记忆](hermes-migration.md#技能与记忆)。

## Rust 智能体的预算如何计算

桌面、本机目录和 CLI 使用 Rust 主循环。[宿主预算函数](../crates/bore-agent/src/context.rs)先为模型输出和估算误差留出空间，再计算输入预算。下表展示 **32,768 tokens** 模型窗口的分配。

| 分区 | 计算方式 | 示例值 |
| --- | --- | ---: |
| 输出预留 | 窗口的 15% 向下取整，上限 8,192 | 4,915 |
| 安全余量 | 窗口的 5% 向下取整，下限 256 | 1,638 |
| 可用输入 | 窗口减去前两项 | 26,215 |
| 压缩目标 | 可用输入的 70% 向下取整 | 18,350 |

```mermaid
pie showData
    title 示例模型窗口的分配
    "可用输入" : 26215
    "输出预留" : 4915
    "安全余量" : 1638
```

压缩目标属于可用输入的一部分。Rust 宿主依据 UTF-8 字节数估算系统指令、工具参数和消息结构。估算与原来的分词器可能有差异。不同服务的分词和计费方式可能不同，实际用量以服务返回的数据为准。

## 每轮加载什么

1. **历史**　检查项目、环境、模型与会话内容是否匹配。匹配时重用检查点中的完整消息，校验失败时从可用历史重新构造。用户附件也参与匹配。见[历史指纹](../crates/bore-server/src/history/transcript.rs)和[会话重放](../crates/bore-server/src/gateway/chat/messages.rs)。
2. **工具**　先过滤权限，再按名称、描述、分组、参数与技能检索。常用工具可以直接调用，其他工具按需发现。检索与执行都要通过权限校验。
3. **技能**　连接本机目录时，显式选择的技能正文共享 12,000 字符预算。云电脑按需用 `skill_view` 读取。当前项目中的同名技能优先于内置技能。
4. **外部服务**　按来源检索或调用已知 MCP 工具时才建立对应连接。本轮结束后释放连接。

[宿主工具目录](../crates/bore-agent/src/catalog.rs)在本地完成词法检索。宿主直接处理 stdio 插件的定向发现，不向向量服务发送它们的工具定义。可选的[语义检索](../crates/bore-server/src/catalog.rs)通过 [Rust 模型服务](../crates/bore-server/src/models/tool_services.rs)调用向量服务。在 Web 服务端配置 `BORE_TOOL_EMBEDDINGS_URL`、`BORE_TOOL_EMBEDDINGS_MODEL` 与可选的 `BORE_TOOL_EMBEDDINGS_API_KEY`。启用前应确认服务可以接收查询和候选工具元数据。超时或服务不可用时回退到关键词检索。

## 读取资料空间的长文档

需要引用已保存的周报时，先用 `FindLibraryPages` 查找页面或文件，再用 `ReadLibraryPage` 读取正文。[读取接口](../crates/bore-server/src/library/tools/read.rs)每次最多返回 8,000 个字符。继续阅读时同时传回 `nextOffset` 和 `revision`。如果有人改动了页面，重新从头读取，避免把两版正文拼到一起。

`EditLibraryPage` 只替换能唯一定位的原文，并在保存时再次核对版本。找不到原文或存在多个匹配时，先读取上下文，把相邻句子一起作为定位依据。

## 找回长输出

```mermaid
flowchart LR
    A["工具返回"] --> B{"超出预览限制？"}
    B -->|否| C["保留完整结果"]
    B -->|是| D["归档到宿主工作区"]
    D -->|成功| E["首尾预览和读取路径"]
    D -->|失败| F["标明缺失范围"]
    E --> G["按偏移读取或搜索"]
    F --> H["检查实际文件状态"]
```

[宿主归档器](../crates/bore-host/src/workspace.rs)把长输出写入工作区内部的 `/.aistudio/context/`。命令的标准输出和错误输出分别保留前 6,000 字节预览，单路采集上限为 16 MiB。智能体会根据上下文和本轮工具数量调整工具结果长度，上限为 12,000 **字符**。使用 Read 的 `char_offset` 分段读取长行，或用 Grep 搜索归档。

在 Rust 主循环里，当历史接近预算边界时，压缩器按完整工具轮次处理，保持工具调用与结果的对应关系。超出预算的历史写入 JSONL 归档。摘要请求不携带可调用工具，摘要不可用时仍保留原始请求摘录、近期用户约束和归档路径。归档只记录历史，不授予执行权限。若命令已经写入文件但输出归档失败，应先检查文件是否存在，避免重复执行有副作用的操作。

## 验证边界

```sh
cargo test --locked -p bore-agent
cargo test --locked -p bore-host
cargo test --locked -p bore-server gateway::chat
cargo test --locked -p bore-server history::transcript
```

验证时确认大输出可以从归档读取，缺少对应调用的工具结果会被拒绝，切换模型或更改附件后不会错误复用旧历史。后台任务有独立上下文，进程中断后需要核对任务终态。桌面目录授权和网络中断必须用实际客户端另行验证。
