# Claude Code for Lithe

让 [Lithe](https://github.com/1lck/Lithe-IDEA) 的 Agent 工具窗口直接使用 Claude Code：在 Lithe 里对话、批准工具调用、查看计划和改动；
在终端里打开 Claude Code；把本机的 Claude Code 会话记录交给 Lithe 统计用量、列出历史和全文搜索；
再把 Claude Code 的指令、记忆、MCP 服务器、技能、命令、Hooks 和当前模型、供应商告诉 [Agent Hub](https://github.com/Lithe-IDEA/lithe-plugin-agent-hub)。
这是一个**社区插件**，按插件契约 v0 编写，由一份 `plugin.json` 和一个 Rust 编写的小后端组成。插件不带 Claude Code 本身，用的是用户自己安装的 `claude`。

> English: runs the Claude Code CLI you installed inside Lithe's Agent tool window over its stream-json protocol —
> streamed replies, tool calls with diffs, the plan, permission prompts answered in Lithe, per-turn usage and quota
> windows — and in Lithe's terminal. It parses Claude Code's session files for Lithe's usage statistics, history and
> search, and tells Agent Hub which instructions, memory, MCP servers, skills, commands, hooks, model and provider
> Claude Code is configured with. Names and places only: no credentials, environment values or file contents.

> **兼容性**：按插件契约 v0（`schemaVersion: 0`、`pluginAPIVersion: 0`）编写。需要支持 Agent 能力（API-45）的桌面端：
> [1lck/Lithe-IDEA#2492](https://github.com/1lck/Lithe-IDEA/pull/2492)，固定了
> [Lithe-core-rust#217](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/217) 的 Core（在 #216 之后，命令安装也服务 Agent 的命令行工具），
> 还没有桌面端版本包含它。较早的桌面端不认识 `agents` 能力和 `agents.*` 权限，会拒绝安装；只有 #216 的 Core 会拒绝只为 Agent 的命令行工具声明的安装方式。
> 0.3.0 上报会话设置（模型、推理强度和权限模式），需要 [Lithe-core-rust#220](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/220) 的 Core；较早的 Core 拒收这个事件，插件照常对话，只是不能在 Lithe 里切换。
> 0.4.0 在权限模式里加上“自动”和“不询问”，要求同样的 Core。
> 所以 0.1.0 到 0.4.0 都作为预发布版本发布，不进 Lithe Store。
> 按 Claude Code 2.1.332 的真实输出核对过。

## 功能

| 功能 | 内容 |
| --- | --- |
| 原生会话 | 在 Agent 工具窗口里和 Claude Code 对话：回答和思考随写随显示；工具调用带标题、类别、文件位置、改动和输出末尾；`TodoWrite` 显示成计划；每轮结束给出 Token 用量和结束原因；可以中途取消，也可以从历史里继续以前的会话 |
| 模型、推理强度和模式 | 会话开始时列出 Claude Code 提供的模型和每个模型支持的推理强度，以及权限模式（Manual、Accept edits、Plan、Auto、Don't Ask：名称和顺序照搬 Claude Code 自己的模式菜单），交给 Lithe 的模型菜单、推理强度滑块和模式菜单；用户选的值马上发给 CLI，读回生效的设置后再显示。CLI 不接受时提示用户，显示仍在生效的值 |
| 权限 | Claude Code 要用工具时在 Lithe 里询问：允许、拒绝；Claude Code 给出建议时还有“总是允许”，按它给的建议更新它自己的权限规则。没有进行中的一轮、已有 16 个请求在等、或 Core 拒收了请求时，按拒绝回答，不让 CLI 一直等 |
| 额度 | Claude Code 上报的 5 小时、7 天（含 Opus、Sonnet 单独的 7 天）额度窗口的已用比例和重置时间，交给 Lithe 和 Agent Hub 显示 |
| 终端 | 在 Lithe 的终端里直接运行 `claude`；“更新”运行 `claude update` |
| 安装 CLI | 找不到 `claude` 时，Lithe 提示并打开插件管理，在 Claude Code 的 Agent 卡片上用 npm 安装 `@anthropic-ai/claude-code`：装进 Lithe 为插件管理的目录，或装到 npm 的全局目录；运行前显示完整命令行、会联网和安装位置，用户确认后才运行 |
| 会话记录 | 读 `~/.claude/projects/**/*.jsonl`（设置了 `CLAUDE_CONFIG_DIR` 时也读 `$CLAUDE_CONFIG_DIR/projects`），给 Lithe 的用量统计、历史列表和全文搜索：每次模型调用的模型、输入、输出、缓存读取和 5 分钟、1 小时缓存写入；会话标题、工作目录和 CLI 版本；子代理的调用归到它所在的会话 |
| Agent Hub 资源 | 指令（`CLAUDE.md`、`.claude/CLAUDE.md`、`CLAUDE.local.md`、管理员下发的）、记忆、MCP 服务器（用户、本机、项目、管理员下发，按设置标出停用）、子代理、斜杠命令、技能、规则、Hooks、环境变量名、权限规则 |
| Agent Hub 模型与供应商 | 当前模型和它来自哪里（`ANTHROPIC_MODEL` 或哪个设置文件）；Anthropic、Amazon Bedrock、Google Vertex AI、Microsoft Foundry 中哪个在用、地址和存放密钥的环境变量名 |

只显示主对话：子代理（`Task` 工具）运行时的消息不进窗口，`Task` 调用本身显示成一次工具调用。

## 隐私

- **Lithe 的日志里没有对话。** 后端只记录下面的类别代码；不记提示词、回答、工具参数和输出、CLI 的输出、账号或邮箱。
  `initialize` 的回答可能带账号信息，后端不记录也不转发。
- **不读凭据。** 不读 `~/.claude/.credentials.json`、钥匙串或任何密钥文件。设置里 `env` 的值、请求头和 API Key 一律不显示，只显示名字。
  `~/.claude.json` 里有账号和邮箱，插件只取其中的 MCP 服务器名称和传输方式。
- **只给名称和位置。** Agent Hub 拿到的资源只有名称、说明（文件开头 frontmatter 里的 `description`）和位置，不含文件内容；
  用户目录显示成 `~`，记忆目录里按项目路径编码的目录名显示成 `…`，不写出用户名。供应商地址去掉用户名、密码、查询参数和片段。
- **只读当前项目。** 资源和供应商只读当前工作区上下文里的本地文件夹和用户自己的配置；调用方传来的参数不决定读哪个文件。
- **不写任何文件。** 会话记录的读取进度由 Core 保存，后端不在磁盘上保存数据，插件目录在运行时保持只读。

## 权限

| 权限 | 用途 |
| --- | --- |
| `agents.native` | 在 Agent 工具窗口里运行原生会话（`claude.launch` 给出命令行，后端翻译 stream-json） |
| `agents.run` | 在终端里运行 `claude` 和 `claude update` |
| `agents.sessions.read` | 用户在 **设置 → AI → Agent** 里打开“读取会话文件”后，Core 读取会话文件，交给 `claude.sessions.scan` 和 `claude.sessions.read` 解析 |
| `backend.launch` | 启动后端 |
| `commands.install` | 用户在插件管理里确认后，用 npm 安装 `claude`（`commandInstallers`），不做别的 |
| `workspace.metadata` | 列出打开的项目文件夹（`lithe/host/workspace/getFolders`），读取项目里的 Claude Code 配置 |

`pluginFunctions.exports` 导出 `agentHub.describe`、`agentHub.resources`、`agentHub.providers`（版本 1，`workspace` 上下文），
格式见 [Agent Hub 的说明](https://github.com/Lithe-IDEA/lithe-plugin-agent-hub/blob/main/docs/agent-hub-functions.md)。

## 工作方式

- `claude` 按工具定义查找：先 `PATH`，再原生安装的 `~/.local`、Homebrew、`/usr/local` 和 Lithe 为本插件装过的目录。npm 装的 `claude` 是指向
  `lib/node_modules/@anthropic-ai/claude-code/bin/claude.exe`（各平台都是原生程序）的链接，这个入口也是工具定义的布局，
  所以 nvm 或 npm 前缀下装的 `claude` 能认出安装位置。安装方式（`commandInstallers`）用插件自己定义的 `npm` 运行
  `npm install --global @anthropic-ai/claude-code`；装进 Lithe 管理的目录时加 `--prefix <目录>`，命令在它的 `bin` 下；
  装到 npm 默认位置时，用 `npm prefix --global` 找到 `bin`。Anthropic 推荐的原生安装脚本要从网上取脚本执行，插件不代为运行。
- 原生会话的命令行是 `claude --print --input-format stream-json --output-format stream-json --verbose --include-partial-messages
  --permission-prompt-tool stdio`，继续以前的会话时加 `--resume <会话 ID>`（只接受 Claude Code 的会话 ID 格式）。
  Core 启动和停止进程，后端只把 CLI 的每一行翻译成会话事件，再把用户的提示词和权限回答写回 CLI。
- 事件每批最多 256 个发给 Core；Core 拒收一批时逐个重发，其余事件照样到达，被拒的权限请求按拒绝回答 CLI。
- 会话设置（`configOptions`）：`initialize` 的回答列出模型（`set_model` 接受的别名或 ID、它对应的模型、支持的推理强度）和当前权限模式，
  只读这两项，不读回答里的账号信息；随后用 `get_settings` 读当前生效的模型和推理强度，只读 `applied` 里的这两项，不读含环境变量的 `effective`。
  上报 `model`（类别 `model`）、`effort`（类别 `thoughtLevel`，按 low、medium、high、xhigh、max 从低到高）和 `mode`（类别 `mode`）。
  几个别名对应同一个模型时，显示用户选的那个，没选过时显示列表里第一个。
- 用户在 Lithe 里改了设置，Core 发 `didSetConfigOption`，后端只发列出过的值：模型用 `set_model`，推理强度用 `apply_flag_settings` 的
  `effortLevel`（Claude Code 内存里的命令行设置层，不改用户的设置文件），模式用 `set_permission_mode`。CLI 回答控制请求不按顺序，
  所以改动被回答后才再用 `get_settings` 读回，再上报；CLI 拒绝时给出提示，并再报一次仍在生效的设置。
  模式提供 `default`、`acceptEdits`、`plan`、`auto`、`dontAsk`，名称和顺序照搬 Claude Code 自己的模式菜单（Shift+Tab 的顺序：
  Manual、Accept edits、Plan、Auto、Don't Ask）。CLI 不在协议里列出模式，所以这份名单由插件跟着支持的 CLI 版本维护，宿主不另起名字。
  `bypassPermissions` 不提供：CLI 只在用 `--dangerously-skip-permissions` 启动时接受它；会话已经处在这个模式时显示为 Bypass Permissions，
  用户可以切走，但不能从 Lithe 切回去。CLI 自己切换模式（比如退出计划模式）时按它的 `status` 消息更新。
- 额度来自 CLI 的 `rate_limit_event`：Claude Code 2.1 在 `unifiedWindows` 里一次给出所有窗口，较早的版本每次给一个窗口，两种都认。
  套餐外用量（`overage`）不是有重置时间的窗口，不显示。
- 会话记录按 Core 切好的整行解析，跨块的状态（哪些会话已经记下开始时间、已有标题、被用户命名、找到了项目目录）交还 Core 保存，
  每项最多记 128 个会话，超过 64 字节的会话 ID 不记，整份状态不超过 Core 的 64 KiB 上限。
- 会话标题依次取用户用 `/rename` 起的名字、Claude Code 生成的标题、第一句提示词；起过名字的会话，之后生成的标题不再替换它。
  CLI 自己生成的消息（`<command-…>`、`<system-reminder>` 等）不当作标题或搜索内容。
- 会话中途换过目录（比如进出工作树）时，工作目录取和会话文件所在项目目录对应的那个；都对不上时取最后一个。
- Agent Hub 的资源按 Claude Code 的规则汇总：设置按管理员、项目本机（`settings.local.json`）、项目、用户的顺序取值；
  项目 `.mcp.json` 里的服务器按适用于该文件夹的设置判断是否停用。最多 2000 条资源、回答最多 200 KiB，超出的截断并标出。

## 诊断日志

后端经 `litheLogging` 发送诊断，Lithe 的日志窗口按插件显示。会话记录的解析不记成功日志；会话里的降级每个会话、每种代码只记一次，
读不了配置文件的降级每次汇总记一次。诊断只带下表的类别代码和次数，不带路径、文件内容、变量名或对话信息。

| 代码 | 含义 |
| --- | --- |
| `session.writeFailed` | 写给 CLI 的一行没有送达（CLI 已退出时除外） |
| `session.eventRefused` | Core 拒收了一个会话事件 |
| `hub.unreadableFiles` | 汇总资源或供应商时有配置文件读不了或不是合法 JSON，次数为这类文件的个数 |

函数调用出错时返回下面的错误码：

| 错误码 | 含义 |
| --- | --- |
| `claude.launch.unknownAgent`、`claude.session.unknownAgent` | 请求的 Agent 不是 `claude` |
| `claude.launch.invalidResume` | 要继续的会话 ID 不是 Claude Code 的格式 |
| `claude.sessions.unknownSource` | 会话来源不是 `projects` |
| `claude.sessions.unknownMode` | 读取方式既不是 `titles` 也不是 `messages` |

## 安装

1. 先安装 [Claude Code](https://docs.claude.com/en/docs/claude-code)，在终端里运行一次 `claude` 完成登录。也可以先装插件：找不到 `claude` 时，
   插件管理的 Claude Code 卡片上有“安装”（需要 npm），装好后仍要在终端里运行一次 `claude` 登录。
2. 从 [Releases](https://github.com/Lithe-IDEA/lithe-plugin-claude-code/releases) 下载对应平台的包：macOS 用 `claude-code-<版本>-darwin.zip`，
   Windows x64 用 `claude-code-<版本>-windows-x64.zip`，Windows ARM64 用 `claude-code-<版本>-windows-arm64.zip`。
3. 在 Lithe 中打开 **设置 → 插件**，点击页面标题栏右侧的 **从文件安装…**，选中这个 zip，核对 SHA-256 和权限后确认。
4. 打开 Agent 工具窗口，选择 Claude Code。要统计用量和搜索历史，在 **设置 → AI → Agent** 打开它的“读取会话文件”。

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
- 一次完整的原生会话：用进程内管道模拟 Core，开始会话、发送提示词、收到 CLI 的初始化和权限请求、在 Lithe 里允许、本轮结束和用量、CLI 退出；
- 会话文件经 Core 自己的会话缓存（`lithe-agent-sessions`）读取：Core 对插件回答做的检查原样运行，任何一条记录被拒都算失败；
- Agent Hub 的回答里没有密钥、邮箱和文件内容。

Claude Code 改了会话文件格式时，用本机的真实会话再跑一次（只输出计数和错误码，不输出路径或内容）：

```bash
cd backend && CLAUDE_SESSIONS_DIR=~/.claude/projects cargo test real_sessions -- --ignored --nocapture
```

输出 `dist/claude-code-<版本>-<平台>.zip` 和它们的 SHA-256。每个包带 `bin/backend`（Windows 是 `bin/backend.exe`）和列出后端所用 crate
许可证的 `THIRD_PARTY_LICENSES.txt`；只在测试里用到的 crate 不列入。

## 功能矩阵

插件各项能力在 macOS 和 Windows 上的实现与验收状态见 [docs/feature-matrix.md](docs/feature-matrix.md)。

## 发布新版本

1. 修改 `io.github.lithe-idea.claude-code/plugin.json` 和 `backend/Cargo.toml` 的版本：修复升修订号，加功能升次版本号。
   新功能要求还没有发布的宿主能力时照样升次版本号，作为预发布版本发布。合入 `main`。
2. 推送同名标签 `v<版本>`。`Release` 工作流核对标签与版本一致、打包并发布 Release（说明里附 SHA-256 和 `docs/releases/v<版本>.md`）。
   `release.yml` 里 `PRERELEASE_TAGS` 列出的版本标为预发布：目前是依赖 API-45 桌面端的 `v0.1.0`、`v0.2.0`、`v0.3.0` 和 `v0.4.0`。
3. Lithe Store 的自动追踪会发现稳定版本并开合并请求；预发布版本需要时在 Store 中手工提交条目。

## 许可

[Apache-2.0](LICENSE)。Claude Code 是 Anthropic 的产品，本插件与 Anthropic 无关，只调用用户自己安装的 CLI。
