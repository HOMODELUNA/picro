# 01: HTTP 模式与前端静态资源

**What to build:** 用户运行 `picro --mode http --webui-assets <dir>` 后，可以在浏览器打开 picro 页面；页面资源由 axum 提供，API 与页面同源。没有前端资源时，picro 仍能作为 API-only 服务启动。

**Blocked by:** None (can start immediately).

**Status:** ready-for-agent

- [ ] `picro --mode http` 可启动，默认只监听 `127.0.0.1:30141`
- [ ] 支持 `--host`、`--port`、`--webui-assets`
- [ ] 支持 `PICRO_WEBUI_ASSETS`，命令行参数优先于环境变量
- [ ] `web/` 用 pnpm 初始化，包含 Vite + React + TypeScript 占位页面，`pnpm build` 生成可服务目录
- [ ] 显式指定的资源目录无效时启动失败并给出可操作错误
- [ ] 未指定资源时 API-only 启动，`/` 返回明确提示
- [ ] `/healthz` 返回服务状态
- [ ] 页面、`/assets/*`、SPA fallback 均正确，`/api/*` 不会被回退成 HTML
- [ ] 缓存头符合计划：`index.html` 不缓存，带 hash 的资源长期缓存
- [ ] 静态服务拒绝目录列表和路径穿越
- [ ] 测试覆盖参数优先级、资源缺失、SPA fallback 和安全路径
