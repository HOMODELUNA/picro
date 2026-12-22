# 会话

> 属于 [picro 规格](README.md)。覆盖第 10 节。

## 10. 会话

### 10.1 文件与命名

```text
<session-dir>/<ISO8601 with ':' and '.' replaced by '-'>_<session-id>.jsonl
```

- 默认 `<session-dir>` = `<agent-dir>/sessions/<encoded-cwd>/`。
- `session-id` 默认 UUIDv7。用户提供的 ID 必须匹配 `^[A-Za-z0-9](?:[A-Za-z0-9._-]*[A-Za-z0-9])?$`。
- 每个 entry 一行 JSON，LF 结尾。

### 10.2 Header

```json
{"type":"session","version":3,"id":"uuid","timestamp":"2026-01-01T00:00:00.000Z","cwd":"/path"}
```

可选 `parentSession`。v1 不写 `parentSession`，但读取时必须接受。

### 10.3 条目

v1 必须读写：

- `message`：`user`、`assistant`、`toolResult`、`system`。
- `model_change`、`thinking_level_change`
- `usage`
- `compaction`
- `session_info`

v1 必须读取并容忍、但不生成：

- `custom`、`custom_message`（作为上下文时转为 user 消息）
- `branch_summary`（作为上下文时转为 user 风格的摘要消息）
- `label`（忽略）
- `context_edit`（应用 `replacement`/`null` 到目标 entry）
- 未知 `type`（忽略并警告一次）

所有条目（header 除外）必须带 `id`、`parentId`、`timestamp`（ISO 8601）。`id` 是 8 位十六进制，冲突时回退到完整 UUID。

### 10.4 消息形状

```json
{"role":"user","content":"Hello","timestamp":1733234401000}
{"role":"assistant","content":[{"type":"text","text":"Hi"}],"api":"openai-completions","provider":"openai","model":"gpt-5.1","usage":{"input":10,"output":2,"cacheRead":0,"cacheWrite":0,"totalTokens":12,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},"stopReason":"stop","timestamp":1733234402000}
{"role":"toolResult","toolCallId":"call_1","toolName":"bash","content":[{"type":"text","text":"ok"}],"isError":false,"timestamp":1733234403000}
```

助手消息必须写入：`api`、`provider`、`model`、`usage`、`stopReason`、`timestamp`。可选：`thinkingLevel`、`responseModel`、`errorMessage`。

系统消息：

```json
{"role":"system","content":"","sections":{"preamble":"...","tools":"<tools>...</tools>"},"toolsAdded":[{"name":"read","description":"...","parameters":{}}],"timestamp":1733234400000}
```

- 会话第一次请求前写入一条完整 system 消息（所有 section + 全部工具声明）。
- 后续 section 变化写增量 system 消息：`sections` 只含变化的键，删除用 `null`。
- 工具变化写 `toolsAdded`/`toolsRemoved`。

### 10.5 上下文构建

从当前叶子沿 `parentId` 回溯到根：

1. 收集路径上的全部条目。
2. 若路径上有 `compaction`，取最新一条：
   - 先放该 `compaction` 条目。
   - 保留 `firstKeptEntryId` 到该 compaction 之间的非 system 条目。
   - 保留 compaction 之后的条目。
3. 应用最新的、以目标条目为对象的 `context_edit`。`replacement: null` 表示从上下文移除。
4. 转换：
   - `message` → 原消息。
   - `compaction` → system checkpoint（若有 `systemMessage`）+ `compactionSummary` user 消息。
   - `branch_summary` → user 风格的 `[Branch summary] ...` 消息。
   - `custom_message` → user 消息。
   - `usage`、`custom` → 不进入上下文。
5. 忽略 `stopReason: "pending"` 的助手消息。

当前叶子 = 文件最后一条带 `id` 的条目。读取 pi 的分支会话时，只走最后叶子的路径。picro 不提供分支 UI。

### 10.6 写入

- 追加写：打开 `O_APPEND`，每条 entry 一次 `write_all`。
- 新会话启动时不落盘：header、system prompt、model/thinking 变更、名称等 setup 条目只留在内存，直到第一条对话消息（`user` 或 `assistant`）到来时才创建文件并把这些条目一次性写入（与 pi 的 `_hasConversation` 规则一致）。因此空跑一次 TUI（进入后不输入就退出）不产生会话文件，也就不会打印恢复提示；`--session`/`--session-id` 指定了尚不存在的路径/ID 时同样如此。`--no-session` 永不落盘。
- 已存在的文件：只追加。
- 崩溃恢复：忽略最后一行不完整 JSON。不要重写文件。
- 并发：对同一会话文件使用独占文件锁（`flock`/`fs2`）。第二个进程必须返回错误并退出，避免交错写。
- `/name` 写 `session_info`。
- 模型切换写 `model_change`。thinking 变化写 `thinking_level_change`。

### 10.7 会话选择

- `--continue`：当前 cwd 的 session 目录中 mtime 最新的 `.jsonl`。
- `--session <path>`：相对路径按 cwd 解析。不存在则创建。
- `--session <id>`：在当前 cwd 的目录中按 ID 完整或部分匹配。多处匹配时返回错误，并列出候选。
- `--session-id`：直接创建或打开。
- 交互 `/resume`：列出当前 cwd 的会话，显示时间、名称或首条用户消息、消息数。用户输入序号选择。

### 10.8 压缩（compaction）

触发条件：

```text
estimated_context_tokens > contextWindow - compaction.reserveTokens
```

手动：`/compact [instructions]`。

流程：

1. 从当前上下文尾部向前累计 token，保留最近 `keepRecentTokens` 的消息。找到 cut point。
2. 收集需要摘要的消息，从上一个 compaction 的 `firstKeptEntryId`（若有）开始。
3. 调用当前模型生成结构化摘要。如果已有旧摘要，使用“更新摘要”提示。
4. 追加 `compaction` entry：

```json
{
  "type": "compaction",
  "id": "f6g7h8i9",
  "parentId": "...",
  "timestamp": "...",
  "summary": "...",
  "firstKeptEntryId": "...",
  "tokensBefore": 50000,
  "usage": { "...": "..." },
  "details": { "readFiles": [], "modifiedFiles": [] }
}
```

5. 重建上下文。摘要生成请求的 usage 计入会话统计。

摘要提示词与 pi 1.10.0 的 `SUMMARIZATION_PROMPT` 保持兼容（`## Goal`、`## Constraints & Preferences`、`## Progress`、`## Key Decisions`、`## Next Steps`、`## Critical Context`）。压缩失败时不写 entry，保留原上下文，向用户显示错误。

### 10.9 Usage 统计

- 每次 assistant 响应的 usage 累加到会话总计。
- `/session` 显示：会话文件、ID、消息数、输入/输出/cache token、总费用。
- 费用按模型 `cost` 计算。未知模型的费用计 0。

---

