# 11: 发布、端到端验证与文档

**What to build:** picro Web UI 可以作为发布物交付：前端构建、Rust 构建、静态资源分发、浏览器端到端测试、规范文档和上游复用说明齐全，用户不需要安装 Node.js 即可运行。

**Blocked by:** 05, 06, 07, 08, 09, 10

**Status:** ready-for-agent

- [ ] `pnpm --dir web build` 产出可发布的前端目录
- [ ] `cargo build --release` 与前端构建的组合流程有文档
- [ ] release 包明确包含哪些前端资源，或明确要求 `--webui-assets`
- [ ] `picro --mode http` 在无 Node.js 环境中可以打开页面并完成一轮对话
- [ ] Playwright 覆盖启动、新建会话、发送、流式回复、停止和刷新恢复
- [ ] 现有 print / JSON / RPC / TUI 测试无回归
- [ ] README 和 spec 增加 HTTP 模式、端口、资源目录、安全边界说明
- [ ] `web/UPSTREAM.md` 记录 pi-web 版本、复制文件、修改文件和已知差异
- [ ] 许可证、版权声明和第三方依赖说明完整
- [ ] 发布前检查静态资源缓存头、`/healthz`、API-only 模式和错误提示
