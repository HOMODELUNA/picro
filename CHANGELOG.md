# Changelog

本文件记录 picro 的版本变更。格式遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，
版本号遵循 [语义化版本](https://semver.org/lang/zh-CN/)。

范围说明：picro 以 pi 1.10.0 为兼容基线。

## [Unreleased]

## [0.2.2] - 2026-12-22

自 0.2.1 起的变更：Web UI 聊天记录改成同级行、思考段预览、工具卡长命令展开，文件预览加状态栏，文件树与 Git 面板之间加分割线；会话列表流式读取与两个修复。

### Added

- Web UI 文件树与 Git 面板之间加可调节的水平分割线：Git 面板不再固定 `max-height: 40%`，默认按内容高度（不超 `defaultGitHeight`），拖动后高度存入 `localStorage` 的 `gitHeight`，与 sessions 分割线共用同一套上下限（三段各至少 96px）。
- Web UI 文件预览上方加一条状态栏（对齐 pi-web 的 `file-viewer-toolbar`）：显示文件路径、类型 / 行数 / 大小（二进制文件显示 `binary · 大小`），右侧是 `@` 引用按钮和下载按钮。`@` 把路径写入输入框并把光标交给输入框，下载直接链到 `/api/files/...?kind=download`，由浏览器自己存盘。链接打开的文档页签也有同一条栏。

### Changed

- Web UI 工具卡片支持展开查看完整参数：当 `bash` 等工具的参数量超过卡片头部能显示的一行（多行命令，或单行超过 120 字符）时，头部只显示截断形式（加省略号，并带 `title`）；**截断后的命令本身就是开关**（不另占一行），点击展开成完整内容、再点收起；不超一行的参数是普通文本，不可点。参数摘要与截断判定抽到 `lib/tool-args.ts`。
- Web UI 收起的思考行现在带预览：`Show thinking` 后面接该思考段前两句（`lib/thinking.ts` 的 `thinkingPreview`），单行截断，超长加省略号；展开后恢复为 `Hide thinking`。终端转义序列和控制换行会被压成一行。
- Web UI 聊天记录改为扁平的同级行：用户输入、agent 思考、工具调用、agent 输出现在是 `.chat-transcript` 下四个同级的 `.entry-*` 行，不再包在一个 `.message-assistant` 里（之前思考段和工具卡片嵌在 assistant 消息体内）。`lib/transcript.ts` 新增 `transcriptEntries()`，把消息历史与流式内容统一展开成行（包括孤立的工具调用、停止/出错/空回复的提示行，以及流式光标所在的行）。
- 会话列表改为单遍流式读取：catalog 与 `/resume` 只看一个会话文件里的 name / 首条用户消息 / 消息数，不再把整个文件解析成 `Vec<Entry>` 的 JSON 树；`read_header` 只读到第一行，不再整文件读入。`/api/sessions/:id` 用一次读取同时拿到 header 和 entries。
- catalog 按 `(path, mtime, size)` 缓存 `SessionInfo`：文件没变时（前端每 5 秒轮询一次，19 个会话 17 MB）只做一次 `stat`，不重读；删除的文件会同时从缓存里移除。

### Fixed

- 命令行 TUI 进入后不输入就退出也会留下会话文件（并打印恢复提示）：新会话现在只在第一条对话消息（`user`/`assistant`）到来时才创建文件，setup 条目（system prompt、模型、名称）此前只留在内存（与 pi 的 `_hasConversation` 规则一致）。空跑不再生成会话、不再打印 `To resume this session:`。
- `GET /api/sessions` 补上「有 live actor 但尚未落盘」的新会话（`transient: true`），Web UI 侧边栏仍能显示刚打开、还没发言的会话。

## [0.2.1] - 2026-12-19

自 0.2.0 起的变更：TUI 的模型与会话选择改为菜单，Web UI 修两处交互问题。

### Changed

- TUI 的 `/model`（及 `Ctrl+L`）与 `/resume` 改为菜单选择：标题、条目、按键提示画在编辑器上方，`↑`/`↓` 或 `Ctrl+P`/`Ctrl+N` 移动，输入即过滤（前缀优先、模糊回退），Enter 选中、Esc 取消（只关菜单，不清空编辑器）。不再打印编号列表再让用户输入数字。

### Fixed

- Web UI 文件树展开目录后父级行被垂直居中：`.file-item` 原本是横向 flex，子目录列表被当成同级的兄弟元素，父行因此被居中到整块高度。现在每行包在 `.file-line` 里，`.file-item` 竖排（行在上、子列表在下），树结构保持左对齐。
- 点击 New 后页面仍停在原会话：打开带历史的会话时，采纳 hook 报出 id 的 effect 会把刚离开的 id 立刻写回，New 相当于没生效。现在记住“离开的会话”，只有首次 prompt 真的创建了新会话才切换过去（与 pi-web 按 draft key 采纳新会话的做法一致），并把光标交给输入框。

## [0.2.0] - 2026-12-18

自 0.1.1 起的变更：`--mode http` 的 Web UI（tickets 01–10、12–14）与配套重构、修复。

### Added

**Web UI**

- `--mode http` 静态服务与 `--webui-assets`，无 Node.js 也能打开页面。
- 传输无关控制层 `src/modes/control/`，RPC 与 HTTP 共用命令循环与事件。
- 聊天 API 与 SSE：`/api/agent/new`、`POST/GET /api/agent/:id`、`/api/agent/:id/events`、`/api/agent/running`。
- SSE 帧与 pi-web 对齐：`connected` 首帧、30 秒心跳、`seq`、`sessionId`，`PICRO_WEB_HEARTBEAT_MS` 可覆盖。
- 聊天界面：流式回复、工具调用卡片、停止运行，会话 id 写入 URL。
- 会话目录与历史分页：`/api/sessions`、`/api/sessions/:id`、`/api/sessions/:id/context`，侧边栏按项目分组。
- 事件流恢复与租约：`/api/agent/:id/lease`、重连重放、空闲回收并释放文件锁。
- 模型、思考级别与工具选择：`/api/models`、`/api/models/default`、`/api/models/enabled`、`/api/tools/settings`。
- 项目目录与信任：`/api/cwd/validate`、`/api/project-trust`、`/api/home`、`/api/default-cwd`。
- 设置与外观：`GET/PUT /api/settings` 只接受已实现的键，外观存于 `localStorage`。
- 能力边界：`/api/capabilities` 与 `501`/`404` 的稳定 `code`。
- 文件浏览与预览：`/api/files/{path}`、`/api/file-index`，路径穿越与符号链接逃逸被拒。
- 集成终端：`/api/terminal`、`/api/terminal/:id`、`/api/terminal/:id/events`。
- Git 只读面板：`/api/git/status`、`/api/git/diff`、`/api/worktrees`。
- 三栏布局与可拖拽分隔条，尺寸存于 `localStorage`。
- 文件树悬浮动作：`@` 写入相对路径，文件另有下载按钮（`?kind=download`）。
- 输入框兼作命令行：`/` 命令菜单、`/compact`、`/name`、`/skill:<name>`、`!` / `!!` shell 命令。
- `prompt` 展开 `/skill:<name>` 与 prompt template，未知 skill 返回 `400`；SSE 把 `bash_execution_update` 译为 `bash_output`。
- 底栏上下文仪表；`get_state` 返回 `contextUsage`。
- 会话删除：悬浮 `×` 就地确认后 `DELETE /api/sessions/:id`。
- 前端测试 187 项（Vitest + jsdom）。

**其他**

- `SessionMessage` 支持 pi 的 `bashExecution` 记录，TUI 回放同步显示。
- `docs/spec/01-cli.md` 补充 HTTP 模式、端口、资源目录与安全边界。

### Fixed

- 对话中控制台报 `400`：`get_commands` 现在运行中也正常回答，前端只请求一次。
- 打开 pi 写入的会话网页崩溃：丢弃未知 role，压平 blocks 形式的 `user` 内容。
- 切换会话来回跳转并拖垮浏览器。
- 会话 `close()` 后仍持有文件锁直到下一个空闲检查。
- `sessionListVersion` 改动后删除非最新会话页面不刷新。
- 对话内容被撕裂：思考块、文本块与工具卡片按回复顺序渲染。
- 工具输出改为纯文本渲染，不再被 Markdown 改写。
- 用户消息在对话里重复显示。
- 多项目根下文件预览报 “no such file or directory”，以及 `??kind=read` 查询串。
- Markdown 预览中的项目内链接改在右侧面板打开。
- 异步测试等待窗口放宽，解决偶发超时。

### Changed

- 未实现的 `/api/*` 从 `404` 改为 `501` 并带稳定 `code`。
- 文件预览与终端移到右侧面板标签页，终端隐藏而不卸载。

### Limitations

- Git 面板只读，不含暂存、提交与 worktree 增删。
- 仍未实现 MCP、Plugins、Skills 面板、Subagents、Web cards、Web 认证、Web Push、App 更新。
- ticket 11（发布与端到端验证）未完成，无 Playwright 测试。

## [0.1.1] - 2026-12-15

自 0.1.0 起的变更：slash 补全模糊匹配、RPC 模式、退出时的恢复提示，以及两处行为修复。

### Added

- 交互模式正常退出时打印 `To resume this session: picro --session <id>`，使用非默认会话目录时附带 `--session-dir`，整行可直接复制粘贴回 shell；`--no-session`、输出重定向与 SIGINT 中止时不打印。
- `--mode rpc`：常驻子进程 JSONL 协议（stdin 命令、stdout 响应与事件），供 IDE 与脚本驱动。命令：`prompt`、`follow_up`、`abort`、`new_session`、`get_state`、`get_messages`、`get_last_assistant_text`、`get_commands`、`set_model`、`cycle_model`、`get_available_models`、`set_thinking_level`、`cycle_thinking_level`、`get_available_thinking_levels`、`switch_session`、`get_session_stats`、`set_session_name`、`compact`、`set_auto_compaction`、`set_auto_retry`、`set_follow_up_mode`、`abort_retry`、`bash`、`abort_bash`。事件在 JSON 模式基础上增加 `bash_execution_update`、`queue_update`、`compaction_start`/`compaction_end`。
- `docs/spec/11-rpc.md`（第 18 章）：帧规则、响应信封、命令表、事件、并发与关闭语义。
- slash 命令补全支持模糊（子序列）回退：`/sim` 可补出 `/skill:simplified-…`，前缀命中仍按声明顺序排在模糊命中之前。只打 `/` 的候选顺序、`@` 路径补全与 5 行上限保持不变。

### Fixed

- 工具循环不再有 32 轮上限：长任务（例如用 picro 整理文档）不会再中途报 `tool loop did not finish after 32 rounds`，循环只在 provider 不再请求工具、报错或被中止时结束，与 pi 一致。
- Fullscreen 用户消息块的背景现在填满整行：此前只有文字后的 padding 变灰，字形单元格仍是终端默认背景。

### Limitations

- RPC 不支持 `steer`（轮内注入）、`set_steering_mode`、`fork`、`clone`、`get_fork_messages`、`get_entries`、`get_tree`、`export_html` 与扩展 UI 子协议；`bash` 只发一条完整输出而非增量分块。

## [0.1.0] - 2026-12-15

首个可发布版本。目标是在 Rust 中交付 pi 兼容的 OpenAI-compatible 编码代理：可用交互、print 与 JSON 三种模式，会话与 pi 双向可读。

### Added

**模型与 provider**

- `models.json` 作为唯一模型来源：provider/model 字段、`modelOverrides`、`compat`、`thinkingLevelMap`、`cost`、`contextWindow`、`maxTokens`。
- OpenAI-compatible 流式 provider（`openai-completions`）：SSE 解析、usage、finish reason、thinking delta。
- 模型解析：`--model` / `--provider` / `--models` / `settings.enabledModels`（glob）与模糊匹配，支持 `provider/id` 与 `:thinking` 后缀。
- 凭证解析：`--api-key` > `auth.json` > `models.json` 的 `apiKey` > provider 环境变量；支持 `$ENV` 与 `!command`。
- `--list-models [search]`，文本与 JSON 两种输出。

**Agent 与工具**

- Agent 循环：流式文本与 thinking、工具调用、终止原因（`stop`/`toolUse`/`length`/`error`/`aborted`）。
- 内置工具 `read`、`bash`、`edit`、`write`，输入 schema 与输出截断（2000 行 / 50KB）与 pi 对齐；完整输出写入临时文件。
- 工具选择：`-t/--tools`（纯名称或 `+`/`-` 调整）、`-xt/--exclude-tools`、`-nbt/--no-builtin-tools`、`-nt/--no-tools`、`settings.defaultTools`。
- 工具结果中的结构化 `details`（如 edit 的 diff）只用于展示，不进入模型上下文。

**上下文与提示词**

- `AGENTS.md` / `AGENTS.override.md` / `CLAUDE.md` 发现与加载；项目 `.pi/` 资源。
- `SYSTEM.md` / `APPEND_SYSTEM.md`；`--system-prompt` / `--append-system-prompt`。
- skills（`SKILL.md`）与 prompt templates（`prompts/`），含 `/skill:<name>` 补全与 `enableSkillCommands`。
- 项目信任：`--approve` / `--no-approve`、`trust.json`、`defaultProjectTrust`，交互询问 `[y/N]`。

**会话**

- pi v3 JSONL 会话读写，文件锁，`--continue` / `--session` / `--session-id` / `--session-dir` / `--name` / `--no-session`。
- 分支会话按最后叶子读取；上下文重建包含 compaction checkpoint 与 branch summary。
- 上下文压缩：阈值自动压缩 + `/compact`，压缩后重建请求。
- 会话内 `/resume` 列表选择并**重建完整历史**（旧版本只显示一行状态）。

**运行模式**

- `-p/--print`：执行一次并把最终助手文本写到 stdout。
- `--mode json`：JSONL 事件流（`session`、`agent_start`、`turn_start`、`turn_end`、`message_start`/`message_update`/`message_end`、`tool_execution_start`/`tool_execution_end`、`auto_retry_start`/`auto_retry_end`、`agent_end`、`agent_settled`），诊断走 stderr。
- `@file` 内容注入、stdin 作为首条消息、`!command` / `!!command`。
- Provider 重试与退避（`retry.*`），含 `Retry-After` 与 `maxAgentDelayMs` 上限。

**交互 TUI**

- 视口：默认 `fullscreen`（alternate screen，transcript 可滚动、follow end、scrollbar、PgUp/PgDn/Home/End/`g`/`G`、鼠标滚轮），`inline`（v1 滚动式）保留为兼容模式；`--tui-mode` / `tuiMode` 支持 `fullscreen`、`inline`、`regular`。
- 布局：transcript fill + 固定 dock（pending / status / widgets 预留位 / editor / widgets 预留位 / footer）；editor 上下边框、横向 padding、高度上限 `max(5, 行数 * 30%)`；两行 footer（cwd/git/session 与 usage/context/model）。
- 消息渲染：用户消息背景块、助手 Markdown（标题、列表、代码块、行内 code、粗体/斜体、链接文本）、thinking 折叠块（`Ctrl+T`）、error/aborted/truncated/warning/info 状态块、compaction/branch summary 块。
- 工具卡片：pending/success/error 状态、耗时；`read`/`bash`/`edit`/`write` 专用展示，`edit` 显示 diff、`write` 显示新增行预览；长输出默认截断，`Ctrl+O` 展开/折叠。
- 状态指示：spinner、重试倒计时（`Esc to cancel`）、压缩状态嵌入 editor 上边框。
- pending 消息区（为空时收起）、鼠标点击展开工具/thinking/资源块。
- 颜色 token 集中管理，`NO_COLOR` 只关颜色、保留结构与修饰符；窄屏与矮屏降级（40x15 不重叠，footer 可降为一行）。

**工程**

- TestBackend frame 快照基线：`tests/fixtures/tui/{120x40,80x24,40x15}/`，覆盖 startup、Markdown、thinking、状态块、工具卡片（含 diff、错误、截断、展开）、pending、replay、NO_COLOR。
- PTY 冒烟测试：启动/退出、流式文本、工具调用 + `Ctrl+O`/`Ctrl+T`、`/resume`、`/new`、resize、SIGINT，并验证 alternate screen、鼠标捕获、bracketed paste 的进入与恢复。
- `cargo test` 980 项测试、`cargo clippy --all-targets -- -D warnings`、`cargo fmt --check`、`git diff --check` 全绿。

### Changed

- 交互模式默认从 inline 改为 fullscreen；`tuiMode: "regular"` 与 `"inline"` 都映射到 inline 视口。
- `--tui-mode fullscreen` 由“明确拒绝”改为受支持。
- fullscreen 下的补全列表位于 editor 下方；inline 保留在 editor 上方。
- `Ctrl+O` / `Ctrl+T` 在 fullscreen 下是就地展开/折叠；inline 保留 v1 的“追加完整结果”“切换后续 thinking”。
- `docs/spec/08-tui.md` 增加 v0.2 parity 契约（§11.11）并同步 `01-cli.md`、`02-config.md`、`10-architecture.md`、`README.md` 中的模式与主题描述。

### Limitations

- 无 TypeScript 扩展、Pi packages、MCP、RPC/SDK。
- 只有 `openai-completions`；`anthropic-messages` 条目被忽略并警告；无 Bedrock/Vertex/OAuth。
- 无图片输入、图片粘贴、文件拖放、终端图片协议。
- 无分支导航 `/tree`、`/fork`、`/clone`、`/share`、`/export`、`/copy`、`/debug`（明确提示不支持）。
- 无 prompt caching、无 `models-store.json`、无模型目录网络请求。
- 无用户可配置主题（仅内置颜色 token + `NO_COLOR`）。
- 无语法高亮；Markdown 只渲染结构与代码块。
- `/login` 未实现；`/model`（无参）与 `/resume` 目前是**编号列表 + 输入数字**，不是列表选择器。
- JSON 模式不发出 `compaction_*` / `session_info_changed` / `entry_appended` 事件（压缩与改名仅出现在交互模式）。
- pending 区只做展示；运行中的 follow-up/steering 队列未实现（运行中只能中止）。
- 鼠标仅用于滚轮与点击展开，复制选择交回终端（`Shift`）。

### Known differences from pi 1.10.0

- 运行时：Rust 单二进制 vs Node.js。
- `AI_AGENT=picro`；默认 preamble 为 “inside picro”。
- `--list-models --mode json` 输出 JSON 数组（pi 未定义）。
- 截断后的完整输出保存到临时文件，前缀不同。
- 其余差异见 [README 兼容矩阵](README.md#8-与-pi-1100-的兼容矩阵) 与 [docs/extension-gaps.md](docs/extension-gaps.md)。

### Verification

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test          # 980 passed
cargo build --release
```
