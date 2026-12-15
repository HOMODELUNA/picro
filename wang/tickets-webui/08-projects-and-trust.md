# 08: 项目目录、文件夹校验与项目信任

**What to build:** 用户可以选择或确认项目目录，新建会话时绑定到该目录；未信任的项目资源不会被加载，信任操作在界面上可见且可撤销。

**Blocked by:** 05

**Status:** ready-for-agent

- [ ] `POST /api/cwd/validate` 校验目录是否存在、可访问
- [ ] `GET/POST /api/project-trust` 返回和更新项目信任状态
- [ ] `GET /api/home` 和 `GET /api/default-cwd` 支持目录选择器
- [ ] 侧边栏或新建会话栏显示当前项目和目录
- [ ] 目录不存在或不可读时，新建会话被拒绝并显示原因
- [ ] 未信任项目时，项目级 settings、skills、prompt templates 和 AGENTS.md 不被加载
- [ ] 信任确认有明确的用户操作，不因打开页面自动信任
- [ ] 信任状态变化后，新会话使用新的信任结果
- [ ] 测试覆盖合法/非法目录、信任/不信任和项目资源加载边界
