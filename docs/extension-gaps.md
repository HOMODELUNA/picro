# pi 扩展能力与 picro 差距

**状态：** 说明文档，非规范  
**参考基线：** pi 1.10.0  
**picro 基线：** v0.1，t18-t21 合并后  
**重点：** 自定义工具、事件 hook、命令

本文说明 pi 1.10.0 如何通过工具、extension、package、MCP 和 codemode 扩展。本文也说明 picro 在不引入 Node.js 或通用脚本运行时的前提下会产生哪些差距。

另见：

- 本地计划：`wang/old-plans/tui-pi-parity-plan.md`（已完成并归档，不随仓库提交）
- `docs/spec/README.md` 附录 C
- pi 1.10.0 源码：`/tmp/pi110-src/package`、`/tmp/pi-ai-110/package`

---

## 1. 结论

pi 的扩展能力不是“一个插件接口”，而是四层：

```text
1. 内置工具
   TypeScript ToolDefinition，编译在 pi 内

2. Extensions
   TypeScript/JavaScript 模块，运行时由 jiti 加载到 pi 进程内

3. Pi packages
   分发 extension、skills、prompts、themes 和 npm 依赖

4. MCP / codemode
   MCP 是外部工具协议。codemode 是 QuickJS 工具脚本。
```

picro 当前只有：

```text
1. 四个编译期内置工具
   read / bash / edit / write

2. 声明式资源
   skills / prompt templates / AGENTS.md / settings / models.json

3. 固定 slash 命令
   /help /model /thinking /new /resume /name /session /compact /reload /trust /skill:*

4. 内部扩展 seam
   Tool trait / Provider trait / Observer trait
```

因此：

- picro 的工具行为可以接近 pi。
- picro 的声明式 skills/prompts 可以接近 pi。
- picro **不能直接运行 pi extension**。
- picro **没有第三方自定义工具、hook、命令 API**。
- 引入 MCP 后，picro 不嵌入 Node 也能恢复外部工具能力。
- 要兼容现有 pi extension 生态，最终仍需要 Node/Bun 或等价的 TS/JS 运行时。

---

## 2. pi 的四层扩展

| 层 | 机制 | 是否执行任意代码 | 是否依赖 Node | picro 当前 |
|---|---|---|---|---|
| 内置工具 | `ToolDefinition` | 否，编译在 pi 内 | 否 | 部分：4 个工具 |
| Extension | TS/JS 模块 + `ExtensionAPI` | 是，同进程全权限 | 是 | 无 |
| Package | extension/skills/prompts/themes 分发 | 取决于内容 | 通常 npm/git | 无 |
| MCP | stdio/HTTP 协议 | 外部 server 自己决定 | 不要求 | 无，v1 明确拒绝 |
| Codemode | QuickJS 沙箱脚本 | 是，受控脚本 | 是 JS 引擎 | 无 |

---

# 3. 自定义工具差异

## 3.1 pi 如何定义工具

代码：

- `dist/core/tools/index.js`
- `dist/core/tools/read.js`
- `dist/core/agent-session.js` 的 `_refreshToolRegistry`
- `docs/extensions.md` 的 `Custom Tools`

pi 的工具不是 agent 循环里的硬编码分支，而是 `ToolDefinition`：

```text
name
label
description
parameters        JSON Schema
outputSchema      可选
execute()         执行入口
promptSnippet     系统提示 <tools> 中的一行
promptGuidelines  系统提示 <rules> 中的指导
renderCall        TUI 调用渲染
renderResult      TUI 结果渲染
defaultActive     是否默认激活
exposure          direct/model-only/codemode/deferred/hidden
executionMode     parallel/sequential
prepareArguments  参数兼容转换
constrainedSampling
```

内置工具集合：

```text
read
bash
powershell
edit
write
grep
find
ls
```

工具注册表先安装内置工具，再安装 extension 工具：

```text
_toolRegistry = new Map()
  ← 内置 ToolDefinition
  ← extension 注册的工具
  ← SDK 工具
```

同名 extension 工具会覆盖内置工具。覆盖有两种方式。第一种只替换执行逻辑，保留内置渲染器。第二种只替换渲染器，保留执行逻辑。

## 3.2 pi 自定义工具能力

### 运行时注册

```ts
pi.registerTool({
  name: "db_query",
  description: "Query the project database",
  parameters: Type.Object({ sql: Type.String() }),
  async execute(id, params, signal, onUpdate, ctx) {
    return {
      content: [{ type: "text", text: "..." }],
      details: {},
    };
  },
});
```

### 覆盖内置工具

```ts
pi.registerTool({
  name: "read",
  ...customReadDefinition,
});
```

### 动态激活

```ts
pi.registerTool({
  name: "search_tools",
  ...
  async execute() {
    pi.setActiveTools([...pi.getActiveTools(), "lookup_weather"]);
  },
});
```

### 延迟暴露

```text
exposure: "deferred"
  → tool_search 可发现
exposure: "codemode"
  → 只能从 codemode 脚本调用
exposure: "hidden"
  → 注册但模型不可见
exposure: "model-only"
  → 模型可见，其他工具不能调用
```

### 执行钩子

```text
tool_execution_start
→ tool_call        可以阻止或改写参数
→ execute()
→ tool_result      可以改写结果
→ tool_execution_end
```

### 输出和错误

- `content`：给模型的文本/图片
- `details`：给 UI/会话保存的结构化数据
- `isError`：工具失败，但回合继续
- 抛出异常也会转成 `isError` 结果
- `usage`：工具内部嵌套 LLM 调用的 usage
- `terminate`：整批工具完成后跳过自动后续请求

### 并行和文件安全

- 默认并行
- `executionMode: "sequential"` 可串行
- 文件修改通过 `withFileMutationQueue()` 共享 per-file 队列
- 支持远程操作接口，例如 SSH/container 版 read/edit/write/bash

### UI 渲染

- `renderCall`
- `renderResult`
- `renderShell`
- 工具专用摘要、diff、图片、进度
- 渲染器同时用于 TUI 和 HTML export

### codemode / 结构化输出

工具可以声明 `outputSchema` 和 `structuredContent`，供 codemode 脚本消费。没有 output schema 的工具以文本形式进入脚本。

## 3.3 picro 当前状态

代码：

- `src/tools/mod.rs`
- `src/tools/read.rs`
- `src/tools/bash.rs`
- `src/tools/edit.rs`
- `src/tools/write.rs`

picro 有：

```rust
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn summary(&self) -> &str;
    fn description(&self) -> &str;
    fn parameters(&self) -> Value;
    fn execute<'a>(&'a self, context: ToolContext, arguments: Value) -> ToolFuture<'a>;
}
```

但：

- 只有 `BUILTIN_NAMES = ["read", "bash", "edit", "write"]`
- `builtin_tools()` 返回固定的四个 `Arc<dyn Tool>`
- `ToolSet` 由编译期 `select()` 构造
- 没有外部注册入口
- 没有工具覆盖
- 没有动态 active set
- 没有 `exposure`
- 没有 `tool_search`
- 没有自定义 prompt snippet/guidelines
- 没有第三方 renderer
- 没有 `outputSchema` / codemode 互操作
- 没有远程 operations 注入
- 没有 tool 级 hook
- 没有 package 工具加载

`Tool` trait 是内部扩展点，但只对 Rust 编译期代码开放。测试可以使用 `FakeTool`，用户不能安装工具。

## 3.4 自定义工具差距表

| 能力 | pi | picro | 差距 |
|---|---|---|---|
| 运行时注册工具 | 支持 | 无 | 大 |
| 覆盖内置工具 | 支持 | 无 | 大 |
| 动态 active tools | 支持 | 无 | 大 |
| tool_search / deferred | 支持 | 无 | 大 |
| exposure 策略 | 支持 | 无 | 大 |
| promptSnippet | 支持 | 固定内置 | 中 |
| promptGuidelines | 支持 | 固定内置 | 中 |
| 自定义 JSON Schema | TypeBox/JSON Schema | 内置固定 schema | 中 |
| 参数预处理 | `prepareArguments` | 无 | 中 |
| 工具级 hook | `tool_call`/`tool_result` | 无 | 大 |
| 自定义渲染 | `renderCall/renderResult` | 固定文本 | 大 |
| 结构化输出 | `outputSchema` | 无 | 大 |
| codemode 调用 | 支持 | 无 | 大 |
| 并行/串行声明 | `executionMode` | 固定并行 | 小 |
| 跨工具文件队列 | `withFileMutationQueue` | edit/write 内部锁 | 小 |
| 远程操作 | operations 注入 | 无 | 中 |
| npm 依赖 | 支持 | 无 | 大 |
| 热加载 | `/reload` 重载 | 重启/重编译 | 大 |

---

# 4. Hook 差异

这里把 pi 的 event handler 称为 hook。

## 4.1 pi 的 hook 是真正的扩展点

代码：

- `dist/core/extensions/types.d.ts`
- `dist/core/extensions/runner.js`
- `docs/extensions.md` 的 `Events`

pi 的 `pi.on(event, handler)` 覆盖完整生命周期。

### 输入和 agent

- `input`
- `before_agent_start`
- `agent_start`
- `agent_end`
- `agent_before_settle`
- `agent_settled`
- `turn_start`
- `turn_end`
- `message_start`
- `message_update`
- `message_end`

作用：

- 拦截/转换用户输入
- 修改系统提示
- 注入消息
- 观察流式输出
- 改写 assistant message
- 请求继续一轮
- 在 settle 前决定是否继续

### 上下文和 provider

- `context`
- `context_with_system`
- `before_provider_headers`
- `before_provider_request`
- `after_provider_response`
- `provider_stream_event`

作用：

- 修改发送给模型的上下文
- 修改整个 transcript
- 增加/删除/替换 provider 请求头
- 改写 provider 请求体
- 记录每个 HTTP 响应
- 处理原始流事件

### 工具

- `tool_execution_start`
- `tool_call`
- `tool_execution_update`
- `tool_result`
- `tool_execution_end`

作用：

- 权限门禁
- 阻止危险命令
- 修改工具参数
- 改写工具结果
- 审计工具调用
- 注入 UI 更新

### Session 和 compaction

- `session_start`
- `session_info_changed`
- `session_before_switch`
- `session_before_fork`
- `session_before_compact`
- `session_compact`
- `session_compact_failed`
- `session_before_tree`
- `session_tree`
- `session_shutdown`

作用：

- 取消/定制 session 切换
- 自定义压缩摘要
- 清理资源
- 在 reload/new/resume 时重建状态

### UI 和用户交互

- `ui_prompt_start`
- `ui_prompt_end`
- `user_bash`
- `model_select`
- `thinking_level_select`
- `project_trust`
- `resources_discover`
- `mcp_servers_change`

作用：

- 拦截 `!` bash
- 观察模型切换
- 参与信任决定
- 动态提供 skills/prompts/themes
- 注册/移除 MCP server

## 4.2 pi hook 的组合语义

pi 文档明确区分：

```text
Notification      只观察，返回值忽略
In-place mutation 后续 handler 看到已修改的值
Chained transform 后续 handler 接收前一个 handler 的返回值
Gate              block/cancel/handled 会停止正常路径
Last override     最后一个决定生效
```

这意味着 hook 不是简单回调，而是可以改变 agent 行为。

典型例子：

```ts
pi.on("tool_call", async (event, ctx) => {
  if (event.toolName === "bash" && event.input.command.includes("rm -rf")) {
    const ok = await ctx.ui.confirm("Dangerous!", "Allow?");
    if (!ok) return { block: true, reason: "Blocked by user" };
  }
});
```

```ts
pi.on("session_before_compact", async (event) => {
  return {
    compaction: {
      summary: "custom summary",
      firstKeptEntryId: event.preparation.firstKeptEntryId,
      tokensBefore: event.preparation.tokensBefore,
    },
  };
});
```

## 4.3 picro 当前状态

picro 有一组内部 seam：

- `agent::Observer`
  - `turn_start`
  - `message_start`
  - `stream_event`
  - `message_end`
  - `tool_start`
  - `tool_end`
  - `turn_end`
  - `retry_start`
  - `retry_end`
- `Provider` trait
- `Tool` trait
- session projection/compaction 内部函数

但这些不是第三方 hook：

- `Observer` 只观察，不能阻止、修改或替换
- 只有 JSON 和 TUI 两个内部实现
- 没有 `on(event, handler)` 注册
- 没有事件总线
- 没有 handler 顺序/转换/短路语义
- 没有 provider 请求/响应 hook
- 没有 tool_call 阻止或参数改写
- 没有 tool_result 改写
- 没有 input 转换
- 没有 session switch/fork/compact hook
- 没有用户 bash hook
- 没有 UI prompt hook
- 没有动态资源发现 hook
- 没有 extension 状态和生命周期

picro 的 `Observer` 更像是内部渲染回调，不是 hook API。

## 4.4 Hook 差距表

| Hook | pi | picro | 影响 |
|---|---|---|---|
| input 拦截/转换 | 支持 | 无 | 第三方不能做输入路由/别名/过滤 |
| before_agent_start | 支持 | 无 | 不能注入上下文或改系统提示 |
| context/context_with_system | 支持 | 无 | 不能动态改发送给模型的消息 |
| provider headers/request | 支持 | 无 | 不能做网关、代理、审计、请求改写 |
| provider response/stream | 支持 | 无 | 不能观察原始响应或流 |
| tool_call 阻止/改参 | 支持 | 无 | 不能做 permission gate |
| tool_result 改写 | 支持 | 无 | 不能统一脱敏/截断/审计 |
| turn_end 继续一轮 | 支持 | 无 | 不能做自定义自动循环 |
| session before switch/fork | 支持 | 无 | 不能阻止/定制 session 切换 |
| compaction hook | 支持 | 无 | 不能自定义压缩策略 |
| user_bash hook | 支持 | 无 | 不能拦截 `!` 命令 |
| UI prompt hook | 支持 | 无 | 第三方不能感知对话框状态 |
| resources_discover | 支持 | 无 | 不能动态提供 skills/prompts/themes |
| project_trust hook | 支持 | 无 | 第三方不能参与信任决定 |
| MCP server 变更 | 支持 | 无 | 不能动态注册 MCP |
| 热重载生命周期 | 支持 | 无 | 状态迁移和清理困难 |

## 4.5 没有 hook 会失去什么

最典型的能力缺口：

- 危险命令确认
- 路径保护
- git checkpoint
- 统一审计日志
- 凭证/敏感信息脱敏
- 自定义 provider 代理和网关
- 自定义 compaction
- 自定义上下文注入
- 输入别名和路由
- 自动 follow-up
- 观察/恢复中断

这些能力很难靠“内置工具”替代，因为它们要在 agent、provider、tool 和 session 之间横切。

---

# 5. 命令差异

## 5.1 pi 命令模型

代码：

- `dist/core/extensions/types.d.ts` 的 `RegisteredCommand`
- `docs/extensions.md` 的 `pi.registerCommand`
- `docs/extensions.md` 的 `pi.getCommands`

pi extension 可以注册：

```ts
pi.registerCommand("deploy", {
  description: "Deploy to an environment",
  getArgumentCompletions: (prefix) => [...],
  handler: async (args, ctx) => {
    await ctx.waitForIdle();
    ctx.ui.notify("...", "info");
  },
});
```

命令结构：

```text
name
description
handler
getArgumentCompletions
sourceInfo
```

能力：

- 运行时注册
- 参数补全
- 重名命令保留多个，并加 `/review:1`、`/review:2` 后缀
- `pi.getCommands()` 返回 extension/prompt/skill 命令及来源
- `ctx` 支持：
  - `waitForIdle`
  - `newSession`
  - `fork`
  - `switchSession`
  - `navigateTree`
  - `reload`
  - `getSystemPromptOptions`
  - UI 交互
- 命令可以触发 agent 运行、切换模型、修改 session
- 命令和 prompt templates/skills 共用 slash 入口，但来源不同

### 命令之外的交互扩展

pi 还支持：

- `registerShortcut`
- `registerFlag`
- `registerMessageRenderer`
- `registerMarkdownTransformer`
- `registerEntryRenderer`
- `registerToolRenderer`
- `addAutocompleteProvider`
- `setEditorComponent`

因此 extension 可以增加：

- `/deploy`
- `Ctrl+X`
- `--my-flag`
- 自定义补全
- 自定义消息块

## 5.2 picro 当前状态

代码：

- `src/tui/commands.rs`
- `src/cli.rs`
- `src/tui/actions.rs`

picro 当前命令是固定集合：

```text
/help
/model [pattern]
/thinking <level>
/new
/resume
/name <name>
/session
/compact [instructions]
/reload
/trust
/skill:<name> [args]
/quit
/exit
```

`Command` 是 Rust enum，`COMMANDS` 是静态表。动态补全只支持：

- skills
- prompt templates

picro 没有：

- 第三方命令注册
- 命令 handler API
- 命令参数补全 API
- 命令来源/provenance
- 重名命令后缀
- 运行时快捷键注册
- 运行时 CLI flag 注册
- 自定义 message renderer
- 自定义 markdown transformer
- 自定义 entry renderer
- 自定义 tool renderer
- 自定义 autocomplete provider
- 自定义 editor
- 命令触发的 session 操作 API

当前 CLI 明确拒绝这些 extension 参数：

```text
-e / --extension
-ne / --no-extensions
```

`install`、`remove`、`update`、`config`、`mcp` picro 也明确拒绝这些 package/MCP 命令。

## 5.3 命令差距表

| 能力 | pi | picro | 差距 |
|---|---|---|---|
| 运行时注册 slash 命令 | 支持 | 无 | 大 |
| 命令参数补全 | 支持 | 仅模板/skill | 中 |
| 命令 handler 运行 agent | 支持 | 无 | 大 |
| 命令来源/provenance | 支持 | 无 | 中 |
| 重名命令后缀 | 支持 | 无 | 小 |
| 运行时快捷键 | 支持 | 无 | 大 |
| 运行时 CLI flag | 支持 | 无 | 大 |
| 自定义 message renderer | 支持 | 无 | 大 |
| 自定义 markdown transformer | 支持 | 无 | 大 |
| 自定义 entry renderer | 支持 | 无 | 大 |
| 自定义 tool renderer | 支持 | 无 | 大 |
| 自定义 autocomplete provider | 支持 | 无 | 大 |
| 自定义 editor | 支持 | 无 | 大 |
| 命令触发 session 切换 | 支持 | 固定内置 | 大 |
| package 安装/更新命令 | 支持 | 拒绝 | 大 |
| MCP 管理命令 | 支持 | 拒绝 | 大 |

## 5.4 现有可保留的命令扩展面

picro 已经支持：

- skills：`/skill:<name>`
- prompt templates：`/<name>`
- 动态补全
- `/reload`

这些是“声明式命令”，不需要 Node：

```text
skills/demo/SKILL.md
prompts/review.md
```

它们可以覆盖一部分 pi skill/prompt 命令，但不能执行任意 handler。

---

# 6. 其他扩展面简要差距

## 6.1 Pi packages

pi package 可以包含：

```text
extensions/
skills/
prompts/
themes/
package.json dependencies
```

picro 当前：

- 无 package 安装
- 无 npm/git 资源
- 无 package manifest
- 无 package 资源过滤
- 无 package trust
- 无 changelog
- 无 `pi install/list/remove/update/config`

纯 skills/prompts 可以手工放到现有发现目录。带 extension 的 package 不能运行。

## 6.2 MCP

pi：

- stdio
- streamable HTTP
- tools/resources
- OAuth
- tool exposure
- 重连
- codemode 集成

picro：

- v1 明确拒绝 `--mcp`
- 无 MCP 客户端
- 无 MCP 配置
- 无 MCP 工具映射

MCP 本身不要求 picro 嵌入 Node，Rust 可以实现客户端。差距在协议实现和生态接入，不在运行时语言。

## 6.3 Codemode

pi：

- QuickJS sandbox
- 模型写 JS 调用 tools/models
- 脚本化并行、过滤、聚合
- `store/load`
- `api/describeTool/searchTools`

picro：

- 无 JS 引擎
- 无 codemode

如果只为了 codemode，可以嵌入 QuickJS。这仍然引入了 JS 环境。

## 6.4 Provider

pi extension 可以：

- 注册 provider
- 刷新模型
- 注册 virtual model
- OAuth
- 修改 provider 请求

picro：

- `models.json` 静态模型
- 内置 OpenAI-compatible
- 无运行时 provider 注册
- 无 virtual model
- 无 OAuth
- 无 refreshModels

## 6.5 TUI

pi extension 可以：

- `setFooter`
- `setHeader`
- `setWidget`
- `setStatus`
- 自定义 editor/autocomplete
- 自定义 renderer
- dialog/overlay
- 原始终端输入

picro：

- 固定 TUI
- 固定命令表
- 固定工具文本
- 无 widgets
- 无自定义 editor
- 无自定义 autocomplete provider

更详细的窗口差距见本地计划 `wang/old-plans/tui-pi-parity-plan.md`（已完成并归档，不随仓库提交）。

---

# 7. 不引入 Node/通用编程环境时的可选路线

## 路线 A：只做内置工具 + 声明式资源

保留：

- 4 个或更多 Rust 内置工具
- skills
- prompts
- AGENTS.md
- settings/models/auth/session

差距：

- 无第三方工具
- 无 hook
- 无第三方命令
- 无 package extension
- 无 MCP
- 无 codemode

适合“单二进制、可控、最小 agent”的目标，但不能称为 pi 扩展兼容。

## 路线 B：MCP 客户端

在 Rust 中实现 MCP client：

- stdio
- streamable HTTP
- tools/resources
- OAuth
- exposure

picro 不嵌入 Node 也能恢复外部工具能力。

差距：

- 没有 pi extension 的 hook/UI/命令
- MCP server 自身可能需要 Node/Python，但那是外部依赖
- 没有 codemode 编排

这是“不嵌入运行时”条件下性价比最高的扩展路线。

## 路线 C：外部进程插件协议

定义 picro 自己的协议，例如：

```text
picro-plugin --stdio
  register_tool
  call_tool
  on_event
  render
```

可以恢复：

- 自定义工具
- 部分 hook
- 自定义命令
- 外部集成

差距：

- 不是 pi extension API
- 需要协议、生命周期、权限、UI bridge
- 现有 pi extension 不能直接运行

## 路线 D：WASM 插件

可以：

- 沙箱
- 跨平台
- 无 Node

但需要提供 host functions：

- fs
- network
- session
- tool calls
- TUI
- providers

这仍然是新 ABI，不是 pi 兼容。

## 路线 E：嵌入 JS/Node

- QuickJS：只能覆盖 codemode 或受控脚本，不能直接跑依赖 Node/npm/pi-tui 的 extension
- Node/Bun sidecar：可以运行现有 extension，但 picro 变成需要外部运行时
- 完整 Node 嵌入：最接近 pi，但违背单二进制目标

---

# 8. 推荐的分阶段目标

## P1：声明式兼容

- skills
- prompts
- themes JSON 子集
- package 的 declarative 资源
- 现有 settings/models/auth/session

## P2：MCP 客户端

- stdio/HTTP
- tools/resources
- OAuth
- tool exposure
- `/mcp` 状态

## P3：picro 外部插件协议

- JSON-RPC over stdio
- register_tool
- call_tool
- 基础 hook
- 自定义命令
- 外部 UI 消息

## P4：可选 JS 能力

- QuickJS codemode
- 或者 Node/Bun sidecar 兼容 pi extension

## P5：完整 pi extension 兼容

只有引入 Node/Bun 或等价运行时后才现实。否则只能做“pi-like”，不能做“pi-compatible extension”。

---

# 9. 兼容性等级

| 等级 | 能力 | 是否需要 Node |
|---|---|---|
| L0 | Rust 内置工具 + 固定命令 | 否 |
| L1 | skills/prompts/themes/声明式 package | 否 |
| L2 | MCP tools/resources | 否，picro 自己实现客户端 |
| L3 | 外部 JSON-RPC 工具/命令/hook | 否 |
| L4 | WASM 插件 | 否，但需要 host API |
| L5 | QuickJS codemode | 是，至少 JS 引擎 |
| L6 | 现有 pi TS extension/package | 是，需要 Node/Bun 或等价兼容层 |

**建议：**

- 如果目标是保持单 Rust 二进制：做到 L1 + L2，选择性做 L3。
- 如果目标是兼容 pi 生态，必须规划 L6。不要把 L5 误认为 L6。
- 现有 pi extension 依赖 `node:fs`、npm、`pi-tui`、TypeBox 和宿主模块映射，QuickJS 不能直接替代 Node。

---

# 10. 代码依据

| 主题 | pi 代码/文档 |
|---|---|
| 工具工厂和工具集 | `dist/core/tools/index.js` |
| 工具定义示例 | `dist/core/tools/read.js` |
| 工具注册表合并/覆盖 | `dist/core/agent-session.js` `_refreshToolRegistry` |
| Extension 加载 | `dist/core/extensions/loader.js` |
| TypeScript 运行时加载 | `dist/core/extensions/jiti-loader.js` |
| Extension API/事件/命令类型 | `dist/core/extensions/types.d.ts` |
| 自定义工具文档 | `docs/extensions.md` `Custom Tools` |
| 事件文档 | `docs/extensions.md` `Events` |
| 命令文档 | `docs/extensions.md` `pi.registerCommand` |
| Package 文档 | `docs/packages.md` |
| MCP 文档 | `docs/mcp.md` |
| Codemode 文档 | `docs/codemode.md` |
| picro 固定工具 | `src/tools/mod.rs` |
| picro 固定命令 | `src/tui/commands.rs` |
| picro 内部 observer | `src/agent/mod.rs` |
| picro CLI 限制 | `src/cli.rs` |
