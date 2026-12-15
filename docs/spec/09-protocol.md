# JSON 协议与错误处理

> 属于 [picro 规格](README.md)。覆盖第 12、13 节。

## 12. JSON 模式协议

stdout 只写 JSONL，诊断写 stderr。每个记录一行，以 LF 结尾。禁止使用 Node readline 风格的行分隔符。

### 12.1 顺序

```text
session header
agent_start
turn_start
message_start (user)
message_end (user)
message_start (assistant)
message_update ...
message_end (assistant)
tool_execution_start/end ...
turn_end
...
agent_end
agent_settled
```

### 12.2 事件

| 事件 | 字段 |
|---|---|
| `session` | 会话 header，仅第一条 |
| `agent_start` | 无 |
| `turn_start` | 无 |
| `message_start` | `message` |
| `message_update` | `usage`, `assistantMessageEvent` |
| `message_end` | `message` |
| `tool_execution_start` | `toolCallId`, `toolName`, `args` |
| `tool_execution_update` | `toolCallId`, `toolName`, `args`, `partialResult`（可选） |
| `tool_execution_end` | `toolCallId`, `toolName`, `result`, `isError`, `durationMs` |
| `turn_end` | `message`, `toolResults` |
| `agent_end` | `messages`, `willRetry` |
| `agent_settled` | `aborted` |
| `model_change` | `provider`, `modelId` |
| `thinking_level_changed` | `level` |
| `compaction_start` | `reason`: `manual`/`threshold`/`overflow` |
| `compaction_end` | `reason`, `result`/`aborted`/`errorMessage`, `willRetry` |
| `auto_retry_start` | `attempt`, `maxAttempts`, `delayMs`, `errorMessage` |
| `auto_retry_end` | `success`, `attempt`, `finalError`（失败时） |
| `session_info_changed` | `name` |
| `entry_appended` | `entry`（v1 只用于 `session_info`/`model_change`/`thinking_level_change`） |

`message_update.assistantMessageEvent` 的类型与字段：

```text
start
text_start {contentIndex}
text_delta {contentIndex, delta}
text_end {contentIndex, content}
thinking_start {contentIndex}
thinking_delta {contentIndex, delta}
thinking_end {contentIndex, content}
toolcall_start {contentIndex, id, toolName}
toolcall_delta {contentIndex, delta}
toolcall_end {contentIndex, toolCall}
done {reason, message}
error {reason, error}
```

`message_update` 不携带累计 `message`/`partial`。消费方用 `message_end` 作为权威结果。

工具执行并行时，`tool_execution_*` 事件可能交错。`turn_end.toolResults` 按 `toolCall` 顺序排列。

### 12.3 退出

- 成功：最后一条 `agent_settled` 后退出 0。
- 失败：仍然输出事件，最终 `agent_end` 的 assistant 消息 `stopReason: "error"`，退出 1。
- 中止：`agent_settled.aborted = true`，退出 130（SIGINT）。

---

## 13. 错误处理

### 13.1 分类

| 类别 | 示例 | 退出码 | 行为 |
|---|---|---|---|
| 用法 | 未知参数、冲突参数 | 1 | 打印 usage 摘要 |
| 配置 | JSON 解析失败、未知 API、无凭证 | 2 | 指出文件与字段路径 |
| 模型 | 无法解析、provider 不匹配 | 2 | 列出可用候选 |
| 网络 | 连接失败、超时 | 1 | 重试后返回错误 |
| Provider | 4xx/5xx、流错误 | 1 | 保存错误消息到 assistant `errorMessage` |
| 工具 | 文件不存在、编辑不匹配 | 0（回合继续） | 作为 `isError` toolResult 交给模型 |
| 会话 | 文件锁冲突、损坏 | 2 | 不覆盖文件 |

### 13.2 消息格式

stderr：

```text
picro: <category>: <message>
```

配置错误附加 `at <file>:<json-pointer>`。Provider 错误正文截断到 4 KB，并去掉请求头中的凭证。

### 13.3 RPC 模式的错误

RPC 模式不通过退出码报告单条命令的失败，而是用响应信封（见 18.2）：

| 场景 | `command` | 示例 |
|---|---|---|
| 命令不是合法 JSON、缺少 `type`、行超限 | `parse` | `{"command":"parse","success":false,"error":"Failed to parse command: ..."}` |
| 命令名未知 | 原命令名 | `{"command":"nonsense","success":false,"error":"Unknown command: nonsense"}` |
| 命令已知但 picro 不支持 | 原命令名 | `{"command":"fork","success":false,"error":"picro only reads the last leaf of a session and cannot fork"}` |
| 宿主忙（轮次或 `bash` 运行中） | 原命令名 | `{"command":"set_model","success":false,"error":"`set_model` cannot run while the agent is running"}` |

进程级错误（配置无法解析、模型无法解析、凭证缺失）仍在启动阶段以退出码 2 结束，诊断写 stderr。

### 13.4 日志

v1 不写日志文件。`PICRO_LOG=debug` 时把请求摘要（不含 key、不含完整消息体）写到 stderr。

---

