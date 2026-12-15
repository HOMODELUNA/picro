# RPC 模式

> 属于 [picro 规格](README.md)。覆盖第 18 节。
> 参考实现：pi 1.10.0 `docs/rpc.md`。

## 18. RPC 模式

RPC 模式让宿主进程以子进程方式驱动 picro。宿主进程包括 IDE、脚本和其他语言的客户端。调用约定：**stdin 收 JSONL 命令，stdout 发 JSONL 记录，stderr 放诊断**。不引入 socket、端口或鉴权。

```bash
picro --mode rpc [--provider <id> --model <id>] [--no-session] [--session-dir <path>]
```

启动参数与交互模式一致，包括 `--agent-dir`、`--session`、`--name`、`--tools`。`--mode rpc` 不接受位置参数与 `--print`（见 4.6）。

### 18.1 传输与帧

- stdout 的**每一行**必须是一个完整 JSON 对象，以 LF（`\n`）结尾，写完立即 flush。stderr 只放诊断。
- 读取命令时只按 `\n` 分帧。picro 忽略行尾的 `\r`。`U+2028`、`U+2029` 属于数据，不是分隔符，可以出现在 JSON 字符串内。
- picro 忽略空行，不产生响应。
- 单行上限 16 MiB。超限时 picro 丢弃该行并返回一条 `parse` 错误响应，进程继续运行。
- 非 UTF-8 行同样返回 `parse` 错误。
- stdin 结束（EOF）表示客户端要求退出。picro 取消正在运行的轮次，flush stdout，退出码 0。

### 18.2 响应信封

每条命令最多产生一条响应。agent 事件的记录不带 `id`。

```json
{"id":"<回显>","type":"response","command":"<命令>","success":true,"data":{...}}
{"id":"<回显>","type":"response","command":"<命令>","success":false,"error":"..."}
```

- 客户端提供 `id`，picro 原样回显。默认情况下响应不含该字段。
- `command` 是命令的 `type`。解析失败时固定为 `"parse"`。
- `success: true` 且命令无返回数据时省略 `data`。

错误分三类，都用 `success: false`：

| 场景 | `command` | `error` |
|---|---|---|
| JSON 无法解析 / 缺少 `type` / 行超限 | `parse` | `Failed to parse command: ...` |
| 命令名未知 | 原命令名 | `Unknown command: <name>` |
| 命令名已知但 picro 不支持 | 原命令名 | 说明原因（见 18.3） |

### 18.3 命令

#### 18.3.1 提示词与轮次

| 命令 | 说明 |
|---|---|
| `prompt` | `{message, images?, streamingBehavior?}`。空闲时开始一轮并立即发出响应。运行中必须带 `streamingBehavior` |
| `follow_up` | `{message}`。排队，等当前轮结束后自动执行 |
| `set_follow_up_mode` | `{mode}`：`one-at-a-time`（默认）或 `all`。picro 两种模式都按顺序逐条执行，区别仅在 `get_state.followUpMode` 的回报值 |
| `abort` | 取消当前轮。之后仍可继续接受 `prompt` |
| `new_session` | 在当前工作目录新建会话 |

`prompt` 的响应语义：`success: true` 只表示**已接受或已入队**。随后的事件流才是执行结果。执行中的失败不产生第二条响应。

`streamingBehavior`：

- `"followUp"`：入队，等本轮结束（等价于 `follow_up`）。
- `"steer"`：**不接受**。picro 的 agent 循环没有轮内注入点，返回 `success: false` 并提示改用 `followUp`。

运行中缺少 `streamingBehavior` 时返回 `success: false`。

`images` 非空时返回 `success: false`（picro 不支持图片输入）。

#### 18.3.2 状态

| 命令 | 返回 |
|---|---|
| `get_state` | `model`、`thinkingLevel`、`isStreaming`、`isCompacting`、`followUpMode`、`autoCompactionEnabled`、`sessionId`、`sessionFile`（内存会话省略）、`sessionName`（未命名省略）、`messageCount`、`pendingMessageCount` |
| `get_messages` | `{messages}`，pi 的 `AgentMessage` 形状；跳过 `system` 条目 |
| `get_last_assistant_text` | `{text}`，没有助手消息时为 `null` |
| `get_commands` | `{commands}`：prompt templates（`source: "prompt"`）与 skills（`source: "skill"`）。内置 slash 命令只属于交互模式，不列出 |

运行中可以查询 `get_state`：返回本轮开始前的快照，其 `isStreaming` 为 `true`。

#### 18.3.3 模型与 thinking

| 命令 | 说明 |
|---|---|
| `set_model` | `{provider, modelId}`；响应是本轮生效的 model 对象。未知模型返回 `success: false` 且状态不变 |
| `cycle_model` | 在 `--models`/`enabledModels` 过滤后的列表里前进一个，环绕 |
| `get_available_models` | `{models}`，元素与 `--list-models --mode json` 相同 |
| `set_thinking_level` | `{level}`：返回 `{level, requested}`。模型能力裁剪时两者不同 |
| `cycle_thinking_level` | 前进一个模型实际支持的级别 |
| `get_available_thinking_levels` | `{levels, current}` |

切换模型写入会话的 `model_change` 条目。修改 thinking 写入 `thinking_level_change`。两种操作都同步 `PI_PROVIDER`/`PI_MODEL`/`PI_REASONING_LEVEL` 的注入值。

#### 18.3.4 会话

| 命令 | 说明 |
|---|---|
| `switch_session` | `{sessionPath}`：绝对路径，或当前工作目录下的会话 id/路径后缀。成功后发 `session` 头记录，并按顺序重放历史 `message_start`/`message_end` |
| `get_session_stats` | `{sessionId, sessionFile?, sessionName?, userMessages, assistantMessages, toolCalls, toolResults, totalMessages, tokens{...}, cost, contextUsage{tokens, contextWindow, percent}}` |
| `set_session_name` | `{name}`：`name` 会 trim，空名返回错误。名字写入 `session_info` 条目 |

会话切换失败（不存在、不可读、已经在用）不会破坏当前会话。

#### 18.3.5 压缩与重试

| 命令 | 说明 |
|---|---|
| `compact` | `{customInstructions?}`：手动压缩。返回 `{summary, firstKeptEntryId, tokensBefore, estimatedTokensAfter, usage}`。没有可压缩内容时返回 `success: false, error: "nothing to compact"` |
| `set_auto_compaction` | `{enabled}`：每轮结束后是否按阈值自动压缩 |
| `set_auto_retry` | `{enabled}`：是否对瞬时错误自动重试 |
| `abort_retry` | 取消当前轮的退避等待。当前没有退避等待时，等价于 `abort` |

自动压缩在轮次结束、队列为空时检查一次，理由为 `"threshold"`，并发出同一组 `compaction_*` 事件。

压缩期间不读取命令（客户端应等待 `compaction_end`）。

#### 18.3.6 `bash`

`{command, excludeFromContext?}` 在会话工作目录执行 shell 命令：

- 与 `!command` 同一实现：不注入 `PI_*`，保留完整未截断输出。
- 先发一条 `bash_execution_update {id, delta}`。`delta` 是**完整输出**，picro 不做增量分块。
- 响应为 `{output, exitCode, cancelled, truncated: false}`。取消时 `exitCode` 为 `null`。
- 未设置 `excludeFromContext` 时，输出以 `!command` 的格式写入会话，并在**下一次** `prompt` 时进入模型上下文。
- 执行期间唯一接受的命令是 `abort_bash`。其他命令返回 `success: false`（`... cannot run while a bash command is running`）。

#### 18.3.7 明确不支持

以下命令返回 `success: false` 并说明原因，不是 `Unknown command`：

| 命令 | 原因 |
|---|---|
| `steer`、`set_steering_mode` | 没有轮内注入点 |
| `fork`、`clone`、`get_fork_messages`、`get_entries`、`get_tree` | 只读会话最后叶子，不暴露分支 |
| `export_html` | 无 HTML 导出 |
| `extension_ui_response` | 无扩展系统，不会有待响应的 UI 请求 |

### 18.4 事件

事件沿用 12.2 的字段与顺序，RPC 额外定义：

| 事件 | 说明 |
|---|---|
| `bash_execution_update` | `{id, delta}`，RPC `bash` 命令的输出 |
| `queue_update` | `{steering, followUp}`，队列变化时发出；`steering` 恒为空数组 |
| `compaction_start` / `compaction_end` | `reason` 为 `manual`/`threshold`/`overflow`；`compaction_end` 带 `result` 或 `errorMessage`、`aborted`、`willRetry` |
| `session` | 启动与 `switch_session` 之后的会话头记录（picro 扩展，与 `--mode json` 一致） |

轮次事件顺序：

```text
session
(prompt 响应)
agent_start
turn_start
message_start (user) / message_end (user)
message_start (assistant) / message_update … / message_end (assistant)
tool_execution_start / tool_execution_end
message_start (toolResult) / message_end (toolResult)
turn_end
agent_end
agent_settled
```

- `agent_end` 每轮一条。`agent_settled` 在该轮及其排队的 follow-up 全部结束后才发。
- `abort` 之后仍会发一条终止的助手消息（`stopReason: "aborted"`）和 `agent_settled`，`aborted` 为 `true`。
- 自动重试沿用 `auto_retry_start`/`auto_retry_end`。

### 18.5 并发与背压

- 命令串行处理：上一轮结束前，只有 18.3.1 的 `abort`/`follow_up`/`prompt`(followUp)、`get_state` 与 `abort_bash` 可用，其余命令返回 `success: false`。
- 每条记录写完立即 flush。客户端必须持续读取 stdout。读得慢会阻塞宿主进程，picro 不做写队列重试。
- 单进程、单客户端。picro 不支持多连接或重连。

### 18.6 关闭

| 触发 | 行为 | 退出码 |
|---|---|---|
| stdin EOF | 取消运行中的轮次或 bash，flush stdout，退出 | 0 |
| `SIGTERM` | 同上 | 143 |
| `SIGHUP` | 同上 | 129 |
| `SIGINT` | 中止当前轮，进程继续运行（生命周期由客户端控制） | — |

### 18.7 与 pi 的差异

| 项目 | pi 1.10.0 | picro |
|---|---|---|
| 命令集合 | 32 条 | 24 条（8 条明确不支持，见 18.3.7） |
| `steer` | 支持轮内注入 | 不支持 |
| `bash` 输出 | 逐块 `bash_execution_update` | 单条完整输出 |
| `fork`/`tree`/`export_html` | 支持 | 不支持 |
| 扩展 UI 子协议 | 支持 | 无扩展系统 |
| 图片输入 | 支持 | 不支持 |
| `session` 事件 | 不发 | 发（与 `--mode json` 一致） |
