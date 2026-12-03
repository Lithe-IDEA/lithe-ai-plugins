# 功能矩阵

| 能力 | 状态 | 备注 |
| --- | --- | --- |
| 在 Agent 窗口运行 Pi | 支持 | `pi --mode rpc` |
| 文本提示 | 支持 | 每回合一条 `prompt` |
| 图片提示 | 支持 | base64 图片块；超过 5 MB 或 8000 像素边长时缩放 |
| 文件 / 文件夹提示 | 支持 | 以 `[@名称](file:///…)` 链接写进正文 |
| 流式文本 | 支持 | `message_update.text_delta` |
| 流式思考 | 支持 | `message_update.thinking_delta` |
| 工具调用展示 | 支持 | 标题、类型、路径、diff、输出 |
| 工具结果 | 支持 | 文本输出；失败标记为 `failed` |
| 权限请求 | 支持 | 扩展的 confirm/select 变成权限请求 |
| 文本问题 | 支持 | 扩展的 input/editor 变成一个文本问题；回合结束未答则取消 |
| 回合中补充输入 | 支持 | `steer`；Pi 响应后才确认 |
| 执行命令 | 支持 | Core 支持 `toolCommands` 时，执行类工具带 `command` |
| 取消回合 | 支持 | `abort` |
| 恢复会话 | 支持 | `--session <id>` |
| 模型选择 | 支持 | `get_available_models` / `set_model` |
| 模型与供应商 | 支持 | `models.json` 的供应商、`settings.json` 的默认模型与供应商；密钥只写入 |
| 思考等级 | 支持 | `get_available_thinking_levels` / `set_thinking_level` |
| 用量 | 支持 | assistant 消息的 usage 汇总 |
| 费用 | 支持 | Pi 的 `cost.total` 非零时报告 `costUsd` |
| 会话列表 / 标题 | 支持 | 会话头 + `session_info` + 首条用户消息 |
| 会话搜索 | 支持 | 用户、assistant 文本、思考和扩展消息片段 |
| 会话详情 | 支持 | 用户、assistant、思考、工具调用与工具结果 |
| MCP 服务器读 | 支持 | 用户级 `mcp.json` |
| MCP 服务器增删 | 支持 | stdio 与 streamable HTTP；SSE 拒绝 |
| MCP 环境变量 / 请求头 | 只给名字 | 值不离开后端 |
| 指令文件 | 支持 | 用户级 `AGENTS.md` |
| 技能目录 | 支持 | `skills` |
| Hooks | 不支持 | Pi 用扩展，没有 shell hooks 配置 |
| Pi 扩展 / Pi 包 | 不由 Lithe 管理 | Pi 自己加载 |
| codemode / tool_search | 不由 Lithe 管理 | Pi 自己的工具，仍可用 |
| 计划（plan） | 不支持 | Pi RPC 没有计划事件 |
| 额度窗口 | 不支持 | 没有对应 RPC 数据 |
| 项目信任 | 不由 Lithe 批准 | 项目 `.pi` 配置由用户信任 |
| 自定义 sessionDir | 不跟随 | 只读环境变量和默认目录 |
| 分支会话 | 按文件顺序 | 旧分支消息也进历史 |
| 终端模式 | 支持 | 清单里的 `terminal` |
| 更新命令 | 支持 | `pi update` |
| npm 安装器 | 支持（macOS/Linux） | Windows 请用官方安装脚本 |
