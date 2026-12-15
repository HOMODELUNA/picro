# 05: 会话目录与历史浏览

**What to build:** 用户可以在侧边栏看到所有 pi/picro 会话，按项目分组，打开历史会话并继续对话；历史消息可以向上分页加载。

**Blocked by:** 04

**Status:** ready-for-agent

- [ ] `GET /api/sessions?summary=1` 返回可快速绘制的会话摘要
- [ ] `GET /api/sessions` 返回完整会话列表，并合并运行中会话
- [ ] `GET /api/sessions/:id` 返回会话信息、线性树、leaf 和历史窗口
- [ ] `GET /api/sessions/:id/context` 支持按 `before` 向上分页
- [ ] 会话列表包含 id、cwd、名称、创建/修改时间、消息数、首条消息
- [ ] 侧边栏复用 pi-web 的会话列表组件，按项目分组并显示运行状态
- [ ] 打开历史会话后可以看到消息并继续发送
- [ ] 新建会话后侧边栏出现对应行
- [ ] 空列表、会话不存在、文件损坏时有可理解的提示
- [ ] 测试覆盖跨 cwd 扫描、分页不重复、运行状态合并
