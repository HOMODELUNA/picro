# 系统提示词与资源

> 属于 [picro 规格](README.md)。覆盖第 9 节与附录 A。

## 9. 系统提示词与资源

### 9.1 Section 顺序

系统提示词由有序 section 组成。除 `preamble` 外，每个 section 用同名 XML 标签包裹：

```text
preamble
<tools>...</tools>
<rules>...</rules>
<docs>...</docs>
<addendum>...</addendum>
<project_context>...</project_context>
<skills>...</skills>
<model>...</model>
<cwd>...</cwd>
```

- `preamble`：纯文本，无标签。
- 用户 `SYSTEM.md` 替换 preamble。
- `--system-prompt` 替换 preamble。
- `APPEND_SYSTEM.md` 与 `--append-system-prompt` 进入 `addendum`。
- 空 section 省略。

### 9.2 preamble

默认文本：

```text
You are a coding assistant running inside picro, a pi-compatible coding agent harness. Help users inspect files, run commands, and modify code.
```

用户 `SYSTEM.md`（项目受信任时优先于 agent 目录）或 `--system-prompt` 存在时完全替换此文本。

### 9.3 `tools`

按选择顺序列出声明中的工具：

```text
- read: Read file contents
- bash: Execute bash commands (ls, grep, find, etc.)
- edit: Make precise file edits with exact text replacement, including multiple disjoint edits in one call
- write: Create or overwrite files

Additional tools may be available.
```

没有工具时：

```text
(none)

Additional tools may be available.
```

### 9.4 `rules`

按以下顺序生成，去重：

- 若无 `grep`/`find`/`ls` 且有 `bash`：`Use bash for file operations like ls, rg, find`。
- `read`：`Use read to examine files instead of cat or sed.`
- `bash`：`You can inspect PI_* environment variables for current model and session details.`
- `edit`：
  - `Use edit for targeted changes. Batch changes to one file in a single call.`
  - `Each edits[].oldText must exactly and uniquely match the original file. Keep matches short and non-overlapping; merge nearby changes without including large unchanged regions.`
- `write`：`Use write only for new files or complete rewrites.`
- 固定结尾：
  - `Be concise in your responses`
  - `Show file paths clearly when working with files`

每行前缀 `- `。

### 9.5 `docs`

```text
picro documentation:
- README: <picro install dir>/README.md
- Additional docs: <picro install dir>/docs
- When reading picro docs, resolve docs/... under Additional docs, not the current working directory
- picro v1 does not support pi TypeScript extensions, packages, themes, MCP, or RPC
```

路径解析顺序：`PICRO_DOCS_DIR` 环境变量 > 可执行文件同级的 `docs/` > 编译期默认路径。文档只读。模型禁止尝试修改安装目录。

### 9.6 `project_context`

发现规则（与 pi 一致）：

1. `<agent-dir>` 下按 `AGENTS.override.md`、`AGENTS.md`、`AGENTS.MD`、`CLAUDE.md`、`CLAUDE.MD` 取第一个。
2. 从 `cwd` 向上到根目录，每个目录取第一个匹配文件。结果按根→cwd 的顺序排列。
3. 同一文件（按 canonical path）只注入一次。
4. `-nc` 关闭全部。

每个文件渲染为：

```text
<project_instructions path="ABSOLUTE_PATH">
CONTENT
</project_instructions>
```

多个文件用空行分隔。section 开头为 `Project-specific instructions and guidelines:`。

### 9.7 Skills

发现位置（按优先级，同名先发现者胜）：

```text
<agent-dir>/skills/
<project>/.pi/skills/
~/.agents/skills/
<project>/.agents/skills/
<project>/.agents/skills/ 的祖先目录（到仓库根为止）
--skill 指定路径
settings.skills 指定路径
```

规则：

- 目录形式：递归查找 `SKILL.md`。
- 解析 YAML frontmatter 的 `name`、`description`、`disable-model-invocation`。
- `name` 必须匹配 `[a-z0-9]+(-[a-z0-9]+)*`，长度不超过 64 字符。`description` 不超过 1024 字符。
- 无 `description` 的 skill 不加载，并警告。
- 名称冲突保留第一个，并警告。
- picro 不执行 skill 中的脚本。模型通过 `bash` 调用脚本。

系统提示词的 `<skills>` section 使用 pi 的格式：

```text
The following skills provide specialized instructions for specific tasks.
Use the read tool to load a skill's file when the task matches its description.
Resolve relative paths against the skill's directory (parent of SKILL.md). Use absolute paths in tool calls.

<available_skills>
  <skill>
    <name>...</name>
    <description>...</description>
    <location>/abs/path/SKILL.md</location>
  </skill>
</available_skills>
```

`disable-model-invocation: true` 的 skill 不出现在 `<skills>` 中，但仍可通过 `/skill:<name>` 调用。

`/skill:<name> [args]`：读取 `SKILL.md` 全文作为一条用户消息。`args` 追加在全文之后，中间空一行。`enableSkillCommands: false` 时只隐藏补全，手动输入仍有效。

### 9.8 Prompt templates

与 pi 1.10.0 的 prompt template 语义保持一致。唯一差异是 picro 不加载 Pi package 提供的模板。

- 位置：`<agent-dir>/prompts/`、`<project>/.pi/prompts/`、`--prompt-template`、`settings.prompts`。
- 目录形式只加载直接 `.md` 子文件。显式路径可以是嵌套文件。
- frontmatter 字段：`description`、`argument-hint`。缺失 `description` 时使用第一行非空文本。
- 命令名是文件名去 `.md`。
- 替换规则与 pi 相同：`$1`、`$@`、`$ARGUMENTS`、`${1:-default}`、`${@:-default}`、`${@:N}`、`${@:N:L}`。参数按 shell-like 引号规则拆分。
- 展开结果作为普通用户消息进入 agent。
- `/reload` 重新加载模板。新增模板立即出现在命令补全中。

### 9.9 加载失败

单个 skill/template 解析失败不阻止启动。picro 向 stderr 输出一行警告，并在启动摘要中计入 “skipped”。`SYSTEM.md`/`APPEND_SYSTEM.md` 读取失败时，picro 必须返回错误并退出。

---


## 附录 A：默认系统提示词示例

以下为四个默认工具、无项目上下文、无 skills 时的提示词（`<model>` 与 `<cwd>` 省略）：

```text
You are a coding assistant running inside picro, a pi-compatible coding agent harness. Help users inspect files, run commands, and modify code.
<tools>
- read: Read file contents
- bash: Execute bash commands (ls, grep, find, etc.)
- edit: Make precise file edits with exact text replacement, including multiple disjoint edits in one call
- write: Create or overwrite files

Additional tools may be available.
</tools>
<rules>
- Use bash for file operations like ls, rg, find
- Use read to examine files instead of cat or sed.
- You can inspect PI_* environment variables for current model and session details.
- Use edit for targeted changes. Batch changes to one file in a single call.
- Each edits[].oldText must exactly and uniquely match the original file. Keep matches short and non-overlapping; merge nearby changes without including large unchanged regions.
- Use write only for new files or complete rewrites.
- Be concise in your responses
- Show file paths clearly when working with files
</rules>
<docs>
picro documentation:
...
</docs>
<cwd>/path</cwd>
```

