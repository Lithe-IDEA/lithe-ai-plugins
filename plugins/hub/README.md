# Agent Hub for Lithe

为 [Lithe](https://github.com/1lck/Lithe-IDEA) 提供一个管理所有 Agent 的工具窗口：按日、Agent、模型统计调用次数、Token、
缓存命中率、按 API 价格折算的费用和输出速度；查看各 Agent 的额度用了多少、什么时候重置；列出各 Agent 的指令、记忆、
MCP 服务器、技能、Hooks、环境变量、子代理、斜杠命令和规则；查看各 Agent 当前用的模型和供应商。
按插件契约 v0 编写，由一份 `plugin.json` 和一个画界面的小后端（Rust 编写）组成。

Agent Hub 本身不认识任何具体的 Agent。用量和额度来自 Lithe Core 汇总的本机会话记录；资源和供应商由 Claude Code、Codex 等
Agent 插件通过三个跨插件函数提供（见 [docs/agent-hub-functions.md](docs/agent-hub-functions.md)），
新的 Agent 插件实现这三个函数就会出现在这里，Agent Hub 不用改。

> English: one tool window for every agent in Lithe — calls, tokens, cache hit rate, cost at API prices and output
> speed by day, agent or model; quota windows and their resets; each agent's instructions, memory, MCP servers,
> skills, hooks, environment variables, subagents, slash commands and rules; and the model and provider in use.
> Usage and quotas come from the session records Lithe Core sums; resources and providers come from agent plugins
> that export the `agentHub.*` functions. The hub never sees conversation text, titles, session IDs or directories.

> **兼容性**：按插件契约 v0（`schemaVersion: 0`、`pluginAPIVersion: 0`）编写。读取用量需要支持 Agent 能力（API-45）的桌面端：
> [1lck/Lithe-IDEA#2492](https://github.com/1lck/Lithe-IDEA/pull/2492)，固定了包含
> [Lithe-core-rust#216](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/216) 和
> [#217](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/217) 的 Core，还没有桌面端版本包含它。
> 较早的桌面端不认识 `agents.usage.read` 权限，会拒绝安装。
> “输出速度”一节要靠 Core 在 `lithe/host/agents/usage` 里返回 `speeds`
> （[Lithe-core-rust#217](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/217)）；不返回时这一节不显示，其余照常。

## 功能

| 页 | 内容 | 数据来源 |
| --- | --- | --- |
| 用量 | 范围选今天、近 7 天、近 30 天、近 90 天；按日、按 Agent 或按模型分组，列出调用次数、失败次数、输入、输出、缓存读写、推理 Token、缓存命中率、按 API 价格折算的费用（标注不是实际账单），再按模型列出输出速度的中位数 | Core 的 `lithe/host/agents/usage` |
| 额度 | 每个 Agent 各额度窗口（例如 5 小时、7 天）的已用比例和重置时间，用到 70% 标黄、90% 标红；显示套餐名和更新时间 | 同上，Agent 在会话里上报的最新一次 |
| 资源 | 按九个类别分组的树：指令、记忆、MCP 服务器、技能、Hooks、环境变量、子代理、斜杠命令、规则；标出范围（用户、项目、本机、管理员下发、插件）和是否停用。双击项目里的文件在编辑器里打开；项目以外的文件只显示位置 | Agent 插件的 `agentHub.resources` |
| 模型与供应商 | 每个 Agent 当前的模型、模型来自哪里、当前供应商；配置里的其他供应商（地址、存放密钥的环境变量名、定义在哪里、是否在用）和配置档 | Agent 插件的 `agentHub.providers` |

有多个 Agent 时，资源页和模型与供应商页可以只看其中一个。某个 Agent 插件没有回答时，页面顶部列出它的插件 ID，其他插件照常显示。
没有打开项目时，资源页和模型与供应商页提示先打开项目；用量和额度不需要项目。

会话列表、搜索和继续对话在 Lithe 自带的 Agent 工具窗口的“历史”页里，不在这里。

## 隐私

- **不读对话。** Core 给 Agent Hub 的只有汇总后的数字：调用次数、Token、费用、速度和额度比例。对话内容、会话标题、会话 ID 和工作目录都不给（API-34）。
- **不读凭据，也不显示值。** 资源和供应商只显示名称和位置。环境变量、请求头和 API Key 只显示名字；供应商地址显示前去掉用户名、密码、查询参数和片段。
  Agent 插件按 [docs/agent-hub-functions.md](docs/agent-hub-functions.md#提供者必须遵守) 只读真实配置、不读凭据文件。
- **不写任何文件。** 后端不在磁盘上保存数据，每次打开或点“刷新”时重新读取；插件目录在运行时保持只读。
- **只统计用户允许的记录。** 只有在 **设置 → AI → Agent** 里打开某个 Agent 插件的“读取会话文件”后，Core 才会读取并汇总它的会话记录；
  没有打开时，用量页说明要去哪里打开。

## 权限

| 权限 | 用途 |
| --- | --- |
| `agents.usage.read` | 读取 Core 汇总的用量和额度（`lithe/host/agents/usage`），不含对话内容、标题或目录 |
| `backend.launch` | 启动画界面的后端 |
| `ui.contribute` | 贡献“Agent Hub”工具窗口 |
| `views.refresh` | 后台读完用量或 Agent 插件的回答后，请宿主重画这个工具窗口（`lithe/host/views/refresh`） |
| `workspace.metadata` | 列出打开的项目文件夹（`lithe/host/workspace/getFolders`），把资源的位置对应到文件夹 |
| `editor.open` | 双击资源时在编辑器里打开项目里的文件（`lithe/host/editor/open`） |

`pluginFunctions.calls` 声明调用 `agentHub.describe`、`agentHub.resources`、`agentHub.providers` 三个函数（版本 1）；
跨插件调用不授予额外权限，提供者用自己的权限运行。

## 工作方式

- 工具窗口的内容由后端按插件视图（`ui` 0）画出，经 Core 检查后由宿主绘制。打开、切换页、改范围或分组时，后端用已经读到的数据立即回答，
  不在回答里等待；用量和 Agent 插件的回答在后台线程读取，读完后用 `lithe/host/views/refresh` 请宿主重画。
- 没有打开项目时（插件视图没有工作区上下文），跨插件调用无从发起；这时用量直接读取，资源页提示打开项目。
- 用量的时间范围按本机时区的整天计算：“近 7 天”是今天和之前 6 天，从本地零点到明天零点；分组的“日”也按本机时区。
- Agent 插件最多 32 个，每个插件的第一次调用最多等 40 秒，之后每次 15 秒，最多同时问 4 个插件；
  Core 每个调用方最多 8 个转发中的调用，这样不会超过。
- Agent 插件的回答逐字段检查：未知字段忽略、类型不对或取值不在列表里的条目丢弃、长文本截断、项目路径只接受普通相对路径。
  详见 [docs/agent-hub-functions.md](docs/agent-hub-functions.md)。

## 诊断日志

后端经 `litheLogging` 发送诊断，Lithe 的日志窗口按插件显示。成功的画面不记日志（`hub.view` 关闭了成功诊断）；
降级和恢复各记一次，只带下表的类别代码和次数，不带路径、文件内容、变量名、插件回答或任何对话信息。

| 代码 | 含义 |
| --- | --- |
| `usage.busy` | 会话记录正在更新，这次没有读到用量（Core 回答 `-32020`） |
| `usage.failed` | 读取用量失败（除未打开记录和取消以外的错误） |
| `provider.listFailed` | 列出 Agent 插件失败（`lithe/host/functions/providers`） |
| `provider.failed` | 有 Agent 插件没有回答，次数为这一轮没有回答的插件数 |
| `workspace.foldersFailed` | 列出项目文件夹失败 |
| `editor.openFailed` | 打开资源文件失败 |

用户还没有允许读取会话记录（Core 回答 `-32601`）和调用被取消都不是故障，不记日志。

## 安装

1. 按下面的“本地构建和测试”在本目录打出对应平台的包（在 `dist/` 下）：macOS 用 `agent-hub-<版本>-darwin.zip`，
   Windows x64 用 `agent-hub-<版本>-windows-x64.zip`，Windows ARM64 用 `agent-hub-<版本>-windows-arm64.zip`。
2. 在 Lithe 中打开 **设置 → 插件**，点击页面标题栏右侧的 **从文件安装…**，选中这个 zip，核对 SHA-256 和权限后确认。
3. 打开底部的 **Agent Hub** 工具窗口。要看到资源和供应商，再安装 Claude Code、Codex 等 Agent 插件。

## 本地构建和测试

需要 Rust 工具链、Node.js 22+ 和 `zip`（macOS 或 Linux）：

```bash
cd backend && cargo test --locked && cargo clippy --all-targets -- -D warnings && cd ..
node scripts/build-backend.mjs darwin          # 写到 .artifacts/backend-darwin/
node scripts/package.mjs --platforms darwin    # CI 三个平台都打
node --test scripts/package/*.test.mjs         # 核对 dist/ 里的每个包
```

后端测试包括：

- 每一页在每种状态、两种语言下的界面都交给 Core 自己的插件视图检查（`lithe-plugin-ui`），三个插件各 2000 条资源也不超过树的预算；
- `plugin.json` 交给 Core 安装时用的清单校验（`lithe-plugin-manifest`）；
- 一次完整的会话：用进程内管道模拟 Core，打开窗口、后台读取用量和 Agent 插件、请求重画、切到资源页、双击打开文件、关闭窗口。

输出 `dist/agent-hub-<版本>-<平台>.zip` 和它们的 SHA-256。每个包带 `bin/backend`（Windows 是 `bin/backend.exe`）和列出后端所用 crate
许可证的 `THIRD_PARTY_LICENSES.txt`；只在测试里用到的 crate 不列入。

### 在 Lithe 里的端到端测试

`e2e/host/` 里的测试用 Lithe 桌面端自己的无头测试框架和真实的 Core，经插件安装器装上本插件的包和同一仓库里 Claude Code、Codex
两个 Agent 插件的包，像用户一样打开 Agent Hub。测试在一个空的 HOME 下写一份 Claude Code 会话和一份 Codex 会话（各一次几分钟前的调用），
放在这个 HOME 下的 `~/.claude` 和 `~/.codex`，再用 `CLAUDE_CONFIG_DIR`、`CODEX_HOME` 指过去，不会读到你自己的会话和配置；两个 CLI 都不运行。
同一个 HOME 和测试项目里还写了两个 CLI 的用户配置和项目里的 `AGENTS.md`、`CLAUDE.md`、`.mcp.json`，名称和地址都是编的，不含任何密钥。
允许读取两个插件的会话记录、窗口在后台同步完记录后，测试检查：

- 用量页按日、按模型的调用次数、输入、输出、缓存读写、推理 Token、缓存命中率，以及 Codex 那次调用的输出速度，都是 Core 从这两份会话算出的值；
- 额度页显示 Codex 会话上报的套餐、5 小时窗口的已用比例和重置时间；
- 资源库页列出两个插件在用户目录和项目里找到的指令和 MCP 服务器，标明是哪个 Agent、用户还是项目；用户目录下的位置写成 `~/…`，不出现 HOME 的真实路径；
- 供应商页显示两个 Agent 的当前模型和模型来源，以及 Codex 配置里自定义的供应商、它的地址和存放密钥的环境变量名；
- 结束时三个已安装的插件包逐字节不变。

宿主测试框架是桌面端的内部包，所以 `scripts/e2e-host.mjs` 把 `e2e/host/lithe-host.json` 固定的宿主提交检出到 `.artifacts/lithe-host`
（只取 `desktop/` 和 `scripts/`），把 `e2e/host/desktop/` 下的测试复制进去，再用宿主的 `scripts/desktop/desktop-go.sh test` 构建固定的 Core 并运行。
目前只在 macOS 上运行：

```bash
node scripts/package.mjs --platforms darwin    # 先打出 dist/agent-hub-<版本>-darwin.zip
(cd ../claude-code && node scripts/build-backend.mjs darwin && node scripts/package.mjs --platforms darwin)
(cd ../codex && node scripts/build-backend.mjs darwin && node scripts/package.mjs --platforms darwin)
node scripts/e2e-host.mjs
```

`--source`、`--ref` 换一个宿主分支或本地检出；加 `--tags vivahead,lithevisual --run '^TestVisualAgentHub$'` 并设置
`LITHE_VISUAL_OUTPUT_DIR` 时，同一套数据拍下深色英文和浅色中文两组截图（资源库页先展开所有类别），下面这几张就是这样拍的：

| 用量 · 按模型（深色 / English） | 额度（浅色 / 中文） |
| --- | --- |
| ![](docs/assets/e2e/agent-hub-usage-by-model-dark-en.png) | ![](docs/assets/e2e/agent-hub-quota-light-zh-Hans.png) |
| **用量 · 按日（浅色 / 中文）** | **额度（深色 / English）** |
| ![](docs/assets/e2e/agent-hub-usage-by-day-light-zh-Hans.png) | ![](docs/assets/e2e/agent-hub-quota-dark-en.png) |
| **资源库（深色 / English）** | **资源库（浅色 / 中文）** |
| ![](docs/assets/e2e/agent-hub-resources-dark-en.png) | ![](docs/assets/e2e/agent-hub-resources-light-zh-Hans.png) |
| **供应商（深色 / English）** | **供应商（浅色 / 中文）** |
| ![](docs/assets/e2e/agent-hub-providers-dark-en.png) | ![](docs/assets/e2e/agent-hub-providers-light-zh-Hans.png) |

升级 `lithe-host.json` 的固定提交时，宿主内部测试框架的变化可能要求一起改测试。

## 功能矩阵

插件各项能力在 macOS 和 Windows 上的实现与验收状态见 [docs/feature-matrix.md](docs/feature-matrix.md)。

## 许可

[Apache-2.0](LICENSE)
