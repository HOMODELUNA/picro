# 07: 模型、思考级别和工具选择

**What to build:** 用户可以在界面中看到可用模型、切换当前模型、选择思考级别和工具预设；选择会作用于下一轮对话，并在刷新后保持。

**Blocked by:** 04

**Status:** ready-for-agent

- [ ] `GET /api/models` 返回 pi-web 形状的模型列表
- [ ] `GET /api/models/default` 和 `GET /api/models/enabled` 可用
- [ ] 模型选择器复用 pi-web 组件，显示 provider、模型名和当前选择
- [ ] 切换模型调用 `set_model`，并影响下一轮对话
- [ ] 思考级别选择器显示模型支持的级别，并调用 `set_thinking_level`
- [ ] 工具预设可以切换；HTTP 层补齐 pi-web 使用的 `get_tools` / `set_tools` 语义，并作用于后续轮次
- [ ] 新会话使用 picro 的默认模型和默认思考级别
- [ ] 未知模型、不可用 provider、缺少凭证时显示明确错误
- [ ] 刷新页面后当前会话的模型和思考级别保持正确
- [ ] 测试覆盖模型列表、切换、enabledModels 过滤和错误路径
