# Antigravity for Lithe

让 [Lithe](https://github.com/1lck/Lithe-IDEA) 的 Agent 工具窗口直接使用 Google Antigravity CLI（`agy`）：
在 Lithe 里通过官方 `agy acp`（Agent Client Protocol v1）流式对话、审批工具调用、切换模型/推理强度/模式和查看计划；
在终端里运行 `agy` 与继续会话；把本机 `transcript.jsonl`（并用只读方式从 `conversation_summaries.db` 补全标题、工作目录与父子线程）交给 Lithe 统计用量、历史与全文搜索，包括命令行、桌面 App、IDE 和 Insiders 版的对话；
在 Lithe 资源库读写 `~/.gemini/config/mcp_config.json`（`serverUrl`）和 `~/.gemini/config/hooks.json`；
在 AI 管理窗口管理自定义 Gemini 兼容端点（`modelProvider: "gemini"` + `customModelsConfig`）；全局供应商激活的模型按 magpie 写进 `customModelsConfig.customModels` 对象（键 `lithe/<模型 ID>`，值为 `apiProvider: "API_PROVIDER_GOOGLE_GEMINI"` 和 `modelName: "gemini-api://<地址>/models/<模型>"`，用户自己的条目保留），当前模型写对应的 `lithe/` 键，读回时去掉前缀报告模型 ID；清单支持 `setProviderModels`；
协议预设带 Lithe 的基础协议名 `wire: "geminiGenerateContent"`，Lithe 全局供应商清单里说 Gemini 协议的供应商据此出现在本 Agent 的模型选择里（[Lithe-core-rust#355](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/355)）。

插件不携带 `agy` 本体，直接调用用户本机已安装的 `agy`。

## 供应商菜单的写入与核对

- Core 维护激活清单，插件只把它投影到 `settings.json`。正在用的供应商收到 `updateProvider` 时，省略 `provider.models` 保留原菜单（地址变化时只改托管行的端点），显式 `[]` 删除托管行。`setProviderModels` 接受 `{id}` 行。同步菜单不覆盖当前模型，也不自动选择首项或默认模型；显式 `setModel` 选择托管模型时写对应的 `lithe/` 键。
- `antigravity.providers.read` 每次从实际 `customModelsConfig.customModels` 读取。`providers` 中与 `provider.id` 匹配的行以 `models` 返回当前端点的 `lithe/<ID>` 字符串 ID 列表（去掉 `lithe/`，没有时为 `[]`）。只算键和 Gemini `modelName` 一致的托管项；顶层 `models` 仍可包含用户标签。清空后若没有自定义端点可读，当前行是内置 Gemini API，不虚构自定义地址或模型。
- 保留用户条目和同级设置。旧数组仍可读取，不会被对象覆盖；无法安全投影非空清单时拒绝修改。

## 会话记录

- 命令行、桌面 App、IDE 和 Insiders 的对话都显示为 Antigravity 的会话。同一个对话出现在两处时（例如从 App 带进 IDE）只列一次，调用也只计一次。
- 子代理（`parent_conversation_id`）归到用户发起的那个对话，作为它的线程；子代理再启动的子代理也归到同一个对话。父对话的记录已删除时，子代理保留为单独的会话。
- 从别的对话分出来的旁支（`conversation_parents`）是单独的会话，报告它来自哪个对话（`parentSessionID`）。

## 隐私与账号安全

- **绝不接触谷歌账号凭据**：不读取、不修改、不拷贝 `~/.gemini/antigravity-cli/antigravity-oauth-token`、`~/.gemini/oauth_creds.json`、`~/.gemini/google_accounts.json` 或系统钥匙串中的 Google 登录条目；不自动执行 `--login`；不调用任何未公开的 Google 内部接口。
- **只读 SQLite**：`conversation_summaries.db` 仅在扫描会话时以严格只读模式（`SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`）查询标题、工作目录和父子会话 ID，绝不写入；不存在或被占用时自动降级为纯 `transcript.jsonl`。
- **自定义供应商密钥隔离**：用户在 Lithe 中保存的自定义 Gemini 兼容端点密钥仅存在本插件独立的宿主凭据命名空间（`provider:<id>`），仅在用户显式切换到 `modelProvider: "gemini"` 时以环境变量 `GEMINI_API_KEY` 注入原生 `agy acp` 子进程；Google Account 模式下不注入任何环境变量，也不执行 `providers.probe` 探测。

## 权限模式

- 模式来自 `agy acp` 自己的 `mode` 设置（Default、Accept edits、Auto、Plan）。插件另加一项 **Skip permissions**：CLI 的
  `--dangerously-skip-permissions` 只能在启动时给，所以由插件替用户同意每个权限请求（优先“仅这一次”），在进行中的一轮里切换也立即生效。
- 在一轮进行中切到其他模式时，agy 从下一条消息起才按新模式执行，这时给出提示。
- agy 同时处理几个设置请求时，最后生效的可能是较早的一个，所以设置一次只发一个；等待中的同一项只保留最后一次选择，等待中的提示词在设置生效后再发。
- 启动参数 `permissions` 是 `auto` 或 `full`（或 `unattended: true`，等同 `full`）时，会话在第一条提示词之前切到 Auto 或 Skip permissions。

## 权限

| 权限 | 用途 |
| --- | --- |
| `agents.native` | 通过官方 `agy acp` 在 Agent 窗口运行流式原生会话 |
| `agents.run` | 在终端运行 `agy`、`agy --conversation <id>` 和 `agy update` |
| `agents.sessions.read` | 读取 `~/.gemini/` 下 `antigravity-cli`（命令行）、`antigravity`（桌面 App）、`antigravity-ide`、`antigravity-insiders` 各自的 `brain/*/.system_generated/logs/transcript.jsonl`（并只读查询同目录的 `conversation_summaries.db` 补全元数据） |
| `agents.configuration` | 声明指令、技能目录，读写 `mcp_config.json`、`hooks.json` 和 `settings.json` 的暂存副本 |
| `backend.launch` | 启动 Rust 后端 |
| `credentials.store` | 仅在本插件命名空间内存储自定义 Gemini 兼容端点的 API Key |

## 诊断日志

| 操作 | 成功 | 失败 / 降级类别 |
| --- | --- | --- |
| `antigravity.sessions.scan` / `read` | 关闭成功记录（高频） | 返回结构化 `PluginError` |
| `antigravity.configuration.read` | INFO | `configuration.unreadableFiles`、`configuration.skippedItems`（WARN） |
| `antigravity.launch` / `configuration.edit` / `providers.*` | INFO | 返回结构化 `PluginError` |
| 原生 ACP 会话通知 | — | `session.writeFailed`、`session.eventRefused`、`session.imageSkipped`（WARN，每会话每类一次） |

## 兼容性

0.2.0 起通过 `lithe.agentAdapter` 接入 Lithe Agent Manager，需要 Lithe 桌面端 `desktop-v0.9.0` 或更新版本，并启用该模块。下面是 0.1.0 及更早版本的说明。

按插件契约 v0（`schemaVersion: 0`、`pluginAPIVersion: 0`、`requires.agents: 0`）编写，0.1.0 后端固定 Core `main`
`c44c97671d414f34de684e40deca46acfac60586`，清单兼容 Lithe 桌面端 `desktop-v0.8.27` 或更新版本。按本机 `agy 1.5.25` 核对。

[Lithe-IDEA/Lithe-core-rust#300](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/300) 的 API-45
输入框候选/引用扩展不改 `pluginAPIVersion`、`schemaVersion` 或 `requires.agents`，随 0.1.0 发布，需搭配 Lithe 桌面端 `desktop-v0.8.30` 或更新版本使用。只在 `didStart.composerItems: true` 时把本会话 ACP
`session/update` 的 `available_commands_update.availableCommands` 转为命令候选（名称、描述、`input.hint`）；
也接受会话打开回答前的命令通知，确认 session ID 后再报告。后续通知替换整个列表，空列表撤回候选。
字段按 ACP v1 schema 的 `AvailableCommand` / `AvailableCommandsUpdate` 核对，不推测 `_meta` 含义。
ACP 不公告单独的技能/MCP 目录，所以不报告这些类别。
`session/prompt` 的文本块保留 `/command`，选中的资源库技能/MCP token 转为
`[Skill: <name>]` / `[MCP server: <name>]` 文本；图片和文件附件照常发送。
插话（`didPrompt` `mode: "steer"`）：在当前轮次运行中再发一条 `session/prompt`。`agy` 收到后立即回答前一条
`session/prompt`（`end_turn`），并在同一份工作里接着处理新输入，这是 CLI 自己的运行中插话，不是另开一轮。
插件因此把“还有 `session/prompt` 未回答时收到的回答”当作 CLI 已接收插话，报告 `inputResolved accepted: true`，
轮次直到最后一条 `session/prompt` 回答才结束；插话的 `session/prompt` 报错时报告 `accepted: false` 和错误原文，
取消或 CLI 退出时报告 `code: "cancelled"`，Core 把输入放回输入框。按本机 `agy 1.5.30` 实测核对。
结构化提问：`initialize` 声明 `clientCapabilities.elicitation.form`，`agy` 的 `ask_question` 改走 ACP
`elicitation/create`（表单模式）。`requestedSchema` 的每个属性转为一个问题：带 `oneOf`/`enum` 的字符串是单选，
`items` 带 `anyOf`/`oneOf`/`enum` 的数组是多选，布尔是“是/否”，普通字符串、数字、整数是文本；`agy` 附带的
`<key>_other` 字符串变成该问题的自由文本。回答时按选项原样的 `const` 回 `{action: "accept", content}`，
取消回 `{action: "cancel"}`；轮次结束时未回答的问题回 `cancel`。要求输入密码、密钥或令牌的表单、超过 8 个问题或
16 个选项的表单、`url` 模式和无法表达的类型一律 `decline` 并给出提示。
在 `desktop-v0.8.27`–`0.8.29` 上仍可安装和正常运行，不收到 `composerItems`。
