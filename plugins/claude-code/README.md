# Claude Code for Lithe

让 [Lithe](https://github.com/1lck/Lithe-IDEA) 的 Agent 工具窗口直接使用 Claude Code：在 Lithe 里对话、批准工具调用、查看计划和改动；
在终端里打开 Claude Code；把本机的 Claude Code 会话记录交给 Lithe 统计用量、列出历史和全文搜索；
让 Lithe 的 Agent 资源库读到 Claude Code 配置的 MCP 服务器、Hooks 和 Claude Code 插件带来的技能，并在用户要求时把资源库里的 MCP 服务器和 Hook 写进 Claude Code 的配置；
让 Lithe 的 AI 管理窗口显示和修改 Claude Code 用的模型和供应商。
按插件契约 v0 编写，由一份 `plugin.json` 和一个 Rust 编写的小后端组成。插件不带 Claude Code 本身，用的是用户自己安装的 `claude`。

> English: runs the Claude Code CLI you installed inside Lithe's Agent tool window over its stream-json protocol —
> streamed replies, tool calls with diffs, the plan, permission prompts answered in Lithe, per-turn usage and quota
> windows — and in Lithe's terminal. It parses Claude Code's session files for Lithe's usage statistics, history and
> search, and reads and edits the MCP servers and hooks in Claude Code's own configuration files for Lithe's agent
> library. Servers show their command, arguments and URL; environment variables and headers show their names only,
> never their values, and no credential file is read. It also reports and edits the model and providers Claude Code
> uses for Lithe's AI management window, giving the names of keys, headers and variables but never their values.
> Lithe keeps the list of custom providers the user saves; the plugin keeps each provider's key write-only in its own
> credentials (Keychain or Windows Credential Manager) and writes the key into `settings.json` only when the user switches
> to that provider.

> **兼容性**：按插件契约 v0（`schemaVersion: 0`、`pluginAPIVersion: 0`）编写。第一个发布版本是 0.0.1，需要 Lithe 桌面端 0.8.21 或更新版本：
> 它固定的 Core main `b881135` 支持 Agent 能力（API-45，`agents` 0），包含插件用到的
> [Lithe-core-rust#216](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/216)（`agents` 0）、
> [#217](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/217)（命令安装也服务 Agent 的命令行工具）、
> [#220](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/220)（会话设置）、
> [#223](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/223)（Agent 资源库的 `configuration`）和
> [#224](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/224)（提示附件的 `native.imageTypes`）。
> 较早的桌面端不认识 `agents` 能力、`agents.*` 权限和这些清单字段，会拒绝安装。
> 0.0.1 在 Lithe 里切换模型、推理强度和权限模式（含“自动”和“不询问”）；提示可以带文件、文件夹和图片，不限大小，图片（PNG、JPEG、GIF、WebP）读出后以 base64 图片块放在正文前面交给 Claude Code，超出 Messages API 的限制（每张 base64 后 5 MB、边长 8000 像素，一次超过 20 张时边长 2000 像素）时先缩小到长边 1568 像素再发，不拒绝，文件和文件夹以 `[@名称](file:///…)` 写进正文，由 Claude Code 自己去读；
> 声明 Agent 资源库用的 `configuration` 和 `agents.configuration` 权限，资源库和用量由 Lithe 自己显示；带上 Claude Code 的图标。
> 0.0.2 需要 Lithe 桌面端 0.8.23 或更新版本：对话中排进下一轮、回答提问和按实时样式回显历史里的工具调用，用到 0.8.23 在 `agents` 0 内新增的请求和事件；
> 清单的 `toolDefinitions` 1（`npm` 归到“包管理器”一组）需要 0.8.22。
> 0.0.3 在 Lithe 桌面端 0.8.24 或更新版本上把命令类工具调用的命令行单独发给 Lithe（`agents` 0 内的 `toolCommands`）；更早的桌面端不声明它，工具调用照旧只有标题。
> 0.0.4 需要 Lithe 桌面端 `desktop-v0.8.27` 或更新版本（`0.8.27` 固定的 Core `ea8bf0d7` 已包含以下既有 `agents` 0 内的补充）：
> [Lithe-core-rust#248](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/248) 和 [#249](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/249)
> （给 AI 管理窗口回答模型与供应商，`configuration.providers`，清单声明 `listKeptBy: "lithe"`，并新增 `credentials.store` 权限存供应商密钥；
> Lithe 桌面端 0.8.25 起包含）、
> [#262](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/262)（清单的 `terminal.resumeArguments`，`scan` 回答子代理线程 `threads`）、
> [#263](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/263)（`providers.read` 列出模型、推理强度、速度和 `/model` 菜单，修改 `setEffort`、`setSpeed`、`setModelMenu`，`setModel` 带上推理强度和速度）、
> [#266](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/266)（`providers.read` 的协议预设 `presets`，清单的 `probe` 函数替用户列出供应商的模型和试连接）、
> [#267](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/267) 与 [#276](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/276)（`usage` 声明，`scan` 报告 `promptRange`、`toolUses`、`cancelled` 和 `purpose`）、
> [#268](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/268)（清单的 `latestVersion.function` 回答 CLI 的最新版本，`install.url` 给出安装说明页；插件按 CLI 自己的更新来源去问，走用户的代理设置）、
> [#272](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/272)（清单的 `configuration.hooks` 声明资源库的通用 Hook 事件在 Claude Code 里的事件名和匹配条件）和
> [#273](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/273)（清单的 `configuration.subagents`、`commands`、`rules` 声明三类文档的目录、扩展名和字段，`read` 报告文档和 `environment`，`targets.environment` 指出变量写在哪个文件）。较早的桌面端会拒绝 0.0.4 的清单。
> 按 Claude Code 2.1.332 的真实输出核对过，模型与供应商按 2.1.333 核对；子代理线程、继续会话的参数、模型清单、订阅的额外模型、推理强度、速度和 `/model` 菜单
> 按本机 Claude Code 2.1.335 的会话文件、`claude --help` 和程序里的设置说明核对。

0.2.0 起通过 `lithe.agentAdapter` 接入 Lithe Agent Manager，需要 Lithe 桌面端 `desktop-v0.9.0` 或更新版本，并启用该模块。本节其余内容是 0.1.0 及更早版本的说明。

0.1.0 后端固定 Core `main` 提交 `c44c97671d414f34de684e40deca46acfac60586`。清单在 `sessionSources` 中新增
`parserVersion: 1`（[Lithe-core-rust#291](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/291)），需要 Lithe 桌面端
`desktop-v0.8.29` 或更新版本（较早的桌面端会拒绝 0.1.0 的清单）。
输入框候选和引用使用 [Lithe-IDEA/Lithe-core-rust#300](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/300)
的 API-45 扩展（`pluginAPIVersion: 0`、`schemaVersion: 0`、`requires.agents: 0` 不变），需搭配 Lithe 桌面端 `desktop-v0.8.30` 或更新版本使用。只有 `didStart.composerItems: true` 时才报告候选：
来源是 `initialize` 控制响应的 `commands`、每轮 `system/init` 的 `slash_commands`、`skills`、
`mcp_servers`，以及运行中 `system/commands_changed.commands` 的完整替换列表。
按 Claude Agent SDK 0.3.337 的 `SDKControlInitializeResponse`、`SDKSystemMessage`、
`SDKCommandsChangedMessage` 和 `SlashCommand` 类型核对；只读取协议元数据，不查询服务器配置。
不预置命令/技能/MCP 名单；只有 `skills` 明确报告的名字才作为技能，`commands_changed` 不推测新命令属于技能。
选中的 `$<skill>` 完整 token 转为 `/<skill>`，`/command` 保持原样；MCP 引用转成
`[MCP server: <name>]` 文本，不增加 CLI 不支持的字段。周围文字、空白、图片和文件链接保持原处理。
stream-json 不支持 steer，仍交由 SDK 拒绝并恢复输入。
在 `desktop-v0.8.29` 上省略宿主能力标记时不报告候选。

## 功能

| 功能 | 内容 |
| --- | --- |
| 原生会话 | 在 Agent 工具窗口里和 Claude Code 对话：回答和思考随写随显示；工具调用带标题、类别、文件位置、改动和输出末尾；`TodoWrite` 显示成计划；每轮结束给出 Token 用量和结束原因；可以中途取消，也可以从历史里继续以前的会话 |
| 模型、推理强度和模式 | 会话开始时列出 Claude Code 提供的模型和每个模型支持的推理强度，以及权限模式（Manual、Accept edits、Plan、Auto、Don't Ask、Bypass Permissions：名称照搬 Claude Code），交给 Lithe 的模型菜单、推理强度滑块和模式菜单；用户选的值马上发给 CLI，读回生效的设置后再显示。CLI 不接受时提示用户，显示仍在生效的值 |
| 权限 | Claude Code 要用工具时在 Lithe 里询问：允许、拒绝；Claude Code 给出建议时还有“总是允许”，按它给的建议更新它自己的权限规则。没有进行中的一轮、已有 16 个请求在等、或 Core 拒收了请求时，按拒绝回答，不让 CLI 一直等 |
| 额度 | Claude Code 上报的 5 小时、7 天（含 Opus、Sonnet 单独的 7 天）额度窗口的已用比例和重置时间，交给 Lithe 显示 |
| 用量功能 | 清单在 Agent 上声明 `usage`：`rateLimitAlerts` 让用户在 Lithe 的用量页给 Claude Code 的额度窗口设提醒（最多 4 个百分比），`customPrices` 让用户给 Claude Code 的模型设自己的价格；两者由 Core 保存在 Lithe 的数据目录，插件不参与。插件没有实现当场读取额度（`rateLimits`）和汇率（`exchangeRates`）的后端函数，Lithe 点这两项时提示插件不支持 |
| 终端 | 在 Lithe 的终端里直接运行 `claude`；“更新”运行 `claude update`；在终端里继续一个已记录的会话时运行 `claude --resume <会话 ID>`（清单的 `terminal.resumeArguments`） |
| 安装 CLI | 找不到 `claude` 时，Lithe 提示并打开插件管理，在 Claude Code 的 Agent 卡片上用 npm 安装 `@anthropic-ai/claude-code`：装进 Lithe 为插件管理的目录，或装到 npm 的全局目录；运行前显示完整命令行、会联网和安装位置，用户确认后才运行 |
| 会话记录 | 读 `~/.claude/projects/**/*.jsonl`（设置了 `CLAUDE_CONFIG_DIR` 时也读 `$CLAUDE_CONFIG_DIR/projects`），给 Lithe 的用量统计、历史列表和全文搜索：每次模型调用的模型、输入、输出、缓存读取和 5 分钟、1 小时缓存写入；会话标题、工作目录、CLI 版本和从哪个会话分叉（`--fork-session`、`/branch` 复制过来的回复带原会话的 `requestSessionId`）；子代理的调用归到它所在的会话，Lithe 要线程时（`threads`）另报每个子代理线程：线程 ID（`agentId`）、类别（CLI 记下的 `agentType`，没有时取启动它的 `Agent` 调用的 `subagent_type`）、启动它的线程（子代理里再启动的子代理）、开始和最后改动的时间，以及标题（启动它时给的任务，即子代理文件里第一句回答之前的提示词；从上下文分叉出来的子代理没有自己的任务，不给标题）；Lithe 要提示范围时（`promptRanges`）每次调用另报同一会话里它之前最近一句用户提示所在的行：只算用户自己的话，工具结果、CLI 自己写的行和压缩摘要不算；Claude Code 不标轮次结束，提示一直有效到下一句，用户运行斜杠命令后的调用不报；Lithe 用它显示请求的提示开头、在会话里定位请求；每次调用还报回复要求的工具调用次数（`toolUses`，同一条回复分在几行、几块读入的都合起来算），回复还没写完（没有 `stop_reason`）用户就停止的调用报为已取消（`cancelled`）；在请求排队或工具运行时停止的，前一条回复已经写完，不算取消；CLI 写下的“[Request interrupted by user…]”不当作用户提示；每次调用报用途（`purpose`），Lithe 按它分组和筛选用量：主对话是 `main`，子代理线程里的是 `subagent`（会话文件不记录别的调用种类，如生成标题） |
| Claude Desktop 和其他配置目录的会话 | 上一行的会话记录也包括 Claude Desktop 的 Cowork 会话，以及用户目录下其他 `.claude*` 配置目录（如 `~/.claude-work`）里的会话。Cowork 会话在应用数据目录里名字带 `claude` 的文件夹下，不写死是哪个版本的桌面端；不进入其他应用的文件夹。Cowork 会话的记录里没有项目和标题，插件从桌面端放在旁边的 `local_*.json` 取用户选的第一个文件夹和标题，没选文件夹的不归到项目。`claude --resume` 找不到这些会话，所以只能查看：在 Agent 工具窗口里继续时提示原因，在终端里继续时由 `claude` 自己报找不到。Claude Desktop 的 Code 标签页会话本来就在 `~/.claude/projects`，照常可以继续 |
| 资源库 | Lithe 的 Agent 资源库（指令、技能、MCP 服务器、Hooks）读到 Claude Code 现在的用户配置：`~/.claude.json`（设置了 `CLAUDE_CONFIG_DIR` 时是它下面的 `.claude.json`）顶层 `mcpServers` 里的 MCP 服务器，用户 `settings.json` 的 `hooks` 里的命令 Hook，以及 `enabledPlugins` 打开的 Claude Code 插件带来的 MCP 服务器、Hook 和技能（标出来自哪个插件，只显示，不修改）。用户在资源库里给 Claude Code 加上或删掉一个 MCP 服务器或 Hook 时，插件改 Claude Code 自己的配置文件，其余内容、键的顺序、缩进和数字的写法原样保留。资源库里用通用事件写的 Hook（答完一轮、工具调用前后、发出提示时、会话开始时）按清单的 `configuration.hooks` 写成 Claude Code 的 `Stop`、`PostToolUse`、`PreToolUse`、`UserPromptSubmit`、`SessionStart`，“运行命令”匹配 `Bash`，“修改文件”匹配 `Edit|Write`，会话开始的五种方式（`startup`、`resume`、`clear`、`compact`、`fork`）同名；翻译由 Core 按声明完成，后端收到的就是 Claude Code 的写法。指令写进 `CLAUDE.md`、读用户自己的技能和把资源库的技能链接进 `~/.claude/skills` 由 Core 完成，不经后端。子代理、斜杠命令和规则在清单声明的 `agents`、`commands`、`rules` 目录（`$CLAUDE_CONFIG_DIR` 下，或 `~/.claude/` 下），每个文档一个 `.md`：Core 列目录，后端读 front matter 说出文档的名字、说明和字段（子代理的 `model`、`effort`、`tools`、`skills`、`mcpServers`，命令的 `argument-hint`、`model`，规则的 `paths`），写入时只改这些键和正文，其余键（如子代理的 `color`、`permissionMode`）原样留在原处。环境变量是 `settings.json` 的 `env`，Claude Code 把它们交给自己启动的进程；资源库的变量连值写进去、从中删掉 |
| 模型与供应商 | Lithe 的 AI 管理窗口读到 Claude Code 用户 `settings.json` 里的模型（`env` 块的 `ANTHROPIC_MODEL` 优先于 `model`）、当前供应商（`env` 块里按 Claude Code 的顺序第一个打开的 `CLAUDE_CODE_USE_*`，都没有时是 Anthropic 自己的接口，`ANTHROPIC_BASE_URL` 把它换成自定义接口）、Claude Code 的 7 个内置供应商（Anthropic、Amazon Bedrock、Microsoft Foundry、Claude Platform on AWS、Claude Platform on Google Cloud、Amazon Bedrock (Mantle)、Google Vertex AI，块里设了它们的接口地址变量时带上地址）和 `ANTHROPIC_BASE_URL` 这个自定义接口（地址、有没有密钥、`ANTHROPIC_CUSTOM_HEADERS` 里的请求头名），以及用 Anthropic 账号登录时的邮箱。Claude Code 只认一个自定义接口，所以用户保存的自定义供应商列表（名字、地址、模型）由 Lithe 记，密钥由插件存进系统凭据（只写不读回）；用户在 Lithe 里加、改、删保存的供应商，切换到其中一个或切回 Anthropic，或换模型、推理强度和速度时，插件改 `settings.json` 的 `env` 块、`model`、`modelSettings` 和 `fastMode`，其余内容、键的顺序和缩进原样保留。全局供应商激活的模型（Core 经 `updateProvider`/`setProvider` 的 `models` 传来的清单）写进 `modelPicker.options`，每行带 `description: "via Lithe"` 并设 `replaceBuiltInOptions: true`，让 Claude Code 自己的 `/model` 菜单列出这些模型；菜单里已有用户自己写的行时不覆盖，切回 Anthropic 自己的接口时删掉 Lithe 写的菜单。清单操作包含 `setProviderModels`（`models` 为 `{id}` 行），等同重写 Lithe 的菜单行。加供应商时有一个协议预设 Anthropic Messages（Claude Code 只说这一种协议），地址和密钥由用户填；不列厂商或中转站。用户要求时，插件替他列出供应商提供的模型，或发一个最小的 Messages 请求试连接，只回答结果分类、状态码和服务器的错误代码 |
| 模型清单、推理强度、速度和菜单 | 用 Anthropic 自己的接口（`env` 块没有打开 `CLAUDE_CODE_USE_*`，也没有 `ANTHROPIC_BASE_URL`）时，AI 管理窗口列出 Claude Code 的系列别名 `opus`、`sonnet`、`haiku`、`fable`，订阅带来的额外模型（`.claude.json` 的 `additionalModelOptionsCache`，供应商标成 `firstParty`），和用户在 `modelPicker.options` 里自己加的行，别名带推理强度（Low、Medium、High、Extra high）、速度（Standard，Opus 和 Fable 另有 Fast）和上下文窗口；当前推理强度来自 `modelSettings.<模型>.effortLevel`，旧模型和不是 Claude 模型名的模型没存时用顶层的 `effortLevel`（和 CLI 一样），速度来自 `fastMode`。用别的供应商时别名指向别的版本，不列模型，Lithe 就不限制设哪个模型。用户在 Lithe 里隐藏、显示模型时，插件改 `modelPicker`，让 Claude Code 自己的 `/model` 菜单也只列显示的模型 |

只显示主对话：子代理（`Agent` 工具，旧版叫 `Task`）运行时的消息不进窗口，`Agent` 调用本身显示成一次工具调用。

## 隐私

- **Lithe 的日志里没有对话。** 后端只记录下面的类别代码；不记提示词、回答、工具参数和输出、CLI 的输出、账号或邮箱。
  `initialize` 的回答可能带账号信息，后端不记录也不转发。
- **不读凭据。** 不读 `~/.claude/.credentials.json`、钥匙串里 Claude Code 的条目或任何密钥文件。
- **供应商密钥只写不读回。** 用户在 Lithe 里给保存的供应商填的密钥，后端经宿主的凭据服务
  （`lithe/host/credentials/set|get|delete`，macOS 钥匙串、Windows 凭据管理器，服务名
  `app.lithe.viva.plugin-credentials.io.github.lithe-idea.claude-code`）存在本插件自己的命名空间里，键名是
  `provider:<供应商 ID>`（ID 最长 119 字节）。只在用户切换到这个供应商、或改正在用的供应商时，后端取出密钥写进
  `settings.json` 的 `env.ANTHROPIC_AUTH_TOKEN`；回答里只有 `keySet`（`env` 块里有没有非空的 `ANTHROPIC_AUTH_TOKEN`
  或 `ANTHROPIC_API_KEY`），密钥不进回答、错误和日志。卸载插件时宿主删掉这些凭据，停用和更新时保留。
  `~/.claude.json` 里还有登录的账号、邮箱和每个项目的历史，插件只取顶层的 `mcpServers`，模型与供应商另取 `oauthAccount.emailAddress` 作为账号标签（只在用 Anthropic 账号登录、`settings.json` 的 `env` 块没配密钥变量和 `apiKeyHelper` 时给出）、`additionalModelOptionsCache` 里额外模型的 ID、名字和说明，以及判断顶层推理强度管不管某个模型用的 `firstStartVersion` 有没有和 `unpinOpus47LaunchEffort` 这类开关；模型与供应商只读这个文件，从不写它；资源库修改它时其余内容原样写回，不看也不输出。
- **MCP 服务器的变量值只交给 Core。** MCP 服务器给出名称、传输方式、命令、参数和地址，以及 stdio 服务器 `env` 里的环境变量、
  网络服务器 `headers` 里的请求头，连同它们的值：清单的 `configuration.mcpServers` 声明 Claude Code 连 stdio、http、sse，
  保存 `environment` 和 `headers`，Core 要拿值核对资源库写进去的服务器、把服务器连值导入资源库。值只出现在回答里，Core 存进只有本人能读的
  `library.json`，它自己的读回答不再给值；后端不把值写进日志和错误。值不是 Core 能存的文本（不是字符串、超过 32 KiB、带 NUL，
  请求头的值带换行）时只给名字。Claude Code 没有服务器开关、禁用工具和超时，资源库关掉服务器时 Core 从 Claude Code 里取出它。
  Hook 给出事件、匹配条件、命令和超时。技能给出名称和 `SKILL.md` 开头 frontmatter 里的 `description`，不含其余内容。
  命令和参数只在本机的资源库里显示，不写进日志。
- **环境变量的值只交给 Core。** `settings.json` 的 `env` 里每个变量连值报告给 Core，Core 拿值判断 Claude Code 里的变量是不是资源库写进去的、
  导入时连值导入；值存进只有本人能读的 `library.json`，它自己的读回答只说有没有值。后端不把值写进日志和错误；值不是 Core 能存的文本
  （不是字符串、超过 32 KiB、带 NUL）时只给名字，名字不是字母、数字和 `_`（不以数字开头）的不列。
- **模型与供应商只回答地址，其余变量只给名字。** `settings.json` 的 `env` 块里，只有接口地址变量（`ANTHROPIC_BASE_URL` 和各内置供应商的地址变量）的值作为供应商地址给出，而且只在地址不带用户名、密码、查询串和片段时给出；其余变量（密钥、令牌、`ANTHROPIC_CUSTOM_HEADERS` 等）只给名字，密钥变量另外只回答有没有（`keySet`），`ANTHROPIC_CUSTOM_HEADERS` 只给每行冒号前的请求头名。模型变量 `ANTHROPIC_MODEL` 和推理强度变量 `CLAUDE_CODE_EFFORT_LEVEL` 的值是模型 ID 和推理强度，照样给出（推理强度只在是合规的 ID 时给出），`CLAUDE_CODE_DISABLE_FAST_MODE` 只看打开没有。`modelPicker.options` 的行给出模型 ID、名字和说明。后端不运行 `claude`；读取不读自己的进程环境、不联网。只有用户在 Lithe 里点了“获取模型”或“测试连接”时，`claude.providers.probe` 才从本插件的凭据或 `env` 块取这个供应商的密钥，从进程环境（其次 `env` 块）取代理和证书设置，向供应商的地址发一个请求（不跟随重定向）；密钥、请求头的值和服务器的消息不进回答、错误和日志。
- **只读声明的位置。** 资源库读取只打开 Core 传来的 `.claude.json` 和 `settings.json`（清单声明在 `$CLAUDE_CONFIG_DIR` 下，
  或 `~/.claude.json` 和 `~/.claude/settings.json`），以及 Claude Code 目录下的 `plugins/installed_plugins.json` 和其中记下的、
  `enabledPlugins` 打开的插件目录；插件里的相对路径不能指到插件目录外面。子代理、命令和规则只读 Core 列出的文件，最多读 1 MiB。调用方传来的参数不决定插件目录在哪里。
  会话记录由 Core 按清单的 `sessionSources` 列出和读取；后端自己只另外读 Cowork 会话旁边的 `local_*.json`（最大 8 MiB），只取会话 ID、标题和所选文件夹，
  并在继续会话时按文件名查找这个会话在哪个配置目录里。
  不读项目里的 `.claude/` 和 `.mcp.json`、`.claude.json` 里按项目记的服务器，也不读管理员下发的设置。
- **只写 Core 给的副本。** 修改时后端只改 Core 放在暂存目录里的副本，不知道真实文件的路径；Core 重新读一遍副本、确认改动生效，
  再在原文件没被别人改过时替换它。会话记录的读取进度也由 Core 保存。后端不在磁盘上保存别的数据，插件目录在运行时保持只读。

## 权限

| 权限 | 用途 |
| --- | --- |
| `agents.native` | 在 Agent 工具窗口里运行原生会话（`claude.launch` 给出命令行，后端翻译 stream-json） |
| `agents.run` | 在终端里运行 `claude` 和 `claude update` |
| `agents.sessions.read` | 用户在 **设置 → AI → Agent** 里打开“读取会话文件”后，Core 读取会话文件，交给 `claude.sessions.scan` 和 `claude.sessions.read` 解析 |
| `agents.configuration` | 用户允许后，Core 读写 Claude Code 的 `CLAUDE.md`、把资源库的技能链接进 Claude Code 的技能目录；后端经 `claude.configuration.read` 读 `.claude.json` 和 `settings.json`，经 `claude.configuration.edit` 改它们的暂存副本；模型与供应商经 `claude.providers.read` 读 `settings.json`（账号标签、订阅的额外模型和顶层推理强度的适用条件读 `.claude.json`，只读），经 `claude.providers.edit` 改 `settings.json` 的暂存副本；用户要求时经 `claude.providers.probe` 联网列出供应商的模型或试连接 |
| `backend.launch` | 启动后端 |
| `commands.install` | 用户在插件管理里确认后，用 npm 安装 `claude`（`commandInstallers`），不做别的 |
| `credentials.store` | 存、取、删用户给 Lithe 保存的供应商填的密钥（键名 `provider:<供应商 ID>`），只在本插件自己的命名空间里 |

## 工作方式

- `claude` 按工具定义查找：先 `PATH`，再原生安装的 `~/.local`、Homebrew、`/usr/local`、npm 的全局目录（Windows 的 `%APPDATA%\npm`，各平台的 `~/.npm-global`）和 Lithe 为本插件装过的目录。npm 装的 `claude` 是指向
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
  模式提供 `default`、`acceptEdits`、`plan`、`auto`、`dontAsk`、`bypassPermissions`，名称照搬 Claude Code 自己的叫法
  （Manual、Accept edits、Plan、Auto、Don't Ask、Bypass Permissions）。CLI 不在协议里列出模式，所以这份名单由插件跟着支持的 CLI 版本维护，宿主不另起名字。
  CLI 只有启动时带 `--allow-dangerously-skip-permissions` 才接受切到 `bypassPermissions`，所以插件总是带上它；它只让这个模式可选，不改变开始时的模式。
  启动参数 `permissions` 是 `auto` 或 `full`（或 `unattended: true`，等同 `full`）时，插件在 `initialize` 之后、第一条提示词之前切到 `auto` 或 `bypassPermissions`；
  账号或模型没有 `auto` 时保持 CLI 原来的模式，`bypassPermissions` 被拒绝（例如以 root 运行或被策略禁止）时给出提示；`unattended` 的会话没有人回答询问，这时提示词直接以失败结束并说明原因。
  CLI 自己切换模式（比如退出计划模式）时按它的 `status` 消息更新。
- 额度来自 CLI 的 `rate_limit_event`：Claude Code 2.1 在 `unifiedWindows` 里一次给出所有窗口，较早的版本每次给一个窗口，两种都认。
  套餐外用量（`overage`）不是有重置时间的窗口，不显示。
- 会话记录按 Core 切好的整行解析，跨块的状态（哪些会话已经记下开始时间、已有标题、被用户命名、找到了项目目录）交还 Core 保存，
  每项最多记 128 个会话，超过 64 字节的会话 ID 不记，整份状态不超过 Core 的 64 KiB 上限。Lithe 要线程时，状态里另记还没等到结果的
  `Agent` 调用和它要的子代理类型，最多 64 个，满了先丢最早的。
- 子代理线程按 Claude Code 2.1.335 的文件认：子代理在 `projects/<项目>/<会话>/subagents/agent-<ID>.jsonl` 里运行，每一行都带它的 `agentId`；
  文件里的时间是线程的时间，第一句回答之前的提示词就是启动它的 `Agent` 调用的 `prompt`，作为线程标题（分叉出来的子代理从
  `fork-context-ref` 行开始，没有自己的提示词，不给标题）。启动子代理的调用的结果是一条 `user` 行，它的 `toolUseResult.agentId` 是新线程；
  这条行在子代理的文件里时还带着正在运行的子代理的 `agentId`，就是新线程的上级。类别取 CLI 写下的 `toolUseResult.agentType`，
  没有时取那次 `Agent`（旧版叫 `Task`）调用的 `subagent_type`；两者都没有时不给类别，因为 CLI 的默认类型随版本变。
- 会话标题依次取用户用 `/rename` 起的名字、Claude Code 生成的标题、第一句提示词；起过名字的会话，之后生成的标题不再替换它。
  CLI 自己生成的消息（`<command-…>`、`<system-reminder>` 等）不当作标题或搜索内容。
- 会话中途换过目录（比如进出工作树）时，工作目录取和会话文件所在项目目录对应的那个；都对不上时取最后一个。
- 资源库读取（`claude.configuration.read`）按 Claude Code 2.1.332 的格式：`mcpServers` 里没有 `type` 或 `type` 是 `stdio` 的是
  stdio 服务器，`http` 和 `sse` 是网络服务器；WebSocket、IDE 和 SDK 的服务器 Lithe 没有对应的传输方式，不列。
  Hook 按 Claude Code 的 34 个事件读（`hookEvents`），只列 `type: "command"` 的处理器，提示词、子代理和 HTTP 处理器不列。
  Claude Code 不能用解析不了的 `.claude.json` 启动，读取时回答 `claude.configuration.invalidFile`；解析不了的 `settings.json` 它跳过、照常运行，
  资源库也一样：当它是空的、计一次读不了，其中的 Hook 和插件都不列，Hook 不能修改。`disableAllHooks: true` 时 Hook 只显示，不修改。
- Claude Code 插件按 `enabledPlugins` 里打开的 `名字@市场`，在 `plugins/installed_plugins.json` 里找用户范围的安装目录
  （只为某个项目装的插件只在那个项目里运行，不列），读它的 `.claude-plugin/plugin.json`、`.mcp.json`、`hooks/hooks.json`、`skills/`
  和清单里另外声明的文件、目录。本机没有装过 Claude Code 插件，`installed_plugins.json` 的格式还没有用真实数据核对过；
  它读不了或不是 JSON 对象时不列插件、计一次读不了。Core 不接受的条目（名称过长、参数超过 64 个等）跳过并计数。
- 资源库修改（`claude.configuration.edit`）每次改一项。MCP 服务器只写进 `.claude.json` 顶层的 `mcpServers`，Hook 只写进
  `settings.json` 的 `hooks`。新的服务器加在末尾；同名的服务器就地改写成 `claude mcp add` 写的样子（stdio 是 `type`、`command`、`args`
  和 `env`，网络服务器是 `type`、`url` 和有请求头时的 `headers`），环境变量和请求头连同值换成资源库给的；Core 不会发的变量
  （缺值、名字不合规、请求头重名、stdio 带请求头等）整条拒绝，错误里不带值。新的 Hook 作为新的一组加在这个事件已有的组后面；
  删除 Hook 时，去掉匹配条件相同的组里运行这条命令的处理器，组空了就去掉组，事件没有组了就去掉事件。
  环境变量只写进 `settings.json` 的 `env`：同名的就地换值，新的加在末尾，删除时只去掉这个键；名字不合规或值带 NUL 的整条拒绝，错误里不带值。
- 子代理、命令和规则（Claude Code 2.1.335）：子代理用 front matter 的 `name` 命名，没有 `name` 或 `description` 的文件 Claude Code 不加载，也不列；
  命令和规则用文件名命名（`/<文件名>` 运行命令），规则不报告说明。名字只列资源库能用的（小写字母、数字、`-`、`_`，最长 64 字节）。
  `tools` 和 `skills` 可以写成逗号分隔的一行，也可以是 YAML 列表；规则的 `paths` 是列表，写成一行时当一个路径（路径里可能有逗号）。
  front matter 解析不了时，按 Claude Code 的做法把每个顶层键的值当作文本再解析一次（`description: 用法: 很多` 这种带第二个冒号的写法）。
  写入时 Core 给出整份文档：名字、说明和资源库的字段写成 YAML（需要时加双引号），列表写成每行一项，字段没给就删掉这个键；
  不归资源库管的键、注释和顺序不变，正文整个换成资源库的。规则没有 `paths` 又没有别的键时写成纯 Markdown。Core 删除文档文件时不经后端。
- 改写时其余内容原样保留：键的顺序、原来的缩进（没有缩进时用两个空格）、文件末尾有没有换行（和 Claude Code 写的一样，
  `.claude.json` 没有，`settings.json` 有）和每个数字的写法都不变，`.claude.json` 里的账号和项目历史也原样写回。
  Claude Code 插件带来的服务器、Hook 和技能都只显示。
- 模型与供应商（`claude.providers.read`、`claude.providers.edit`）按 Claude Code 2.1.333：开关变量取 `1`、`true`、`yes`、`on`（不分大小写）为打开，先后是 Bedrock、Foundry、Claude Platform on AWS、Claude Platform on Google Cloud、Mantle、Vertex；内置供应商用 Claude Code 自己的 ID 和显示名，只显示。`env.ANTHROPIC_BASE_URL` 是 ID 为 `custom`、名称为变量名 `ANTHROPIC_BASE_URL` 的自定义接口；它的地址和 Lithe 保存的某个供应商相同时，Lithe 显示成那个保存的供应商。
  清单声明 `listKeptBy: "lithe"`，修改按[官方环境变量文档](https://code.claude.com/docs/en/env-vars)写：
  - 加、删保存的供应商只存、删凭据，不改文件（回答 `changed: false`）；不在用的供应商改密钥也一样。
  - 切换到保存的供应商：写 `env.ANTHROPIC_BASE_URL`（地址）和 `env.ANTHROPIC_AUTH_TOKEN`（存了密钥时；Claude Code 把它加上 `Bearer ` 作为 `Authorization` 请求头），同时删掉 `env.ANTHROPIC_API_KEY`（它作为 `X-Api-Key` 发送），免得别的密钥发到这个地址；没存密钥时两个密钥变量都删掉，照样切换，读回 `keySet: false`。供应商带模型时一起写：`env` 块里有 `ANTHROPIC_MODEL` 时写它（它优先于 `model`），否则写 `model`。`env` 块里打开了某个 `CLAUDE_CODE_USE_*` 时不切换（`claude.providers.cloudProviderOn`），因为 Claude Code 会先用云服务商。
  - 改正在用的供应商：更新地址和指定的密钥；`updateProvider` 不用保存时的 `provider.model` 覆盖 CLI 当前模型。先改凭据再写文件，写文件失败时把凭据改回原样。
  - 激活清单由 Core 维护，插件只投影到 `/model`。`updateProvider` 省略 `provider.models` 时保留原菜单，显式 `[]` 清掉托管行。`setProviderModels` 接受 `{id}` 行，不选模型。已有纯用户菜单不接管，混合菜单只替换带 `via Lithe` 标记的行，保留用户行和其他设置。
  - `claude.providers.read` 每次从 `settings.json` 的 `modelPicker.options` 提取托管行的 `model`，按菜单顺序去重。`providers` 中与 `provider.id` 匹配的行以 `models` 返回这些字符串 ID（没有时为 `[]`），供 Core 核对；不是顶层 `models` 目录、当前模型或上次写入请求。
  - 切回 Anthropic（`firstParty`）：删掉 `env.ANTHROPIC_BASE_URL`、`env.ANTHROPIC_AUTH_TOKEN` 和托管菜单行。切到别的内置供应商要打开它的 `CLAUDE_CODE_USE_*`，插件不做。
  - 换模型写 `model`；模型写在 `env` 块的 `ANTHROPIC_MODEL` 里时，Core 不让单独改模型（它会盖过 `model`）。
  
  Claude Code 只有一种协议，保存的供应商的 `protocol` 不写进配置。`settings.json` 解析不了时只显示，不修改。改文件前 Core 会备份，`settings.json` 的备份里可能有密钥，只留在本机的 Lithe 资源库目录。
- 预设（`presets`）只有协议预设，不列厂商或中转站：Claude Code 只说 Anthropic Messages，所以只有一个 `anthropic-messages`，不带地址和密钥变量，由用户填。预设带 Lithe 的基础协议名 `wire: "anthropicMessages"`，Lithe 全局供应商清单里说 Anthropic Messages 的供应商据此出现在本插件的模型选择里（[Lithe-core-rust#355](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/355)）。
- 探测（`claude.providers.probe`，清单的 `probe` 和 `probes`）：只在用户点了“获取模型”或“测试连接”时运行，按 Claude Code 用的 Anthropic SDK 的做法发一个请求，
  都带 `anthropic-version: 2023-06-01`。获取模型是 `GET <地址>/v1/models?limit=1000`，读 `data` 里的 `id`、`display_name`；测试连接是 `POST <地址>/v1/messages`，
  内容是 `{model, max_tokens: 1, messages: [{role: "user", content: "ping"}]}`，模型用这次给的，没给时只有 `env.ANTHROPIC_BASE_URL` 这个接口才用 `env.ANTHROPIC_MODEL`。
  密钥依次取这次填的、Lithe 保存的供应商在本插件凭据里的密钥、`env` 块的 `ANTHROPIC_AUTH_TOKEN`（只对 `env.ANTHROPIC_BASE_URL` 这个接口），前三种作为 `Authorization: Bearer` 发送；
  再否则 `ANTHROPIC_API_KEY`，作为 `x-api-key` 发送，和 Claude Code 一样；都没有就是 `noKey`，什么都不发。请求头取这个接口的 `ANTHROPIC_CUSTOM_HEADERS`，这次给了请求头就只发它们，没给值的取原来的值。
  代理和证书和最新版本查询一样（`HTTPS_PROXY`、`NO_PROXY`、`NODE_EXTRA_CA_CERTS`，进程环境优先，其次 `env` 块），本机地址不走代理。不跟随重定向（3xx 是 `redirected`），
  回答按状态码分类，出错时只取服务器 `error.type`（没有就 `error.code`）这类代码。Anthropic 自己的接口（`firstParty`）用账号登录，登录信息在 Claude Code 的钥匙串条目里，插件不读，
  所以没填密钥时回答 `unsupported`；Bedrock、Foundry、Vertex AI 等云服务商用各家的签名，也是 `unsupported`。
- 模型清单（`claude.providers.read` 的 `models`、`efforts`、`speeds`、`modelMenu`）：Claude Code 没有能读的内置阵容清单文件，内置阵容随订阅、
  供应商和版本变化，只在程序里，所以清单由插件维护在 `backend/src/models.rs` 的 `ALIASES`（照 Claude Code 2.1.335）：四个系列别名
  `opus`、`sonnet`、`haiku`、`fable`（`--model` 和 `model` 都接受），各自的推理强度、有没有快速模式和上下文窗口照 2.1.335 内置目录里它们在
  Anthropic 自己的接口上指向的模型（`claude-opus-5-5`、`claude-sonnet-5-5`、`claude-haiku-5-5`、`claude-fable-5-2`）。
  别名后面是订阅带来的额外模型：CLI 用 Anthropic 账号登录后把服务器给的行存在 `.claude.json` 的 `additionalModelOptionsCache`
  （`{value, label, description, disabled?}`），`/model` 菜单把 `value` 是模型 ID、没停用的行排在内置阵容后面。插件照样列出，
  ID 是 `value`，名字是 `label`，说明是 `description`，`provider` 是 `firstParty`（契约的模型条目没有“来源”字段，用它标出来自订阅）；
  不给推理强度和速度，因为缓存里没有。和内置阵容是同一个模型的行（别名本身、它指向的模型、带 `[1m]` 或日期后缀的写法）CLI 不另列，
  插件也不列；`modelPicker` 替换内置阵容时 CLI 不列额外模型，插件也只在 `modelMenu` 里回答有行的那些。这些按 2.1.335 用合成的
  `.claude.json` 跑 `initialize` 核对过。CLI 在服务器下发完整模型目录的运行模式里另算菜单，那份目录不落盘，插件看不到，这时 Lithe
  列出的和 `/model` 可能不同。`.claude.json` 读不了或解析不了时只列别名和用户的行。
  用户在 `settings.json` 的 `modelPicker.options` 里自己写的行（`{model, label?, description?, behavesAs?}`）排在最后，
  `model` 或 `behavesAs` 是这四个模型之一时照它给出推理强度和速度，否则只给名字和说明。
  列出模型后 Core 只接受列出的模型，要在 Lithe 里换成完整的模型 ID 时，先把它加进 `modelPicker.options`。用别的供应商时不列模型。
  Claude Code 升级后，在 `claude --help` 和程序里的设置说明（`modelSettings`、`fastMode`、`modelPicker` 的说明）里核对别名、
  它们指向的模型和能保存的推理强度，改 `ALIASES`、`EFFORTS` 和模块开头的版本号，再跑测试。
- 推理强度保存在 `modelSettings.<模型>.effortLevel`（`low`、`medium`、`high`、`xhigh`；`max` 不能保存），键是模型的规范名：
  别名换成它指向的模型，完整 ID 去掉 `[1m]` 和日期后缀，CLI 的 `/effort` 也写这里。`env` 块里的 `CLAUDE_CODE_EFFORT_LEVEL` 盖过它，
  这时当前值的来源是这个变量，Lithe 不让改。没设模型、在别的供应商上用别名、模型 ID 不是 `claude-` 开头时规范名不确定，
  不回答当前推理强度，修改时拒绝（`claude.providers.effortNeedsModel`）。
  用户设置顶层的 `effortLevel` CLI 还在读（2.1.335），但只给两类模型用，而且排在它们自己的 `modelSettings` 后面：一是旧模型
  （`models.rs` 的 `LEGACY_EFFORT_MODELS`，如 `claude-opus-4-6`、`claude-sonnet-4-6`），其中 `claude-opus-4-7`、`claude-opus-4-8`、
  `claude-fable-5` 在较早装的 Claude Code（`.claude.json` 没有 `firstStartVersion`）里固定用自己的默认值，除非对应的
  `unpin…LaunchEffort` 是 `true`；二是不是 Claude 模型名的模型（如别的供应商上的 `glm-5`），先看 `modelSettings` 里去掉 `[1m]` 和
  日期后缀后同名的项，再用顶层的值。插件按这个先后回答当前推理强度，来源是用户设置。顶层的值只认 `low`、`medium`、`high`、`xhigh`。
  修改和 CLI 的 `/effort` 一样只写 `modelSettings.<模型>`，不动顶层的值：CLI 先读 `modelSettings`，所以写入后这个模型按新值，
  顶层的值继续管别的旧模型，两处不会给同一个模型两个生效值。插件不读项目、本地和管理员下发的设置层，那里的 `effortLevel` 会盖过用户设置。
- 速度是顶层的 `fastMode`：换成 Fast 写 `true`，换回 Standard 时只在原来是 `true` 时写 `false`。`env` 块里的
  `CLAUDE_CODE_DISABLE_FAST_MODE` 打开时速度是 Standard，来源是这个变量。`setModel` 带着推理强度和速度时，模型、推理强度和速度一起写。
- `/model` 菜单是 `modelPicker`：`replaceBuiltInOptions: true` 时菜单只有 Default 和 `options` 里的行，否则这些行排在内置阵容后面，
  所以只在替换内置阵容时回答有行的那些模型，否则回答全部列出的模型。用户在 Lithe 里隐藏模型时（`setModelMenu`），插件打开
  `replaceBuiltInOptions`，按列出的顺序为每个显示的模型留下原来的行，没有行的别名和额外模型加一行 `{model, label}`（名字是别名或额外模型的名字），
  CLI 不认的行原样留在后面；四个别名和全部额外模型都显示时去掉 `replaceBuiltInOptions` 和插件加的行，`modelPicker` 空了就整个去掉。
  用户自己写的行不删：要藏它的模型时拒绝（`claude.providers.menuRowKept`），要用户在 `settings.json` 里自己删。
  `claude.providers.edit` 只拿到 `settings.json`，所以后端在内存里记着最近一次 `claude.providers.read` 读到的额外模型（不写盘）；
  Core 每次修改前都先读一遍，平常总是记着的。万一后端重启后还没读过，插件不知道有没有藏着的额外模型：照样按显示的模型写行，
  但不撤掉 `replaceBuiltInOptions`，宁可菜单保持替换，也不把藏着的模型放回来；下次读过后再全部显示就会撤掉。
- 指令写进 Claude Code 目录下的 `CLAUDE.md`。

## 诊断日志

后端经 `litheLogging` 发送诊断，Lithe 的日志窗口按插件显示。会话记录的解析不记成功日志；会话里的降级每个会话、每种代码只记一次，
资源库读取的降级每次读取汇总记一次。诊断只带下表的类别代码和次数，不带路径、文件内容、名称、命令、变量名或对话信息。

| 代码 | 含义 |
| --- | --- |
| `session.writeFailed` | 写给 CLI 的一行没有送达（CLI 已退出时除外） |
| `session.eventRefused` | Core 拒收了一个会话事件 |
| `configuration.unreadableFiles` | 资源库读取时 `settings.json` 不是合法 JSON，或 Claude Code 插件的文件、子代理、命令、规则的文件读不了、不是 JSON 对象，次数为这类文件的个数 |
| `configuration.skippedItems` | 资源库读取时跳过了 Core 不接受或超出上限的条目（含不是资源库文档的子代理、命令、规则文件和名字不合规的环境变量），次数为条目个数 |

函数调用出错时返回下面的错误码：

| 错误码 | 含义 |
| --- | --- |
| `claude.launch.unknownAgent`、`claude.session.unknownAgent` | 请求的 Agent 不是 `claude` |
| `claude.launch.invalidResume` | 要继续的会话 ID 不是 Claude Code 的格式 |
| `claude.sessions.unknownSource` | 会话来源不是 `projects` |
| `claude.sessions.unknownMode` | 读取方式既不是 `titles` 也不是 `messages` |
| `claude.configuration.unknownAgent` | 资源库请求的 Agent 不是 `claude` |
| `claude.configuration.invalidParams` | 资源库请求的参数不是契约的格式 |
| `claude.configuration.unknownFile` | 请求里的文件 ID 既不是 `state` 也不是 `settings` |
| `claude.configuration.wrongFile` | 要改的类别不能写进这个文件（MCP 服务器只能写进 `state`，Hook 只能写进 `settings`） |
| `claude.configuration.unreadableFile` | `.claude.json` 或 `settings.json` 读不了，或超过上限（读取时 `.claude.json` 64 MiB、`settings.json` 16 MiB，修改时都是 16 MiB） |
| `claude.configuration.invalidFile` | `.claude.json` 不是 UTF-8 的 JSON 对象，或要改的文件不是、它的 `mcpServers`、`hooks` 或某个事件的值类型不对 |
| `claude.configuration.unsupportedEvent` | 要加或删的 Hook 的事件 Claude Code 不运行 |
| `claude.configuration.notFound` | 要删的 MCP 服务器或 Hook 不在这个文件里 |
| `claude.configuration.writeFailed` | 写暂存副本失败 |
| `claude.providers.wrongFile` | 要把模型或供应商写进 `state`（只能写进 `settings`） |
| `claude.providers.unsupportedChange` | Claude Code 的 `settings.json` 做不到的修改：开关供应商、选配置档、切换到 Anthropic 以外的内置供应商 |
| `claude.providers.cloudProviderOn` | 要切换到保存的供应商，但 `env` 块打开了某个 `CLAUDE_CODE_USE_*`，Claude Code 会先用云服务商 |
| `claude.providers.idTooLong` | 要存密钥的供应商 ID 超过 119 字节，凭据键名放不下 |
| `claude.providers.credentialsFailed` | 系统凭据存、取或删密钥失败；这次修改什么都没改，探测什么都不发 |
| `claude.providers.unknownHeader` | 探测时给的请求头没有值，这个接口也没有这个请求头 |
| `claude.providers.effortNeedsModel` | 要改推理强度，但 Claude Code 按模型保存推理强度，而当前模型的规范名不确定（没设模型、别的供应商上的别名、不是 `claude-` 开头的 ID） |
| `claude.providers.menuRowKept` | 要在 `/model` 菜单里藏的模型有用户自己在 `modelPicker.options` 里写的行，插件不删它 |

模型与供应商的三个函数对 Agent、参数、文件 ID 和读写失败沿用上表 `claude.configuration.*` 的错误码。

## 安装

1. 先安装 [Claude Code](https://docs.claude.com/en/docs/claude-code)，在终端里运行一次 `claude` 完成登录。也可以先装插件：找不到 `claude` 时，
   插件管理的 Claude Code 卡片上有“安装”（需要 npm），装好后仍要在终端里运行一次 `claude` 登录。
2. 按下面的“本地构建和测试”在本目录打出对应平台的包（在 `dist/` 下）：macOS 用 `claude-code-<版本>-darwin.zip`，
   Windows x64 用 `claude-code-<版本>-windows-x64.zip`，Windows ARM64 用 `claude-code-<版本>-windows-arm64.zip`。
3. 在 Lithe 中打开 **设置 → 插件**，点击页面标题栏右侧的 **从文件安装…**，选中这个 zip，核对 SHA-256 和权限后确认。
4. 打开 Agent 工具窗口，选择 Claude Code。要统计用量和搜索历史，在 **设置 → AI → Agent** 打开它的“读取会话文件”。

## 本地构建和测试

需要 Rust 工具链、Node.js 22+ 和 `zip`（macOS 或 Linux）：

```bash
cd backend && cargo test --locked && cargo clippy --all-targets -- -D warnings && cd ..
node ../../shared/scripts/build-backend.mjs darwin        # 写到 .artifacts/backend-darwin/
node ../../shared/scripts/package.mjs --platforms darwin  # CI 三个平台都打
# 核对 dist/ 里的每个包和清单
node --test ../../shared/scripts/*.test.mjs scripts/package/*.test.mjs
```

后端测试包括：

- `plugin.json` 交给 Core 安装时用的清单校验（`lithe-plugin-manifest`），并核对 Agent ID、工具、会话来源、资源库文件、函数名和图标与代码一致，`terminal.resumeArguments` 带 `${sessionID}`，不带时校验会拒绝；
- 一次完整的原生会话：用进程内管道模拟 Core，开始会话、发送提示词、收到 CLI 的初始化和权限请求、在 Lithe 里允许、本轮结束和用量、CLI 退出；
- 会话文件经 Core 自己的会话缓存（`lithe-agent-sessions`）读取：Core 对插件回答做的检查原样运行，任何一条记录被拒都算失败；要线程时，会话文件里的 `Agent` 调用和它的结果给出子代理的类别，子代理文件给出时间和标题，Core 记下的线程和读回的标题都和合成数据对得上；等结果的 `Agent` 调用超过 64 个时先丢最早的；
- 资源库读取：示例的 `.claude.json` 里放了账号、邮箱、项目历史、环境变量和请求头的值，变量和请求头的值只作为它们的 `value` 出现，
  账号等其余内容不出现；Core 存不下的值只给名字，名字不合规的变量不列；停用的插件和只为项目装的插件不列，
  插件带来的条目标出来源；WebSocket 服务器和非命令的 Hook 不列；
- 资源库修改：改 MCP 服务器和 Hook 后，`.claude.json` 的账号、项目历史、键的顺序、缩进、末尾不换行和 17 位有效数字的数都不变，
  空的组和事件被去掉，没有文件时新建；带变量和请求头的服务器连值写入，再读一遍和写入的一样，值不变时不算改动；Core 不会发的请求被拒，错误里没有值；
- 模型与供应商：回答先过一遍照抄 Core 的检查；示例 `env` 块里放了令牌、请求头值、带密码和查询串的地址，回答里只有名字，带凭据的地址不给；开关变量按 Claude Code 的顺序选中供应商；账号邮箱只在用 Anthropic 账号时给出；保存的供应商用内存里的假凭据和合成密钥 `test-key-not-real` 走一遍加、切换、改、清密钥、删和切回 Anthropic，密钥只出现在凭据和 `settings.json` 里，不出现在任何回答和错误里，切回 Anthropic 只删两个变量；凭据失败时什么都不改，写文件失败时凭据改回原样；改完键的顺序和缩进不变，再读一遍能看到改动；做不到的修改被拒；清单声明的每种修改都有处理；
- 模型清单、推理强度、速度和菜单：用 Anthropic 自己的接口时列出四个别名和用户的 `modelPicker` 行，别的供应商不列；换推理强度、速度和带着它们换模型后 `settings.json` 的其余内容、键的顺序和缩进不变；隐藏、再显示模型时 `/model` 菜单跟着变，全部显示后文件回到原样，用户自己写的行不删；
- 额外模型：合成的 `additionalModelOptionsCache` 里，和别名同一个模型的行、停用的行、`value` 不是字符串的行和重复的行不列，其余按 CLI 的先后排在别名和用户的行之间，`.claude.json` 一个字节都不变；替换内置阵容时、用别的供应商时和 `.claude.json` 解析不了时不列；藏起、再显示额外模型时菜单跟着变、文件回到原样，后端没读过时不撤掉替换；
- 顶层推理强度：旧模型和不是 Claude 模型名的模型没存时用顶层的值，现在的模型不用，`max` 不认，`env` 变量盖过它，较早装的 Claude Code 固定的三个模型按 `.claude.json` 的开关；换推理强度只写 `modelSettings`，顶层的值不变，读回的是新值。

Claude Code 改了会话文件或配置格式时，用本机的真实数据再跑一次（只输出计数和错误码，不输出路径、名称或内容）：

```bash
cd backend && CLAUDE_SESSIONS_DIR=~/.claude/projects cargo test real_sessions -- --ignored --nocapture
cd backend && cargo test real_configuration -- --ignored --nocapture
cd backend && cargo test real_providers -- --ignored --nocapture
```

配置的测试和 Claude Code 一样读 `CLAUDE_CONFIG_DIR`，没设时读 `~/.claude.json` 和 `~/.claude`。它核对：账号、密钥、环境变量和请求头的值
不出现在回答里，环境变量的值没有被当成变量名，项目路径只可能出现在命令、参数和地址里；两个文件按修改时的方式重新写出，和原文件逐字节相同
（不同时只报第几个字节、两边各是哪类字符）。

输出 `dist/claude-code-<版本>-<平台>.zip` 和它们的 SHA-256。每个包带 `bin/backend`（Windows 是 `bin/backend.exe`）和列出后端所用 crate
许可证的 `THIRD_PARTY_LICENSES.txt`；只在测试里用到的 crate 不列入。没带许可证文件的 Apache-2.0 crate（插件 SDK）
附 `shared/scripts/licenses/Apache-2.0.txt` 的全文。

## 功能矩阵

插件各项能力在 macOS 和 Windows 上的实现与验收状态见 [docs/feature-matrix.md](docs/feature-matrix.md)。

## 许可

[MIT](LICENSE)。Claude Code 是 Anthropic 的产品，本插件与 Anthropic 无关，只调用用户自己安装的 CLI。

Claude Code 图标（`icons/claude-code.svg`）取自 [lobe-icons](https://github.com/lobehub/lobe-icons)（MIT），许可证随包放在 `icons/LICENSE.txt`。
