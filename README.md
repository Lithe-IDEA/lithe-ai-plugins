# Lithe AI 插件

[Lithe](https://github.com/1lck/Lithe-IDEA) 的 AI 相关插件。每个插件在 `plugins/` 下占一个目录：

| 目录 | 插件 | ID | 作用 |
| --- | --- | --- | --- |
| [`plugins/codex`](plugins/codex) | Codex | `io.github.lithe-idea.codex` | 在 Lithe 的 Agent 工具窗口里使用 Codex CLI，交出会话记录，读写 Codex 自己的 MCP 服务器和钩子配置，以及模型和供应商 |
| [`plugins/claude-code`](plugins/claude-code) | Claude Code | `io.github.lithe-idea.claude-code` | 在 Lithe 的 Agent 工具窗口里使用 Claude Code，交出会话记录，读写 Claude Code 自己的 MCP 服务器和钩子配置，以及模型和供应商 |
| [`plugins/pi`](plugins/pi) | Pi | `io.github.lithe-idea.pi` | 在 Lithe 的 Agent 工具窗口里使用 Pi 和 Oh My Pi，交出会话记录，读写 Pi 自己的 MCP 服务器配置，以及模型、供应商和思考等级 |
| [`plugins/antigravity`](plugins/antigravity) | Antigravity | `io.github.lithe-idea.antigravity` | 在 Lithe 的 Agent 工具窗口里通过 `agy acp` 使用 Antigravity CLI，交出会话记录（含只读 SQLite 元数据补全），读写 MCP、Hooks 及自定义 Gemini 兼容供应商 |

> English: Lithe's AI plugins, one directory each under `plugins/`: Codex and Claude Code run the CLIs inside Lithe's
> Agent tool window, hand their session records to Lithe Core, and read and edit the CLIs' own MCP server and hook
> settings, and their model and providers, through the agent configuration contract. Each plugin builds, tests and installs on its own.

插件之间互不依赖：各自的 `plugin.json`、Rust 后端和 `Cargo.lock`、测试、功能矩阵和截图都在自己的目录里，
可以单独构建和安装。几个后端都要用的 Rust 代码和所有插件的构建、打包脚本只写一份，放在 [`shared/`](shared/README.md)。

Lithe 的 AI 管理界面（用量、请求、会话、资源库、模型与供应商）由宿主自己画，不认识具体的 Agent：

- 用量、请求和会话来自 Lithe Core 汇总的本机会话记录，会话文件由各插件的解析函数读取。
- 资源库里的指令文件和技能目录由插件在清单的 `agents[].configuration` 里声明位置，Core 自己列出和读取；
  MCP 服务器和钩子由插件的 `read` 函数从 CLI 自己的配置文件解析出来，用户在 Lithe 里改动后，
  Core 把配置文件复制一份交给插件的 `edit` 函数修改，确认改动生效、原文件没被别人改过，才替换原文件。
- 模型与供应商由插件在 `agents[].configuration.providers` 里声明读、改函数和支持的修改，读、改都按 CLI 自己的配置格式，
  改动同样走上面的暂存副本流程。地址只在不带凭据时交出，密钥、令牌、请求头和查询参数只交出名称。
  CLI 提供的模型、推理强度和速度也由 `read` 列出：先用 CLI 自己的清单（本机缓存、配置或预设），CLI 没有能读的清单时用插件维护的一份，
  来源和更新方法写在各插件的 README 里。插件不联网取清单。Pi 的内置供应商清单在 Pi 的安装里，
  能用哪些还要看凭据，所以 Pi 插件只在默认供应商是 `models.json` 里的自定义供应商时列出它的模型，不另外维护清单。
- 会话里的子代理线程由解析函数从会话文件里认出来交给 Core（Pi 没有子代理，不报告线程）；在终端里继续已记录的会话，
  用清单 `agents[].terminal.resumeArguments` 声明的参数。

插件只读写清单里声明的配置文件，拿不到真实路径以外的位置；环境变量和请求头只交出名称，不交出值。
契约见 Core 仓库的
[插件契约 v0](https://github.com/Lithe-IDEA/Lithe-core-rust/tree/main/shared/plugins/contract/v1)。

## 兼容性

Codex、Claude Code、Pi、Antigravity 和 Magpie 0.2.0 起通过 `lithe.agentAdapter` 接入 Lithe Agent Manager，需要 Lithe 桌面端 `desktop-v0.9.0` 或更新版本，
并启用该模块。下面是 0.1.x 及更早版本的说明。

Codex、Claude Code、Pi 和 Antigravity 都按插件契约 v0 编写，0.1.0 后端统一固定 Core `main` 的提交
`c44c97671d414f34de684e40deca46acfac60586`（包含 [Lithe-IDEA/Lithe-core-rust#300](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/300)），
`pluginAPIVersion: 0`、`schemaVersion: 0` 与 `requires.agents: 0` 保持不变。
其中 Codex、Claude Code 和 Pi 用到的既有能力包括：

- Agent 配置声明（`agents[].configuration`，[Lithe-core-rust#223](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/223)）
  和模型与供应商（`configuration.providers`，[#248](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/248)；密钥只写不读和 `listKeptBy`，
  [#249](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/249)），Lithe 桌面端 0.8.25 起包含；
- 在终端里继续已记录的会话（`terminal.resumeArguments`）和子代理线程（`scan` 的 `threads`），
  [#262](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/262)；
- 列出的模型、推理强度和速度（`models`、`efforts`、`speeds`，修改 `setEffort`、`setSpeed`、`setModelMenu`），
  [#263](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/263)；
- 回答 CLI 的最新版本（`latestVersion.function`）和安装说明页（`install.url`），[#268](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/268)；
- 资源库 Hook 的通用事件（`configuration.hooks`，Codex 和 Claude Code 声明，Pi 没有 Hook），[#272](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/272)；
- 资源库子代理、斜杠命令、规则与环境变量（[#273](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/273)），供应商协议预设、请求头与探测（[#266](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/266)），以及会话提示范围、工具调用次数、已取消调用、调用用途和用量功能声明（[#267](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/267)、[#276](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/276)）。

其中 Pi 0.1.0 与 Antigravity 0.1.0 的清单兼容 Lithe 桌面端 `desktop-v0.8.27` 及更新版本；Codex 0.1.0 与 Claude Code 0.1.0
在 `sessionSources` 声明了 `parserVersion`（[Lithe-core-rust#291](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/291)），需要 Lithe 桌面端 `desktop-v0.8.29` 及更新版本，较早的桌面端会拒绝它们的清单。各插件需要的其余说明写在各自 README 的“兼容性”里。

四个插件在 0.1.0 还支持 #300 在 API-45、`agents` 0 内追加的输入框候选和提示引用，需搭配 Lithe 桌面端 `desktop-v0.8.30` 及更新版本使用。只有宿主在
`didStart` 里明确发送 `composerItems: true` 时，插件才报告 `composerItems`；较早宿主省略或为 `false`
时不报告，也不发起新增的候选发现请求。

所有实时候选都来自 CLI 实际返回的协议数据；插件没有内置命令、技能或 MCP 名单。
首次实时报告前，Core 仍可使用资源库的配置候选；实时报告会替换整个候选列表，空列表也会生效。

| 插件 | 动态协议来源 | 提示引用 |
| --- | --- | --- |
| Codex | 打开线程后调用 `skills/list`（`data[].skills`，仅启用项）和分页的 `mcpServerStatus/list`（`data[]`）；`skills/changed` 和 `mcpServer/startupStatus/updated` 触发刷新 | 保留文本里的 `/<name>`、`$<name>`；选中的已发现技能另附原生 `{type: "skill", name, path}`，路径只取自 CLI，适用于 `turn/start` 和 `turn/steer` |
| Claude Code | `initialize` 控制响应的 `commands`；每轮 `system/init` 的 `slash_commands`、`skills`、`mcp_servers`；`system/commands_changed.commands` 更新命令 | 保留 `/<name>`；选中的 `$<skill>` 转为 `/<skill>`，`$<mcp>` 转为 `[MCP server: <name>]` 文本 |
| Pi | 启动及 `agent_settled` 后调用 `get_commands`；`data.commands[].source` 区分 `extension`、`prompt` 和 `skill` | 保留命令；选中的 `$<skill>` 转为 `/skill:<name>`；MCP 资源库引用转为文本，`prompt` 和 `steer` 使用同样转换 |
| Antigravity | `session/update` 的 `available_commands_update.availableCommands`，包括 `session/new` / `session/load` 回答之前的通知 | 保留命令；资源库的技能/MCP 引用转为 `[Skill: <name>]` / `[MCP server: <name>]` 文本，写入 ACP `session/prompt` 的文本块 |

Codex app-server 不提供 TUI 斜杠命令目录；Pi 的 RPC 不提供 MCP 服务器目录，也不列只能在 TUI
执行的内置命令；ACP v1 不公告单独的技能/MCP 目录。这些类别不虚构候选。
Claude Code 和 ACP 不支持运行中插入提示，仍走 SDK 的拒绝和输入恢复流程。
引用转换只匹配仍在正文中的完整空白分隔 token，不改相邻文字、不重复插入 token，不把引用 ID 当路径或授权；
图片和文件附件仍按各 CLI 原有方式传递。诊断不记录正文、草稿、候选名称或引用 ID。

## 构建和测试

需要 Rust 工具链、Node.js 22+ 和 `zip`（macOS 或 Linux）。在插件目录里运行，以 Codex 为例：

```bash
cd plugins/codex
(cd backend && cargo test --locked && cargo clippy --all-targets --locked -- -D warnings && cargo fmt --check)
node ../../shared/scripts/build-backend.mjs darwin        # 写到 .artifacts/backend-darwin/
node ../../shared/scripts/package.mjs --platforms darwin  # 写到 dist/
# 核对 dist/ 里的每个包和清单
node --test --test-timeout=60000 ../../shared/scripts/*.test.mjs scripts/package/*.test.mjs
```

## CI

[`.github/workflows/plugin.yml`](.github/workflows/plugin.yml) 在 ARM64 Ubuntu 上用 `cargo-xwin` 和 LLVM 交叉编译 Windows x64、ARM64 后端，用 Zig、`cargo-zigbuild` 和 `rcodesign` 生成并签名 macOS 通用二进制。Linux 链接时读取 [系统框架符号声明](shared/darwin/README.md)，运行时使用 macOS 自带的证书和 TLS 服务。
PR 和 main 在 Linux 上运行单元测试和 CLI 集成测试，在 Windows x64 上做单元测试，并用交叉编译产物验证 SDK 握手。打包后按 Lithe Store 的规则检查清单。`codex.yml`、`claude-code.yml`、`pi.yml`、`antigravity.yml` 和 `magpie.yml`
只在对应插件目录、`shared/`或工作流本身改动时调用它。

新增插件时照现有目录的结构放进 `plugins/<目录>/`，后端先用 `shared/` 里已有的代码，再照这些文件加一个调用工作流。

[`.github/workflows/release.yml`](.github/workflows/release.yml) 在推送发版标签时运行：按标签找到插件，
用 `plugin.yml` 构建、打包并验证归档，跳过原生测试，核对标签和 `plugin.json` 的版本一致，再把各平台 ZIP 和 SHA-256 发布成 GitHub Release。
新增插件时在它的 `on.push.tags` 和 `resolve` 里各加一项。

## 版本

版本写在每个插件的 `plugin.json` 和 `backend/Cargo.toml`，两处必须一致（`shared/scripts/package.mjs` 会检查）。
修复升修订号，加功能升次版本号。

发版标签是 `<目录>-v<版本>`，例如 `codex-v0.0.1`、`claude-code-v0.0.1`、`pi-v0.0.1`。一个仓库发布多个插件，
Lithe Store 和 Lithe 靠这个前缀分辨每个插件自己的 Release，所以同一个插件的标签必须一直用同一个前缀。
`plugins/<目录>/docs/releases/v<版本>.md` 写这一版的改动，发版时放进 Release 说明。
`release.yml` 里 `PRERELEASE_TAGS` 列出的标签发成预发布，Lithe Store 的自动追踪会跳过它们。

## 许可

[MIT](LICENSE)
