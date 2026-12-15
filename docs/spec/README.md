# picro 规格说明

状态：v1.0（2026-12-14 已确认）
参考基线：pi 1.10.0（`~/src/ref/pi-1.10.0`）
参考项目：picoclaw（Go）、zeroclaw 0.9.1（Rust）

本文使用 RFC 2119 的术语：**必须**（MUST）、**应当**（SHOULD）、**可以**（MAY）。未标注的陈述是设计说明，不构成互操作要求。

## 模块索引

| 模块 | 内容 | 章节 |
|---|---|---|
| [01-cli.md](01-cli.md) | 运行形态、模式选择、命令行、退出码 | 3、4 |
| [02-config.md](02-config.md) | 目录布局、settings、models.json、auth、信任、环境变量 | 5、附录 D |
| [03-models.md](03-models.md) | 模型解析、Provider 适配、thinking、重试 | 6 |
| [04-agent.md](04-agent.md) | turn 循环、上下文构建、token 估算 | 7 |
| [05-tools.md](05-tools.md) | read/bash/edit/write、截断、安全边界 | 8、附录 B |
| [06-prompt.md](06-prompt.md) | 系统提示词、AGENTS.md、skills、prompt templates | 9、附录 A |
| [07-sessions.md](07-sessions.md) | 会话 v3 JSONL、压缩、usage | 10 |
| [08-tui.md](08-tui.md) | 交互模式、ratatui inline 布局、按键、slash 命令 | 11 |
| [09-protocol.md](09-protocol.md) | JSON 模式事件、错误分类、退出码 | 12、13 |
| [11-rpc.md](11-rpc.md) | RPC 模式：JSONL 帧、命令、事件、关闭语义 | 18 |
| [10-architecture.md](10-architecture.md) | 模块结构、依赖、并发、测试 | 14、15 |
| 本文件 | 决策、目标、兼容性契约、里程碑、风险、与 pi 的差异 | 0、1、2、16、17、附录 C |

跨模块引用使用章节号，例如“见 8.1”。

非规范说明：[pi 扩展能力与 picro 差距](../extension-gaps.md)，重点覆盖自定义工具、事件 hook 和命令。

---

## 0. 已确认的决策

| 编号 | 决策 | 结论 | 实现影响 |
|---|---|---|---|
| D1 | 配置目录 | 与 pi 共用 `~/.pi/agent` 和项目 `.pi/` | 会话、`auth.json`、`trust.json` 按 pi 格式读写 |
| D2 | v1 接口 | 交互 + `-p/--print` + `--mode json`（v0.2 追加 `--mode rpc`，见 18） | 不做 SDK |
| D3 | Provider | v1 只实现 `openai-completions`。`models.json` 中的 `anthropic` 条目直接忽略。凭证只支持 API key | M1 只交付 OpenAI-compatible |
| D4 | 模型元数据 | **只读 `models.json`** | 不内置模型、不访问 pi.dev、不读写 `models-store.json` |
| D5 | 终端 UI | ratatui 实现。v1 用 inline，v0.2 起默认 fullscreen | v1 用 inline viewport。v0.2 默认 fullscreen，inline 保留为兼容模式 |
| D6 | 会话 | 读写 pi v3 JSONL；只写线性链 | 读分支会话只走最后叶子 |
| D7 | 扩展 | 读取 skills 目录与 `SKILL.md`。不执行脚本。不做 TS 扩展 | prompt templates 保留。MCP 后续 |
| D8 | 平台与栈 | Linux/macOS。运行时用 tokio + reqwest + ratatui | 二进制名 `picro`。沿用 `PI_*`。`AI_AGENT=picro` |

实现顺序：`openai-completions` → 会话/工具 → 交互 TUI → skills/trust。

---

## 1. 目标与非目标

### 1.1 目标

- **G1** 单一 Rust 二进制，不依赖 Node.js、Python 或外部运行时。
- **G2** 直接复用 pi 的配置、上下文文件和会话目录，用户不必维护两套配置。用户必须在 `models.json` 中声明模型。
- **G3** 四个默认工具（`read`、`bash`、`edit`、`write`）的输入 schema、输出语义和截断行为与 pi 对齐。
- **G4** 交互、print、JSON 三种模式共享同一个 agent 内核和会话内核。
- **G5** 会话文件与 pi 双向可读：picro 能继续 pi 的会话，pi 能继续 picro 的会话。
- **G6** 模块边界清晰，核心逻辑可在无终端、无网络的测试中运行。

### 1.2 非目标（v1.0）

- RPC 模式、TypeScript SDK。
- pi 扩展（extension）加载、Pi packages、npm/git 资源安装。
- MCP 服务器，计划在 v1.1。
- 图片输入、内联图片、剪贴板。
- 用户可配置的主题系统（v0.2 只有一套内置颜色 token 和 `NO_COLOR`）。
- 分支导航 `/tree`、`/fork`、`/clone`，`/share`，HTML 导出。
- OAuth 登录与订阅账号。Bedrock、Vertex 云凭证。
- Anthropic Messages provider（v1.1）。v1 忽略 `models.json` 中的 `anthropic` 条目。
- prompt caching、cache warming、`codemode`、子 agent。
- 内置模型目录、pi.dev 模型目录请求、`models-store.json` 读写。
- 执行 skill 中的脚本。skills 只作为说明文本读取。
- Windows 一等支持、自动更新、遥测。
- 与 pi.dev 的版本检查和模型目录 `types=image,classifier`。

### 1.3 参考项目的取舍

- **picoclaw**：单二进制、配置文件驱动的思路可借鉴。它是多渠道个人助理，带有与代码 agent 无关的 gateway、channels、memory、cron 模块，不进入 picro 的范围。
- **zeroclaw**：Rust 的 workspace 拆分、provider 抽象和插件体系可参考。它的 20+ crate、服务化运行时和通道层对“最小 agent”过重。picro 先保持单 crate，等模块边界稳定后再考虑拆分。
- **pi**：配置、会话、工具和提示词是兼容目标。Node/TypeScript 运行时和扩展系统是明确要避免的部分。

### 1.4 设计原则

- **数据兼容优先**：先保证配置文件和会话文件兼容，再保证 CLI 文本兼容，最后才是 JSON 事件兼容。
- **不发明配置**：不增加 pi 没有的配置字段。picro 专有行为用 CLI 参数或环境变量表达。
- **显式失败**：不支持的 pi 参数必须返回错误，不能静默忽略。未知配置字段可以忽略，但必须给出一次警告。
- **单会话单写者**：v1 一个进程只操作一个会话文件。

---

## 2. 兼容性契约

| 项目 | v1 行为 | 说明 |
|---|---|---|
| agent 目录 | 与 pi 相同 | `~/.pi/agent`，可用 `PI_CODING_AGENT_DIR`/`--agent-dir` 覆盖 |
| `settings.json` | 读取子集 | 未知键忽略并警告 |
| `models.json` | **唯一模型来源** | 不内置模型；必须显式声明 provider 与 model |
| `auth.json` | 读取 `api_key` | OAuth 条目忽略；只读不写（`/login` 可选写） |
| `models-store.json` | 不使用 | pi 可继续维护；picro 不读不写 |
| `trust.json` | 读 + 写 pi 格式 | 项目信任 |
| `.pi/` | 读取受信任的项目资源 | settings、SYSTEM、APPEND、skills、prompts |
| `AGENTS.override.md`、`AGENTS.md`、`AGENTS.MD`、`CLAUDE.md`、`CLAUDE.MD` | 与 pi 相同的发现顺序 | 不要求项目信任 |
| 会话 JSONL | 读完整 v3，写线性 v3 | 忽略未知 entry 类型但保留文件 |
| 工具 schema | 与 pi 相同的 4 个工具 | 见第 8 节 |
| 系统提示词 | 相同的 section 名称和顺序 | 文本针对 picro 调整，见第 9 节 |
| CLI | pi 的子集 | 不支持的参数返回错误 |
| JSON 模式事件 | 与 pi 相同的事件名和字段 | 见第 12 节 |
| 进程环境变量 | `PI_*` 会话变量相同 | 见 5.7 |
| Provider 线协议 | v1 只支持 OpenAI Chat Completions | `models.json` 中 `anthropic-messages` 条目忽略；v1.1 加入 |

“兼容”的验收方式见第 15 节：用固定 fixture 和 faux provider 做回归，不依赖真实 API。

注意：pi 的内置模型不会自动出现在 picro。`--model`、`settings.defaultModel` 和 `~/.pi/agent/models.json` 里未声明的模型都视为配置错误。使用前必须把 provider 与 model 写进 `models.json`（见 5.4 和附录 D）。

---

## 16. 里程碑

| 里程碑 | 内容 | 验收 |
|---|---|---|
| M0 | CLI 骨架、配置/目录解析、`models.json` 解析、`--help`/`--version`、`--list-models` | 无模型时给出可操作的配置错误 |
| M1 | OpenAI-compatible provider、print 模式、`read`/`bash`、faux provider | 能完成一次带工具调用的任务 |
| M2 | 会话 v3 读写、上下文构建、`edit`/`write`、`--continue` | 会话与 pi fixture 互读 |
| M3 | ratatui inline 交互、JSON 模式、压缩、thinking | 人工冒烟 + 事件/渲染快照 |
| M4 | skills、prompt templates、项目信任、重试、`@file` | 兼容性矩阵全部通过 |

v0.2：ratatui fullscreen 视口、Markdown 消息、工具卡片、session 回放、pending UI、鼠标滚动与点击、颜色 token（11.11）。

v1.1：Anthropic Messages provider、MCP（stdio）、`-r/--resume`、steering/follow-up、图片输入、`openai-responses`。

---

## 17. 风险

| 风险 | 缓解 |
|---|---|
| pi 格式随版本漂移 | 固定基线 1.10.0。用 fixture 回归。未知字段容忍 |
| 共享 `auth.json`/`trust.json` 并发写 | 文件锁。写临时文件 + rename。只写自己负责的字段 |
| 两个 agent 同时写共享会话文件 | 独占 flock。第二个进程返回错误 |
| OpenAI-compatible 端点差异大 | `compat` 子集 + 明确错误。不猜测 |
| 只支持 `models.json` 导致零配置启动不可用 | 启动错误给出示例路径。README 提供最小配置。文档明确这是 v1 的取舍 |
| ratatui inline 视口的 scrollback 限制 | 已提交行不重写。用 tail 窗口 + `insert_before`。fullscreen 复用同一 Transcript 模型 |
| Rust 异步取消导致子进程泄漏 | 进程组 + `kill_on_drop` + 显式清理；测试覆盖 |
| 终端按键差异 | slash command 等价物；文档列出组合键 |
| 用户期望 pi 全功能 | CLI 明确拒绝 + README 兼容矩阵 |

---

## 附录 C：与 pi 的明确差异

| 项目 | pi 1.10.0 | picro v1 |
|---|---|---|
| 运行时 | Node.js | Rust 单二进制 |
| 扩展 | TypeScript | 无 |
| MCP | 内置 | 无（v1.1） |
| RPC/SDK | 有 | RPC 见 18（24 条命令，`steer`/`fork`/`tree`/`export_html` 不支持）；SDK 无 |
| 全屏 TUI | 默认全屏 | v1 默认 ratatui inline（滚动式）；v0.2 起默认 fullscreen，inline 保留 |
| 模型来源 | 内置目录 + pi.dev catalog | 只读 `models.json` |
| Provider 首期 | 全部 | v1 只有 `openai-completions`。v1 忽略 `anthropic-messages` 配置，v1.1 生效 |
| 分支/fork/tree | 有 | 无；只读最后叶子 |
| 图片 | 支持 | 不支持 |
| skills | 支持，可含脚本 | 只读 `SKILL.md`；不执行脚本 |
| OAuth | 支持 | 不支持 |
| prompt cache | 支持 | 不支持 |
| 主题 | 支持（主题文件、切换） | 只有一套内置颜色 token + `NO_COLOR`，不支持主题文件 |
| 包管理 | 支持 | 不支持 |
| `AI_AGENT` | `pi` | `picro` |
| 默认 preamble | “inside pi” | “inside picro” |
| `--list-models --mode json` | 未定义 | JSON 数组 |
| 输出截断后的完整文件 | 保存 | 保存（不同临时文件前缀） |
| `models-store.json` | 读写 | 不读不写 |

以上差异必须在项目 README 的兼容矩阵中重复列出。

自定义工具、事件 hook、命令、package、MCP 和 codemode 的逐项差距见 [pi 扩展能力与 picro 差距](../extension-gaps.md)。
