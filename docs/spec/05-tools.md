# 工具

> 属于 [picro 规格](README.md)。覆盖第 8 节与附录 B。

## 8. 工具

### 8.1 选择规则

内置工具：`read`、`bash`、`edit`、`write`。

`defaultTools` / `--tools` 的解析：

1. 如果列表只含 `+name`/`-name`：在继承选择上按顺序增删。
2. 否则：列表中的纯名称构成选择集。随后应用同列表中的 `+`/`-`。
3. `--exclude-tools` 在所有选择之后排除，支持 `*` 模式。
4. `--no-tools` 清空。`--no-builtin-tools` 清空内置工具。
5. 项目设置中的纯名称替换用户选择。只有 `+`/`-` 时，在用户选择上增删。

未知名称：返回错误。工具选择为空时允许启动，但系统提示词的工具列表为 `(none)`。

### 8.2 `read`

```json
{
  "type": "object",
  "properties": {
    "path": { "type": "string", "description": "Path to the file to read (relative or absolute)" },
    "offset": { "type": "number", "description": "Line number to start reading from (1-indexed)" },
    "limit": { "type": "number", "description": "Maximum number of lines to read" }
  },
  "required": ["path"]
}
```

描述：

```text
Read the contents of a file. For text files, output is truncated to 2000 lines or 50KB (whichever is hit first). Use offset/limit for large files. When you need the full file, continue with offset until complete.
```

行为：

- 相对路径按会话 cwd 解析。支持 `~`。必须拒绝读取目录。
- 二进制或无法按 UTF-8 解码的文件：返回错误结果，提示用 `bash` 处理。
- 图片：v1 返回错误 `image input is not supported`。
- `offset` 从 1 开始。越界时返回错误 `Offset N is beyond end of file (M lines total)`。
- 输出是文件原文，不加行号。
- 截断按 8.6。截断时追加可操作的续读提示。

### 8.3 `bash`

```json
{
  "type": "object",
  "properties": {
    "command": { "type": "string", "description": "Shell command to execute" },
    "timeout": { "type": "number", "description": "Timeout in seconds (optional, no default timeout)" }
  },
  "required": ["command"]
}
```

描述：

```text
Execute a bash command in the current working directory. Returns stdout and stderr. Output is truncated to last 2000 lines or 50KB (whichever is hit first). If truncated, full output is saved to a temp file. Optionally provide a timeout in seconds.
```

行为：

- shell：`settings.shellPath` > `$SHELL` > `/bin/bash` > `/bin/sh`，调用方式为 `<shell> -c <command>`。
- `shellCommandPrefix` 拼在命令前，用换行或 `;` 分隔。
- cwd 是会话 cwd。cwd 不存在时返回错误。
- 合并 stdout 和 stderr，实时流式读取。UI 增量显示，模型只收到最终截断结果。
- 超时：发送 `SIGTERM`，2 秒后发送 `SIGKILL`，并终止整个进程组（Unix）。
- 非零退出码：结果 `isError: true`，正文末尾追加 `Command exited with code N`。
- 中止：结果 `isError: true`，正文追加 `Command aborted`。
- 截断：保留**最后** 2000 行或 50 KB。完整输出写入 `<tmp>/picro-bash-<id>.log`，并在正文中给出路径。
- 注入 5.7 的 `PI_*` 变量。

### 8.4 `edit`

```json
{
  "type": "object",
  "properties": {
    "path": { "type": "string", "description": "Path to the file to edit (relative or absolute)" },
    "edits": {
      "type": "array",
      "description": "One or more targeted replacements. Each edit is matched against the original file, not incrementally. Do not include overlapping or nested edits. If two changes touch the same block or nearby lines, merge them into one edit instead.",
      "items": {
        "type": "object",
        "properties": {
          "oldText": { "type": "string", "description": "Exact text for one targeted replacement. It must be unique in the original file and must not overlap with any other edits[].oldText in the same call." },
          "newText": { "type": "string", "description": "Replacement text for this targeted edit." }
        },
        "required": ["oldText", "newText"]
      }
    }
  },
  "required": ["path", "edits"]
}
```

描述：

```text
Edit a single file using exact text replacement. Every edits[].oldText must match a unique, non-overlapping region of the original file. If two changes affect the same block or nearby lines, merge them into one edit instead of emitting overlapping edits. Do not include large unchanged regions just to connect distant changes.
```

行为：

- 读取原文件，保留 BOM。按 LF 匹配，写回时保留原文件的换行风格。
- 每个 `oldText` 必须在原文中恰好出现一次。出现 0 次或多次都返回错误，错误中列出出现次数。
- 所有 edits 互不重叠。重叠时返回错误。
- 原子写入：先写临时文件再 rename，保留权限。同一路径的 edit/write 通过进程内互斥锁串行。
- 结果正文：`Successfully replaced N block(s) in <path>.`，并附带 unified diff。
- `details` 保存 `diff`、`patch`、`firstChangedLine`（供 UI 使用，不发给模型）。

### 8.5 `write`

```json
{
  "type": "object",
  "properties": {
    "path": { "type": "string", "description": "Path to the file to write (relative or absolute)" },
    "content": { "type": "string", "description": "Content to write to the file" }
  },
  "required": ["path", "content"]
}
```

描述：

```text
Write content to a file. Creates the file if it doesn't exist, overwrites if it does. Automatically creates parent directories.
```

行为：

- 自动创建父目录。
- 覆盖已有文件。不保留原权限之外的内容。
- 结果正文：`Successfully wrote to <path>`（与 pi 一致）。

### 8.6 通用截断

常量：

```text
DEFAULT_MAX_LINES = 2000
DEFAULT_MAX_BYTES = 50 * 1024
GREP_MAX_LINE_LENGTH = 500   （v1 无 grep 工具，保留常量）
```

规则：

- 行数和字节数两个限制，先到者生效。
- 不返回半行（bash 的末行例外）。
- 头部截断（read）：`[Showing lines A-B of N. Use offset=X to continue.]`
- 尾部截断（bash）：`[Showing lines A-B of N. Full output: /tmp/...]`
- 首行超过字节限制：提示用 `bash: sed -n 'Np' <path> | head -c 51200`。

### 8.7 工具安全边界

v1 没有权限系统，与 pi 一致：工具以进程用户权限运行。规格要求：

- `read`/`edit`/`write` 只限制在会话 cwd 下的相对路径解析。绝对路径允许（与 pi 一致）。
- picro 明确不提供沙箱。文档必须说明这一点。
- 不记录凭证到错误消息或会话。provider 错误正文可以包含响应体，但必须截断到 4 KB。

---


## 附录 B：工具声明 JSON

模型请求中的工具声明形状：

```json
{
  "name": "read",
  "description": "Read the contents of a file...",
  "parameters": { "type": "object", "properties": { "...": {} }, "required": ["path"] }
}
```

`edit` 的 `parameters` 使用 8.4 的 schema。`write`、`bash` 同理。工具顺序与选择顺序一致。

