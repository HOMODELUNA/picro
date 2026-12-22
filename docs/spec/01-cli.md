# CLI 与运行模式

> 属于 [picro 规格](README.md)。覆盖第 3、4 节。

## 3. 运行形态

### 3.1 模式选择

| 条件 | 模式 |
|---|---|
| 显式 `-p`/`--print` | 单次执行，输出最终文本 |
| 显式 `--mode json` | 单次执行，输出 JSONL 事件 |
| 显式 `--mode rpc` | 常驻进程，stdin 收 JSONL 命令、stdout 发 JSONL 记录（见 18） |
| 显式 `--mode http` | 常驻 HTTP 服务，提供 Web UI 静态资源和 `/api/*` |
| 显式 `--mode text` 且 stdin/stdout 都是 TTY | 交互模式 |
| 显式 `--mode text` 且 stdin 或 stdout 重定向到非 TTY | 单次执行，输出最终文本 |
| 无模式参数，stdin/stdout 都是 TTY | 交互模式 |
| 无模式参数，且 stdin 或 stdout 重定向到非 TTY | 单次执行，输出最终文本 |

`--mode rpc` 自 v0.2 起受支持（见 18）。它不接受位置参数与 `--print`。RPC 模式从 stdin 读命令。两种情况都返回参数错误，退出码 1。

`--mode http` 自 Web UI 首个版本起受支持（见 4.8）。它不接受位置参数与 `--print`，两种组合都返回参数错误，退出码 1。

### 3.2 退出码

| 码 | 含义 |
|---|---|
| 0 | 成功结束 |
| 1 | 运行错误：provider 错误、工具链错误、输出截断（`stopReason: length`）、参数错误 |
| 2 | 配置错误：配置文件无法解析、模型无法解析、缺少凭证 |
| 130 | SIGINT 中止 |

SIGTERM 返回 143，SIGHUP 返回 129，与常见 Unix 约定一致。

交互模式正常退出时，若会话已持久化、会话文件存在且 stdout 是 TTY，会在终端恢复后打印一行 `To resume this session: picro --session <id>`（见 11.11.4）。这行只是提示，不影响退出码；SIGINT 中止时不打印。

---

## 4. 命令行

```text
picro [options] [--] [@files...] [messages...]
```

### 4.1 通用与输出

| 参数 | 行为 |
|---|---|
| `-p`, `--print` | 执行给定提示，输出最终助手文本后退出 |
| `--mode text` | 文本输出；仅在 TTY 时进入交互模式 |
| `--mode json` | 输出 JSONL 事件后退出 |
| `-h`, `--help` | 帮助 |
| `-v`, `--version` | 版本 |
| `--` | 停止参数解析 |

### 4.2 模型

| 参数 | 行为 |
|---|---|
| `--provider <name>` | 限制 `--model` 的查找范围；必须与 `--model` 同用 |
| `--model <pattern>` | 精确 ID、`provider/id`、可选 `:<thinking>` 后缀，或模糊匹配 |
| `--api-key <key>` | 本次进程的凭证覆盖；必须配合 `--model` 或 `--models` |
| `--thinking <level>` | `off/minimal/low/medium/high/xhigh/max` |
| `--models <patterns>` | 逗号分隔的启动与切换范围 |
| `--list-models [search]` | 列出 `models.json` 中的模型后退出 |

### 4.3 会话

| 参数 | 行为 |
|---|---|
| `-c`, `--continue` | 继续当前目录最近的会话 |
| `--session <path|id>` | 按路径或完整/部分 ID 打开会话 |
| `--session-id <id>` | 用指定 ID 打开或创建当前目录的会话 |
| `--session-dir <dir>` | 覆盖会话目录 |
| `--agent-dir <dir>` | 覆盖 agent 目录 |
| `--no-session` | 内存会话，不落盘 |
| `-n`, `--name <name>` | 设置会话显示名 |

v1 暂不支持 `-r/--resume` 选择器与 `--fork`。传这些参数必须返回错误。交互模式内提供 `/resume` 的简化列表。

### 4.4 工具

| 参数 | 行为 |
|---|---|
| `-t`, `--tools <list>` | 替换工具选择；支持纯名称、`+name`/`-name`、`*` 模式 |
| `-xt`, `--exclude-tools <list>` | 在所有选择之后排除 |
| `-nbt`, `--no-builtin-tools` | 关闭全部内置工具 |
| `-nt`, `--no-tools` | 关闭全部工具 |

纯名称列表与 `+`/`-` 列表不能混用。解析规则见 8.1。

### 4.5 提示词与资源

| 参数 | 行为 |
|---|---|
| `--system-prompt <text|path>` | 替换默认 preamble 为文本或文件内容 |
| `--append-system-prompt <text|path>` | 追加到系统提示词，可重复 |
| `--skill <path>` | 额外加载 skill 文件或目录，可重复 |
| `--prompt-template <path>` | 额外加载 prompt template，可重复 |
| `-ns`, `--no-skills` | 禁用发现和配置的 skills |
| `-np`, `--no-prompt-templates` | 禁用发现和配置的 templates |
| `-nc`, `--no-context-files` | 禁用 `AGENTS.md`/`CLAUDE.md` 发现 |
| `-a`, `--approve` | 本次信任项目资源 |
| `-na`, `--no-approve` | 本次不信任项目资源 |
| `--offline` | 兼容参数；v1 不发起模型目录网络请求，因此无实际效果 |

### 4.6 TUI 模式与明确拒绝的 pi 参数

`--tui-mode <mode>` 受支持，取值为 `fullscreen`、`inline`、`regular`。`regular` 等同于 `inline`。默认值来自 `tuiMode` 设置（见 5.3）。未设置时默认 `fullscreen`。非法值返回错误，退出码 1。行为见 11.11。

以下参数必须返回错误，退出码 1。禁止静默忽略：

```text
-r, --resume
--fork
--export
-e, --extension
-ne, --no-extensions
--theme, --use-theme, --no-themes
--mcp, --no-mcp
install, remove, uninstall, update, list, config, auth, mcp
```

### 4.8 HTTP 模式与 Web UI

```bash
picro --mode http [--host 127.0.0.1] [--port 30141] [--webui-assets <dir>]
```

| 参数 | 环境变量 | 默认值 | 行为 |
|---|---|---|---|
| `--host <host>` | `PICRO_WEB_HOST` | `127.0.0.1` | 监听地址 |
| `--port <port>` | `PICRO_WEB_PORT` | `30141` | 监听端口 |
| `--webui-assets <dir>` | `PICRO_WEBUI_ASSETS` | debug 构建尝试 `web/dist` | 前端构建产物目录 |

命令行参数优先于环境变量。`--host`、`--port`、`--webui-assets` 只在 `--mode http` 下有效。

- 显式指定的资源目录不存在、不是目录或缺少 `index.html` 时，启动失败并给出构建提示。
- 没有可用的前端资源时，服务仍启动为 API-only；`/` 返回 `503` 和构建提示。
- `/healthz` 返回 JSON 状态；`/api/*` 只返回 JSON，绝不回退到 `index.html`。
- `/assets/*` 使用长期缓存；`index.html` 不缓存；`sw.js` 与 `manifest.webmanifest` 每次重验证。
- 默认只监听回环地址，并校验回环绑定下的 `Host`。
- `PICRO_WEB_HEARTBEAT_MS` 覆盖 SSE 心跳间隔（默认 30000），供端到端测试观察心跳。
- `PICRO_WEB_IDLE_TIMEOUT_MS` 覆盖会话空闲回收超时（默认 600000，即 10 分钟；`0` 关闭回收）。
- `PICRO_WEB_TERMINAL_GRACE_MS` 覆盖无人观看终端的保留时间（默认 120000，即 2 分钟）。

#### 聊天 API

| 方法 | 路径 | 行为 |
|---|---|---|
| `POST` | `/api/agent/new` | 在 `cwd` 下新建会话；请求体可带一条命令，`ensure_session` 只开会话 |
| `POST` | `/api/agent/:id` | 向会话发送一条命令：`prompt`、`abort`、`get_state`、`follow_up`、`bash` 等 |
| `GET` | `/api/agent/:id` | 会话状态；会话不在运行时返回 `{"running":false}` |
| `GET` | `/api/agent/:id/events` | `text/event-stream` 事件流 |
| `GET` | `/api/agent/running` | 正在运行的会话 id 列表 |
| `POST` | `/api/agent/:id/lease` | 续租会话；返回是否正在运行 |

- 成功响应为 `{"success":true,"data":…}`；失败为 `{"error":…}`，必要时附带 `code`。
- 命令被拒绝时返回 `400` 并保留可读原因；`prompt` 类错误带 `"code":"prompt_rejected"`。
- 未实现的能力返回 `501` 与 `"code":"unsupported"`，`error` 里的名字是产品功能名（如 “The file explorer”），不是路由。
- 不属于任何已知能力的 `/api/*` 路径返回 `404` 与 `"code":"unknown_route"`：拼错的地址不该被当成「功能未实现」，否则页面会隐藏一个从未存在过的入口。
- `GET /api/capabilities` 返回本构建支持与不支持的能力清单；路由、该清单与前端判断共用 `src/modes/http/capabilities.rs` 一处定义。
- 历史消息里的 role 只投影 `user`、`assistant`、`toolResult`、`bashExecution`：`system` 与 picro 未建模的 role（如 `hookMessage`）既不出现在 `messages` 中，也不计入 `messageCount`、不占分页窗口。`bashExecution` 记录 `command`、`output`、`exitCode`、`cancelled`、`excludeFromContext`，且不作为模型上下文。
- 每个会话一个独立 actor 任务，同一会话同时只运行一轮；多个 SSE 客户端都会收到事件。
- 事件流以注释行开头，随后是 `connected`，空闲时每 30 秒一个 `heartbeat`。
- 客户端断开 SSE 不取消正在运行的 turn；落后的客户端收到 `session_ended` 后重连。
- `GET /api/sessions` 会补上「有 live actor 但尚未落盘」的新会话（`transient: true`、`messageCount: 0`），侧边栏因此能显示刚在页面打开、还没发消息的会话。
- 事件带 `seq` 与 `sessionId`；pi-web 不消费的 `turn_start`、`turn_end`、`entry_appended` 不下发。
- `!command` 的 `bash_execution_update` 在 SSE 上翻译为 pi-web 读取的 `bash_output`（`{command, output, exitCode, cancelled}`），输出是完整的一条，不做增量分块。
- `prompt` 的 `message` 可以是 `/<name> [args]`：`/skill:<name>` 展开为 `SKILL.md` 全文（未知 skill 返回 `400` + `prompt_rejected`），已加载的 prompt template 按 9.8 的替换规则展开；其余以 `/` 开头、或含换行的消息按原样发送。展开在控制层完成，TUI、RPC 与 HTTP 得到同一条用户消息。
- 事件流重连后先发 `connected`，再重放仍在运行的工具调用与正在流式输出的助手消息，随后转发实时事件。
- 每个会话有独立的空闲 deadline：处理任何请求或收到租约都会续期；超过 `PICRO_WEB_IDLE_TIMEOUT_MS` 且没有 turn 在运行时，actor 退出并释放会话文件锁。会话文件仍保留，可再次打开。
- 租约不会启动会话；对未打开的会话续租返回 `{"success":true,"running":false}`。

#### 设置

| 方法 | 路径 | 行为 |
|---|---|---|
| `GET` | `/api/settings[?scope=user\|project&cwd=]` | 读取 `effective`（合并后的生效值）、`raw`（该文件内容）、`writable`（可写键） |
| `PUT` | `/api/settings[?scope=...]` | 写入变更集；`null` 删除该键，其余键原样保留 |

- 可写键只有 picro 真正实现的项：`defaultProvider`、`defaultModel`、`defaultThinkingLevel`、`defaultTools`、`hideThinkingBlock`。写入其他键返回 `400` 并列出可写键，而不是静默忽略。
- `scope=user`（默认）写 `<agent-dir>/settings.json`，与 CLI 和 TUI 共用；`scope=project` 写 `<cwd>/.pi/settings.json`，只对受信任项目生效。
- 写入是变更集而非整文件：只为改主题发请求不会清掉 shell 配置。
- 写入前用 picro 自己的解析器验证；解析不过的值被拒绝，文件不被改动。
- 外观偏好（主题、字号、聊天宽度）属于浏览器，存在 `localStorage`，不经过 API——否则一台设备会覆盖另一台的显示。

- `DELETE /api/sessions/:id` 删除会话文件，成功返回 `{"ok":true}`；未知 id 或文件已不存在返回 `404`。服务器自己持有的会话先关闭其 actor（取消命令循环并等它释放文件锁）再删除；正在跑一轮的会话返回 `409` 与 `"code":"session_running"`；文件被另一个进程（TUI、`pi`、第二个 picro）持锁时返回 `409` 与 `"code":"session_busy"`，不删除。`sessionListVersion` 含会话数与 id 摘要，因此删除任何一条（即使不是最新）都会让它变化，轮询的页面能立即刷新。

#### 文件浏览与预览

| 方法 | 路径 | 行为 |
|---|---|---|
| `GET` | `/api/files/{path}` | 列目录（默认）、读文件（`?kind=read`）或取元信息（`?kind=meta`）；`?cwd=` 指定相对路径所属的项目 |
| `GET` | `/api/files` | 当前文件夹的根 |
| `GET` | `/api/file-index` | 文件夹的文件树，跳过构建产物目录 |

- **可读范围**：服务器已知会话的工作目录（加上启动目录）。请求只能给出路径，不能指定根目录；绝对路径必须落在某个允许根内。
- `?cwd=<绝对路径>` 把相对路径限定在该项目内：文件树的键是「项目根以下的路径」，同时打开多个项目时同一个相对路径可以指向不同文件。`cwd` 本身也必须在允许根内，否则返回 `403` 与 `"code":"outside_roots"`。
- 没有 `cwd` 时，相对路径依次在各允许根中查找；找不到再按绝对路径解释（`tmp/x` 既可能是项目里的 `tmp/x`，也可能是 `/tmp/x`）。
- 路径先解码一次再校验：`..`、NUL、反斜杠一律拒绝。
- 解析时先 `canonicalize` 再比较前缀，因此**符号链接逃逸会被拒绝**（`403` 与 `"code":"escaping_link"`）；逃逸链接在目录列表中标记为 `escaping:true`，可显示但不可打开。
- 文本文件在 1 MiB 以内返回内容；更大的文件返回 `413` 与 `"code":"too_large"`。含 NUL 或非 UTF-8 的文件按二进制处理，只返回大小，不回传字节。
- `?kind=download` 返回文件本身的字节，不受 1 MiB 预览上限限制，按 64 KiB 分块流式下发；带 `Content-Disposition: attachment`（`filename` 为 ASCII 回退，`filename*` 为 RFC 5987 编码的原始文件名）、`Content-Type` 由扩展名推断、`Cache-Control: no-cache, no-transform`。目录返回 `400` 与 `"code":"not_a_file"`；路径规则与读取一致（越界仍是 `403`）。
- `file-index` 跳过 `node_modules`、`target`、`dist`、`.git` 等目录，条目上限 20000，超出时 `truncated` 为 `true`。
- 本切片**只读**：上传、编辑、删除与文件监听都不在其中。

#### 集成终端

| 方法 | 路径 | 行为 |
|---|---|---|
| `POST` | `/api/terminal` | 在项目目录启动一个 pty shell，返回 `{id,cwd}` |
| `GET` | `/api/terminal/:id` | 查询终端所在目录；已关闭或不存在返回 `404` 与 `"code":"terminal_expired"` |
| `POST` | `/api/terminal/:id` | `{type:"input",data}` 写入按键，或 `{type:"resize",cols,rows}` 调整窗口 |
| `DELETE` | `/api/terminal/:id` | 关闭终端与 shell；对已关闭的 id 幂等返回成功 |
| `GET` | `/api/terminal/:id/events` | `text/event-stream` 输出流：`output`、`exit`、`closed` |

- 终端 id 为 32 位小写十六进制；创建时可由页面指定 `id`，同一 id 且同一目录会复用已有 shell（刷新页面可重连），目录不同返回 `409` 与 `"code":"terminal_conflict"`。
- **可启动范围**与文件 API 相同：`cwd` 必须落在服务器允许的目录根内，否则返回 `403`；缺少目录返回 `400` 与 `"code":"cwd_missing"`。
- shell 取 `$SHELL`，其次 passwd 条目，最后 `/bin/sh`，以登录 shell 启动；`TERM=xterm-256color`、`COLORTERM=truecolor`。
- 启动前移除 `AI_AGENT`、`PI_*` 等代理运行时变量，并按名称移除 `<PROVIDER>_API_KEY`、`*_API_KEY_FILE` 与 `PI_WEB_PASSWORD`，不让终端继承服务器凭据。
- 输入单次上限 64 KiB，超出返回 `413`；`cols`/`rows` 钳制到 2–1000，缺省 80×24。
- 输出帧带 `id:`（字节偏移）；重连时用 `Last-Event-ID` 或 `?after=` 续传，偏移已滑出回放窗口时重发当前窗口（上限 128 KiB）让页面重绘。
- 每个终端使用独立的有界广播通道与独立 SSE 任务，输出不会阻塞聊天事件流；读得慢的客户端只丢自己的帧。
- 没有任何页面订阅的终端在 `PICRO_WEB_TERMINAL_GRACE_MS`（默认 120 秒）后回收；前台仍有程序在跑的 shell 保留。服务器退出时关闭全部终端并结束其进程组，页面卸载时服务端以流断开为信号开始计时。

#### Git 状态、Diff 与 Worktree（只读）

| 方法 | 路径 | 行为 |
|---|---|---|
| `GET` | `/api/git/status?cwd=` | 项目所在仓库的分支、变更文件与增删行数 |
| `GET` | `/api/git/diff?cwd=&path=` | 指定文件的补丁；没有可显示的差异时 `supported:false` |
| `GET` | `/api/worktrees?cwd=` | 仓库的 worktree 列表；不是仓库时 `isGit:false` |

- 查询由用户自己的 `git` 完成（`rev-parse`、`status --porcelain=v1 -z`、`diff`、`worktree list --porcelain`），带 `core.fsmonitor=false`、`core.quotepath=false` 与 `GIT_OPTIONAL_LOCKS=0`，单次超时 10 秒，输出上限 8 MiB；失败或超时按「没有可报告的内容」处理，不返回错误。
- **可访问范围**与文件 API 相同：`cwd` 必须落在服务器允许的目录根内，否则返回 `403` 与 `"code":"outside_roots"`；缺少 `cwd` 返回 `400` 与 `"code":"cwd_missing"`。
- `status` 的 `files[]` 只列项目目录下的变更：`filePath` 是绝对路径，`status` 为 `modified`、`added`、`deleted`、`renamed`、`untracked`、`conflict`，重命名与复制带 `originalPath`。`additions`/`deletions` 是项目范围内对 `HEAD` 的差异统计，未跟踪文件按行数计入 `additions`（超过 1 MiB、含 NUL 或非 UTF-8 的按 0 计）。
- `diff` 的 `path` 同样必须在允许根内；删除的文件按旧路径比较，未跟踪文件与尚无 `HEAD` 的新文件会合成 `new file mode` 补丁，二进制或超过 1 MiB 的文件返回 `supported:false`。
- `worktrees` 的 `isTopLevel` 表示 `cwd` 就是工作树顶层：页面只在顶层显示工作树列表，子目录不重复父目录的答案。`prunable` 或目录已不存在的 worktree 不出现在列表里，`isMain` 标出主检出。
- 本切片**只读**：暂存、提交、切换分支、创建与删除 worktree 都不在其中。

#### 项目目录与信任

| 方法 | 路径 | 行为 |
|---|---|---|
| `POST` | `/api/cwd/validate` | 校验候选工作目录，返回服务器解析后的绝对路径 |
| `GET` | `/api/project-trust?cwd=` | 该项目是否需要信任、当前是否受信任、记录的决定来自哪一层 |
| `POST` | `/api/project-trust` | 记录信任决定（`cwd` + `trusted`） |
| `GET` | `/api/home` | 家目录，供目录选择器使用 |
| `GET` | `/api/default-cwd` | 不指定目录时的默认工作目录（服务器启动目录） |

- `cwd` 接受 `~`、`~/x` 与相对路径；相对路径按服务器启动目录解析。目录不存在、不是目录或不可读时返回 `400`；不存在与不是目录带 `"code":"cwd_missing"`。
- `GET /api/project-trust` 只读取状态，**不记录任何决定**；打开页面或输入路径不会信任项目。
- 只有 `POST` 会写入 `trust.json`。对没有 `.pi/` 或 `.agents/` 资源的目录请求「信任」返回 `409` 与 `"code":"trust_not_required"`；撤销信任始终允许。
- 未信任的项目不会加载其 `.pi/settings.json`、skills、prompt templates 与 `AGENTS.md`；信任状态变化后，**新会话**使用新的结果。
- `decision` 为最近一层记录的决定（可能来自父目录），`inherited` 表示该决定属于祖先目录。

#### 模型、思考级别与工具

| 方法 | 路径 | 行为 |
|---|---|---|
| `GET` | `/api/models` | 模型列表、默认模型与思考级别、每个模型支持的思考级别 |
| `GET` | `/api/models/default` | 默认模型与思考级别 |
| `GET` | `/api/models/enabled` | `--models`/`enabledModels` 过滤后的模型，附 `scoped` 标记 |
| `GET` | `/api/tools/settings` | 当前工具选择与可选工具名 |

- `modelList` 每项含 `provider`、`providerName`、`id`、`name`、`reasoning`、`input`、`contextWindow`、`maxTokens`；`models` 是 `provider:id` 到显示名的映射。
- `thinkingLevels` 按 `provider:id` 给出该模型能表达的级别；模型不接受某级别时不列出，避免界面提供会被静默钳制的选项。
- `get_commands` 在 turn 运行中与 `bash` 运行中都照常回答：模板与 skill 列表是会话目录与设置决定的，与当前轮次无关；会话准备时快照一次，运行中从快照回答。前端只在会话切换时请求一次。
- `get_state`（`GET /api/agent/:id` 的 `state`）带 `contextUsage`：`{tokens, contextWindow, percent}`，`tokens` 与控制层状态行、自动压缩阈值用的是同一个估算（`estimate_context_tokens`），所以仪表与压缩点不会互相矛盾。模型没有 `contextWindow` 时整个字段不出现，而不是给一个 `null`。
- 切换走会话命令：`set_model`（`provider` + `modelId`）、`set_thinking_level`（`level`）、`set_tools`（`toolNames`）。三者都作用于**下一轮**请求。
- `set_thinking_level` 的响应用 `level` 报告实际生效的级别，`requested` 保留请求值；模型不能表达时 `level` 可能低于 `requested`。
- `set_tools` 拒绝未知工具名与空选择，错误信息列出可用工具。
- 这些接口的设置解析在服务器内缓存一次，不随每次请求重读配置。

#### 会话目录与历史

| 方法 | 路径 | 行为 |
|---|---|---|
| `GET` | `/api/sessions` | 跨项目列出全部会话，合并运行状态 |
| `GET` | `/api/sessions?summary=1` | 同一列表的短形状，供侧边栏首次绘制 |
| `DELETE` | `/api/sessions/:id` | 删除会话文件 |
| `GET` | `/api/sessions/:id` | 会话信息、线性树、leaf、最新消息窗口与统计 |
| `GET` | `/api/sessions/:id/context?before=&limit=` | 按 `before` 向上分页的历史窗口 |

- 列表项含 `id`、`cwd`、`name`、`created`、`modified`、`messageCount`、`firstMessage`，以及 picro 增加的 `running` 与 `live`。
- 扫描同时覆盖 `<agent-dir>/sessions` 与显式 `--session-dir`；按修改时间倒序。
- 读不出的会话文件不静默丢弃：列表的 `broken` 数组给出路径与原因，按 id 打开时返回 `500` 与 `"code":"session_unreadable"`。
- `sessionListVersion` 是最新会话的修改时间，供前端判断是否需要重绘。
- 分页以 `before` 为游标，`entryIds` 与 `messages` 一一对应；`hasMore` 表示更早还有内容。
- `limit` 上限 400，缺省 40。`tree` 是单链（picro 不支持分支），`totalActiveMs` 固定为 `0`。

---

### 4.9 首条消息的构造

首条消息按以下顺序拼接：

1. 管道 stdin 的全部内容（若有）。
2. 每个 `@path` 的内容，格式为：

```text
<file name="ABSOLUTE_PATH">
CONTENT
</file>
```

3. 第一个位置参数 `messages[0]`。

后续位置参数各作为一条后续用户消息依次发送。`@` 参数只支持文本文件。图片必须返回错误 `picro: image input is not supported`。

---

