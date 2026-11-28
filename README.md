# Lithe AI 插件

[Lithe](https://github.com/1lck/Lithe-IDEA) 的 AI 相关插件。每个插件在 `plugins/` 下占一个目录：

| 目录 | 插件 | ID | 作用 |
| --- | --- | --- | --- |
| [`plugins/hub`](plugins/hub) | Agent Hub | `io.github.lithe-idea.agent-hub` | 管理所有 Agent 的工具窗口：用量、额度、资源（指令、记忆、MCP 服务器、技能等）、模型与供应商 |
| [`plugins/codex`](plugins/codex) | Codex | `io.github.lithe-idea.codex` | 在 Lithe 的 Agent 工具窗口里使用 Codex CLI，交出会话记录，并把 Codex 的配置告诉 Agent Hub |
| [`plugins/claude-code`](plugins/claude-code) | Claude Code | `io.github.lithe-idea.claude-code` | 在 Lithe 的 Agent 工具窗口里使用 Claude Code，交出会话记录，并把 Claude Code 的配置告诉 Agent Hub |

> English: Lithe's AI plugins, one directory each under `plugins/`: Agent Hub (usage, quotas, resources, models and
> providers of every agent), Codex and Claude Code (the CLIs inside Lithe's Agent tool window). Each plugin builds,
> tests and installs on its own; the agent plugins reach Agent Hub only through the `agentHub.*` plugin functions.

插件之间互不依赖：各自的 `plugin.json`、Rust 后端和 `Cargo.lock`、打包脚本、测试、功能矩阵和截图都在自己的目录里，
可以单独构建和安装。Agent Hub 不认识具体的 Agent：用量和额度来自 Lithe Core 汇总的本机会话记录；资源和供应商由 Agent 插件
通过跨插件函数 `agentHub.describe`、`agentHub.resources`、`agentHub.providers` 提供，格式见
[plugins/hub/docs/agent-hub-functions.md](plugins/hub/docs/agent-hub-functions.md)。Agent Hub 拿不到对话内容、会话标题、会话 ID 和工作目录。

## 兼容性

三个插件都按插件契约 v0 编写，需要支持 Agent 能力（API-45）的桌面端
[1lck/Lithe-IDEA#2492](https://github.com/1lck/Lithe-IDEA/pull/2492)，还没有桌面端版本包含它。
各插件需要的 Core 改动写在各自 README 的“兼容性”里。

## 构建和测试

需要 Rust 工具链、Node.js 22+ 和 `zip`（macOS 或 Linux）。在插件目录里运行，以 Codex 为例：

```bash
cd plugins/codex
(cd backend && cargo test --locked && cargo clippy --all-targets --locked -- -D warnings && cargo fmt --check)
node scripts/build-backend.mjs darwin                       # 写到 .artifacts/backend-darwin/
node scripts/package.mjs --platforms darwin                 # 写到 dist/
node --test --test-timeout=60000 scripts/package/*.test.mjs  # 核对 dist/ 里的每个包
```

Agent Hub 在 Lithe 里的端到端测试会同时装上本仓库打出的 Claude Code 和 Codex 包，做法见
[plugins/hub/README.md](plugins/hub/README.md#在-lithe-里的端到端测试)。

## CI

[`.github/workflows/plugin.yml`](.github/workflows/plugin.yml) 为一个插件在 macOS、Windows x64、Windows ARM64 上测试和构建后端，
再打包、核对包内容，并按 Lithe Store 的规则检查清单。`hub.yml`、`codex.yml`、`claude-code.yml` 只在对应插件目录
或工作流本身改动时调用它。新增插件时照现有目录的结构放进 `plugins/<目录>/`，再照这三个文件加一个调用工作流。

## 版本

版本写在每个插件的 `plugin.json` 和 `backend/Cargo.toml`，两处必须一致（`scripts/package.mjs` 会检查）。
修复升修订号，加功能升次版本号。仓库里没有发版工作流，发布由维护者处理。

## 许可

[Apache-2.0](LICENSE)
