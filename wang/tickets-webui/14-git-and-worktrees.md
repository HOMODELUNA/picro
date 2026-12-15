# 14: Git 状态、Diff 与 Worktree 浏览

**What to build:** 用户可以在 Web UI 中查看当前项目的 Git 状态、文件 diff 和已有 worktree；这个切片只读，不创建或删除 worktree。

**Blocked by:** 05, 10

**Status:** ready-for-agent

- [ ] `/api/git/status` 返回当前项目分支和变更文件
- [ ] `/api/git/diff` 返回指定文件的 diff
- [ ] `/api/worktrees` 返回已有 worktree 列表
- [ ] 复用 pi-web 的 Git 与 worktree 展示组件
- [ ] 非 Git 目录、空仓库和分离 HEAD 有明确提示
- [ ] diff 只显示允许范围内的项目文件
- [ ] 会话切换项目时 Git 信息随之切换
- [ ] 测试覆盖正常仓库、非仓库、重命名文件和空 diff
