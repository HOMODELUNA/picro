# 模型与 Provider

> 属于 [picro 规格](README.md)。覆盖第 6 节。

## 6. 模型与 Provider

### 6.1 模型解析

模型集合只来自 `models.json`（见 5.4）。启动时的选择顺序与 pi 一致：

1. `--model`。
2. `settings.defaultModel`（可配 `settings.defaultProvider`）。
3. 自动选择：如果只有一个可用模型，直接使用。
4. 多个可用模型且没有显式选择时，返回配置错误，列出候选并提示使用 `--model`。pi 在完整模型目录下会继续自动选择。picro 只有 `models.json`，缺少足够的排序信息，因此不猜测。

`--model` 的匹配顺序：

1. 拆出可选的 `:<thinking>` 后缀。
2. `provider/id` 精确匹配。
3. 不含 provider 时，按 ID 精确匹配。多个 provider 命中时，优先有凭证的 provider。否则返回错误，要求给出 `--provider`。
4. 模糊匹配：ID 或名称不区分大小写包含查询串。多个命中时返回错误，并列出候选。

`--models` / `enabledModels` 在 `models.json` 的结果上再做过滤，支持 glob 与 `provider/id`。过滤后为空时返回配置错误。

`--list-models` 输出每行 `provider/id`，可附加 `(name)`。可选参数为不区分大小写的搜索串，匹配 `provider/id`、ID 或名称。

`--mode json` 下输出单行 JSON 数组（picro 扩展，pi 无此格式）。每个元素包含 `provider`、`id`、`name`、`api`、`baseUrl`、`reasoning`、`contextWindow`、`maxTokens`、`input` 和 `cost`。不输出 API key 与 headers。诊断信息只写 stderr，stdout 只有该数组。

### 6.2 模型来源与合并

唯一来源是 `<agent-dir>/models.json`：

1. 读取 `providers`。
2. 为每个 provider 解析默认值：`openai` → `https://api.openai.com/v1` + `openai-completions`。其他 provider 必须显式给出 `baseUrl`。`api` 可以在 provider 级或 model 级给出。
3. 跳过 `api` 为 `anthropic-messages` 的 provider 或 model，并警告一次。
4. 展开剩余 `models[]`。同一 provider 内重复 ID 时，后者覆盖前者并警告。
5. 应用 `modelOverrides`。未知 ID 警告后忽略。
6. 应用 `--models`/`enabledModels` 过滤。
7. 应用 CLI 的 `--provider`、`--model`、`--api-key`。

不读取内置目录，不读取或写入 `models-store.json`，不访问 pi.dev。picro 接受 `PI_OFFLINE`/`--offline`，但没有实际效果。

对 provider 的 `api`，v1 只处理：

```text
openai-completions
```

picro 在模型配置解析阶段忽略 `anthropic-messages` 的 provider 或 model，仅警告一次。如果忽略后没有可用模型，picro 按“没有模型”返回配置错误。`api` 为其他值（如 `openai-responses`、`google-generative-ai`）时，仍然返回错误。

实现顺序：v1.0 只交付 `openai-completions`。6.3 是 v1.1 的 Anthropic 规格，6.4 是 v1 的 OpenAI 规格。

### 6.3 Anthropic Messages 适配（v1.1）

请求：

```text
POST {baseUrl}/v1/messages
x-api-key: <key>
anthropic-version: 2023-06-01
content-type: application/json
```

请求体：

```json
{
  "model": "<model.id>",
  "max_tokens": 16384,
  "system": "<system text or blocks>",
  "messages": [ ... ],
  "tools": [{ "name": "read", "description": "...", "input_schema": { ... } }],
  "stream": true
}
```

- 系统提示词放在顶层 `system`。
- `user` 文本块。包含图片时 v1 返回错误。
- `assistant` 的 text、thinking、tool_use 块按原顺序回放。thinking 块必须保留 `signature`。
- `toolResult` 转为 `user` 消息中的 `tool_result` 块。同一轮多个结果必须放进同一条 user 消息。
- `max_tokens` 取模型 `maxTokens`。thinking 启用时 `max_tokens` 必须大于 `budget_tokens`。
- 不发送 `temperature`，除非 `samplingParams` 明确给出。

流事件：

```text
message_start
content_block_start  (text | thinking | tool_use)
content_block_delta  (text_delta | thinking_delta | input_json_delta)
content_block_stop
message_delta        (stop_reason, usage)
message_stop
error
```

映射：

| Anthropic | 内部事件 |
|---|---|
| `text_delta` | `TextDelta` |
| `thinking_delta` | `ThinkingDelta` |
| `input_json_delta` | `ToolCallDelta` |
| `tool_use` 开始/结束 | `ToolCallStart` / `ToolCallEnd` |
| `end_turn` | `stop` |
| `max_tokens` | `length` |
| `tool_use` | `toolUse` |
| `refusal` | `error` |

### 6.4 OpenAI Chat Completions 适配

请求：

```text
POST {baseUrl}/chat/completions
Authorization: Bearer <key>
content-type: application/json
```

请求体：

```json
{
  "model": "<model.id>",
  "messages": [ ... ],
  "tools": [{ "type": "function", "function": { "name": "read", "description": "...", "parameters": { ... } } }],
  "stream": true,
  "stream_options": { "include_usage": true },
  "max_tokens": 16384
}
```

- 系统提示词作为 `system`（或 `developer`，按 `compat.supportsDeveloperRole`）。
- assistant 的 `tool_calls` 原样回放。`content` 为空时，按 `compat.requiresNonNullAssistantContent` 发 `""` 或省略。
- `toolResult` 转为 `tool` 消息，带 `tool_call_id`。`compat.requiresToolResultName` 决定是否带 `name`。
- 按 `compat.maxTokensField` 选择 `max_tokens` 或 `max_completion_tokens`。
- `samplingParams` 的字段合并进请求体。

流解析：

- `choices[0].delta.content` → `TextDelta`。
- `delta.reasoning_content` 或 `delta.reasoning` → `ThinkingDelta`。
- `delta.tool_calls[]` → 按 `index` 聚合 `ToolCallStart`/`ToolCallDelta`/`ToolCallEnd`。
- `finish_reason` → `stop`/`length`/`toolUse`。
- 最后一个 chunk 的 `usage`。如果 provider 不支持 usage 流，picro 估算并在结束时补零。

thinking 字段按 `compat.thinkingFormat` 生成：

| 值 | 请求字段 |
|---|---|
| `openai` | `reasoning_effort` |
| `openrouter` | `reasoning: { effort }` |
| `deepseek` | `thinking: { type }` + `reasoning_effort`（若支持） |
| `qwen` | 顶层 `enable_thinking` |
| `zai` | `thinking: { type }` |

未识别或缺失时，不发送 reasoning 参数。

### 6.5 Thinking level

支持 `off`、`minimal`、`low`、`medium`、`high`、`xhigh`、`max`。

解析优先级：

1. `--thinking`。
2. `--model` 的 `:<level>` 后缀。
3. `modelThinkingLevels[provider/model]`。
4. `defaultThinkingLevel`。
5. `medium`。

必须按模型能力夹取。模型 `reasoning: false` 时强制 `off`。`thinkingLevelMap` 中值为 `null` 的级别不可用。`xhigh`/`max` 只在 map 中有字符串映射时可选。

默认预算（token）：`minimal=1024`、`low=4096`、`medium=8192`、`high=16384`。`settings.thinkingBudgets` v1 不读取。

### 6.6 流式事件（内部）

```rust
enum StreamEvent {
    Start,
    TextDelta { index: usize, delta: String },
    TextEnd { index: usize, text: String },
    ThinkingDelta { index: usize, delta: String },
    ThinkingEnd { index: usize, thinking: String, signature: Option<String> },
    ToolCallStart { index: usize, id: String, name: String },
    ToolCallDelta { index: usize, delta: String },
    ToolCallEnd { index: usize, id: String, name: String, arguments: JsonValue },
    Done { stop_reason: StopReason, usage: Usage, response_model: Option<String> },
    Error { message: String, retryable: bool },
}
```

### 6.7 重试与取消

- 自动重试：`retry.enabled` 为真时，对网络错误、HTTP 408/409/429/5xx、provider 的 overloaded 错误最多重试 `retry.maxRetries` 次。
- 退避：`baseDelayMs * 2^attempt`，上限为 `maxAgentDelayMs`。服务端 `Retry-After` 优先，但不超过上限。
- 不重试：401/403/404/422、模型不存在、参数错误。
- 取消：Esc、Ctrl+C、SIGINT 必须取消当前 HTTP 请求、停止流、终止正在运行的 bash 进程组，并保存已产生的助手文本（`stopReason: "aborted"`）。
- 重试和取消事件进入 JSON 模式，见第 12 节。

---

