# 配置

> 属于 [picro 规格](README.md)。覆盖第 5 节与附录 D。

## 5. 配置

### 5.1 目录布局

agent 目录默认 `~/.pi/agent`，项目配置在 `<cwd>/.pi`。

```text
<agent-dir>/
  settings.json          用户设置
  models.json            唯一的 provider/model 定义
  auth.json              API key 凭证
  trust.json             项目信任记录
  AGENTS.md              （或 AGENTS.override.md、CLAUDE.md）
  SYSTEM.md              替换系统提示词
  APPEND_SYSTEM.md       追加系统提示词
  skills/                skills
  prompts/               prompt templates
  sessions/              会话 JSONL
  history                交互历史（picro 自有，可选）
```

项目目录：

```text
<project>/.pi/
  settings.json
  SYSTEM.md
  APPEND_SYSTEM.md
  skills/
  prompts/
```

会话目录默认 `<agent-dir>/sessions/--<编码后的 cwd>--/`。编码规则：去掉开头的 `/` 或 `\`，把 `/`、`\`、`:` 替换为 `-`，两侧各加 `--`。例：`/home/u/proj` → `--home-u-proj--`。

### 5.2 优先级

从高到低：

1. CLI 参数。
2. 环境变量。
3. 受信任的项目 `.pi/settings.json`。
4. 用户 `<agent-dir>/settings.json`。
5. 内置默认值。

合并规则：

- 对象：递归合并，后者覆盖前者。
- `defaultTools`：按 8.1 的特殊规则合并。
- 资源列表（`skills`、`prompts`）：用户级和项目级**拼接**，再按去重规则处理。
- `sessions` 的 `sessionDir`：在项目信任之前读取，与 pi 一致。

### 5.3 `settings.json` 支持的键

未列出的键忽略，并向 stderr 警告一次。

| 键 | 类型 | 默认 | v1 |
|---|---|---|---|
| `defaultProvider` | string | 自动 | 支持 |
| `defaultModel` | string | 自动 | 支持 |
| `defaultThinkingLevel` | enum | `medium` | 支持 |
| `modelThinkingLevels` | object | 无 | 支持 |
| `enabledModels` | string[] | 全部 | 支持 |
| `defaultTools` | string[] | `read,bash,edit,write` | 支持 |
| `sessionDir` | string | agent 会话目录 | 支持 || `compaction.enabled` | bool | `true` | 支持 |
| `compaction.reserveTokens` | number | `16384` | 支持 |
| `compaction.keepRecentTokens` | number | `20000` | 支持 |
| `defaultProjectTrust` | `ask|always|never` | `ask` | 支持，仅用户级 |
| `shellPath` | string | `$SHELL`/`/bin/bash` | 支持 |
| `shellCommandPrefix` | string | 无 | 支持 |
| `retry.enabled` | bool | `true` | 支持 |
| `retry.maxRetries` | number | `3` | 支持 |
| `retry.baseDelayMs` | number | `2000` | 支持 |
| `retry.maxAgentDelayMs` | number | `60000` | 支持 |
| `httpIdleTimeoutMs` | number/`disabled` | `300000` | 支持 |
| `hideThinkingBlock` | bool | `false` | 支持 |
| `quietStartup` | bool/`"header"` | `false` | 支持 |
| `enableSkillCommands` | bool | `true` | 支持 |
| `skills` | string[] | `[]` | 支持 |
| `prompts` | string[] | `[]` | 支持 |
| `tuiMode` | `fullscreen|inline|regular` | `fullscreen` | v0.2 默认 fullscreen（alternate screen）。`inline` 和 `regular` 走 v1 的 inline 视口。非法值返回错误 |
| `theme` | string | `system` | 忽略并警告 |
| `transport` | enum | `auto` | 忽略；只使用 HTTP |
| `packages` | array | `[]` | 忽略并警告 |
| `extensions` | string[] | `[]` | 忽略并警告 |

`modelThinkingLevels` 的键是精确的 `provider/modelId`。`enabledModels` 的匹配规则与 `--models` 相同。

### 5.4 `models.json`

**`models.json` 是 v1 唯一的模型来源。** 没有内置模型目录，不访问 pi.dev，不读写 `models-store.json`。

文件结构：

```json
{
  "providers": {
    "<provider-id>": {
      "name": "...",
      "baseUrl": "...",
      "apiKey": "...",
      "api": "openai-completions",
      "headers": {},
      "authHeader": false,
      "models": [ { "id": "..." } ],
      "modelOverrides": {}
    }
  }
}
```

Provider 级字段：

- `name`：显示名，可选。
- `baseUrl`：API 根地址。`provider-id` 为 `openai` 时可省略，默认 `https://api.openai.com/v1`。其他 provider 必须提供。picro 在 v1 忽略 `anthropic` 条目，该条目不参与解析。
- `api`：v1 只处理 `openai-completions`。provider 或 model 的 `api` 为 `anthropic-messages` 时，picro 跳过该条目并警告一次，不返回错误。model 级设置覆盖 provider 级设置。
- `apiKey`：字面量、`$NAME` 或 `!command`。
- `headers`：请求头。值支持与 `apiKey` 相同的解析方式。
- `authHeader`：为 `true` 时，picro 把解析后的 key 作为 `Authorization: Bearer` 发送。v1 的 OpenAI-compatible 默认使用 Bearer。
- `models[]`：模型定义。至少要有一个模型，否则启动返回配置错误。
- `modelOverrides{}`：按模型 ID 覆盖同文件中的 `models[]` 条目。对象字段逐字段合并，其他字段替换。
- `compat`：`supportsDeveloperRole`、`requiresNonNullAssistantContent`、
  `requiresAssistantAfterToolResult`、`requiresToolResultName`、
  `supportsUsageInStreaming`、`supportsFinishReason`、`maxTokensField`、
  `thinkingFormat`（`openai`/`openrouter`/`deepseek`/`qwen`/`zai`。其他值警告并禁用 thinking）

Model 级字段：

- `id`：必填，发送给 API 的模型 ID。
- `name`：显示名，默认等于 `id`。
- `api`、`baseUrl`：覆盖 provider 级设置。
- `reasoning`：默认 `false`。
- `thinkingLevelMap`：各 thinking level 对应的 provider 值。`null` 表示该级别不可用。
- `input`：默认 `["text"]`。v1 只支持文本。
- `cost`：`input`、`output`、`cacheRead`、`cacheWrite`，单位 USD / 百万 token。缺失按 0 计。
- `contextWindow`：默认 `128000`。
- `maxTokens`：默认 `16384`。
- `headers`、`compat`、`samplingParams`、`samplingParamsByThinkingLevel`。

忽略：`inputLimits`、`promptCache`、`cost.tiers`、`oauth`、`$schema`。

校验规则：

- `providers` 必须是非空对象。
- 每个实际使用的 provider 必须能解析出 `baseUrl` 和 `api`。picro 在解析阶段整条跳过 `api` 为 `anthropic-messages` 的 provider 或 model，并向 stderr 输出一次警告。
- 每个 model 必须有非空 `id`，且同一 provider 内 `id` 不重复。重复时后者覆盖前者并警告。
- 跳过 Anthropic 条目后，所有剩余 model 的 `api` 必须是 `openai-completions`。其他值返回配置错误。
- 如果没有可用模型（全部跳过或未声明），退出码 2，并提示模型配置示例的位置。只有 `modelOverrides` 而没有 `models[]` 的文件视为没有模型，因为 picro 没有内置模型可覆盖。

`apiKey` 与 `headers` 的值支持：

- 字面量。
- `$NAME`：读取环境变量。
- `!command`：执行命令并取 stdout，trim 后使用。进程内缓存，超时 10 秒。

### 5.5 `auth.json`

读取以下结构：

```json
{
  "anthropic": { "type": "api_key", "key": "sk-ant-..." },
  "openrouter": { "type": "api_key", "key": "!secret-tool get openrouter", "env": { "X": "y" } }
}
```

- `type: "api_key"` 支持字面量、`$ENV`、`!command`。
- `type: "oauth"` 条目在 v1 忽略。如果选中的 provider 只有 OAuth 凭证，picro 返回配置错误。
- 凭证解析优先级：`--api-key` > `auth.json` > `models.json` 的 `apiKey` > provider 环境变量。
- `/login <provider>` 可以提示输入 API key 并以 0600 权限写回 `auth.json`。

### 5.6 项目信任

受保护资源（存在任一项时触发信任判定）：

```text
.pi/settings.json
.pi/SYSTEM.md
.pi/APPEND_SYSTEM.md
.pi/skills/
.pi/prompts/
.agents/skills/   （当前目录及祖先目录）
```

判定顺序：

1. `--approve` / `--no-approve`。
2. `trust.json` 中当前目录或最近祖先的记录。
3. `defaultProjectTrust`。
4. `ask`：交互模式询问“Trust project resources? [y/N]”。print/JSON 模式视为 `never`。

`trust.json` 是 `{ "<canonical-path>": true | false }` 的 JSON 对象。`trust.json` 的读写必须与 pi 兼容。`AGENTS.md`、`CLAUDE.md` 不受信任控制，始终加载（除非 `-nc`）。

### 5.7 环境变量

读取：

| 变量 | 用途 |
|---|---|
| `PI_CODING_AGENT_DIR` | 覆盖 agent 目录 |
| `PI_CODING_AGENT_SESSION_DIR` | 覆盖会话目录 |
| `PI_OFFLINE` | 兼容参数；v1 不发起模型目录请求，因此无实际效果 |
| `HTTP_PROXY` / `HTTPS_PROXY` | HTTP 代理 |
| `<PROVIDER_ID>_API_KEY` | provider 凭证。provider ID 转大写，非字母数字字符替换为 `_`。例如 `openai` → `OPENAI_API_KEY` |
| `VISUAL` / `EDITOR` | 外部编辑器（v1 可选） |

向子进程设置：

| 变量 | 值 |
|---|---|
| `AI_AGENT` | `picro` |
| `PI_CODING_AGENT` | `true` |
| `PI_SESSION_ID` | 当前 session ID |
| `PI_SESSION_FILE` | 当前会话文件绝对路径；内存会话不设置 |
| `PI_PROVIDER` | 当前 provider |
| `PI_MODEL` | 当前 model ID |
| `PI_REASONING_LEVEL` | 当前 thinking level |

`PI_*` 会话变量只注入 `bash` 工具启动的进程，不注入用户 `!` 命令。每次命令启动时重新解析。

---


---

## 附录 D：`models.json` 示例

### D.1 OpenAI 官方

```json
{
  "$schema": "https://pi.dev/schemas/models.schema.json",
  "providers": {
    "openai": {
      "baseUrl": "https://api.openai.com/v1",
      "apiKey": "$OPENAI_API_KEY",
      "api": "openai-completions",
      "models": [
        {
          "id": "gpt-5.1",
          "name": "GPT-5.1",
          "reasoning": true,
          "contextWindow": 400000,
          "maxTokens": 128000,
          "cost": { "input": 1.25, "output": 10, "cacheRead": 0.125, "cacheWrite": 0 }
        }
      ]
    }
  }
}
```

### D.2 OpenRouter 或其他 OpenAI-compatible 端点

```json
{
  "providers": {
    "openrouter": {
      "baseUrl": "https://openrouter.ai/api/v1",
      "apiKey": "$OPENROUTER_API_KEY",
      "api": "openai-completions",
      "compat": { "thinkingFormat": "openrouter" },
      "models": [
        {
          "id": "anthropic/claude-sonnet-4.5",
          "name": "Claude Sonnet 4.5",
          "reasoning": true,
          "contextWindow": 200000,
          "maxTokens": 64000
        }
      ]
    }
  }
}
```

本地端点（例如 Ollama、vLLM、llama.cpp server）使用同样的结构，`baseUrl` 指向本地地址，`apiKey` 可以写成任意非空字符串。

### D.3 Anthropic（v1 忽略，v1.1 生效）

```json
{
  "providers": {
    "anthropic": {
      "baseUrl": "https://api.anthropic.com",
      "apiKey": "$ANTHROPIC_API_KEY",
      "api": "anthropic-messages",
      "models": [
        {
          "id": "claude-sonnet-4-5",
          "name": "Claude Sonnet 4.5",
          "reasoning": true,
          "contextWindow": 200000,
          "maxTokens": 64000,
          "cost": { "input": 3, "output": 15, "cacheRead": 0.3, "cacheWrite": 3.75 }
        }
      ]
    }
  }
}
```

### D.4 默认模型

在 `settings.json` 中指定：

```json
{
  "defaultProvider": "openai",
  "defaultModel": "gpt-5.1",
  "defaultThinkingLevel": "medium"
}
```

如果 `models.json` 只有一个可用模型，可以省略 `defaultProvider`/`defaultModel`，picro 直接使用该模型。
