# 功能矩阵

| 能力 | 状态 | 备注 |
| --- | --- | --- |
| 在 Agent 窗口运行 OMP | 支持 | `omp --mode rpc-ui` |
| RPC 握手 | 支持 | `ready` + `negotiate_protocol` v2 |
| 大帧 | 支持 | `rpc_chunk` 重组，最大 64 MiB |
| 文本提示 | 支持 | 每回合一条 `prompt` |
| 图片提示 | 支持 | base64 图片块，按 1 MiB 帧缩到约 600 KB |
| 文件 / 文件夹提示 | 支持 | 以 `[@名称](file:///…)` 链接写进正文 |
| 流式文本 | 支持 | `message_update.text_delta` |
| 流式思考 | 支持 | `message_update.thinking_delta` |
| 工具调用展示 | 支持 | 标题、类型、路径、diff、输出 |
| 工具结果 | 支持 | 文本输出；失败标记为 `failed` |
| 权限请求 | 部分 | confirm/select；ask/form/input/editor 取消 |
| 取消回合 | 支持 | `abort` |
| 恢复会话 | 支持 | `--resume=<id>` |
| 模型选择 | 支持 | `get_available_models` / `set_model` |
| 思考等级 | 支持 | `get_available_thinking_levels` / `set_thinking_level` |
| 回合结束 | 支持 | `prompt_result`；`session_settled` 兜底 |
| 用量 | 支持 | assistant 消息 + `model_usage` 条目 |
| 费用 | 支持 | `cost.total` 非零时报告 `costUsd` |
| 会话列表 / 标题 | 支持 | 256 字节标题槽、`title_change`、首条用户消息 |
| 会话搜索 | 支持 | 用户、assistant 文本、思考和扩展消息片段 |
| 会话详情 | 支持 | 用户、assistant、思考、工具调用与工具结果 |
| MCP 服务器读 | 支持 | 用户级 `mcp.json` |
| MCP 服务器增删 | 支持 | stdio、http、sse |
| MCP 环境变量 / 请求头 | 只给名字 | 值不离开后端 |
| MCP 禁用列表 | 不显示 | `disabledServers` / `enabledServers` 保留 |
| 指令文件 | 支持 | 用户级 `AGENTS.md` |
| 技能目录 | 支持 | `skills` |
| OMP 扩展 / 插件 | 不由 Lithe 管理 | OMP 自己加载 |
| codemode / tool_search | 不由 Lithe 管理 | OMP 自己的工具，仍可用 |
| 计划（plan） | 不支持 | OMP RPC 没有计划事件 |
| 额度窗口 | 不支持 | 没有对应 RPC 数据 |
| 项目配置 / profile / sessionDir | 不跟随 | 只读清单里的根 |
| 分支会话 | 按文件顺序 | 旧分支消息也进历史 |
| 终端模式 | 支持 | 清单里的 `terminal` |
| 更新命令 | 支持 | `omp update` |
| npm 安装器 | 需要 Bun | 官方安装脚本不需要 Bun |
