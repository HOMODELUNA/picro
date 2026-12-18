# 03: 聊天 API 的最小闭环

**What to build:** 通过 HTTP 可以新建会话、发送 prompt、接收 SSE 事件、读取状态并中止运行。这个切片用 HTTP 客户端或 curl 验证，暂不依赖完整前端。

**Blocked by:** 01, 02

**Status:** done

- [x] `POST /api/agent/new` 创建会话并返回真实 session id
- [x] `POST /api/agent/:id` 接受 `prompt`、`abort`、`get_state` 等命令
- [x] `GET /api/agent/:id` 返回运行状态
- [x] `GET /api/agent/:id/events` 返回 `text/event-stream`
- [x] SSE 先发 `connected`，随后发送 `agent_start`、消息、工具事件、`agent_end`、`agent_settled`
- [x] 每 30 秒发送 heartbeat
- [x] 运行中 `abort` 能取消 turn，并收到终止事件
- [x] 同一会话的多个 SSE 客户端都能收到事件
- [x] 客户端断开 SSE 不会取消正在运行的 turn
- [x] `GET /api/agent/running` 返回当前运行中的会话 id
- [x] 错误响应使用 pi-web 的 `{error}` 形状，命令被拒绝时保留可识别的错误状态
- [x] 测试覆盖新建、prompt、abort、多客户端和 SSE 帧格式
