# Antigravity 插件功能矩阵

| 能力 | macOS | Windows | 证据 | 最近验证 |
| --- | --- | --- | --- | --- |
| 工具发现（`agy`）与终端启动/恢复/更新 | 已实现 | 已实现（未在 VM 实测） | `io.github.lithe-idea.antigravity/plugin.json`, `scripts/package/manifest.test.mjs` | 2026-12-06 |
| 原生流式会话（`agy acp`：文本/思考流、工具调用、计划、权限审批、配置选项、图片附件） | 已实现 | 已实现（未在 VM 实测） | `backend/src/launch.rs`, `backend/src/translate.rs`, `backend/src/session.rs`；权限审批按本机 `agy 1.5.29` 实抓请求核对 | 2026-12-12 |
| 会话记录扫描与读取（`transcript.jsonl` + 只读 `conversation_summaries.db`） | 已实现 | 已实现（未在 VM 实测） | `backend/src/records.rs`, `backend/src/core_cache.rs` | 2026-12-06 |
| 资源库（指令、技能、MCP `url`/`serverUrl` 与开关、命名分组 Hooks，读写按 Core `litheAgentConfiguration` 契约） | 已实现 | 已实现（未在 VM 实测） | `backend/src/configuration.rs`；按本机 `agy 1.5.29` 内置文档与真实 `mcp_config.json`/`hooks.json` 核对 | 2026-12-12 |
| 输入框补全（`/` 命令；`$`/`¥` 技能与 MCP 服务器） | 已实现 | 已实现（未在 VM 实测） | `backend/src/translate.rs`, `backend/src/composer.rs`, `backend/src/configuration.rs` | 2026-12-12 |
| 模型与自定义 Gemini 兼容供应商管理及探测 | 已实现 | 已实现（未在 VM 实测） | `backend/src/providers.rs`, `backend/src/probe.rs` | 2026-12-06 |
