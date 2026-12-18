# Changelog

本文件记录 picro 的版本变更。格式遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，
版本号遵循 [语义化版本](https://semver.org/lang/zh-CN/)。

范围说明：picro 以 pi 1.10.0 为兼容基线。

## [Unreleased]

### Added

- 会话列表的行在悬浮（或键盘聚焦）时出现删除按钮 `×`：点击后该行就地变成确认（“Delete this session?”，Cancel 自动获焦，Enter 取消而非删除），确认后才请求服务器。正在运行的会话不提供删除按钮；删除当前打开的会话会切到一个新会话，不把已删除的 id 留在 URL 里；服务器拒绝时显示它给出的原因（`session_running` / `session_busy`）。
- `DELETE /api/sessions/:id`：删除会话文件。服务器持有的会话先关闭 actor 并等其释放文件锁再删除；跑着 turn 的会话返回 `409 session_running`；被其他进程持锁返回 `409 session_busy`。
- `sessionListVersion` 改为包含会话数与 id 摘要：删除非最新的会话也会让它变化，轮询的页面能立即刷新。

- Web UI 底部（显示工作路径的那一行）新增上下文仪表：进度条 + `百分比 / 窗口` 文本（如 `25% / 128k`），悬停提示给出精确的 `tokens / contextWindow tokens (x.x%)`；超过 70% 变琥珀色、超过 90% 变红色，与 pi-web 的阈值一致；模型没有上下文窗口时不渲染，压缩后尚未有新的用量时显示 `? / 窗口`。
- `get_state` 返回 `contextUsage: {tokens, contextWindow, percent}`：`tokens` 与 TUI 状态行、自动压缩阈值共用 `estimate_context_tokens`，页面在 `agent_settled` 与 `compaction_end` 后重新读取状态刷新仪表。

- 文件树的行在悬浮（或键盘聚焦）时提供两个动作：`@` 把相对路径写入输入框（文件为 `@Cargo.toml`，目录为 `@src/`，含空格时加引号 `@"my notes.md"`，追加而不是替换已输入的内容，并把焦点交给输入框）；文件另有下载按钮，链到 `/api/files/<path>?kind=download`，浏览器直接保存原始字节。
- `GET /api/files/{path}?kind=download`：流式返回文件字节，`Content-Disposition: attachment` 带原始文件名（RFC 5987），不受 1 MiB 预览上限限制；目录返回 `400 not_a_file`。

- Web UI 的 Git 面板（只读）：左侧显示当前项目的分支、变更文件与增删行数，点击文件在右侧面板打开补丁；顶层目录下显示已有 worktree。后端新增 `GET /api/git/status`、`GET /api/git/diff`、`GET /api/worktrees`，查询由用户的 `git` 完成，`cwd` 与 `path` 必须在服务器允许的目录根内；`git` 能力由「不支持」改为「支持」。非 Git 目录、空仓库与分离 HEAD 都是正常回答（`isGitRepository:false` 或无分支），不是错误。

- `--mode http` 的聊天 API（ticket 03）：`POST /api/agent/new` 新建会话、`POST /api/agent/:id` 发送命令、`GET /api/agent/:id` 读取状态、`GET /api/agent/:id/events` 事件流、`GET /api/agent/running` 运行中会话。每个会话一个独立 actor 任务，支持中止、多客户端订阅，断开 SSE 不影响运行中的 turn。
- SSE 帧格式与 pi-web 对齐：注释行开头、`connected` 首帧、30 秒心跳、`seq` 与 `sessionId` 字段；pi-web 不消费的 `turn_start`/`turn_end`/`entry_appended`/`bash_execution_update` 不下发。
- `PICRO_WEB_HEARTBEAT_MS` 覆盖 SSE 心跳间隔。
- Web UI 聊天界面（ticket 04）：新建会话、发送 prompt、流式渲染回复、工具调用卡片、停止运行；会话 id 写入 URL，刷新重开同一会话；`/healthz` 增加 `cwd` 字段供页面确定工作目录。
- 前端测试：`pnpm --dir web test`（Vitest + jsdom）覆盖事件 reducer 与页面关键流程。
- 会话目录与历史浏览（ticket 05）：`GET /api/sessions`（含 `?summary=1` 短形状）、`GET /api/sessions/:id`、`GET /api/sessions/:id/context?before=&limit=` 向上分页；跨项目扫描 `<agent-dir>/sessions` 与 `--session-dir`，合并运行中状态，读不出的文件列入 `broken` 而不是静默丢弃。
- Web UI 侧边栏按项目分组显示全部 pi/picro 会话，运行中会话带标记，点击打开历史会话并继续对话，可向上加载更早消息。
- 事件流恢复与会话租约（ticket 06）：`POST /api/agent/:id/lease` 续租；SSE 重连后重放仍在运行的工具调用与流式回复；空闲超时后回收会话 actor 并释放文件锁；页面在运行期间定期校准状态，`agent_end` 后重读会话历史。
- `PICRO_WEB_IDLE_TIMEOUT_MS` 覆盖空闲回收超时（默认 10 分钟，`0` 关闭）。
- 模型、思考级别与工具选择（ticket 07）：`GET /api/models`（含 `modelList`、`models`、`thinkingLevels`、默认值与 `isScoped`）、`GET /api/models/default`、`GET /api/models/enabled`、`GET /api/tools/settings`；新增 `get_tools`、`set_tools` 命令。三者都作用于下一轮请求。
- Web UI 设置栏：模型选择器按 provider 分组，思考级别只列出当前模型支持的级别并显示服务端实际生效的值，工具预设可逐项开关。
- 项目目录与信任（ticket 08）：`POST /api/cwd/validate`、`GET/POST /api/project-trust`、`GET /api/home`、`GET /api/default-cwd`。读取信任状态绝不写入决定，只有显式 `POST` 才记录；未信任项目的 settings、skills、prompt templates 与 `AGENTS.md` 不被加载。
- Web UI 项目栏：显示当前目录与信任状态，支持输入并校验目录、显式信任/撤销信任，并说明继承自父目录的决定。
- 设置与外观（ticket 09）：`GET/PUT /api/settings`（`scope=user|project`）读写会话默认模型、默认思考级别、默认工具预设与 `hideThinkingBlock`；只接受 picro 真正实现的键，非法值在落盘前被拒绝，未提及的键原样保留。
- Web UI 设置面板：外观（主题/字号/聊天宽度，存于浏览器，刷新后保持）与会话默认（写入 picro 的 settings.json，与终端一致）分区展示，未实现的设置分区不显示入口。
- 能力边界（ticket 10）：`src/modes/http/capabilities.rs` 是能力清单的唯一来源，路由与 `GET /api/capabilities` 都由它驱动。未实现的能力返回 `501` 与 `"code":"unsupported"`，消息使用产品功能名；不属于任何能力的 `/api/*` 路径返回 `404` 与 `"code":"unknown_route"`，避免把拼错地址当成缺失功能。
- Web UI 能力清单集中在 `lib/capabilities.ts`：为 false 的入口不渲染；直接访问 `/files`、`/git`、`/settings/mcp` 等地址显示明确说明页并可返回聊天，不出现白屏或未捕获异常。
- 文件浏览与预览（ticket 12）：`GET /api/files/{path}`（列目录/读文件/元信息）、`GET /api/file-index`。可读范围是已打开会话的工作目录；解析时先 `canonicalize` 再比对前缀，因此路径穿越与符号链接逃逸都会被拒绝（`403` + `escaping_link`）。超过 1 MiB 返回 `413`，二进制只报大小不回传字节。本切片只读。
- Web UI 文件面板：可展开的项目树、文件搜索、文本/Markdown 预览与语法高亮；逃逸链接标记为不可打开，拒绝原因直接显示服务端的原话。
- 集成终端（ticket 13）：`POST /api/terminal`、`GET/POST/DELETE /api/terminal/:id`、`GET /api/terminal/:id/events`。在允许的项目目录内启动 pty 登录 shell，支持输入、调整窗口大小与关闭；会话文件重置、重新打开会话与文件根修复同步完成。
- Web UI 终端面板：底栏开关打开绑定当前项目的 xterm.js 终端，跟随项目切换自动重建，关闭面板或页面时回收 shell；终端流与聊天 SSE 相互独立。

### Fixed

- 输入文本开始一轮对话时控制台出现 `POST /api/agent/:id 400 (Bad Request)`：页面在 `waiting` 变化时重发 `get_commands`，而该命令此前只在空闲分支回答，运行中会落到「不能运行」的兜底被拒。现在 `get_commands` 在 turn 运行中与 `bash` 运行中都正常回答（列表在会话准备时快照一次，与轮次无关），前端也只在会话切换时请求一次，不再在每轮开始时重发。

- 打开由 pi 写入的会话时网页崩溃（`Cannot read properties of undefined (reading 'some')`）：会话文件里的 `bashExecution`（`!command` 的结果）与 picro 不认识的 role（如 `hookMessage`）此前被反序列化成 `{"role":"Unknown"}` 且没有 `content`，前端按 assistant 消息渲染时崩在 `message.content.some`。现在：
  - 后端 `SessionMessage` 新增 `bashExecution` 变体（命令、输出、退出码等字段完整保留，可作为对话行渲染，不进入模型上下文），不认识的 role 不再出现在消息窗口、`messageCount` 与分页里。
  - 前端新增 `normaliseMessage`/`normaliseMessages`：丢弃无法渲染的 role，把 `user` 消息的 blocks 数组（pi 的写法 `content: [{type:"text",...}]`）压平成文本，`assistant`/`toolResult` 缺 `content` 时补空数组；`MessageView.replyState` 也对缺失的 `content` 做了防护。

- 切换会话不再在两个会话之间来回跳转：页面只在“没有选定会话”时才采纳 hook 报出的 session id，一次点击不会触发重复订阅与历史读取（此前会卡顿甚至拖垮浏览器）。

- `readFile` 拼出 `??kind=read` 的查询串（`cwd` 参数与 `kind` 各带一个 `?`），已修正为单一查询串。
- 文件预览请求 `?cwd=` 指明所属项目，相对路径不再因多个项目根而对不上文件（在 Web UI 里点开 `Cargo.toml` 却提示 “no such file or directory”）。
- Web UI 的对话内容不再被撕裂：思考块、文本块与工具调用卡片按回复中的实际顺序渲染，重新打开的历史会话也带有工具卡片。
- 工具输出按纯文本渲染（`<pre>`），不再被当作 Markdown 处理；bash 日志里的 `**`、`#`、`|` 保持原样。
- Web UI 布局改成 pi-web 的三栏：左列上半是会话列表、下半是项目文件树；文件预览与终端移到右侧面板的标签页，各占整屏高度。终端在切到其它标签时保持存活（隐藏而不卸载）。
- 用户自己发出的消息在对话里只显示一次：页面发送时立即显示的那条与服务器随后的 `message_end` 回显会去重。
- 可拖拽的分隔条：sessions 与 files 之间、chat 与右侧面板之间各一条，拖动或用方向键调整（Home/End 把空间全给一侧），尺寸按浏览器存于 `localStorage`，窗口变小后自动夹回可用范围。
- 文件 Markdown 预览里的项目内链接（`docs/guide.md`、`../README.md` 等）改为在右侧面板新标签页中打开目标文档，不再跳到新网页；外部链接（`https:`、`mailto:`）仍由浏览器新标签页打开。

### Added

- Web UI 的输入框同时是命令行：`/` 打开命令菜单（内置命令 + 服务器发现的 prompt template 与 skill，方向键选择、Tab 补全），支持 `/compact [focus]`、`/name <name>`、`/session`、`/skill:<name> [args]` 与已加载的 prompt template；`!command` 在项目目录执行并把输出写入上下文，`!!command` 执行但不入上下文，输出在对话里以 `$ 命令` + 输出显示。
- 服务器在 `prompt` 中展开 `/skill:<name>` 与 prompt template；未知 skill 在到达模型前被拒绝（`400` + `prompt_rejected`）。
- SSE 把 `bash_execution_update` 翻译成 pi-web 读取的 `bash_output` 事件。

### Changed

- 未实现的 `/api/*` 从 `404` 改为 `501` 并带 `"code":"unsupported"`，便于前端区分“未实现”与“请求错误”。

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
