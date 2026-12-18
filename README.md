# picro

picro 是用 Rust 重写的 [pi](https://pi.dev) 兼容编码代理：单二进制，直接复用 pi 的配置目录、`models.json`、`AGENTS.md` 和会话文件。

- **与 pi 共用配置**：`~/.pi/agent`（settings、`models.json`、`auth.json`、`trust.json`、skills、prompts、sessions）。
- **会话双向可读**：读写 pi v3 JSONL 会话；picro 能继续 pi 的会话，pi 也能继续 picro 的会话。
- **五种运行方式**：交互 TUI（默认 fullscreen，可切 inline）、`-p/--print` 单次输出、`--mode json` JSONL 事件流、`--mode rpc` 常驻命令协议、`--mode http` Web UI 服务。
- **四个内置工具**：`read`、`bash`、`edit`、`write`，输入 schema 与截断语义与 pi 对齐。
- **无 Node.js 依赖**：Provider 只实现 OpenAI-compatible（`openai-completions`）。

范围与行为契约见 [docs/spec/](docs/spec/README.md)（v1.0 规格）。本文档对应当前版本 **0.2.0**。


## 为什么编写 Picro?

Pi 是一个极简的LLM agent, 可是它的安装并不极简, nodejs 便于扩展和二次开发, 却需要额外的100MB存储空间, pi 运行时需要约200M内存, 在低端设备上显得力不从心.

类似的项目, 如 zeroclaw, picoclaw, 更像是为低端设备运行的opencode/openclaw, 在agent定义, 通讯上设计较多. 本项目的目标比他们小一些, 仅仅是一个agent.

这也是名字 Picro (pi + micro) 的由来.

---

## 1. 安装

要求：Rust 1.85+，Linux 或 macOS。

```bash
git clone <repo> picro && cd picro
cargo build --release
./target/release/picro --version
```

或安装到 `~/.cargo/bin`：

```bash
cargo install --path .
```

`cargo test` 需要网络以外的依赖（含 `wiremock`），测试本身不访问真实 provider，也不读写真实 `~/.pi`。

---

## 2. 快速开始

### 2.1 最小 `models.json`

**`models.json` 是唯一的模型来源**：picro 没有内置模型目录，也不访问 `pi.dev`。启动前必须至少声明一个 provider 和一个 model。

`~/.pi/agent/models.json`：

```json
{
  "providers": {
    "openai": {
      "api": "openai-completions",
      "apiKey": "$OPENAI_API_KEY",
      "models": [
        {
          "id": "gpt-5.1",
          "name": "GPT-5.1",
          "reasoning": true,
          "contextWindow": 400000,
          "maxTokens": 32000
        }
      ]
    }
  }
}
```

任选一种方式提供凭证（优先级从高到低）：

1. `--api-key <key>`
2. `~/.pi/agent/auth.json`：

   ```json
   { "openai": { "type": "api_key", "key": "sk-..." } }
   ```

3. `models.json` 里的 `apiKey`（支持字面量、`$ENV`、`!command`）
4. provider 环境变量（如 `OPENAI_API_KEY`）

验证配置：

```bash
picro --list-models
# openai/gpt-5.1 (GPT-5.1)
```

更多字段（`baseUrl`、`headers`、`compat`、`thinkingLevelMap`、`cost`、`modelOverrides`）见 [docs/spec/02-config.md](docs/spec/02-config.md) 与附录 D。

### 2.2 运行

```bash
picro                          # 交互 TUI
picro --tui-mode inline        # 用 v1 的 inline 视口
picro -p "解释这个仓库的结构"    # 单次输出
picro --mode json "跑一下测试"  # JSONL 事件流
picro --mode rpc               # 子进程 JSONL 协议（见 docs/spec/11-rpc.md）
picro --mode http --webui-assets web/dist  # Web UI（默认 127.0.0.1:30141）
picro @src/main.rs 解释入口     # @file 内容随首条消息注入
echo "解释这段错误" | picro     # stdin 作为首条消息
```

交互模式常用按键：`Enter` 发送、`Ctrl+J` 换行、`Ctrl+O` 展开工具输出、`Ctrl+T` 折叠 thinking、`Ctrl+L` 选模型、`Shift+Tab` 循环 thinking level、`Esc` 中止、`Ctrl+C`/`Ctrl+D` 退出。slash 命令补全支持模糊匹配：输入 `/sim` 可以补出 `/skill:simplified-…`，前缀命中仍排在模糊命中之前。完整按键、选择器、窄屏降级说明见 [docs/tui.md](docs/tui.md)。

退出码：`0` 成功、`1` 运行错误、`2` 配置错误、`130` SIGINT 中止。

---

## 3. 配置

### 3.1 目录

```text
~/.pi/agent/                # 可被 PI_CODING_AGENT_DIR 或 --agent-dir 覆盖
  settings.json             # 用户设置
  models.json               # 唯一的 provider/model 定义
  auth.json                 # API key 凭证
  trust.json                # 项目信任记录
  AGENTS.md                 # 项目/用户上下文（也识别 AGENTS.override.md、CLAUDE.md）
  SYSTEM.md                 # 替换系统提示词
  APPEND_SYSTEM.md          # 追加系统提示词
  skills/                   # skills
  prompts/                  # prompt templates
  sessions/                 # 会话 JSONL

<project>/.pi/              # 项目级配置（受信任控制）
  settings.json  SYSTEM.md  APPEND_SYSTEM.md  skills/  prompts/
```

### 3.2 `settings.json` 常用键

| 键 | 默认 | 说明 |
|---|---|---|
| `defaultProvider`、`defaultModel` | 自动 | 默认模型 |
| `defaultThinkingLevel` | `medium` | `off`/`minimal`/`low`/`medium`/`high`/`xhigh`/`max` |
| `enabledModels` | 全部 | 启动与切换时的模型白名单（glob） |
| `defaultTools` | `read,bash,edit,write` | 工具选择 |
| `sessionDir` | agent 会话目录 | 会话目录 |
| `compaction.*` | 启用，`reserveTokens=16384`，`keepRecentTokens=20000` | 自动压缩上下文 |
| `retry.*` | 启用，`maxRetries=3` | Provider 重试与退避 |
| `hideThinkingBlock` | `false` | 不在 transcript 显示 thinking |
| `quietStartup` | `false` | `true` 只留首行；`"header"` 保留快捷键提示 |
| `tuiMode` | `fullscreen` | `fullscreen` / `inline` / `regular`（=inline） |
| `defaultProjectTrust` | `ask` | `ask` / `always` / `never`（仅用户级） |
| `shellPath`、`shellCommandPrefix` | `$SHELL` | `bash` 工具使用的 shell |

未列出的键忽略并警告一次；`theme`、`packages`、`extensions`、`transport` 在 0.2.0 中不生效。完整列表见 [docs/spec/02-config.md](docs/spec/02-config.md)。

### 3.3 环境变量

| 变量 | 用途 |
|---|---|
| `PI_CODING_AGENT_DIR` | 覆盖 agent 目录 |
| `PI_CODING_AGENT_SESSION_DIR` | 覆盖会话目录 |
| `HTTP_PROXY` / `HTTPS_PROXY` | HTTP 代理 |
| `OPENAI_API_KEY` 等 | provider 凭证 |
| `NO_COLOR` | 关闭 TUI 颜色，保留结构 |
| `PI_OFFLINE` / `--offline` | 兼容参数，0.2.0 不发起模型目录请求，无实际效果 |

`bash` 工具启动的子进程会收到 `AI_AGENT=picro`、`PI_CODING_AGENT=true`、`PI_SESSION_ID`、`PI_SESSION_FILE`、`PI_PROVIDER`、`PI_MODEL`、`PI_REASONING_LEVEL`。用户 `!` 命令不注入这些变量。

---

## 4. 交互模式

TUI 有两种视口：`fullscreen`（默认，alternate screen，transcript 可滚动、工具卡片、Markdown 消息、两行 footer）和 `inline`（v1 滚动式视口，已完成行交给终端 scrollback）。两者共用同一套 transcript、editor、补全和颜色 token。

Slash 命令：

| 命令 | 行为 |
|---|---|
| `/help` | 命令与快捷键 |
| `/model [pattern]` | 选择或直接切换模型（`Ctrl+L` 同效） |
| `/thinking <level>` | 设置 thinking level |
| `/new` | 新建会话，清空当前 transcript |
| `/resume` | 选择并恢复当前目录的会话（重建完整历史） |
| `/name <name>`、`/session` | 会话名 / 会话信息 |
| `/compact [focus]` | 手动压缩上下文 |
| `/reload` | 重新加载 settings、skills、prompts、AGENTS.md |
| `/trust` | 保存当前目录的信任决定 |
| `/quit`、`/exit` | 退出 |

`!command` 在会话 cwd 执行并把输出以 user 消息加入上下文；`!!command` 执行但不入上下文。`/tree`、`/fork`、`/clone`、`/share`、`/export`、`/copy`、`/debug` 在 0.2.0 明确提示不支持。

`/model` 无参与 `/resume` 目前打印编号列表，按编号选择；`/login` 尚未实现，凭证请写入 `auth.json`、`models.json` 或使用环境变量。

---

## 5. 工具与安全边界

| 工具 | 行为 |
|---|---|
| `read` | 读文本文件，`offset`/`limit`；输出截断到 2000 行或 50KB（先到者为准） |
| `bash` | 在会话 cwd 执行；保留输出尾部 2000 行 / 50KB；完整输出写入临时文件 |
| `edit` | 精确文本替换，返回带行号的 diff |
| `write` | 覆盖写文件，保留原文件权限语义 |

受保护资源（`.pi/settings.json`、`.pi/SYSTEM.md`、`.pi/skills/`、`.pi/prompts/`、`.agents/skills/` 等）在首次加载前触发项目信任判定：`--approve` / `--no-approve` → `trust.json` → `defaultProjectTrust` → 交互询问 `Trust project resources? [y/N]`（print/JSON 模式视为不信任）。`AGENTS.md`、`CLAUDE.md` 不受信任控制。

---

## 6. 会话

- 格式：pi v3 JSONL，只写线性链；读取时只走最后一个叶子（不做 `/tree` 导航）。
- 位置：`~/.pi/agent/sessions/`（或 `sessionDir` / `PI_CODING_AGENT_SESSION_DIR` / `--session-dir`）。
- 继续会话：`-c/--continue`（当前目录最近会话）、`--session <path|id>`、`--session-id <id>`、交互内 `/resume`。
- 内存会话：`--no-session`。
- 退出提示：交互模式正常退出时会打印 `To resume this session: picro --session <id>`，整行可直接复制粘贴；`--no-session`、`stdout` 被重定向或 SIGINT 中止时不打印。
- 上下文压缩：达到阈值自动压缩（`compaction.*`），也可 `/compact`；压缩结果作为专用块显示。

---

## 7. Skills 与 prompt templates

- skills：`SKILL.md` 只作为说明文本加载，picro **不执行** skill 里的脚本。
- prompt templates：`prompts/` 下文件可通过 `/name` 形式调用。
- 自定义路径：`settings.skills` / `settings.prompts`，或 CLI `--skill` / `--prompt-template`。
- `enableSkillCommands: false` 只是隐藏补全候选，手动输入仍然可用。

---

## 8. 与 pi 1.10.0 的兼容矩阵

逐条对应 [docs/spec/README.md 附录 C](docs/spec/README.md)：

| 项目 | pi 1.10.0 | picro 0.2.0 |
|---|---|---|
| 运行时 | Node.js | Rust 单二进制 |
| 扩展 | TypeScript 扩展 | 不支持 |
| MCP | 内置 | 不支持（规划中） |
| RPC / SDK | 有 | `--mode rpc` 支持 24 条命令（无 `steer`/`fork`/`tree`/`export_html`）；无 SDK |
| 全屏 TUI | 默认全屏 | 默认 fullscreen；`--tui-mode inline` / `tuiMode: "inline"` 保留 v1 inline 视口 |
| 模型来源 | 内置目录 + pi.dev catalog | 只读 `models.json` |
| Provider | 全部 | 只有 `openai-completions`；`anthropic-messages` 条目被忽略并警告 |
| 分支 / fork / tree | 有 | 无；只读会话最后叶子 |
| 图片输入 | 支持 | 不支持 |
| skills | 支持，可含脚本 | 只读 `SKILL.md`，不执行脚本 |
| OAuth | 支持 | 不支持（仅 API key） |
| prompt cache | 支持 | 不支持 |
| 主题 | 主题文件与切换 | 只有一套内置颜色 token + `NO_COLOR`，不支持主题文件 |
| 包管理 | 支持 | 不支持 |
| `AI_AGENT` | `pi` | `picro` |
| 默认 preamble | “inside pi” | “inside picro” |
| `--list-models --mode json` | 未定义 | 输出 JSON 数组 |
| 截断后的完整输出 | 保存 | 保存（临时文件前缀不同） |
| `models-store.json` | 读写 | 不读不写 |
| 鼠标 / 剪贴板 | 滚轮、点击、复制选择 | 滚轮滚动与点击展开；文本选择交回终端（`Shift`） |

---

## 9. 已知限制

- 无 TypeScript 扩展、无 Pi packages、无 MCP、无 SDK。
- 只有 OpenAI-compatible API；Anthropic Messages、Bedrock、Vertex、OAuth 均不支持。
- 无图片输入、图片粘贴、文件拖放、终端图片协议。
- 无分支导航与 fork；会话只按线性链读写。
- 无语法高亮；Markdown 只渲染结构与代码块。
- 无用户可配置主题，仅内置 token 与 `NO_COLOR`。
- pending 消息只做展示，运行中的 follow-up/steering 队列尚未实现（运行中仍只能中止）。
- 无模型目录网络请求；模型必须在 `models.json` 中声明。
- `/login` 未实现；`/model`（无参）与 `/resume` 仍是编号选择，不是列表选择器。
- RPC 模式没有 `steer`（轮内注入）、`fork`/`clone`/`tree`、`export_html`、扩展 UI 子协议与图片输入；`bash` 只发一条完整输出而不是增量分块。

更细的差距清单见 [docs/extension-gaps.md](docs/extension-gaps.md)。

---

## 10. 开发

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

### 静态 musl 二进制

发布产物是两份完全静态的 musl 二进制（x86_64 与 aarch64）。`reqwest` 使用 `rustls`，`ring` 需要面向 musl 的 C 编译器：

```bash
rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl

# x86_64：musl-tools 提供 musl-gcc
cargo build --release --target x86_64-unknown-linux-musl

# aarch64：需要 aarch64 的 musl 交叉工具链（例如 musl.cc 的 aarch64-linux-musl-cross）
export PATH="/opt/aarch64-linux-musl-cross/bin:$PATH"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=/opt/aarch64-linux-musl-cross/bin/aarch64-linux-musl-gcc
export CC_aarch64_unknown_linux_musl=/opt/aarch64-linux-musl-cross/bin/aarch64-linux-musl-gcc
cargo build --release --target aarch64-unknown-linux-musl
```

产物：`target/<target>/release/picro`，`file` 显示 `statically linked` / `static-pie linked`。

- 规格：`docs/spec/`（01 CLI、02 配置、03 模型、04 agent、05 工具、06 提示词、07 会话、08 TUI、09 协议、10 架构）。
- 用户文档：`docs/tui.md`（TUI 模式、按键、选择器、窄屏降级）。
- 测试约定：不访问网络、不读写真实 `~/.pi`、不启动真实终端（PTY 测试用临时目录 + 假 provider）。
- 本机若预置了 `PI_*` 环境变量（例如 `PI_MODEL`），先 `unset` 再跑测试，否则 `src/tui/shell.rs` 的既有测试会因继承变量而误报。
- 分支：`feat/<area>` → `develop`（`--no-ff`）→ `master`（发布）。

---

## 11. 文档索引

| 文档 | 内容 |
|---|---|
| [docs/spec/README.md](docs/spec/README.md) | 决策、目标、兼容矩阵、里程碑、与 pi 的差异 |
| [docs/spec/01-cli.md](docs/spec/01-cli.md) | 命令行参数、退出码 |
| [docs/spec/02-config.md](docs/spec/02-config.md) | 目录、settings、`models.json`、`auth.json`、信任、环境变量 |
| [docs/spec/03-models.md](docs/spec/03-models.md) | 模型解析与选择 |
| [docs/spec/04-agent.md](docs/spec/04-agent.md) | agent 循环、流式事件、终止原因 |
| [docs/spec/05-tools.md](docs/spec/05-tools.md) | 四个工具的 schema、截断、安全边界 |
| [docs/spec/06-prompt.md](docs/spec/06-prompt.md) | 系统提示词、AGENTS.md、skills、prompt templates |
| [docs/spec/07-sessions.md](docs/spec/07-sessions.md) | 会话 v3 JSONL、分支投影、上下文重建 |
| [docs/spec/08-tui.md](docs/spec/08-tui.md) | 交互模式、按键、样式、v0.2 parity 契约 |
| [docs/spec/09-protocol.md](docs/spec/09-protocol.md) | JSON 模式事件、错误处理 |
| [docs/spec/10-architecture.md](docs/spec/10-architecture.md) | 模块划分与依赖方向 |
| [docs/spec/11-rpc.md](docs/spec/11-rpc.md) | RPC 模式：帧、命令、事件、关闭语义 |
| [docs/tui.md](docs/tui.md) | TUI 使用说明：模式、按键、选择器、限制 |
| [docs/extension-gaps.md](docs/extension-gaps.md) | 与 pi 的扩展能力差距清单 |

---

## 12. 许可

MIT License，见仓库根目录 [LICENSE](LICENSE)。`Cargo.toml` 声明 `license = "MIT"`。
