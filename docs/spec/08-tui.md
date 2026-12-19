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

视口模式（v1 / v0.2）：

| 模式 | v1 | v0.2 | 说明 |
|---|---|---|---|
| `Inline` | 默认 | 兼容模式 | 使用终端正常 scrollback，底部固定一个 inline viewport |
| `Fullscreen` | 静默降级为 `Inline` | 默认 | alternate screen，Transcript 在窗口内滚动 |

`tuiMode` 的取值是 `fullscreen`、`inline`、`regular`。`regular` 是 pi 的旧名，映射到 `Inline`。`--tui-mode` 接受同样的三个值（见 4.6）。v0.2 默认 `Fullscreen`，v1 默认 `Inline`。

Inline 不使用 alternate screen。Fullscreen 进入 alternate screen 并启用鼠标捕获。两种模式在退出、panic、SIGINT 时都必须恢复光标、raw mode 和 bracketed paste。Fullscreen 还要恢复 alternate screen 和鼠标捕获（细节见 11.11.4）。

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
- 流式文本的未完成行留在 tail 中。换行后成为完整行。连续输出超过 `tail_lines` 时，逐行提交最早的行。
- 终端 resize：重新计算换行和 tail 行数。终端负责回滚已提交内容，picro 不尝试重写。
- `Ctrl+O` / `Ctrl+T` 只能影响尚未提交的 tail 行和后续内容，不改动已提交的 tail 行。需要查看旧内容时，用户使用终端自身的 scrollback。

### 11.3 编辑器

- 多行缓冲区，按字符（grapheme）移动。渲染宽度用 `unicode-width` 计算。
- 支持：左右移动、Home/End、退格/删除、Ctrl+A/E、Ctrl+U/K、Ctrl+W、上下历史。
- Enter 发送。Ctrl+J 或 Alt+Enter 插入换行。Shift+Enter 在支持 Kitty keyboard protocol 的终端插入换行。
- bracketed paste 原样插入，不触发补全。
- `@` 触发文件名补全：v1 仅对 cwd 下路径做前缀匹配，不做模糊匹配。Tab 接受候选。
- `/` 只在行首触发 slash command 补全。匹配规则：命令名做大小写不敏感的前缀匹配，前缀命中按声明顺序优先。其余按模糊（子序列）分数回退。两类合并后最多 5 行。Tab 接受候选（匹配规则见 11.8）。
- 终端处理输入法组合区（IME）。picro 只显示最终提交的字符。
- Fullscreen 的 editor 有上下水平边框、1 列横向 padding，高度上限为 `max(5, 终端行数 * 30%)`。补全列表渲染在 editor 下方。Inline 的 editor 无边框，补全列表在上方（见 11.11.2）。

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
| Ctrl+C | 运行中：中止。空闲且输入为空：退出。其他情况：清空输入 |
| Ctrl+D | 空输入时退出 |
| Ctrl+O | Inline：展开最近一次工具输出（以新块追加）；Fullscreen：展开/折叠最新工具卡片 |
| Ctrl+T | Inline：切换后续 thinking 的显示；Fullscreen：折叠/展开当前 thinking 块并切换后续显示 |
| Ctrl+L | 选择模型 |
| Shift+Tab | 循环 thinking level |
| ↑/↓ | 历史 |
| Tab | 接受补全 |
| PgUp/PgDn | Fullscreen：上翻/下翻一页；Inline：v1 不拦截，交给终端 scrollback |
| Home/End、g/G | Fullscreen：跳到最旧/最新内容；编辑器为空时才生效 |
| 鼠标滚轮、左键 | Fullscreen：滚动 3 行；点击工具卡片、thinking 块或资源块展开/折叠 |

终端不支持某组合键时，picro 必须提供等价的 slash command。

### 11.6 输出样式

以下规则是 Inline（v1）的样式。Fullscreen 在 11.11.2 中改用 Markdown 和块渲染。

- 用户消息：`> ` 前缀 + 文本，加粗。Fullscreen 改为带背景色的消息块，不加 `> ` 前缀。
- 助手文本：按行流式提交。Inline 不做完整 Markdown 排版，代码块用两空格缩进，围栏行保留为暗色。Fullscreen 按 Markdown 渲染标题、列表、代码块、行内 code、粗体、斜体和链接文本。
- thinking：`hideThinkingBlock` 为假时，picro 以暗色 `[thinking]` 开头逐行显示。为真时 thinking 不进入 Transcript，只保留在会话中。
- 工具调用：Inline 是单行 `name(args)` 摘要，参数 JSON 超过 120 字符时截断。Fullscreen 是独立卡片，带 pending/success/error 状态，`read`/`bash`/`edit`/`write` 有专用展示。
- 工具结果：默认显示前 10 行。Inline 的 `Ctrl+O` 把最近一次结果以完整内容作为新块追加。Fullscreen 的 `Ctrl+O` 就地展开或折叠卡片。错误用红色。
- 错误：`error:` 前缀，红色。
- 每轮结束更新状态行，并追加一条信息行：

```text
[openai/gpt-5.1 · context 12% · 1.2k in / 300 out · $0.004]
```

- picro 不引入用户可配置的主题系统。颜色来自集中式 token（见 11.11.6），并遵循 `NO_COLOR`。

### 11.7 启动摘要

启动时作为 Transcript 的普通行输出：

```text
picro v0.1.0  openai/gpt-5.1  thinking=medium
cwd: /path
session: <id>  <file or "in-memory">
resources: AGENTS.md, 2 skills, 3 prompts
```

`quietStartup: true` 只保留第一行。`"header"` 保留第一行和快捷键提示。`quietStartup` 不影响错误和信任提示。

### 11.8 Slash commands

| 命令 | 行为 |
|---|---|
| `/help` | 列出命令和快捷键 |
| `/model [pattern]` | 无参数时打开模型菜单（方向键移动、输入即过滤、Enter 选中、Esc 取消）；有参数时直接解析 |
| `/thinking <level>` | 设置并持久化到会话 |
| `/new` | 新建会话 |
| `/resume` | 打开当前目录的会话菜单（同 `/model` 的菜单交互） |
| `/name <name>` | 设置会话名 |
| `/session` | 显示会话信息 |
| `/compact [instructions]` | 手动压缩 |
| `/reload` | 重新加载 settings、skills、prompts、AGENTS.md |
| `/trust` | 保存当前目录的信任决定 |
| `/login <provider>` | 输入 API key 并写入 `auth.json`（可选） |
| `/quit`, `/exit` | 退出 |

`/tree`、`/fork`、`/clone`、`/share`、`/export`、`/copy`、`/debug` 在 v1 必须提示 “not supported”。

`/model` 与 `/resume` 打开的是菜单而不是编号列表：菜单画在编辑器上方（占用补全列表的位置），依次是标题、条目行（当前项标 `(current)`）和按键提示行；`↑`/`↓` 或 `Ctrl+P`/`Ctrl+N` 移动，`Ctrl+U` 清空过滤词，Enter 选中并关闭，Esc 只关闭菜单而不清空编辑器。过滤沿用补全的排序：前缀命中在前，模糊命中在后。最多显示 8 行，选中行始终在窗口内。

命令补全候选显示在编辑器上方，最多 5 行。候选包含命令名和一行描述。命令名做大小写不敏感的前缀匹配，前缀命中按声明顺序优先。其余按模糊（子序列）分数回退，两类合并后最多 5 行。`@` 路径补全不参与模糊匹配，仍按前缀匹配与文件名排序（见 11.3）。

### 11.9 `!` 命令

- `!command`：在会话 cwd 执行，输出作为 `bashExecution` 风格的 user 消息进入上下文。
- `!!command`：执行，但不进入上下文。
- 两者都不注入 `PI_*`，也不使用 bash 工具的截断策略。picro 显示前 200 行，超出时提示用 `!` 重定向到文件。
- 执行期间同样禁用编辑器。Esc 中止。

### 11.10 迁移到 Fullscreen

后续版本增加 `ViewportMode::Fullscreen`：

- 使用 alternate screen，`Transcript` 放进可滚动 widget。
- `insert_before` 提交路径关闭。所有行在 widget 内渲染。
- 增加 PgUp/PgDn、Home/End、`g`/`G` 和可选的鼠标滚轮。
- 状态行固定在底部，编辑器固定在状态行上方。
- 正常退出时打印恢复提示 `To resume this session: picro --session <id>`（见 11.11.4）。

迁移禁止改变 `Transcript`、`Editor`、agent 事件和会话格式，只替换 `tui/render` 的视口实现。

### 11.11 v0.2 parity 目标

本节是 v0.2（TUI parity）的契约。v1 的默认模式是 `Inline`，v0.2 的默认模式是 `Fullscreen`（11.11.1）。11.1–11.10 描述的 Inline 行为继续有效。Fullscreen 的差异集中在本节。

#### 11.11.1 模式

| 模式 | v0.2 |
|---|---|
| `Fullscreen` | 默认模式。alternate screen，根布局是 transcript fill + 固定 dock |
| `Inline` | 兼容模式。`tuiMode` 的 `regular` 和 `inline` 都映射到这里，保持 11.2 的 inline viewport 行为 |

- Fullscreen 根布局：transcript 占满 dock 之上的全部剩余高度。dock 固定在底部，高度随内容收缩。
- Inline 继续用 `insert_before` 把离开 tail 的行提交到终端 scrollback。

#### 11.11.2 元素差异

| 元素 | Fullscreen | Inline（兼容） |
|---|---|---|
| completion | 渲染在 editor 下方 | 保留在 editor 上方 |
| editor | 有上下水平边框，无左右竖边框，高度上限 `max(5, 终端行数 * 30%)` | 保留现有无边框布局 |
| 用户消息 | 不使用 `> ` 前缀，按带背景色的消息块渲染，左右各 1 列 padding；背景填满整行（含文字与 padding 单元格） | 保留 `> ` 前缀 |
| 助手消息 | Markdown：段落、标题、列表、fenced code、行内 code、粗体、斜体、链接文本 | 纯文本逐行 |
| thinking | 可折叠的 Markdown 块，暗色斜体；默认折叠状态由 `hideThinkingBlock` 决定 | `[thinking] ` 前缀逐行 |
| 工具调用 | 独立卡片，pending/success/error 状态，`read`/`bash`/`edit`/`write` 专用展示，`edit` 显示 diff、`write` 显示新增行预览 | 单行 `name(args)` + 结果预览 |
| header | 产品名、版本、模型、thinking、快捷键、可折叠的资源摘要 | 启动摘要作为普通行 |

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

- `status` 槽位保留在顺序中。v0.2 的 running / retry / compaction 状态渲染在 editor 上边框，因此该槽位高度为 0。
- footer 固定两行：
  - 第一行：cwd（home 显示为 `~`）、git branch、session name。
  - 第二行：左侧 input / output / cache read / cache write / cost / context%，右侧 model 与 thinking level。
- 宽度不足时先截断左侧，再省略右侧模型。context 超过 70% 视为 warning，超过 90% 视为 error。
- 高度不足时按 11.11.7 降级。

#### 11.11.4 终端恢复

进入 Fullscreen 后，退出、panic、SIGINT 都必须恢复：

- alternate screen
- 鼠标捕获
- raw mode
- bracketed paste

恢复顺序错误或遗漏任一项都视为 parity 回归。

恢复完成之后，才向 stdout 写退出提示：`To resume this session: picro --session <id>`。写入条件与 pi 一致：

- stdout 是 TTY（输出被重定向时不打扰脚本）；
- 会话已持久化（`--no-session` 不打印）；
- 会话文件在磁盘上存在。

使用非默认会话目录时，命令里会先出现 `--session-dir <dir>`，目录按 shell 规则加引号，整行可以直接复制粘贴回 shell。SIGINT 中止（退出码 130）和非交互模式（print/JSON/RPC）都不打印。

#### 11.11.5 快照基线

TUI parity 用 `TestBackend` 的可见 frame 快照固定：

- 尺寸：`120x40`、`80x24`、`40x15`。
- 目录：`tests/fixtures/tui/<width>x<height>/`。
- 快照只比较可见 frame，不比较终端 scrollback。

`inline-*.txt` 是 Inline 当前行为的基线，后续变更都必须保留它们。`fullscreen-*.txt` 是 Fullscreen 的基线，可以随 Fullscreen 布局变更更新。

#### 11.11.6 颜色 token

所有颜色来自集中式 token：`text`、`muted`、`user`、`assistant`、`thinking`、tool pending/success/error、diff add/remove/context、`info`/`warning`/`error`/`success`、code block、inline code。渲染代码禁止内联硬编码颜色。

`NO_COLOR` 关闭全部前景色和背景色，但保留边框、标记、对齐和修饰符（粗体/斜体），因此结构不变。

v0.2 仍不提供用户可配置的主题文件或主题切换。

#### 11.11.7 窄屏与矮屏降级

- 宽度不足：先截断 footer 左侧，再省略右侧模型。header 和消息按宽度换行。
- `40x15` 下 header、transcript、editor、footer 各占独立行，不重叠。
- 终端高度不小于 8 行时 footer 占两行。高度为 3 至 7 行时降为一行，只保留 usage/context/model。高度小于 3 行时 footer 占 0 行。
- 高度不足时优先保留 editor 和关键状态，transcript 至少保留 1 行。
