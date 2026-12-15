# picro Web UI 实施计划

状态：草案
参考基线：pi-web `0.22.2`，pi `1.10.0`
目标版本：picro Web UI v0.1

## 0. 决策摘要

| 编号 | 决策 | 说明 |
|---|---|---|
| W1 | HTTP 服务由 picro 进程内的 axum 提供 | 不引入 Node.js 运行时；HTTP 模式和 CLI 共享 agent 内核 |
| W2 | 前端放在仓库的 `web/`，使用 pnpm 管理 | `web/package.json` + `web/pnpm-lock.yaml`，不引入根目录 Node 工程 |
| W3 | 静态文件目录由 `--webui-assets` 或 `PICRO_WEBUI_ASSETS` 指定 | 命令行优先于环境变量；详见 4.2 |
| W4 | 尽量复用 pi-web 的前端组件、Hook 和类型 | 只替换 Next.js 外壳、API 客户端和服务端路由 |
| W5 | 需要实现的 HTTP API 路径、字段和错误语义与 pi-web 保持一致 | 以 pi-web `0.22.2` 为契约基线；用 adapter 把 picro 数据转换成 pi-web 形状 |
| W6 | picro 不支持的能力显式返回“不支持” | 不伪造数据；前端隐藏或禁用对应入口 |
| W7 | 默认只监听 `127.0.0.1`，同源提供页面和 API | 不启用 CORS；远程访问需要额外的认证设计 |
| W8 | 首版不追求 pi-web 全部功能 | 先完成会话列表、聊天、工具卡片、模型选择和停止/继续 |

---

## 1. 目标与非目标

### 1.1 目标

- **G1** `picro --mode http` 启动一个 Web 服务器，浏览器可以打开 picro 页面并对话。
- **G2** 页面和 `/api/*` 同源，由同一个 axum 服务提供。
- **G3** 前端复用 pi-web 的聊天渲染、Markdown、工具卡片、侧边栏、设置等大部分组件。
- **G4** HTTP API 与 pi-web 对齐，使 pi-web 的前端逻辑和测试 fixture 可以尽量直接复用。
- **G5** 会话仍由 picro 读写 pi v3 JSONL；Web UI 不引入第二套会话格式。
- **G6** 单二进制可发布；前端构建产物可以外置，也可以后续内嵌。
- **G7** 不因为 Web UI 破坏现有 print / JSON / RPC / TUI 模式。

### 1.2 非目标

- 不在首版实现 pi 的 TypeScript 扩展系统。
- 不在首版实现 MCP、Web 插件、子代理、Web Push、终端、文件树、Git、Worktree。
- 不实现 pi-web 的全部设置页。
- 不实现图片输入、fork、clone、`/tree`、HTML 导出。
- 不把 pi SDK 带进浏览器 bundle。
- 不引入 Node.js 作为运行时依赖。

---

## 2. 总体架构

```text
浏览器
  │
  │  HTTP / SSE
  ▼
axum HTTP 服务（picro 进程）
  ├─ /api/*             pi-web 兼容 API
  ├─ /assets/*          前端静态资源
  ├─ /                  前端 index.html
  └─ /healthz           健康检查
        │
        │  mpsc 命令 + oneshot 响应
        │  broadcast 事件
        ▼
SessionActor（每个会话一个）
        │
        ├─ PreparedBase（request / session / tools / context）
        ├─ Provider
        ├─ turn::run_turn
        └─ EventSink / RecordWriter
                │
                ▼
        picro session / JSONL / provider
```

### 2.1 进程结构

```text
picro
  ├─ CLI 解析
  ├─ 选择 RunMode::Http
  ├─ 构造 axum AppState
  │    ├─ SessionRegistry
  │    ├─ Provider
  │    ├─ WebUiAssets
  │    └─ Config
  ├─ 启动 axum
  └─ 优雅退出时关闭所有 SessionActor 和 SSE
```

### 2.2 为什么不在 HTTP 层直接 spawn `picro --mode rpc`

- 每个会话一个子进程，资源开销大。
- RPC 的 stdout 是单客户端 JSONL，不适合多浏览器标签和 SSE 重连。
- 历史快照、会话列表、模型切换需要直接访问 picro 内部状态。
- 进程生命周期、信号、日志和会话锁更复杂。

因此 HTTP 层应复用 picro 库内部的会话能力，而不是把 RPC 模式当后端协议。

---

## 3. 前端技术方案

### 3.1 技术栈

| 项目 | 选择 |
|---|---|
| 构建 | Vite |
| 框架 | React 19 + TypeScript |
| 包管理 | pnpm |
| 样式 | pi-web 现有全局 CSS + CSS 变量 + Tailwind 4 |
| Markdown | `react-markdown` + `remark-gfm` + `remark-math` + `rehype-*` + KaTeX |
| 图表 | Mermaid、PlantUML、SVG |
| 代码高亮 | Prism / `react-syntax-highlighter` |
| 终端 | 首版不启用；后续再引入 xterm |
| 国际化 | 直接复用 pi-web `lib/i18n` |
| 测试 | Vitest + Playwright；选定的 pi-web `.test.mjs` 逐步迁移 |

Node 版本与 pi-web 对齐：`>=22.19.0`。pnpm 版本写入 `web/package.json` 的 `packageManager`。

### 3.2 目录结构

```text
web/
  package.json
  pnpm-lock.yaml
  vite.config.ts
  tsconfig.json
  postcss.config.mjs
  index.html
  UPSTREAM.md
  public/
    icons/
    sw.js                     # 可选，首版可关闭
  src/
    main.tsx
    App.tsx
    api/
      client.ts
      agent.ts
      sessions.ts
      models.ts
      types.ts
    components/
      AppShell.tsx
      SessionSidebar.tsx
      ChatWindow.tsx
      ChatInput.tsx
      MessageView.tsx
      MarkdownBody.tsx
      ...
    hooks/
      useAgentSession.ts
      useSessionEventStream.ts
      useSessionCatalog.ts
      useSessionModels.ts
      ...
    lib/
      agent-events.ts
      agent-event-wire.ts
      api-types.ts
      types.ts
      pi-types.ts             # 本地类型，不依赖 pi SDK
      router.ts               # 替代 next/navigation
      ...
    styles/
      globals.css
      sidebar.css
      settings.css
      ...
```

### 3.3 package.json 脚本

```json
{
  "scripts": {
    "dev": "vite",
    "build": "tsc --noEmit && vite build",
    "preview": "vite preview",
    "typecheck": "tsc --noEmit",
    "test": "vitest run",
    "test:e2e": "playwright test"
  }
}
```

常用命令：

```bash
pnpm --dir web install
pnpm --dir web dev
pnpm --dir web build
pnpm --dir web typecheck
```

### 3.4 Vite 配置

```ts
// web/vite.config.ts
export default defineConfig({
  plugins: [react()],
  resolve: {
    alias: { "@": fileURLToPath(new URL("./src", import.meta.url)) },
  },
  define: {
    __PICRO_WEB_VERSION__: JSON.stringify(pkg.version),
  },
  server: {
    port: 30142,
    proxy: {
      "/api": "http://127.0.0.1:30141",
      "/healthz": "http://127.0.0.1:30141",
    },
  },
  build: {
    outDir: "dist",
    sourcemap: false,
  },
});
```

开发时：

```bash
picro --mode http --port 30141 --webui-assets web/dist
pnpm --dir web dev          # 页面在 30142，API 代理到 30141
```

生产时：

```bash
pnpm --dir web build
picro --mode http --port 30141 --webui-assets web/dist
```

### 3.5 复用 pi-web 的策略

#### 原样复制，少量修改

这些模块主要依赖 React、浏览器 API 和 pi-web 自己的展示类型，和 Next.js、pi SDK 耦合低：

- `components/MessageView.tsx`
- `components/MarkdownBody.tsx`
- `components/ExpandableBlock.tsx`
- `components/AnsiText.tsx`
- `components/MermaidBlock.tsx`
- `components/SvgBlock.tsx`
- `components/PlantUmlBlock.tsx`
- `components/ImagePreview.tsx`
- `components/TurnWrittenFiles.tsx`
- `components/CodemodeToolView.tsx`
- `components/TranscriptNotices.tsx`
- `lib/message-display.ts`
- `lib/patch.ts`
- `lib/tool-fields.ts`
- `lib/tool-names.ts`
- `lib/ansi.ts`
- `lib/transcript-notices.ts`
- `lib/i18n/**`
- `lib/types.ts`
- `lib/agent-events.ts`
- `lib/agent-event-wire.ts`
- `app/globals.css`、`app/sidebar.css`、`app/settings.css` 等

复制时保留 pi-web 的 MIT 许可证和版权说明，记录在 `web/UPSTREAM.md`。

#### 需要适配

这些模块和 pi-web 的服务端契约、Next 路由或全局状态有关：

- `components/AppShell.tsx`
- `components/SessionSidebar.tsx`
- `components/ChatWindow.tsx`
- `components/ChatInput.tsx`
- `components/SettingsPanel.tsx`
- `components/FileViewer.tsx`
- `components/FileExplorer.tsx`
- `components/TerminalPanel.tsx`
- `components/DebugPanel.tsx`
- `hooks/useAgentSession.ts`
- `hooks/useSessionEventStream.ts`
- `hooks/useSessionCatalog.ts`
- `hooks/useSessionModels.ts`
- `hooks/useExtensionUi.ts`
- `hooks/useWebCards.ts`

适配原则：

1. 保留 Hook 的状态机和事件 reducer。
2. 替换 API 基础路径和错误类型。
3. 删除或禁用 picro 不支持的功能。
4. 不把 picro 的 Rust 事件模型直接塞进组件；仍然转换成 pi-web 的 `AgentWireEvent` 形状。

#### 不复制

- `app/api/**`
- `proxy.ts`
- `instrumentation.ts` / `instrumentation-node.ts`
- `next.config.ts`
- `app/layout.tsx`、`app/page.tsx`（改为 `index.html` + `main.tsx`）
- 只被服务端使用的 `lib/*`
- `node-pty`、`web-push`、`proper-lockfile`、`undici` 等 Node 依赖

### 3.6 Next.js 替换清单

| pi-web 用法 | web/ 中的替代 |
|---|---|
| `next/navigation` 的 `useRouter` / `useSearchParams` | `src/lib/router.ts`：`history.pushState` + `URLSearchParams` + `popstate` |
| `next/dynamic` | `React.lazy` + `<Suspense>` |
| `next/image` | 普通 `<img>`，保留尺寸和 `loading="lazy"` |
| `next/font/google` | 本地字体或系统字体栈，写入 CSS 变量 `--font-mono` |
| `process.env.NEXT_PUBLIC_APP_VERSION` | Vite `define` 的 `__PICRO_WEB_VERSION__` |
| `process.env.NODE_ENV` | `import.meta.env.PROD` / `import.meta.env.DEV` |
| `app/layout.tsx` 的 metadata | `index.html` 的 `<title>`、`<meta>`、manifest |
| `proxy.ts` 的认证 | axum 中间件 |
| `app/api/**` | picro 的 axum 路由 |

### 3.7 类型依赖处理

pi-web 的客户端类型引用了一些 pi SDK 类型：

- `lib/agent-events.ts` 引用 `AgentSessionEvent`
- `lib/api-types.ts` 引用 MCP 类型
- `MessageView.tsx` 引用 `@earendil-works/pi-ai/utils/json-parse`

处理方式：

1. `web/src/lib/pi-types.ts` 定义 picro Web UI 需要的结构化类型：
   - `AgentMessage`
   - `AssistantMessage`
   - `ToolResultMessage`
   - `AgentSessionEvent`
   - `SessionInfo`
   - `SessionTreeNode`
   - `ToolEntry`
2. 不把 `@earendil-works/*` 放进 `web/package.json` 的运行时依赖。
3. `parseStreamingJson` 改为本地实现，或复制 pi 的等价小函数。
4. 只在 TypeScript 层面保留结构兼容，避免浏览器 bundle 带上 pi SDK。

### 3.8 首版裁剪

为了尽快跑通，首版可以：

- 关闭 `TerminalPanel`、`FileViewer`、`FileExplorer`、`SettingsPanel` 中的未实现部分。
- 关闭 MCP、Plugins、Skills、Subagents、Web Cards、Web Push、Debug 面板。
- 关闭 PWA 和 Service Worker。
- 保留深色/浅色主题、字体、侧边栏、聊天、工具卡片、模型选择。

后续再逐项恢复。

---

## 4. axum HTTP 服务

### 4.1 命令行

新增运行模式：

```bash
picro --mode http [--host 127.0.0.1] [--port 30141] [--webui-assets <dir>]
```

`src/cli.rs`：

```rust
pub enum RunMode {
    Interactive,
    Print,
    Json,
    Rpc,
    Http,
    ListModels,
}
```

参数：

| 参数 | 环境变量 | 默认值 | 说明 |
|---|---|---|---|
| `--mode http` | — | — | 启动 HTTP 服务 |
| `--host <host>` | `PICRO_WEB_HOST` | `127.0.0.1` | 绑定地址 |
| `--port <port>` | `PICRO_WEB_PORT` | `30141` | 监听端口 |
| `--webui-assets <dir>` | `PICRO_WEBUI_ASSETS` | 见 4.2 | 前端构建产物目录 |

`--webui-assets` 只在 HTTP 模式有效；其他模式传入时返回参数错误。

### 4.2 静态资源目录解析

优先级从高到低：

1. `--webui-assets <dir>`
2. `PICRO_WEBUI_ASSETS`
3. 编译期内嵌资源（后续 feature `embed-webui`）
4. debug 构建下的仓库路径 `web/dist`
5. 无前端资源，API-only 模式

行为：

- 命令行或环境变量显式指定目录但目录不存在、缺少 `index.html`：启动失败，返回明确错误。
- debug 构建找不到 `web/dist`：打印提示，仍启动 API-only。
- release 构建没有内嵌资源且未指定目录：启动 API-only，并在 `/` 返回 503 和构建提示。

解析后保存绝对路径到 `AppState`，避免工作目录变化影响静态服务。

### 4.3 路由顺序

```text
1. /healthz
2. /api/*            JSON API、SSE
3. /assets/*         带 hash 的静态资源
4. 其他 GET/HEAD    静态文件；不存在时回退 index.html
5. 其他方法          404
```

规则：

- `/api/*` 永远不返回 `index.html`。
- SPA fallback 只对 `GET`/`HEAD` 且 `Accept: text/html` 生效。
- 静态目录不开启目录列表。
- 拒绝路径穿越；使用 `tower_http::services::ServeDir` 或等价的规范化路径检查。
- `/api` 的 404 返回 JSON，不返回 HTML。

### 4.4 缓存头

| 路径 | Cache-Control |
|---|---|
| `/`、`/index.html` | `no-cache, no-store, must-revalidate` |
| `/assets/*`、带 hash 的文件 | `public, max-age=31536000, immutable` |
| `/sw.js` | `public, max-age=0, must-revalidate` |
| `/manifest.webmanifest` | `public, max-age=0, must-revalidate` |
| `/api/*` | `no-store` 或接口自身指定 |

### 4.5 安全

首版：

- 默认只绑定 `127.0.0.1`。
- 不启用 CORS。
- 校验 `Host`，防止 DNS rebinding。
- 请求体大小限制。
- API 不信任客户端传入的任意绝对路径；文件相关接口必须有 allow-list。
- SSE 不压缩、不缓冲。

后续可选：

- `PICRO_WEB_PASSWORD` / `--password`。
- Cookie 会话，供 `EventSource` 使用。
- Origin 校验、登录失败节流。
- 反向代理模式下的 `PICRO_WEB_ALLOWED_HOSTS`。

---

## 5. 后端模块结构

```text
src/
  modes/
    http/
      mod.rs             启动 axum、AppState、优雅退出
      cli.rs             HTTP 模式参数
      assets.rs          静态资源解析与 ServeDir
      auth.rs            首版 Host 检查；后续密码认证
      routes/
        mod.rs           路由汇总
        health.rs
        sessions.rs
        agent.rs
        models.rs
        tools.rs
        cwd.rs
        trust.rs
      api_types.rs       pi-web 兼容的 JSON 形状
      adapter/
        session.rs       picro Session → SessionData / SessionInfo
        events.rs        picro record → AgentWireEvent
        state.rs         get_state → AgentStateResponse
        models.rs        picro Model → ModelEntry
      sse.rs             SSE 编码、心跳、背压
    control.rs           从 rpc Host 抽出的会话命令循环
    rpc/
      mod.rs             只保留 stdin/stdout JSONL 适配
```

### 5.1 `control` 模块

当前 `src/modes/rpc/mod.rs` 的 `Host` 已经包含：

- `Command` 解析；
- `HostState`；
- `dispatch()`；
- `run_follow_ups()`；
- `run_turn()`；
- `handle_streaming()`；
- `bash()`；
- `maybe_compact()`；
- `success` / `failure` 响应。

需要把它从 `Source` 和 `SharedWriter` 解耦。

目标接口：

```rust
pub enum Command {
    Prompt { message: String, reply: oneshot::Sender<Result<Value, AppError>> },
    FollowUp { message: String, reply: oneshot::Sender<Result<Value, AppError>> },
    Abort { reply: oneshot::Sender<Result<Value, AppError>> },
    GetState { reply: oneshot::Sender<Result<Value, AppError>> },
    SetModel { provider: String, model_id: String, reply: oneshot::Sender<Result<Value, AppError>> },
    Compact { reply: oneshot::Sender<Result<Value, AppError>> },
    Bash { command: String, exclude_from_context: bool, reply: oneshot::Sender<Result<Value, AppError>> },
    // ...
}

pub struct SessionHandle {
    pub id: String,
    pub tx: mpsc::Sender<Command>,
    pub events: broadcast::Sender<Arc<Value>>,
    pub cancel: CancellationToken,
}
```

RPC 模式：

```text
Source -> Command -> SessionActor -> SharedWriter
```

HTTP 模式：

```text
HTTP JSON -> Command -> SessionActor -> broadcast -> SSE
```

### 5.2 SessionActor

每个会话一个 tokio task：

```text
loop:
  select! {
    command = rx.recv() => handle command
    turn_result = &mut turn, if running => finish turn
  }
```

语义：

- 一个会话同一时间只运行一轮。
- 运行中只接受 `abort`、`follow_up`、`get_state`、`abort_bash`。
- 其他命令返回“运行中不可用”，和 RPC 模式一致。
- `prompt` 在开始运行前立即回复“已接受”，结果通过事件流返回。
- `agent_end` / `agent_settled` 后处理排队的 follow-up。
- 空闲超时后关闭 actor，释放会话锁和 provider 资源。
- 服务器退出时取消所有 turn，flush 会话文件，关闭 SSE。

`PreparedBase` 的构造可能在文件 I/O 上阻塞，启动会话时用 `spawn_blocking`。

### 5.3 SessionRegistry

```rust
pub struct SessionRegistry {
    sessions: RwLock<HashMap<String, Arc<SessionHandle>>>,
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}
```

职责：

- 按 session id 查找或惰性启动会话。
- 合并并发启动请求，避免同一会话启动两次。
- 记录运行中、等待输入、等待子代理的 session id。
- 空闲回收。
- 删除会话时先关闭 actor，再删除文件。
- 发现磁盘会话被其他 picro/pi 进程追加时，按需丢弃旧 actor 并重新打开。

### 5.4 事件总线

沿用 `EventSink` + `RecordWriter`：

```rust
struct BroadcastWriter {
    tx: broadcast::Sender<Arc<Value>>,
}

impl RecordWriter for BroadcastWriter {
    fn record(&self, value: &Value) -> Result<(), AppError> {
        let _ = self.tx.send(Arc::new(value.clone()));
        Ok(())
    }
}
```

每个事件增加：

- `seq`：单调递增序号；
- `sessionId`：便于前端调试；
- 必要时增加服务端时间戳。

`broadcast` 使用有界容量。慢客户端：

1. 先尝试发送；
2. `Lagged` 时：
   - 丢弃可重建事件（`*_delta`、`tool_execution_update`、`bash_output`）；
   - 积压超过阈值时关闭 SSE，让客户端重连并重新取快照。

### 5.5 SSE

端点：

```text
GET /api/agent/:id/events?holder=<pageId>
```

响应头：

```text
Content-Type: text/event-stream
Cache-Control: no-cache, no-transform
Connection: keep-alive
X-Accel-Buffering: no
```

行为：

1. 立即写出注释行，推动代理发送响应头。
2. 启动或接管会话。
3. 先发 `connected`：
   ```json
   {"type":"connected","sessionId":"...","isStreaming":false,"pendingExtensionUiIds":[]}
   ```
4. 重放：
   - 正在运行的工具调用；
   - 待处理的扩展 UI（picro 首版为空）；
   - 启动错误；
   - 当前流式消息快照（如果支持）。
5. 转发事件。
6. 每 30 秒发一次 `{"type":"heartbeat"}`。
7. 客户端断开时取消订阅。

`EventSource` 不能设置 Authorization 头；如果后续启用密码认证，SSE 使用同源 Cookie。

---

## 6. pi-web 兼容 API

### 6.1 契约原则

- 路径与 pi-web `app/api/**/route.ts` 一致。
- JSON 字段名与 pi-web 一致（camelCase）。
- 成功响应：

  ```json
  {"success": true, "data": ...}
  ```

- 错误响应：

  ```json
  {"error": "..."}
  ```

- 命令类型与 pi 的 RPC 命令名一致：
  `prompt`、`follow_up`、`abort`、`get_state`、`set_model`、`compact`、`bash` 等。
- 不修改 pi-web 已有字段的语义。
- picro 特有的字段只放在新增字段中，前端必须能忽略。

### 6.2 阶段划分

#### P0：骨架

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/healthz` | 健康检查 |
| GET | `/` | 前端 index.html |
| GET | `/assets/*` | 静态资源 |

#### P1：聊天闭环

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/sessions?summary=1` | 侧边栏摘要 |
| GET | `/api/sessions` | 完整会话列表 |
| GET | `/api/sessions/:id` | 会话详情、树、历史窗口 |
| GET | `/api/sessions/:id/context` | 历史分页 |
| GET | `/api/sessions/:id/state` | 会话状态 |
| GET | `/api/agent/running` | 运行状态轮询 |
| GET | `/api/agent/:id` | agent 状态 |
| POST | `/api/agent/new` | 新建会话 |
| POST | `/api/agent/:id` | 发送命令 |
| GET | `/api/agent/:id/events` | SSE 事件流 |
| POST | `/api/agent/:id/lease` | 会话租约 |

#### P2：页面基本可用

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/models` | 模型列表 |
| GET | `/api/models/default` | 默认模型 |
| GET | `/api/models/enabled` | enabledModels |
| POST | `/api/models/refresh` | 刷新模型（可返回空操作） |
| GET/PUT | `/api/tools/settings` | 工具预设 |
| POST | `/api/cwd/validate` | 目录校验 |
| GET/POST | `/api/project-trust` | 项目信任 |
| GET | `/api/home` | home 目录 |
| GET | `/api/default-cwd` | 默认 cwd |

#### P3：可选面板

| 路径 | 首版策略 |
|---|---|
| `/api/files/**`、`/api/file-index/**` | 暂不实现，前端隐藏文件面板 |
| `/api/git/**` | 暂不实现 |
| `/api/worktrees` | 暂不实现 |
| `/api/terminal/**` | 暂不实现 |
| `/api/mcp/**` | 暂不实现 |
| `/api/plugins/**`、`/api/skills/**` | 暂不实现 |
| `/api/subagents/**` | 暂不实现 |
| `/api/web-plugins` | 暂不实现 |
| `/api/push/**` | 暂不实现 |
| `/api/app-update` | 暂不实现 |
| `/api/sessions/:id/fork`、`/export`、`/auto-name` | 暂不实现 |
| `/api/auth/**` | 暂不实现 |

未实现接口统一返回：

```json
{"error":"This feature is not supported by picro Web UI yet","code":"unsupported"}
```

HTTP 状态码使用 `501 Not Implemented`。前端不应依赖这些接口成功。

### 6.3 关键数据形状

#### SessionInfo

需与 pi-web `lib/types.ts` 对齐：

```json
{
  "id": "session-id",
  "path": "/home/user/.pi/agent/sessions/...jsonl",
  "cwd": "/project",
  "name": "Session title",
  "created": "2026-01-01T00:00:00.000Z",
  "modified": "2026-01-01T00:00:00.000Z",
  "messageCount": 12,
  "firstMessage": "Hello",
  "transient": false,
  "detailsPending": false
}
```

picro 不支持的 `relation`、`subagent`、`side` 字段可以省略。

#### SessionData

`GET /api/sessions/:id` 返回：

```json
{
  "info": { "...": "SessionInfo" },
  "tree": [],
  "leafId": "entry-id",
  "context": {
    "messages": [],
    "entryIds": [],
    "oldestEntryId": null,
    "hasMore": false,
    "turnsBefore": 0,
    "thinkingLevel": "medium",
    "model": { "provider": "openai", "modelId": "gpt-5.1" }
  },
  "stats": {
    "userMessages": 1,
    "assistantMessages": 1,
    "toolCalls": 0,
    "toolResults": 0,
    "totalMessages": 2,
    "tokens": {},
    "cost": 0
  },
  "totalActiveMs": 0,
  "snapshotRevision": "..."
}
```

说明：

- picro 首版只支持线性会话，`tree` 返回单链，`leafId` 是最后一条。
- `snapshotRevision` 由文件路径、文件 mtime、条目数、leaf id 计算。
- `totalActiveMs` 首版可以返回 `0`，后续按消息时间戳计算。
- `context.entryIds` 与 `context.messages` 一一对应，供前端分页、编辑、分支使用。
- `deferThinking`、`deferMedia`、`tree=summary` 参数可以接受；首版若忽略，必须返回完整内容，不能返回无法渲染的半成品。

#### AgentStateResponse

与 pi-web `useAgentSession` 读取的字段保持一致：

```json
{
  "model": {"provider": "openai", "id": "gpt-5.1"},
  "thinkingLevel": "medium",
  "isStreaming": false,
  "isPromptRunning": false,
  "isBashRunning": false,
  "isCompacting": false,
  "autoCompactionEnabled": true,
  "queuedMessages": {"steering": [], "followUp": []},
  "contextUsage": {"tokens": 0, "contextWindow": 128000, "percent": 0},
  "systemPrompt": "...",
  "extensionStatuses": [],
  "extensionWidgets": [],
  "extensionFooter": null,
  "extensionHeader": null
}
```

picro 没有扩展系统，扩展相关字段固定为空。

### 6.4 事件形状

以 pi-web `lib/agent-events.ts` 的 `AgentWireEvent` 为准。

必须支持：

```text
connected
heartbeat
agent_start
message_start
message_update
message_end
tool_execution_start
tool_execution_update
tool_execution_end
agent_end
agent_settled
prompt_done
prompt_error
session_ended
session_shutdown
queue_update
auto_retry_start
auto_retry_end
compaction_start
compaction_end
bash_output
```

picro 的 `records.rs` 已经输出 pi 兼容事件，但 HTTP adapter 仍需：

- 去掉 pi-web 不消费的事件：
  - `turn_start`
  - `turn_end`
  - `entry_appended`
  - `bash_execution_update`
- 增加：
  - `connected`
  - `heartbeat`
  - `prompt_done`
  - `prompt_error`
  - `session_ended`
  - `bash_output`
- `message_update` 不发送累积的 `partial` 快照，只发送 delta。
- `tool_execution_start` / `tool_execution_end` 的字段名保持 `toolCallId`、`toolName`、`isError`、`durationMs`。
- `agent_end` 的 `messages` 若太大，可以按 pi-web 的裁剪策略处理。

### 6.5 会话列表

picro 现有 `session::list::list_sessions(dir, cwd)` 只列一个 cwd。HTTP 需要：

1. 扫描 `<agent-dir>/sessions/*`。
2. 读每个 JSONL 的 header 和条目。
3. 按 header 的 cwd 分组。
4. 计算：
   - `id`
   - `path`
   - `cwd`
   - `name`
   - `created`
   - `modified`
   - `messageCount`
   - `firstMessage`
5. 合并 live session。
6. 返回稳定的 `sessionListVersion`，供前端轮询比较。

首版可以每次全量扫描；后续加缓存和文件 mtime 失效。

---

## 7. 实施阶段

### M0：HTTP 骨架和静态资源

- [ ] `--mode http`、`--host`、`--port`、`--webui-assets`
- [ ] `PICRO_WEBUI_ASSETS`
- [ ] axum 启动、优雅退出
- [ ] `/healthz`
- [ ] `ServeDir` + SPA fallback
- [ ] 缓存头、路径安全
- [ ] API-only 模式

验收：

```bash
cargo run -- --mode http --port 30141 --webui-assets web/dist
curl -s http://127.0.0.1:30141/healthz
curl -sI http://127.0.0.1:30141/
```

### M1：SessionActor 和聊天闭环

- [ ] 抽取 `modes/control.rs`
- [ ] RPC 模式改用 control 层，行为不变
- [ ] `SessionRegistry`
- [ ] `mpsc` 命令 + `oneshot` 响应
- [ ] `broadcast` 事件
- [ ] `POST /api/agent/new`
- [ ] `POST /api/agent/:id`
- [ ] `GET /api/agent/:id/events`
- [ ] `GET /api/agent/:id`
- [ ] `POST /api/agent/:id/lease`
- [ ] `GET /api/agent/running`

验收：

- 新建会话并发送 `prompt`；
- SSE 收到 `agent_start` → `message_*` → `agent_end` → `agent_settled`；
- `abort` 能停止正在运行的 turn；
- 多个会话可同时运行，互不阻塞；
- 客户端断开 SSE 不影响 turn。

### M2：会话列表和历史

- [ ] 跨项目扫描会话
- [ ] `GET /api/sessions`
- [ ] `GET /api/sessions/:id`
- [ ] `GET /api/sessions/:id/context`
- [ ] `GET /api/sessions/:id/state`
- [ ] 历史窗口、entry id、leaf id
- [ ] `snapshotRevision`
- [ ] usage/context 统计

验收：

- 侧边栏可以列出 pi 和 picro 创建的会话；
- 打开历史会话能看到消息；
- 运行结束后重新读取会话，内容一致；
- 分页加载不重复、不漏消息。

### M3：模型、工具、目录、信任

- [ ] `/api/models`
- [ ] `/api/models/default`
- [ ] `/api/models/enabled`
- [ ] `/api/tools/settings`
- [ ] `/api/cwd/validate`
- [ ] `/api/project-trust`
- [ ] `/api/home`
- [ ] `/api/default-cwd`
- [ ] `set_model`、`set_thinking_level`

验收：

- 页面能切换模型和思考级别；
- 刷新后模型状态保持；
- 目录校验和项目信任不误放行未授权目录；
- enabledModels 与 picro 的 `--models` 语义一致。

### M4：前端 Vite 工程

- [ ] `pnpm --dir web install`
- [ ] `web/vite.config.ts`
- [ ] `web/index.html`
- [ ] `web/src/main.tsx`
- [ ] `web/src/App.tsx`
- [ ] 复制聊天展示组件
- [ ] 替换 `next/navigation`、`next/dynamic`、`next/image`、`next/font`
- [ ] 替换 API 客户端
- [ ] 类型 shim
- [ ] 主题、i18n、CSS
- [ ] `pnpm --dir web build`

验收：

- `picro --mode http --webui-assets web/dist` 后浏览器打开页面；
- 聊天、Markdown、代码块、工具卡片正常；
- 刷新后会话仍在；
- 浏览器控制台无 Next 相关错误。

### M5：UI 功能补齐

- [ ] 侧边栏分组、置顶、归档
- [ ] 会话搜索
- [ ] 模型选择器
- [ ] 工具预设
- [ ] 设置页中 picro 已实现的部分
- [ ] 主题、字体、移动端布局
- [ ] 错误提示、重连提示
- [ ] 空状态、加载状态

### M6：可选能力

按优先级：

1. 文件浏览/预览
2. Git 状态/diff
3. 终端
4. 会话删除、重命名、fork（若 picro 支持）
5. PWA / Web Push
6. Skills / Plugins / MCP / 子代理 / Web Cards

每个能力都必须先有后端 API，再在前端显示入口。

---

## 8. 测试

### 8.1 Rust

- `tests/http_cli.rs`：参数、环境变量、错误路径。
- `tests/http_static.rs`：静态文件、SPA fallback、缓存头、路径穿越。
- `tests/http_agent.rs`：新建、prompt、abort、SSE、多个客户端。
- `tests/http_sessions.rs`：会话列表、详情、分页、跨 cwd。
- `tests/http_models.rs`：模型列表、默认模型、enabledModels。
- `tests/http_compat.rs`：pi-web fixture 的 JSON 形状对照。

使用现有：

- `wiremock` 做 fake provider；
- `tower::ServiceExt::oneshot` 做无端口集成测试；
- `tempfile` 做隔离 agent/session 目录；
- `assert_cmd` 做真实二进制测试。

### 8.2 前端

- Vitest：
  - 事件 reducer；
  - 会话列表排序；
  - 错误映射；
  - 模型选择；
  - URL 路由。
- Playwright：
  - 打开页面；
  - 新建会话；
  - 发送 prompt；
  - 停止；
  - 刷新恢复；
  - SSE 断线重连（模拟网络中断）。

### 8.3 兼容性

在 `web/UPSTREAM.md` 记录：

- pi-web 版本；
- pi 版本；
- 复制的文件清单；
- 修改过的文件清单；
- 已知差异。

每次升级 pi-web：

1. 对照 `app/api/**` 检查路径和字段。
2. 运行 `tests/http_compat.rs`。
3. 检查前端类型错误。
4. 确认不支持的能力仍然显式失败。

---

## 9. 风险

| 风险 | 影响 | 缓解 |
|---|---|---|
| pi-web API 随版本变化 | 前端契约失效 | 固定基线版本；adapter 集中在一个目录；兼容性测试 |
| `useAgentSession` 过大、耦合深 | 迁移成本高 | 先复用展示组件，再逐步接管状态机 |
| pi SDK 类型泄漏到浏览器 | bundle 变大、构建失败 | 本地 `pi-types.ts`；禁止运行时依赖 `@earendil-sdk/*` |
| SSE 被代理缓冲 | 页面不更新 | `no-transform`、`X-Accel-Buffering: no`、注释行预热、测试代理 |
| picro 与 pi 同时写同一会话 | 历史错乱 | 打开时检查文件 mtime/leaf；运行中禁止外部写入；必要时提示 |
| 前端功能多于后端 | 大量 404 | 首版裁剪入口；`unsupported` 统一错误；后续逐项补齐 |
| 静态资源打包 | 单二进制体积增大 | 先外置 `web/dist`；后续 feature 内嵌 |
| Web 暴露高权限工具 | 远程代码执行 | 默认 loopback；认证和 Host/Origin 检查；文档警告 |

---

## 10. 待确认问题

1. 默认端口是否固定为 `30141`，还是使用 picro 自己的端口。
2. 首版是否内嵌 `web/dist`，还是只支持外置目录。
3. 是否在首版启用密码认证；`EventSource` 的 Cookie 方案如何设计。
4. 是否保留 pi-web 的 PWA / Service Worker。
5. 是否实现文件浏览和终端；它们会显著扩大后端范围。
6. 是否支持 picro 当前不支持的 fork / tree / steer / 图片输入。
7. 是否将 `web/dist` 放入 release 包，或只提供构建脚本。

---

## 11. 交付清单

- [ ] `src/modes/http/` 完整实现
- [ ] `src/modes/control.rs` 抽取完成，RPC 回归测试通过
- [ ] `web/` 可独立 `pnpm install && pnpm build`
- [ ] `picro --mode http --webui-assets web/dist` 可打开页面
- [ ] 核心 API 与 pi-web 契约一致
- [ ] SSE 断线重连可用
- [ ] 会话列表、历史、聊天闭环可用
- [ ] 错误和“不支持”提示明确
- [ ] README 和 docs/spec 增加 HTTP 模式说明
- [ ] `web/UPSTREAM.md` 记录复用来源和差异
- [ ] 许可证和版权声明完整

---

## 附录 A：首版建议保留的 pi-web 文件

```text
components/MessageView.tsx
components/MarkdownBody.tsx
components/ExpandableBlock.tsx
components/AnsiText.tsx
components/MermaidBlock.tsx
components/SvgBlock.tsx
components/PlantUmlBlock.tsx
components/ImagePreview.tsx
components/TurnWrittenFiles.tsx
components/TranscriptNotices.tsx
lib/message-display.ts
lib/markdown.ts
lib/markdown-blocks.ts
lib/patch.ts
lib/tool-fields.ts
lib/tool-names.ts
lib/ansi.ts
lib/transcript-notices.ts
lib/i18n/**
lib/types.ts
lib/agent-events.ts
lib/agent-event-wire.ts
app/globals.css
app/sidebar.css
app/settings.css
```

## 附录 B：首版建议暂缓的 pi-web 文件

```text
app/api/**
proxy.ts
instrumentation*.ts
components/TerminalPanel.tsx
components/FileViewer.tsx
components/FileExplorer.tsx
components/DebugPanel.tsx
components/McpConfig.tsx
components/PluginsConfig.tsx
components/SkillsConfig.tsx
components/AgentsConfig.tsx
hooks/useWebCards.ts
hooks/useExtensionUi.ts
lib/mcp-*.ts
lib/plugin*.ts
lib/subagent*.ts
lib/terminal-*.ts
lib/web-plugins.ts
```

这些文件可以在后续阶段按“先后端 API、后前端入口”的顺序恢复。
