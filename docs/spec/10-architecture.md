# 架构与测试

> 属于 [picro 规格](README.md)。覆盖第 14、15 节。

## 14. 架构

### 14.1 单 crate 模块

```text
src/
  main.rs              入口、退出码、信号
  cli.rs               clap 定义、@file、stdin、模式选择
  config/
    mod.rs             解析与优先级
    paths.rs           agent/session 目录、cwd 编码
    settings.rs
    models_json.rs
    auth.rs
    trust.rs
    env.rs
  model/
    mod.rs             Model、Provider、Api、ThinkingLevel
    registry.rs        从 models.json 构建可用模型集合
    resolve.rs         --model/--models 匹配
  provider/
    mod.rs             Provider trait、StreamEvent、重试
    anthropic.rs       v1.1
    openai.rs
    sse.rs
    http.rs
    retry.rs           退避、Retry-After、错误分类
  agent/
    mod.rs             turn 循环、事件
    message.rs         AgentMessage、ContentBlock、Usage
    convert.rs         会话消息 → provider 消息
    abort.rs           CancellationToken、进程清理
  tools/
    mod.rs             Tool trait、registry、选择
    read.rs
    bash.rs
    edit.rs
    write.rs
    diff.rs            edit 的 unified diff
    truncate.rs
    output.rs
  prompt/
    mod.rs             section 构建
    context_files.rs
    skills.rs
    templates.rs
    docs.rs
  session/
    mod.rs             Entry、树、投影
    store.rs           JSONL 读写、锁、命名
    compaction.rs
  modes/
    mod.rs
    interactive.rs
    print.rs
    json.rs
    records.rs        pi 兼容事件记录（JSON 与 RPC 共用）
    rpc/              第 18 章：jsonl.rs 帧、writer.rs、turn.rs、mod.rs 命令循环
    model_ops.rs      模型与 thinking 切换（TUI 与 RPC 共用）
    session_ops.rs    新建/切换会话与统计（TUI 与 RPC 共用）
  shell.rs            `!command` 与 RPC `bash` 的执行（不注入 PI_*）
  tui/
    mod.rs             TuiApp、事件循环、单轮执行
    viewport.rs        视口模式（来自 config）与 fullscreen 滚动模型
    terminal.rs        raw mode、alternate screen、鼠标、panic/SIGINT 恢复
    editor.rs          多行编辑、光标、历史
    transcript.rs      逻辑行、块、样式、换行缓存
    markdown.rs        Markdown 与宽度换行
    blocks.rs          thinking 与状态块
    dock.rs            pending/editor/footer 的 dock 布局
    footer.rs          两行 footer 与截断
    activity.rs        spinner、重试倒计时、压缩状态
    pending.rs         pending 消息区
    tool_render/       工具卡片（read/bash/edit/write 专用）
    replay.rs          session 回放
    mouse.rs           点击命中区域
    theme.rs           颜色 token 与 NO_COLOR
    golden.rs          TestBackend 快照助手
    keys.rs            按键映射
    completion.rs      命令与路径补全
  util/
    text.rs json.rs time.rs fs.rs
```

规则：

- `provider` 不依赖 `session` 或 `tui`。
- `agent` 依赖 `provider`、`tools`、`session` 的抽象，不依赖具体模式。
- `modes` 只做 I/O 和事件翻译；`modes` 不依赖 `tui`（模型/会话操作放在 `model_ops`/`session_ops`，两个模式共用）。
- 所有跨模块数据类型使用 `serde` 可序列化结构，便于 fixture 测试。

### 14.2 依赖

| crate | 用途 |
|---|---|
| `tokio`（rt-multi-thread, macros, process, time, sync, io-util, io-std, signal） | 异步运行时、子进程、RPC 的 stdin、取消 |
| `tokio-util` | `CancellationToken` |
| `reqwest`（rustls-tls, json, stream） | HTTP 与 SSE |
| `eventsource-stream` | SSE 解析 |
| `serde` / `serde_json` | JSON |
| `clap`（derive） | CLI |
| `ratatui`（crossterm backend） | TUI 布局与渲染 |
| `crossterm` | 终端事件、raw mode、粘贴 |
| `uuid`（v7） | session ID |
| `chrono` | ISO 时间戳与毫秒时间 |
| `dirs` | home 目录 |
| `walkdir` | skills 目录递归发现 |
| `serde_yaml_ng` | `SKILL.md` frontmatter |
| `similar` | edit diff |
| `globset` | 工具/模型模式 |
| `fs2` 或 `fd-lock` | 会话文件锁 |
| `anyhow` / `thiserror` | 错误 |
| `futures` | 并行工具执行 |
| `libc`（Unix） | 进程组信号 |
| `tempfile` | bash 完整输出 |
| `unicode-width` | 终端宽度、补全对齐 |
| `unicode-segmentation` | 编辑器按 grapheme 移动 |

开发依赖：`assert_cmd`、`predicates`、`tempfile`、`insta`、`wiremock`（或等价的本地 HTTP mock）。

不引入：`rig`、`async-openai`、`wasmtime`、`mlua`。Provider 协议需要与 pi 的行为对齐，第三方 SDK 会隐藏必要的字段和错误细节。TUI 不使用 `tui-textarea`，编辑器按第 11 节自行实现，以便控制多行、历史和补全行为。

### 14.3 并发模型

- 主任务：CLI → 模式循环。
- 每个 provider 请求是一个可取消的 `async` 任务。
- 工具执行：`futures::future::join_all`；`edit`/`write` 对同一路径加进程内 `Mutex`。
- 输入任务与流任务通过 `mpsc` 通信；Esc/Ctrl+C 通过 `CancellationToken` 广播。
- 阻塞操作（文件读写、diff）放进 `tokio::task::spawn_blocking` 或保持短小同步调用。
- JSON 模式写 stdout 时处理背压（`write_all` + `flush`）。

### 14.4 二进制

- `cargo build --release` 产出 `picro`。
- 建议 profile：`lto = "thin"`、`strip = true`、`panic = "abort"`。
- 目标：Linux x86_64/aarch64、macOS x86_64/aarch64。Windows 不保证 `bash` 工具可用。

---

## 15. 测试

### 15.1 单元测试

| 模块 | 用例 |
|---|---|
| config | 优先级、深合并、`defaultTools` 增删、未知键警告 |
| paths | cwd 编码、session 文件名、`--session` 解析 |
| models.json | provider 默认值、必填校验、模型重复、modelOverrides、无模型报错 |
| model resolve | 精确、provider/id、模糊、多 provider、thinking 后缀、enabledModels 过滤 |
| auth | 优先级、`$ENV`、`!command`、OAuth 忽略 |
| provider | SSE 解析（v1 录制的 OpenAI 字节流；v1.1 加 Anthropic）、tool call 聚合、错误映射 |
| convert | 消息角色/块转换、toolResult 分组、system 折叠 |
| tools/truncate | 行/字节边界、首行超限、空文件 |
| tools/edit | 唯一匹配、重叠拒绝、CRLF、BOM |
| session | v3 读取、叶路径、compaction、context_edit、未知类型 |
| compaction | 触发阈值、cut point、摘要 entry 形状 |
| prompt | section 顺序、skills/templates 渲染、转义 |
| tui | 编辑器状态机、历史、补全、Transcript 换行与 tail 提交（不依赖真实终端） |

### 15.2 Fixture 与快照

- `tests/fixtures/pi-1.10.0/`：从 pi 生成的 settings/models/auth/sessions/skills/prompts 样本。
- `tests/fixtures/sse/`：真实 provider 流的脱敏字节记录。
- 快照测试（`insta` 或自定义 golden）：
  - 完整系统提示词。
  - 工具声明 JSON。
  - 首条 system entry 与会话 JSONL。
  - JSON 模式事件序列。

### 15.3 集成测试

- 内置 `faux` provider（本地 HTTP server）：按脚本返回文本、tool call、错误、慢流。
- CLI 测试（`assert_cmd`）：
  - `picro -p "..."` 输出与退出码。
  - `--mode json` 的记录顺序与字段。
  - 重定向 stdin/stdout 的模式选择。
  - 不支持参数报错。
  - `--mode rpc`：子进程管道往返（`tests/rpc_stdio.rs`），断言 stdout 只有 JSONL、EOF 退出 0。
- RPC 命令语义在 `tests/rpc.rs` 用内存输入/输出驱动，不启动进程。
- 工具测试在临时目录执行真实文件操作和 `bash`。
- 互操作测试：
  - 读取 pi 1.10.0 生成的会话 fixture，构建上下文并与期望消息列表比对。
  - 写出会话，用 JSON schema/fixture 校验；如果环境有 pi，可选执行 `pi --session <file> -p "..."` 的冒烟测试（CI 默认跳过）。

### 15.4 约束

- 测试不得访问真实 provider 或需要 API key。
- 测试不得写用户真实 `~/.pi/agent`；全部使用 `tempdir` + `PI_CODING_AGENT_DIR`。
- 测试默认提供最小 `models.json` fixture，不依赖任何内置模型。
- 网络测试使用本地 mock server；v1 本身不请求模型目录。
- TUI 测试只测状态和换行逻辑，不启动真实终端；用 `ratatui::backend::TestBackend` 做渲染快照。
- RPC 测试不得依赖命令到达顺序的偶然性：运行中命令用可控制的 provider 流（`tests/rpc.rs` 的 `GatedProvider`）或真进程管道。

---

