# 功能矩阵

| 能力 | 状态 | 备注 |
| --- | --- | --- |
| 在 Agent 窗口运行 Pi | 支持 | `pi --mode rpc` |
| 最新版本检查 | 支持 | `pi.latestVersion` 问 `https://pi.dev/api/latest-version`，走 `HTTPS_PROXY`、settings.json 的 `httpProxy` 和 `NODE_EXTRA_CA_CERTS`；设了 `PI_OFFLINE` 时不问；清单带安装说明页 `install.url`（2026-12-04 本地后端测试通过，桌面端未发布） |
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
| 模型与供应商 | 支持 | `models.json` 的供应商及其模型 ID、`settings.json` 的默认模型与供应商；密钥只写入 |
| 激活全局模型 | 支持 | 在 Lithe 里为 Pi 激活的全局供应商模型写进该供应商条目的 `models`（`setProviderModels`），Pi 的模型切换只列激活的模型 |
| 协议预设 | 支持 | 加供应商时的四个协议预设，协议名照 pi-ai 1.8.0 的 `KnownApi`：`openai-completions`、`openai-responses`、`anthropic-messages`、`google-generative-ai`；不带地址和密钥，不列厂商或中转站（Lithe-core-rust#266）；每个预设带基础协议名 `wire`，全局供应商据此匹配（Lithe-core-rust#355） |
| 获取模型 / 测试连接 | 支持 | `pi.providers.probe`（`fetchModels`、`testConnection`，Lithe-core-rust#266）：用户要求时按供应商的 `api` 发 Pi 会发的请求（`<base>/models`、`/chat/completions`、`/responses`，Anthropic 的 `/v1/models`、`/v1/messages`，Gemini 的 `/models`、`/models/<模型>:generateContent`），只回答分类、状态码、服务器的错误代码和耗时；`!命令` 形式的密钥或请求头不执行，回答 `unsupported`；变量没设回答 `noKey`；不跟随重定向，代理和证书同最新版本检查（2026-12-05 本地后端测试对本机测试服务器通过，桌面端未发布） |
| 模型列表（设置） | 部分 | 默认供应商是 `models.json` 的自定义供应商时列出它的模型、可用等级和上下文长度；内置供应商不列 |
| 思考等级 | 支持 | `get_available_thinking_levels` / `set_thinking_level` |
| 默认思考等级（设置） | 支持 | `modelThinkingLevels` 的模型条目，否则 `defaultThinkingLevel`；其他内容原样保留 |
| 带注释的 `models.json` | 支持 | 照 Pi 读取 `//` 注释和尾逗号；修改只改动涉及的值，注释原样保留，保不住时拒绝（`pi.providers.commentsNotKept`） |
| 配置文件的 BOM、缩进与换行 | 支持 | 读取跳过 BOM；写回保留 BOM、空格缩进宽度、`\n`/`\r\n` 和键的顺序；`settings.json`、`mcp.json` 与 Pi 一样只认严格 JSON |
| 速度 | 不适用 | Pi 没有速度设置 |
| 模型菜单 | 不支持 | 不写 `enabledModels`，它是对所有供应商生效的模式 |
| 用量 | 支持 | assistant 消息的 usage 汇总 |
| 费用 | 支持 | Pi 的 `cost.total` 非零时报告 `costUsd` |
| 自定义价格 | 支持 | 清单声明 `usage.customPrices`，用户可在 Lithe 的用量页给 Pi 的模型设价格，由 Core 保存；2026-12-05 清单通过 Core `b6957ad6`（含 #267）的校验，空的 `usage` 被拒（未发布工作区）；桌面端的价格界面还没合入，没有在 Lithe 里运行过 |
| 会话列表 / 标题 | 支持 | 会话头 + `session_info` + 首条用户消息 |
| 会话搜索 | 支持 | 用户、assistant 文本、思考和扩展消息片段 |
| 请求的提示位置 | 支持 | Lithe 要提示范围（`promptRanges`，Core #276）时，每次调用（压缩除外）报它之前最近一句用户提示所在的行；2026-12-04 macOS 用本机 11 个真实会话文件经 Core `485e3fba` 读取，0 个失败，442 次调用里 440 次带提示范围 |
| 工具调用与已取消 | 支持 | 每次调用报回复里的工具调用数（`toolUses`），`stopReason` 为 `aborted` 的报为已取消（`cancelled`）；2026-12-05 macOS 用本机 11 个真实会话文件经 Core `b6957ad6` 读取，0 个失败，442 次调用里 395 次有工具调用、3 次已取消（`records.rs` 的 `scan_counts_tool_calls_and_marks_a_stopped_reply_cancelled`） |
| 调用用途 | 支持 | 每次调用报 `purpose`：对话是 `main`，压缩和分支摘要是 `compact`；Pi 没有子代理（`records.rs` 的 `scan_names_the_prompt_of_each_call_only_when_asked`） |
| 会话详情 | 支持 | 用户、assistant、思考、工具调用与工具结果 |
| MCP 服务器读 | 支持 | 用户级 `mcp.json` |
| MCP 服务器增删 | 支持 | stdio 与 streamable HTTP；SSE 拒绝 |
| 斜杠命令 | 支持 | 清单声明 `configuration.commands`（`prompts/*.md`，字段 `argumentHint`，Core #273）；读 Core 列出的提示模板，整份写入并保留其余 front matter 键；后端测试核对读法与 Pi 1.8.0 一致（2026-12-04，未发布工作区） |
| MCP 环境变量 / 请求头 | 支持 | 清单声明 `configuration.mcpServers`（stdio、http；`environment`、`headers`）；连同值交给 Core，资源库连值写入和导入；值不进日志和错误 |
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
| 子代理线程 | Oh My Pi 支持 | Pi 没有子代理；分支不是线程，扩展另起的进程不记录父会话 |
| Oh My Pi 会话记录 | 支持 | 2026-12-27 macOS 用本机 77 个真实文件经 Core 读取，0 个失败，5067 次调用，10 个子代理全部归到所属会话 |
| Oh My Pi 对话 | 支持 | `omp --mode rpc`；按 19.8.14 实际写出的事件核对提示、审批、回合中补充输入、后台任务和 `--session` 恢复（2026-12-27 macOS，模型服务为本机模拟） |
| Oh My Pi 的 MCP、供应商、默认模型 | 不支持 | 只提供指令和技能 |
| 终端模式 | 支持 | 清单里的 `terminal`；恢复会话运行 `pi --session <id>` |
| 更新命令 | 支持 | `pi update` |
| npm 安装器 | 支持（macOS/Linux） | Windows 请用官方安装脚本 |
