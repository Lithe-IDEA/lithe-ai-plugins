# Antigravity 插件功能矩阵

| 能力 | macOS | Windows | 证据 | 最近验证 |
| --- | --- | --- | --- | --- |
| 工具发现（`agy`）与终端启动/恢复/更新 | 已实现 | 已实现（未在 VM 实测） | `io.github.lithe-idea.antigravity/plugin.json`, `scripts/package/manifest.test.mjs` | 2026-12-06 |
| 原生流式会话（`agy acp`：文本/思考流、工具调用、计划、权限审批、配置选项、图片附件） | 已实现 | 已实现（未在 VM 实测） | `backend/src/launch.rs`, `backend/src/translate.rs`, `backend/src/session.rs`；权限审批按本机 `agy 1.5.29` 实抓请求核对 | 2026-12-12 |
| 插话（运行中补充输入，`session/prompt` 原生接续同一轮） | 已实现 | 已实现（未在 VM 实测） | `backend/src/translate.rs`, `backend/src/session.rs`；按本机 `agy 1.5.30` 实测：运行中第二条 `session/prompt` 使前一条立即 `end_turn` 并在同一份工作里接续 | 2026-12-13 |
| 结构化提问（`ask_question` → ACP `elicitation/create` 表单 → Lithe 问题卡片） | 已实现 | 已实现（未在 VM 实测） | `backend/src/questions.rs`, `backend/src/translate.rs`；按本机 `agy 1.5.30` 实抓表单请求核对 | 2026-12-13 |
| 会话记录扫描与读取（`transcript.jsonl` + 只读 `conversation_summaries.db`） | 已实现 | 已实现（未在 VM 实测） | `backend/src/records.rs`, `backend/src/core_cache.rs` | 2026-12-06 |
| 桌面 App、IDE、Insiders 的会话，子代理归到所属对话，旁支报告来源对话 | 已实现 | 已实现（未在 VM 实测） | `backend/src/records.rs`, `backend/src/core_cache.rs`；本机真实文件：命令行 208 个、App 6 个、IDE 3 个，9821 + 513 + 290 次调用全部计入 | 2026-12-27 |
| 资源库（指令、技能、MCP `url`/`serverUrl` 与开关、命名分组 Hooks，读写按 Core `litheAgentConfiguration` 契约） | 已实现 | 已实现（未在 VM 实测） | `backend/src/configuration.rs`；按本机 `agy 1.5.29` 内置文档与真实 `mcp_config.json`/`hooks.json` 核对 | 2026-12-12 |
| 输入框补全（`/` 命令；`$`/`¥` 技能与 MCP 服务器） | 已实现 | 已实现（未在 VM 实测） | `backend/src/translate.rs`, `backend/src/composer.rs`, `backend/src/configuration.rs` | 2026-12-12 |
| 模型与自定义 Gemini 兼容供应商管理及探测 | 已实现 | 已实现（未在 VM 实测） | `backend/src/providers.rs`, `backend/src/probe.rs` | 2026-12-06 |
| 全局供应商（Gemini 协议） | 已实现 | 已实现（未在 VM 实测） | `backend/src/providers.rs`（协议预设带 `wire: "geminiGenerateContent"`，`read` 的 `presets` 报告它）；Lithe 全局供应商清单里 Gemini 协议的供应商据此出现在本 Agent 的模型选择里，选中时由 Core 调 `addProvider`/`updateProvider`、`setProvider`、`setModel` 写入 `customModelsConfig`（`customModels` 对象，激活的模型各一条 `lithe/<模型>`，保留用户自己的条目）、密钥和模型；声明 `setProviderModels` 接收激活清单 | 2026-12-15 |
