# 02: 传输无关的会话控制层

**What to build:** RPC 模式现有的命令循环、运行中命令处理、follow-up 排队和事件输出，被抽成不依赖 stdin/stdout 的会话控制层。RPC 模式行为保持不变，为 HTTP 模式的会话 actor 提供同一套语义。

**Blocked by:** None (can start immediately).

**Status:** ready-for-agent

- [ ] 会话控制层可以接收命令并返回响应，不直接依赖 stdin、stdout 或 JSONL 帧
- [ ] 事件输出通过可替换的写入接口完成，RPC 仍输出原有 JSONL
- [ ] `prompt`、`follow_up`、`abort`、`get_state`、`bash`、`set_model`、`set_thinking_level`、`compact` 等命令语义不变
- [ ] 运行中只接受允许的流式命令，其他命令返回原有错误
- [ ] RPC 的现有测试全部通过，输出帧和退出语义无变化
- [ ] 新增控制层测试，覆盖运行中 abort、follow-up 排队和非法命令
