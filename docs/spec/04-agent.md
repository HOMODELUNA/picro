# Agent 循环

> 属于 [picro 规格](README.md)。覆盖第 7 节。

## 7. Agent 循环

### 7.1 一轮（turn）

```text
1. 把用户消息追加到当前分支，写 session entry。
2. 构建上下文：system prompt + 当前分支投影 + 工具声明。
3. 调用 provider，流式接收助手消息。
4. 持久化完整 assistant message。
5. 若 stopReason == toolUse：
     a. 为每个 toolCall 查找工具。未知工具生成 isError 结果。
     b. 并行执行（默认）或按工具声明串行执行。
     c. 按 toolCall 顺序追加 toolResult entries。
     d. 若需要继续，回到 2。
6. 否则结束本轮。
```

- 工具结果必须按原始 `toolCall` 顺序写入会话，即使执行完成顺序不同。
- `toolCall` 的 `arguments` 必须是合法 JSON 对象。解析失败时生成错误结果，不发送给工具。
- 不设固定轮数上限（与 pi 一致）：长任务可能需要几十轮工具调用。循环只在 provider 不再请求工具、返回错误或被取消时结束。
- assistant 消息的 `usage` 累计进会话统计。工具内部嵌套模型调用的 usage 不计入主请求。
- 达到 `compaction` 阈值时，在构建下一次请求前执行压缩（见 10.5）。

### 7.2 v1 不做的事

- 运行中排队的新用户消息（steering/follow-up）：v1 在流式期间禁用输入，Esc 中止。v1.1 再实现。
- 自动重试之外的错误恢复（如 context overflow 自动压缩后重试）列为 SHOULD。

### 7.3 Token 估算

用于上下文用量和压缩阈值，不用于计费：

```text
tokens(message) = ceil(chars / 4)
```

- system：`content` 字符数 + 各 section 字符数 + `toolsAdded` 的 JSON 序列化长度。
- user/toolResult/custom：文本字符数。图片按固定 1600 token 估算（v1 无图片）。
- assistant：text + thinking + toolCall 名称与参数 JSON 的字符数。
- 当前请求的 `usage.input` 优先于估算值。估算只用于尚未发生请求的尾部消息。

---

