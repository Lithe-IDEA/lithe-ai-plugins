# Codex for Lithe

让 [Lithe](https://github.com/1lck/Lithe-IDEA) 的 Agent 工具窗口直接使用 Codex：在 Lithe 里对话、批准命令和改动、查看计划和用量；
在终端里打开 Codex；把本机的 Codex 会话记录交给 Lithe 统计用量、列出历史和全文搜索；
再把 Codex 的指令、MCP 服务器、技能、子代理、自定义提示词、Hooks、规则和当前模型、供应商告诉 [Agent Hub](https://github.com/Lithe-IDEA/lithe-plugin-agent-hub)。
这是一个**社区插件**，按插件契约 v0 编写，由一份 `plugin.json` 和一个 Rust 编写的小后端组成。插件不带 Codex 本身，用的是用户自己安装的 `codex`。

> English: runs the Codex CLI you installed inside Lithe's Agent tool window over its app-server protocol —
> streamed replies and reasoning summaries, commands and file changes with diffs, the plan, approvals answered in
> Lithe, per-turn usage and rate-limit windows — and in Lithe's terminal. It parses Codex's session files for Lithe's
> usage statistics, history and search, and tells Agent Hub which instructions, MCP servers, skills, subagents,
> prompts, hooks, rules, model and provider Codex is configured with. Names and places only: no credentials,
> environment values or file contents.

> **兼容性**：按插件契约 v0（`schemaVersion: 0`、`pluginAPIVersion: 0`）编写。需要支持 Agent 能力（API-45）的桌面端：
> [1lck/Lithe-IDEA#2492](https://github.com/1lck/Lithe-IDEA/pull/2492)，固定了
> [Lithe-core-rust#217](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/217) 的 Core（在 #216 之后，命令安装也服务 Agent 的命令行工具），
> 还没有桌面端版本包含它。较早的桌面端不认识 `agents` 能力和 `agents.*` 权限，会拒绝安装；只有 #216 的 Core 会拒绝只为 Agent 的命令行工具声明的安装方式。
> 0.4.0 上报会话设置（模型和推理强度），0.5.0 再加上权限档案和审批人，都需要 [Lithe-core-rust#220](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/220) 的 Core；较早的 Core 拒收这个事件，插件照常对话，只是不能在 Lithe 里切换。
> 所以 0.1.0 到 0.5.0 都作为预发布版本发布，不进 Lithe Store。
> 按 Codex CLI 0.172.0 的真实输出核对过。

## 功能

| 功能 | 内容 |
| --- | --- |
| 原生会话 | 在 Agent 工具窗口里和 Codex 对话：回答和思考摘要随写随显示；命令、文件改动、MCP 工具、网页搜索带标题、类别、文件位置、改动和输出末尾；`turn/plan/updated` 显示成计划；每轮结束给出 Token 用量、上下文占用和结束原因；可以中途取消，也可以从历史里继续以前的会话 |
| 模型和推理强度 | 会话开始时用 `model/list` 列出 Codex 提供的模型（不含隐藏的）和每个模型支持的推理强度，交给 Lithe 的模型菜单和推理强度滑块；用户选的模型和强度随下一次 `turn/start` 发给 Codex，之后的轮次都用它。换成不支持当前强度的模型时，改用这个模型的默认强度 |
| 权限档案和审批人 | 权限档案就是 Codex 用 `permissionProfile/list` 列出的那些：内置的只读、默认（工作区）和用户在配置里定义的，插件不另维护一份名单；内置档案的名称和说明用 Codex 自己 `/permissions` 菜单的叫法（Read Only、Default、Full Access），用户定义的档案显示它的 ID 和说明。当前档案来自线程的 `activePermissionProfile`，没有档案对应时显示“Custom permissions”。审批人是 `approvalsReviewer` 的取值：你自己，或 Codex 的自动审核（Auto-review）。选好的档案和审批人随下一次 `turn/start` 的 `permissions`、`approvalsReviewer` 发出。完全访问（Full Access）和用户要求不允许的档案不提供，正在使用时照样显示，方便切走。按档案选权限属于 Codex 的实验接口，`initialize` 声明了 `experimentalApi`；Codex 列不出档案时不显示这一项 |
| 权限 | Codex 要运行命令、改文件或要更多权限时在 Lithe 里询问：允许、本会话内都允许、拒绝。没有进行中的一轮或已有 16 个请求在等时，按拒绝回答，不让 CLI 一直等 |
| 额度 | Codex 上报的账号额度窗口（主窗口和次窗口）的已用比例、窗口长度和重置时间，以及套餐类型，交给 Lithe 和 Agent Hub 显示 |
| 终端 | 在 Lithe 的终端里直接运行 `codex`；“更新”运行 `codex update` |
| 安装 CLI | 找不到 `codex` 时，Lithe 提示并打开插件管理，在 Codex 的 Agent 卡片上用 npm 安装 `@openai/codex`：装进 Lithe 为插件管理的目录，或装到 npm 的全局目录；运行前显示完整命令行、会联网和安装位置，用户确认后才运行 |
| 会话记录 | 读 `~/.codex/sessions` 和 `~/.codex/archived_sessions` 下的 `**/*.jsonl`（设置了 `CODEX_HOME` 时读它下面的同名目录），给 Lithe 的用量统计、历史列表和全文搜索：每次模型调用的模型、输入、输出和缓存读取；会话标题（第一句提示词）、工作目录、CLI 版本、从哪个会话分叉；子代理线程的调用归到启动它的会话；只调用一次模型的轮次带上首个令牌时间和时长，给 Agent Hub 的输出速度排行 |
| Agent Hub 资源 | 指令（`AGENTS.override.md`、`AGENTS.md` 和 `project_doc_fallback_filenames`）、MCP 服务器（按 `enabled` 标出停用）、技能（按 `skills.config` 标出停用）、子代理（`[agents.*]` 和 `agents/*.toml`）、自定义提示词（`/prompts:<名字>`）、Hooks（`hooks.json` 和 `notify`）、规则（`rules/*.rules`、审批和沙盒策略）、`shell_environment_policy.set` 的变量名 |
| Agent Hub 模型与供应商 | 当前模型和它来自哪个配置文件或配置档（`profile`）；当前供应商、内置的 OpenAI 和 `model_providers` 里自定义的供应商，地址和存放密钥的环境变量名；配置档列表 |

只显示会话自己的线程：子代理在自己的线程里运行，它们的消息不进窗口，启动子代理的调用显示成一次工具调用。

## 隐私

- **Lithe 的日志里没有对话。** 后端只记录下面的类别代码；不记提示词、回答、命令和输出、CLI 的输出、账号或邮箱。
  `initialize` 的回答带 Codex 的目录和 User-Agent，后端不记录也不转发。
- **不读凭据。** 不打开 `auth.json`，不碰钥匙串。Codex 要求刷新 ChatGPT 登录令牌（`account/chatgptAuthTokens/refresh`）时按不支持拒绝。
  供应商的 `experimental_bearer_token`、`http_headers`、`env_http_headers`、`query_params`，MCP 服务器的 `env`、请求头、参数和令牌，
  以及 `shell_environment_policy.set` 的值都不输出，环境变量只显示名字。
- **只给名称和位置。** Agent Hub 拿到的资源只有名称、说明（文件开头 frontmatter 里的 `description`）和位置，不含文件内容；
  用户目录显示成 `~`，不写出用户名。`projects` 里的受信任目录只用来判断项目配置是否生效，不输出。供应商地址只保留 `http`、`https`，
  去掉用户名、密码、查询参数和片段。
- **只读当前项目。** 资源和供应商只读 Codex 的目录（`$CODEX_HOME` 或 `~/.codex`）、管理员的 `/etc/codex`、用户的 `~/.agents/skills`
  和当前工作区上下文里的本地文件夹；调用方传来的参数不决定读哪个文件。项目的 `.codex/config.toml` 只在该文件夹受信任时参与模型和供应商的判断。
- **不写任何文件。** 会话记录的读取进度由 Core 保存，后端不在磁盘上保存数据，插件目录在运行时保持只读。

## 权限

| 权限 | 用途 |
| --- | --- |
| `agents.native` | 在 Agent 工具窗口里运行原生会话（`codex.launch` 给出命令行，后端翻译 app-server 协议） |
| `agents.run` | 在终端里运行 `codex` 和 `codex update` |
| `agents.sessions.read` | 用户在 **设置 → AI → Agent** 里打开“读取会话文件”后，Core 读取会话文件，交给 `codex.sessions.scan` 和 `codex.sessions.read` 解析 |
| `backend.launch` | 启动后端 |
| `commands.install` | 用户在插件管理里确认后，用 npm 安装 `codex`（`commandInstallers`），不做别的 |
| `workspace.metadata` | 列出打开的项目文件夹（`lithe/host/workspace/getFolders`），读取项目里的 Codex 配置 |

`pluginFunctions.exports` 导出 `agentHub.describe`、`agentHub.resources`、`agentHub.providers`（版本 1，`workspace` 上下文），
格式见 [Agent Hub 的说明](https://github.com/Lithe-IDEA/lithe-plugin-agent-hub/blob/main/docs/agent-hub-functions.md)。

## 工作方式

- 原生会话的命令行是 `codex app-server --listen stdio://`。Core 启动和停止进程，后端只把 app-server 的每一行翻译成会话事件，
  再把用户的提示词和审批回答写回 CLI。协议是每行一条、不带 `jsonrpc` 字段的 JSON-RPC。
- 会话先发 `initialize`（`clientInfo` 是 `lithe`，并退订不显示的增量通知，比如命令输出增量和音频），收到回答后发 `initialized` 和
  `thread/start`；继续以前的会话时改发 `thread/resume`（不带以前的轮次，只接受 Codex 线程 ID 的格式）。线程打开前发来的提示词先排队。
  每条提示词是一次 `turn/start`，取消在 Codex 给出这轮的 ID 后发 `turn/interrupt`。
- 线程打开后发 `model/list`，最多读 8 页、128 个模型，上报为 Lithe 的会话设置（`configOptions`）：`model`（类别 `model`）和
  `effort`（类别 `thoughtLevel`，按 none、minimal、low、medium、high、xhigh、max 从低到高）。当前模型是 Codex 线程用的那个；
  它不在列表里（比如隐藏的模型）时排在第一个，不给推理强度。用户在 Lithe 里改了设置，Core 发 `didSetConfigOption`，后端记下并重新上报，
  选中的值放进之后每一次 `turn/start` 的 `model` 和 `effort`；一轮进行中改的，从下一轮开始生效。`model/list` 失败时不上报设置，会话照常进行。
- 回答、计划和思考摘要按增量显示，随后完成的整项不重复显示。用量按 `thread/tokenUsage/updated` 的线程累计值相减得出本轮用量；
  模型被改道（`model/rerouted`）或线程设置变化时更新会话的模型。
- 审批请求（`item/commandExecution/requestApproval`、`item/fileChange/requestApproval`、`item/permissions/requestApproval`）
  变成 Lithe 的权限请求；允许、本会话内都允许、拒绝分别回答 `accept`、`acceptForSession`、`decline`。
  Lithe 还不能显示的请求不让 CLI 一直等：MCP 服务器要用户输入（`mcpServer/elicitation/request`）时回答拒绝，
  Codex 向用户提问（`item/tool/requestUserInput`）时拒绝请求，两种都在会话里给出提示；其他请求按不支持拒绝。
- 事件每批最多 256 个发给 Core；Core 拒收一批时逐个重发，其余事件照样到达，被拒的权限请求按拒绝回答 CLI。
- 额度来自 `account/rateLimits/updated`：每次更新只带变化的窗口，后端每次都把见过的所有窗口一起上报，最多 8 个。
- `codex` 按工具定义查找：先 `PATH`，再 Homebrew、`/usr/local` 和 Lithe 为本插件装过的目录。npm 装的 `codex` 是指向
  `lib/node_modules/@openai/codex/bin/codex.js` 的链接，这个入口也是工具定义的布局，所以 nvm 或 npm 前缀下装的 `codex` 能认出安装位置。
  安装方式（`commandInstallers`）用插件自己定义的 `npm` 运行 `npm install --global @openai/codex`；装进 Lithe 管理的目录时加
  `--prefix <目录>`，命令在它的 `bin` 下；装到 npm 默认位置时，用 `npm prefix --global` 找到 `bin`。
- 会话记录按 Core 切好的整行解析。Codex 每次模型调用写一行 `token_usage_record`，对话在 `item_completed` 事件里；
  较早的文件没有这两种行，就按旧格式的事件读出对话，但不计用量。跨块的状态只有 ID、模型设置、几个标记和还没结束的那一轮的调用（ID、模型和 Token 计数，不含对话），交还 Core 保存。
  OpenAI 把缓存命中算在输入里，Lithe 的“输入”是去掉缓存读取后的部分；推理 Token 算在输出里。
- 输出速度来自一轮结束时的 `task_complete`：它带这一轮的时长 `duration_ms` 和首个令牌时间 `time_to_first_token_ms`。
  只有这一轮恰好调用一次模型、没有出错时，才把它们记成这次调用的计时；首个令牌时间不短于时长时只记时长。
  调用多次的轮次里夹着工具执行的时间，被中断（`turn_aborted`）的轮次没有完整计时，都不记。
  调用在之前的块里时，按同一个调用键再上报一次，带上计时，Core 用它替换先前的记录。
- 会话记录里的供应商只在它是内置的 `openai`、`ollama`、`lmstudio` 时记下；自定义供应商的 ID 是用户自己起的，不记，这些调用不按价格表估算费用。
- Agent Hub 的资源按 Codex 的规则汇总：配置按管理员的 `managed_config.toml`、项目的 `.codex/config.toml`、用户的 `config.toml`、
  系统的 `/etc/codex/config.toml` 的顺序取值；当前模型和供应商另外先看 `profile` 选中的配置档。最多 2000 条资源、回答最多 200 KiB，超出的截断并标出。

## 诊断日志

后端经 `litheLogging` 发送诊断，Lithe 的日志窗口按插件显示。会话记录的解析不记成功日志；会话里的降级每个会话、每种代码只记一次，
读不了配置文件的降级每次汇总记一次。诊断只带下表的类别代码和次数，不带路径、文件内容、变量名或对话信息。

| 代码 | 含义 |
| --- | --- |
| `session.writeFailed` | 写给 CLI 的一行没有送达（CLI 已退出时除外） |
| `session.eventRefused` | Core 拒收了一个会话事件 |
| `hub.unreadableFiles` | 汇总资源或供应商时有配置文件读不了或不是合法 TOML、JSON，次数为这类文件的个数 |

会话里显示的提示带下面的代码，提示文字来自 Codex 或插件，不写进 Lithe 的日志：

| 代码 | 含义 |
| --- | --- |
| `codex.sessionFailed` | `initialize`、`thread/start` 或 `thread/resume` 失败，会话无法继续 |
| `codex.retrying` | 本轮出错，Codex 正在重试 |
| `codex.warning`、`codex.configWarning` | Codex 的警告，或它读配置时的警告 |
| `codex.userInputDeclined`、`codex.elicitationDeclined` | Codex 的提问或 MCP 服务器的输入请求 Lithe 还不能显示，已拒绝 |

函数调用出错时返回下面的错误码：

| 错误码 | 含义 |
| --- | --- |
| `codex.launch.unknownAgent`、`codex.session.unknownAgent` | 请求的 Agent 不是 `codex` |
| `codex.launch.invalidResume`、`codex.session.invalidResume` | 要继续的线程 ID 不是 Codex 的格式 |
| `codex.sessions.unknownSource` | 会话来源既不是 `sessions` 也不是 `archived` |
| `codex.sessions.unknownMode` | 读取方式既不是 `titles` 也不是 `messages` |

## 安装

1. 先安装 [Codex CLI](https://github.com/openai/codex)，在终端里运行一次 `codex` 完成登录。也可以先装插件：找不到 `codex` 时，
   插件管理的 Codex 卡片上有“安装”（需要 npm），装好后仍要在终端里运行一次 `codex` 登录。
2. 从 [Releases](https://github.com/Lithe-IDEA/lithe-plugin-codex/releases) 下载对应平台的包：macOS 用 `codex-<版本>-darwin.zip`，
   Windows x64 用 `codex-<版本>-windows-x64.zip`，Windows ARM64 用 `codex-<版本>-windows-arm64.zip`。
3. 在 Lithe 中打开 **设置 → 插件**，点击页面标题栏右侧的 **从文件安装…**，选中这个 zip，核对 SHA-256 和权限后确认。
4. 打开 Agent 工具窗口，选择 Codex。要统计用量和搜索历史，在 **设置 → AI → Agent** 打开它的“读取会话文件”。

## 本地构建和测试

需要 Rust 工具链、Node.js 22+ 和 `zip`（macOS 或 Linux）：

```bash
cd backend && cargo test --locked && cargo clippy --all-targets -- -D warnings && cd ..
node scripts/build-backend.mjs darwin          # 写到 .artifacts/backend-darwin/
node scripts/package.mjs --platforms darwin    # CI 和发布时三个平台都打
node --test scripts/package/*.test.mjs         # 核对 dist/ 里的每个包
```

后端测试包括：

- `plugin.json` 交给 Core 安装时用的清单校验（`lithe-plugin-manifest`），并核对 Agent ID、工具、会话来源和函数名与代码一致；
- 一次完整的原生会话：用进程内管道模拟 Core，开始会话、握手并打开线程、发送提示词、收到审批请求、在 Lithe 里允许、本轮结束；
- 会话文件经 Core 自己的会话缓存（`lithe-agent-sessions`）读取：Core 对插件回答做的检查原样运行，任何一条记录被拒都算失败；
- Agent Hub 的回答里没有密钥、请求头、令牌、受信任目录和文件内容。

Codex 改了会话文件或配置格式时，用本机的真实数据再跑一次（只输出计数，不输出路径、名称或内容）：

```bash
cd backend && CODEX_DIR=~/.codex cargo test real_ -- --ignored --nocapture
```

输出 `dist/codex-<版本>-<平台>.zip` 和它们的 SHA-256。每个包带 `bin/backend`（Windows 是 `bin/backend.exe`）和列出后端所用 crate
许可证的 `THIRD_PARTY_LICENSES.txt`；只在测试里用到的 crate 不列入。

## 功能矩阵

插件各项能力在 macOS 和 Windows 上的实现与验收状态见 [docs/feature-matrix.md](docs/feature-matrix.md)。

## 发布新版本

1. 修改 `io.github.lithe-idea.codex/plugin.json` 和 `backend/Cargo.toml` 的版本：修复升修订号，加功能升次版本号。
   新功能要求还没有发布的宿主能力时照样升次版本号，作为预发布版本发布。合入 `main`。
2. 推送同名标签 `v<版本>`。`Release` 工作流核对标签与版本一致、打包并发布 Release（说明里附 SHA-256 和 `docs/releases/v<版本>.md`）。
   `release.yml` 里 `PRERELEASE_TAGS` 列出的版本标为预发布：目前是依赖 API-45 桌面端的 `v0.1.0` 到 `v0.5.0`。
3. Lithe Store 的自动追踪会发现稳定版本并开合并请求；预发布版本需要时在 Store 中手工提交条目。

## 许可

[Apache-2.0](LICENSE)。Codex 是 OpenAI 的产品，本插件与 OpenAI 无关，只调用用户自己安装的 CLI。
