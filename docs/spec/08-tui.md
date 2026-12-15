# 交互模式与 TUI

> 属于 [picro 规格](README.md)。覆盖第 11 节。

## 11. 交互模式与 TUI

### 11.1 渲染架构

交互模式使用 `ratatui` + crossterm backend。

```text
TuiApp
├── Transcript   逻辑行 + 样式 + 换行缓存
├── Editor       多行编辑、光标、历史、补全状态
├── Status       模型、上下文用量、费用
└── Completion   命令/路径候选
```

`Transcript` 是独立于渲染的纯数据。v1 和后续全屏模式共用同一个 `Transcript`、`Editor` 和事件处理，只替换渲染目标。

视口模式：

| 模式 | v1 | 说明 |
|---|---|---|
| `Inline` | 默认 | 使用终端正常 scrollback，底部固定一个 inline viewport |
| `Fullscreen` | 后续 | alternate screen，Transcript 在窗口内滚动 |

`tuiMode` 的设置值 `regular` 映射到 `Inline`。v1 中 `fullscreen` 静默按 `Inline` 运行，不报错。`--tui-mode fullscreen` 在 CLI 上明确拒绝（见 4.6），避免用户误以为已启用全屏。

v1 不使用 alternate screen。退出、panic、SIGINT 时必须恢复光标、raw mode、bracketed paste 和鼠标模式。

### 11.2 Inline 布局

```text
终端 scrollback（已提交的历史）
................................................
................................................
┌ inline viewport ─────────────────────────────┐
│ transcript tail：最近 8 行（v1 常量）           │
│ > 编辑器（1–6 行，随内容增长）                  │
│ [provider/model · ctx 12% · usage · cost]     │
│ （补全候选浮层，位于编辑器上方，0–5 行）         │
└───────────────────────────────────────────────┘
```

- Inline viewport 高度 = `tail_lines + editor_lines + 1`，最大值不超过终端高度的一半。`tail_lines` 在 v1 固定为 8。
- 已完成的 transcript 行通过 `Terminal::insert_before` 提交到 scrollback。离开 tail 窗口的行按顺序提交，保证终端 resize 后仍然可读。
- 流式文本的未完成行留在 tail 中；换行后成为完整行。连续输出超过 `tail_lines` 时，逐行提交最早的行。
- 终端 resize：重新计算换行和 tail 行数；已提交内容由终端负责回滚，不尝试重写。
- `Ctrl+O` / `Ctrl+T` 只能影响尚未提交的 tail 行和后续内容；对已提交行不做事后修改。需要查看旧内容时，用户使用终端自身的 scrollback。

### 11.3 编辑器

- 多行缓冲区，按字符（grapheme）移动；渲染宽度用 `unicode-width` 计算。
- 支持：左右移动、Home/End、退格/删除、Ctrl+A/E、Ctrl+U/K、Ctrl+W、上下历史。
- Enter 发送；Ctrl+J 或 Alt+Enter 插入换行；Shift+Enter 在支持 Kitty keyboard protocol 的终端插入换行。
- bracketed paste 原样插入，不触发补全。
- `@` 触发文件名补全：v1 仅补全 cwd 下路径的前缀；Tab 接受候选。
- `/` 在行首触发 slash command 补全；Tab 接受候选。
- 输入法组合区（IME）由终端处理；picro 只显示最终提交的字符。

### 11.4 运行中的输入

v1 在模型流式输出或工具执行期间禁用编辑器，只接受：

- `Esc`：中止当前运行。
- `Ctrl+C`：中止当前运行。
- `Ctrl+O` / `Ctrl+T`：切换显示开关。

其余按键忽略，并在状态行显示 `running… (Esc to abort)`。steering / follow-up 队列在 v1.1 实现。

### 11.5 按键

| 键 | 行为 |
|---|---|
| Enter | 发送 |
| Ctrl+J / Alt+Enter | 插入换行 |
| Esc | 中止当前运行；空闲时清空输入 |
| Ctrl+C | 有运行时中止；空闲且输入为空时退出；否则清空输入 |
| Ctrl+D | 空输入时退出 |
| Ctrl+O | 展开最近一次工具输出（以新块追加） |
| Ctrl+T | 切换后续 thinking 的显示 |
| Ctrl+L | 选择模型 |
| Shift+Tab | 循环 thinking level |
| ↑/↓ | 历史 |
| Tab | 接受补全 |
| PgUp/PgDn | v1 不拦截，交给终端 scrollback |

终端不支持某组合键时，必须提供 slash command 等价物。

### 11.6 输出样式

- 用户消息：`> ` 前缀 + 文本，加粗。
- 助手文本：按行流式提交；默认不做完整 Markdown 排版。代码块用两空格缩进，围栏行保留为暗色。
- thinking：`hideThinkingBlock` 为假时，以暗色 `[thinking]` 开头逐行显示；为真时不进入 Transcript，只保留在会话中。
- 工具调用：单行 `name(args)` 摘要；参数 JSON 超过 120 字符时截断。
- 工具结果：默认显示前 10 行；`Ctrl+O` 把最近一次结果以完整内容作为新块追加。错误用红色。
- 错误：`error:` 前缀，红色。
- 每轮结束更新状态行，并追加一条信息行：

```text
[openai/gpt-5.1 · context 12% · 1.2k in / 300 out · $0.004]
```

- 不引入主题系统；颜色使用 ratatui 的默认前景/红/绿/黄/暗色，遵循 `NO_COLOR`。

### 11.7 启动摘要

启动时作为 Transcript 的普通行输出：

```text
picro v0.1.0  openai/gpt-5.1  thinking=medium
cwd: /path
session: <id>  <file or "in-memory">
resources: AGENTS.md, 2 skills, 3 prompts
```

`quietStartup: true` 只保留第一行；`"header"` 保留第一行和快捷键提示。`quietStartup` 不影响错误和信任提示。

### 11.8 Slash commands

| 命令 | 行为 |
|---|---|
| `/help` | 列出命令和快捷键 |
| `/model [pattern]` | 无参数时列表选择；有参数时直接解析 |
| `/thinking <level>` | 设置并持久化到会话 |
| `/new` | 新建会话 |
| `/resume` | 选择当前目录的会话 |
| `/name <name>` | 设置会话名 |
| `/session` | 显示会话信息 |
| `/compact [instructions]` | 手动压缩 |
| `/reload` | 重新加载 settings、skills、prompts、AGENTS.md |
| `/trust` | 保存当前目录的信任决定 |
| `/login <provider>` | 输入 API key 并写入 `auth.json`（可选） |
| `/quit`, `/exit` | 退出 |

`/tree`、`/fork`、`/clone`、`/share`、`/export`、`/copy`、`/debug` 在 v1 必须提示 “not supported”。

命令补全候选显示在编辑器上方，最多 5 行；候选包含命令名和一行描述。

### 11.9 `!` 命令

- `!command`：在会话 cwd 执行，输出作为 `bashExecution` 风格的 user 消息进入上下文。
- `!!command`：执行，但不进入上下文。
- 两者都不注入 `PI_*`，不使用 bash 工具的截断策略；显示前 200 行，超出时提示用 `!` 重定向到文件。
- 执行期间同样禁用编辑器；Esc 中止。

### 11.10 迁移到 Fullscreen

后续版本增加 `ViewportMode::Fullscreen`：

- 使用 alternate screen，`Transcript` 放进可滚动 widget。
- `insert_before` 提交路径关闭；所有行在 widget 内渲染。
- 增加 PgUp/PgDn、Home/End、`g`/`G` 和可选的鼠标滚轮。
- 状态行固定在底部，编辑器固定在状态行上方。
- 退出时按 `fullscreenExitOutput` 打印 transcript 摘要或恢复提示。

迁移不得改变 `Transcript`、`Editor`、agent 事件和会话格式；只替换 `tui/render` 的视口实现。

### 11.11 v0.2 parity 目标

本节只记录 v0.2（TUI parity）的目标契约，**不改变** 11.1–11.10 描述的 v1 行为，也不切换运行时默认模式；切换默认值属于后续实现 ticket。

#### 11.11.1 模式

| 模式 | v0.2 |
|---|---|
| `Fullscreen` | 默认模式。alternate screen，根布局是 transcript fill + 固定 dock |
| `Inline` | 兼容模式。`tuiMode` 的 `regular` 和 `inline` 都映射到这里，保持 11.2 的 inline viewport 行为 |

- Fullscreen 根布局：transcript 占满 dock 之上的全部剩余高度；dock 固定在底部，高度随内容收缩。
- Inline 继续用 `insert_before` 把离开 tail 的行提交到终端 scrollback。

#### 11.11.2 元素差异

| 元素 | Fullscreen | Inline（兼容） |
|---|---|---|
| completion | 渲染在 editor 下方 | 保留在 editor 上方 |
| editor | 有上下水平边框，无左右竖边框 | 保留现有无边框布局 |
| 用户消息 | 不使用 `> ` 前缀，按消息块渲染 | 保留 `> ` 前缀 |

#### 11.11.3 dock 与 footer

dock 自上而下固定为：

```text
pending messages
status
widgets above
editor
widgets below
footer
```

- footer 固定两行：
  - 第一行：cwd（home 显示为 `~`）、git branch、session name。
  - 第二行：左侧 usage / context 统计，右侧 model 与 thinking level。
- 宽度不足时按 footer 各行规则截断；v0.2 仍不引入主题系统。

#### 11.11.4 终端恢复

进入 Fullscreen 后，退出、panic、SIGINT 都必须恢复：

- alternate screen
- 鼠标捕获
- raw mode
- bracketed paste

恢复顺序错误或遗漏任一项都视为 parity 回归。

#### 11.11.5 快照基线

TUI parity 用 `TestBackend` 的可见 frame 快照固定：

- 尺寸：`120x40`、`80x24`、`40x15`。
- 目录：`tests/fixtures/tui/<width>x<height>/`。
- 快照只比较可见 frame，不比较终端 scrollback。

`inline-*.txt` 是 Inline 当前行为的基线；后续 ticket 在同一目录增加 Fullscreen 快照，不重写 Inline 基线。
