# 04: Web 外壳与聊天界面

**What to build:** 用户在浏览器打开 picro 后，可以新建会话、输入消息、看到流式回复和工具卡片，并停止正在运行的回复。前端使用 `web/` 中的 Vite 工程，复用 pi-web 的聊天展示组件。

**Blocked by:** 01, 03

**Status:** ready-for-agent

- [ ] 在 01 建立的 `web/` 工程上接入 Vite + React + TypeScript，`pnpm dev` 通过代理访问 picro API
- [ ] 复用 pi-web 的消息渲染、Markdown、代码块、工具卡片和主题样式
- [ ] 替换 Next.js 专属依赖：路由、动态导入、图片、字体和构建期环境变量
- [ ] 不把 Next.js 或 pi SDK 打进浏览器 bundle
- [ ] 页面支持新建会话、发送 prompt、流式显示回复、停止运行
- [ ] 工具调用开始、更新、结束能显示为卡片
- [ ] 会话 ID 出现在 URL 中，刷新后仍能打开同一会话
- [ ] 空状态、加载中、发送失败和连接失败有明确提示
- [ ] 前端类型检查和构建通过
- [ ] 关键聊天流程有组件或端到端测试
