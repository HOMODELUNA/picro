# TUI 使用说明

**状态：** 用户文档，非规范  
**适用版本：** picro v0.2 TUI parity  
**相关规格：** `docs/spec/08-tui.md`（行为契约以规格为准）

本文说明 picro 交互界面的两种模式、按键、显示降级和本轮限制。

---

## 1. 模式

picro 有两种交互界面：

| 模式 | 行为 |
|---|---|
| `fullscreen` | 默认。进入 alternate screen，上方是完整对话记录，下方是固定 dock |
| `inline` | 兼容模式。沿用 v1 的 inline viewport，已完成的行进入终端 scrollback |

选择模式：

```bash
picro                              # 默认 fullscreen
picro --tui-mode inline            # 本次运行使用 inline
picro --tui-mode regular           # regular 是 inline 的别名
```

也可以在 `settings.json` 里设置：

```json
{
  "tuiMode": "inline"
}
```

取值：`fullscreen`、`inline`、`regular`。`regular` 等同于 `inline`。

---

## 2. Fullscreen 布局

```text
┌──────────────────────────────────────────────┐
│ header：版本、模型、thinking、快捷键           │
│ 已加载资源（可折叠）                           │
│                                              │
│ transcript：用户消息、助手 Markdown、          │
│ thinking、状态块、工具卡片                     │
│                                              │
├──────────────────────────────────────────────┤
│ pending：排队消息（可折叠）                    │
│ ──────────────────────────────────────────── │
│ editor：上下边框 + 1 列内边距                 │
│ completion：补全列表（在 editor 下方）         │
│ ──────────────────────────────────────────── │
│ footer 第 1 行：cwd、git branch、session 名    │
│ footer 第 2 行：用量与上下文、模型、thinking   │
└──────────────────────────────────────────────┘
```

要点：

- transcript 占满 dock 之上的全部高度，并可应用内滚动。
- 用户消息是带背景色的块，不加 `> ` 前缀。
- 助手消息按 Markdown 渲染：标题、列表、代码块、行内 code、粗体、斜体、链接文本。
- thinking 块是暗色斜体 Markdown，可以折叠。
- 工具调用是卡片：`read`、`bash`、`edit`、`write` 有专用展示，其他工具用通用卡片。
- `edit` 显示 diff。`write` 显示新增行预览。
- 运行状态、重试倒计时、压缩状态显示在 editor 上边框。
- 退出、panic、SIGINT 都会恢复 alternate screen、鼠标捕获、raw mode 和 bracketed paste。

### Inline 布局

Inline 保持 v1 行为：

- 固定高度 viewport，只显示最近 8 个物理行的 tail。
- 用户消息保留 `> ` 前缀。
- 补全列表在 editor 上方。
- editor 没有上下边框。
- 已完成的行交给终端 scrollback，退出后仍可回看。

两种模式共用 transcript、editor、补全、状态和颜色 token，只替换视口和提交策略。

---

## 3. 按键

### 输入与发送

| 按键 | 作用 |
|---|---|
| `Enter` | 发送当前输入 |
| `Ctrl+J` | 插入换行（多行输入） |
| `Tab` | 接受补全；命令名支持大小写不敏感的模糊匹配，`@` 路径只做前缀匹配 |
| `Esc` | 清空 editor；运行中取消当前回合 |
| `Ctrl+C` | editor 为空时退出。有内容时清空。运行中取消 |
| `Ctrl+D` | editor 为空时退出 |
| `Up` / `Down` | 浏览历史输入 |
| `Ctrl+A` / `Ctrl+E` | 跳到行首 / 行尾 |
| `Ctrl+U` / `Ctrl+K` | 删除到行首 / 行尾 |
| `Ctrl+W` | 删除前一个单词 |
| `Backspace` / `Delete` | 删除字符 |
| `Left` / `Right` | 移动光标 |

`/` 只在行首触发命令补全。命令名同时做前缀匹配和模糊（子序列）匹配。例如 `/sim` 可以补到 `/skill:simplified-…`。

匹配不区分大小写。前缀匹配始终排在模糊匹配之前。两类合并后最多显示 5 行。`@` 路径补全只做前缀匹配，不做模糊匹配。

### 面板

| 按键 | 作用 |
|---|---|
| `Ctrl+O` | 展开/折叠最新工具卡片（Inline：追加完整结果） |
| `Ctrl+T` | 折叠/展开当前 thinking 块，并切换后续 thinking 显示 |
| `Ctrl+L` | 列出模型并进入编号选择 |
| `Shift+Tab` | 循环切换 thinking level |

### Fullscreen 滚动

| 按键或鼠标 | 作用 |
|---|---|
| `PgUp` / `PgDn` | 上翻 / 下翻一页 |
| `Home` / `g` | 跳到最旧内容（仅 editor 为空时） |
| `End` / `G` | 跳到最新内容并恢复跟随（仅 editor 为空时） |
| 鼠标滚轮 | 上滚 / 下滚 3 行 |
| 鼠标左键 | 点击工具卡片、thinking 块或资源块，展开/折叠 |

新输出默认跟随末尾。向上滚动后位置保持不变。滚回底部或按 `End`/`G` 时恢复跟随。

---

## 4. 常用命令

| 命令 | 作用 |
|---|---|
| `/help` | 列出命令和快捷键 |
| `/model [pattern]` | 列出或切换模型 |
| `/thinking <level>` | 设置 thinking level |
| `/new` | 在当前目录开始新会话，清空旧对话 |
| `/resume` | 列出当前目录的会话并选择恢复，恢复后重建完整历史 |
| `/name <name>` | 设置会话名 |
| `/session` | 显示会话信息 |
| `/compact [focus]` | 压缩上下文 |
| `/reload` | 重新加载设置、skills、prompts、AGENTS.md |
| `/trust` | 保存当前项目的信任决定 |
| `/quit`、`/exit` | 退出 |

---

## 5. 主题与 `NO_COLOR`

所有颜色来自集中式 token，包括：

- 文本：`text`、`muted`、`user`、`assistant`、`thinking`
- 工具：pending、success、error
- diff：add、remove、context
- 状态：info、warning、error、success
- 代码：code block、inline code

设置非空 `NO_COLOR` 环境变量后：

```bash
NO_COLOR=1 picro
```

picro 关闭所有前景色和背景色，但保留：

- 边框、滚动条、列表标记、折叠标记
- 对齐、内边距和背景块占位
- 粗体、斜体、下划线

因此 `NO_COLOR` 下布局和结构不变，只去掉颜色。

---

## 6. 窄终端降级

| 情况 | 行为 |
|---|---|
| 40x15 | header、transcript、editor、footer 各占独立行，不重叠 |
| 宽度不足 | footer 先截断左侧，再省略右侧模型。header 和消息按宽度换行 |
| 高度不足 | footer 先降为 1 行，只保留用量/上下文/模型状态 |
| 更矮 | editor 优先于 footer 保留；transcript 至少保留 1 行 |

40x15 是 parity 快照尺寸之一。120x40 和 80x24 同样有快照覆盖。

---

## 7. 性能与长会话

Fullscreen 会缓存已排版块的物理行，并按宽度缓存整个文档：

- 滚动时只重绘可见行，不重新排版全部历史。
- 流式输出每帧只重排当前流式块。
- 1000+ 块的会话滚动有自动化基准，断言缓存命中而不是依赖时间。

Inline 模式仍然只排版未提交的 tail。

---

## 8. 本轮限制

以下内容**没有**纳入 v0.2 TUI parity，属于后续独立任务：

- pi 的完整主题系统（主题文件、主题切换、颜色自定义）。picro 只有一套内置 token 和 `NO_COLOR`。
- Logo、wordmark 动画和 easter egg。
- 扩展 widget（status/widgets above、widgets below 的扩展内容）。dock 已保留位置，但只渲染 pending 和 editor。
- 图片输入、图片粘贴、文件拖放和终端图片协议。
- 完整的鼠标复制选择。鼠标捕获只用于滚轮和点击展开。文本选择使用终端自身的修饰键（通常是 `Shift`）。
- 全语言代码语法高亮。当前只渲染 Markdown 结构和代码块，不做高亮。
- pending follow-up/steering 的完整队列语义。pending 区只展示排队消息，回合运行期间的输入仍然禁用。
- pi extension、package 和 MCP 集成。
- 应用内滚动条拖动。滚动条只显示位置，不支持鼠标拖动。
