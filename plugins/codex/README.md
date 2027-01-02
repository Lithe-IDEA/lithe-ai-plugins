# Codex for Lithe

让 [Lithe](https://github.com/1lck/Lithe-IDEA) 的 Agent 工具窗口直接使用 Codex：在 Lithe 里对话、批准命令和改动、查看计划和用量；
在终端里打开 Codex；把本机的 Codex 会话记录交给 Lithe 统计用量、列出历史和全文搜索；
让 Lithe 的 Agent 资源库读到 Codex 配置的 MCP 服务器、Hooks 和 Codex 自己装的技能，并在用户要求时把资源库里的 MCP 服务器和 Hook 写进 Codex 的配置；
让 Lithe 的 AI 管理窗口显示和修改 Codex 用的模型和供应商。
按插件契约 v0 编写，由一份 `plugin.json` 和一个 Rust 编写的小后端组成。插件不带 Codex 本身，用的是用户自己安装的 `codex`。

> English: runs the Codex CLI you installed inside Lithe's Agent tool window over its app-server protocol —
> streamed replies and reasoning summaries, commands and file changes with diffs, the plan, approvals answered in
> Lithe, per-turn usage and rate-limit windows — and in Lithe's terminal. It parses Codex's session files for Lithe's
> usage statistics, history and search, and reads and edits the MCP servers and hooks in Codex's own configuration
> files for Lithe's agent library. Servers show their command, arguments and URL; environment variables and headers
> show their names only, never their values, and no credential file is read. It also reports and edits the model and
> providers Codex uses for Lithe's AI management window, giving the names of keys, headers and variables but never their values.

> **兼容性**：按插件契约 v0（`schemaVersion: 0`、`pluginAPIVersion: 0`）编写。第一个发布版本是 0.0.1，需要 Lithe 桌面端 0.8.21 或更新版本：
> 它固定的 Core main `b881135` 支持 Agent 能力（API-45，`agents` 0），包含插件用到的
> [Lithe-core-rust#216](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/216)（`agents` 0）、
> [#217](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/217)（命令安装也服务 Agent 的命令行工具）、
> [#220](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/220)（会话设置）、
> [#223](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/223)（Agent 资源库的 `configuration`）和
> [#224](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/224)（提示附件的 `native.imageTypes`）。
> 较早的桌面端不认识 `agents` 能力、`agents.*` 权限和这些清单字段，会拒绝安装。
> 0.0.1 在 Lithe 里切换模型、推理强度、权限档案和审批人；提示可以带文件、文件夹和图片，不限大小，图片（PNG、JPEG、GIF、WebP）按路径交给 Codex（`localImage`），由 Codex 自己读，文件和文件夹以 `[@名称](file:///…)` 写进正文，由 Codex 用自己的工具去读；
> 声明 Agent 资源库用的 `configuration` 和 `agents.configuration` 权限，资源库和用量由 Lithe 自己显示；带上 Codex 的图标。
> 0.0.2 需要 Lithe 桌面端 0.8.23 或更新版本：对话中排进下一轮、立即补充、回答提问和按实时样式回显历史里的工具调用，用到 0.8.23 在 `agents` 0 内新增的请求和事件；
> 清单的 `toolDefinitions` 1（`npm` 归到“包管理器”一组）需要 0.8.22。
> 0.0.3 在 Lithe 桌面端 0.8.24 或更新版本上把命令类工具调用的命令行单独发给 Lithe（`agents` 0 内的 `toolCommands`）；更早的桌面端不声明它，工具调用照旧只有标题。
> 0.0.4 需要 Lithe 桌面端 `desktop-v0.8.27` 或更新版本（`0.8.27` 固定的 Core `ea8bf0d7` 已包含以下既有 `agents` 0 内的补充）：
> [Lithe-core-rust#248](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/248) 和 [#249](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/249)
> （给 AI 管理窗口回答模型与供应商，`configuration.providers`，密钥只写不读；Lithe 桌面端 0.8.25 起包含）、
> [#262](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/262)（清单的 `terminal.resumeArguments`，`scan` 回答子代理线程 `threads`）、
> [#263](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/263)（`providers.read` 列出模型、推理强度和速度，修改 `setEffort`、`setSpeed`，`setModel` 带上推理强度和速度）、
> [#266](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/266)（`providers.read` 的协议预设 `presets` 和带 `valueSet`、`variable` 的 `headers`，清单的 `editsHeaders` 让加、改供应商时带上请求头，`probe` 函数替用户列出供应商的模型和试连接）、
> [#267](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/267) 与 [#276](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/276)（`usage` 声明，`scan` 报告 `promptRange`、`toolUses` 和 `purpose`）、
> [#268](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/268)（清单的 `latestVersion.function` 回答 CLI 的最新版本，`install.url` 给出安装说明页；插件按 CLI 自己的更新来源去问，走用户的代理设置）、
> [#272](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/272)（清单的 `configuration.hooks` 声明资源库的通用 Hook 事件在 Codex 里的事件名和匹配条件）和
> [#273](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/273)（清单的 `configuration.subagents` 声明子代理目录，`read` 报告子代理和 `environment`，`targets.environment` 指出变量写在哪个文件）。较早的桌面端会拒绝 0.0.4 的清单。
> 按 Codex CLI 0.172.0 的真实输出和源码核对过，模型与供应商按 0.173 的源码核对，密钥字段按 openai/codex main `350d8a47` 核对；
> 子代理线程、继续会话的参数、模型清单、推理强度和速度按本机 Codex CLI 0.173.0 的会话文件、`codex resume --help`、
> `codex debug models --bundled` 和 `codex app-server generate-json-schema` 核对。

0.2.0 起通过 `lithe.agentAdapter` 接入 Lithe Agent Manager，需要 Lithe 桌面端 `desktop-v0.9.0` 或更新版本，并启用该模块。本节其余内容是 0.1.0 及更早版本的说明。

0.1.0 后端固定 Core `main` 提交 `c44c97671d414f34de684e40deca46acfac60586`。清单在 `sessionSources` 中新增
`parserVersion: 1`（[Lithe-core-rust#291](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/291)），需要 Lithe 桌面端
`desktop-v0.8.29` 或更新版本（较早的桌面端会拒绝 0.1.0 的清单）。
输入框候选和引用使用 [Lithe-IDEA/Lithe-core-rust#300](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/300)
的 API-45 扩展（`pluginAPIVersion: 0`、`schemaVersion: 0`、`requires.agents: 0` 不变），需搭配 Lithe 桌面端 `desktop-v0.8.30` 或更新版本使用。只在 `didStart.composerItems: true` 时报告候选：
线程打开后读取 `skills/list` 的启用技能（名称、路径、描述和 scope）以及分页的 `mcpServerStatus/list`，
收到 `skills/changed` / `mcpServer/startupStatus/updated` 刷新；请求失败不终止会话或伪造目录。
按本机 Codex CLI 0.174.0 的 `codex app-server generate-json-schema --experimental` 中
`SkillsListParams/Response`、`ListMcpServerStatusParams/Response`、`SkillsChangedNotification`、
`McpServerStatusUpdatedNotification` 和 `UserInput` 核对。
app-server 不列出 TUI 斜杠命令，所以不报告静态命令。
`turn/start` 和 `turn/steer` 都保留原文 token；已选且仍存在的技能增加原生 `skill` 输入项，
路径只从实时目录取，过期/资源库引用只保留 Codex 的 `$name` 语义，MCP 引用也保留 `$name`，不重复添加文字。
在 `desktop-v0.8.29` 上省略宿主能力标记时没有新增报告或发现 RPC。

## 功能

| 功能 | 内容 |
| --- | --- |
| 原生会话 | 在 Agent 工具窗口里和 Codex 对话：回答和思考摘要随写随显示；命令、文件改动、MCP 工具、网页搜索带标题、类别、文件位置、改动和输出末尾；`turn/plan/updated` 显示成计划；每轮结束给出 Token 用量、上下文占用和结束原因；可以中途取消，也可以从历史里继续以前的会话 |
| 模型和推理强度 | 会话开始时用 `model/list` 列出 Codex 提供的模型（不含隐藏的）和每个模型支持的推理强度，交给 Lithe 的模型菜单和推理强度滑块；用户选的模型和强度随下一次 `turn/start` 发给 Codex，之后的轮次都用它。换成不支持当前强度的模型时，改用这个模型的默认强度 |
| 权限档案和审批人 | 权限档案就是 Codex 用 `permissionProfile/list` 列出的那些：内置的只读、工作区、完全访问和用户在配置里定义的，插件不另维护一份名单；名称和说明用 Codex 自己 `/permissions` 菜单的叫法：Read Only、Ask for approval（工作区，由你审批）、Approve for me（工作区，由 Codex 自动审核，只问可能不安全的操作）、Full Access，用户定义的档案显示它的 ID 和说明。当前档案来自线程的 `activePermissionProfile`，没有档案对应时显示“Custom permissions”。用户定义的档案另有审批人一项（`approvalsReviewer`）：你自己，或 Codex 的自动审核（Auto-review）。选好的档案和审批人随下一次 `turn/start` 的 `permissions`、`approvalsReviewer` 发出。选 Full Access 时同时发 `approvalPolicy: "never"`，不再询问。启动参数 `permissions` 是 `auto` 或 `full`（或 `unattended: true`，等同 `full`）时，会话一开始就用 Approve for me 或 Full Access；Codex 的要求不允许完全访问时给出提示，按原来的档案继续；`unattended` 的会话没有人回答询问，这时提示词直接以失败结束并说明原因。不允许的档案不提供，正在使用时照样显示，方便切走。按档案选权限属于 Codex 的实验接口，`initialize` 声明了 `experimentalApi`；Codex 列不出档案时不显示这一项 |
| 权限 | Codex 要运行命令、改文件或要更多权限时在 Lithe 里询问：允许、本会话内都允许、拒绝。没有进行中的一轮或已有 16 个请求在等时，按拒绝回答，不让 CLI 一直等 |
| 额度 | Codex 上报的账号额度窗口（主窗口和次窗口）的已用比例、窗口长度和重置时间，以及套餐类型，交给 Lithe 显示 |
| 用量功能 | 清单在 Agent 上声明 `usage`：`rateLimitAlerts` 让用户在 Lithe 的用量页给 Codex 的额度窗口设提醒（最多 4 个百分比），`customPrices` 让用户给 Codex 的模型设自己的价格；两者由 Core 保存在 Lithe 的数据目录，插件不参与。插件没有实现当场读取额度（`rateLimits`）和汇率（`exchangeRates`）的后端函数，Lithe 点这两项时提示插件不支持 |
| 终端 | 在 Lithe 的终端里直接运行 `codex`；“更新”运行 `codex update`；在终端里继续一个已记录的会话时运行 `codex resume <会话 ID>`（清单的 `terminal.resumeArguments`） |
| 安装 CLI | 找不到 `codex` 时，Lithe 提示并打开插件管理，在 Codex 的 Agent 卡片上用 npm 安装 `@openai/codex`：装进 Lithe 为插件管理的目录，或装到 npm 的全局目录；运行前显示完整命令行、会联网和安装位置，用户确认后才运行 |
| 会话记录 | 读 `~/.codex/sessions` 和 `~/.codex/archived_sessions` 下的 `**/*.jsonl`（设置了 `CODEX_HOME` 时读它下面的同名目录），给 Lithe 的用量统计、历史列表和全文搜索：每次模型调用的模型、输入、输出和缓存读取；会话标题（第一句提示词）、工作目录、CLI 版本、从哪个会话分叉；子代理线程的调用归到启动它的会话，Lithe 要线程时（`threads`）另报每个子代理线程：线程 ID、类别（`source.subagent` 的 `review`、`compact` 等取值，`{"other": 名字}` 的名字，或别的线程启动的子代理的 `agent_role`）、启动它的线程（只在不是会话主线程时给出）、开始和最后改动的时间；子代理收到的任务在开发者消息或固定的审查模板里，所以线程不给标题；分叉出来的子代理文件开头抄着上级线程的历史，这部分不再收录，避免同一段对话在搜索里出现两次；只调用一次模型的轮次带上首个令牌时间和时长，给 Lithe 的输出速度排行；Lithe 要提示范围时（`promptRanges`）每次调用另报这一轮用户提示所在的行：用户自己输入的最后一句，Codex 作为用户消息加进去的环境和指令不算，轮次结束或中止后清掉，没有提示的轮次（如子代理继承来的）不报；Lithe 用它显示请求的提示开头、在会话里定位请求；每次调用还报回复要求的工具调用次数（`toolUses`）：Codex 先写一次回复的各项再写结束它的用量记录，用量记录之前的 `function_call`、`custom_tool_call`、`local_shell_call`、`web_search_call`、`tool_search_call` 算这次调用的；被中止的轮次没有用量记录，Codex 不留下可以标为已取消的调用；每次调用报用途（`purpose`），Lithe 按它分组和筛选用量：主对话是 `main`，压缩上下文的那次调用是 `compact`，子线程按 Codex 记下的来源（`session_meta.source.subagent`）报 `guardian`（审核权限请求）、`review`、`compact`、`memory_consolidation` 这类 Codex 自己的叫法，另一个线程派出的代理报 `subagent` |
| 资源库 | Lithe 的 Agent 资源库（指令、技能、MCP 服务器、Hooks）读到 Codex 现在的配置：`config.toml` 的 MCP 服务器（`enabled = false` 的标为已关闭），`hooks.json` 和 `config.toml` 的 `[hooks]` 里的 Hook，Codex 自带的技能和旧技能目录里的技能（按 `skills.config` 去掉停用的），以及启用的 Codex 插件带来的 MCP 服务器、Hook 和技能（标出来自哪个插件，只显示，不修改）。用户在资源库里给 Codex 打开或关掉一个 MCP 服务器或 Hook 时，插件改 Codex 自己的配置文件，其余内容、注释和格式原样保留。资源库里用通用事件写的 Hook（答完一轮、工具调用前后、发出提示时、会话开始时）按清单的 `configuration.hooks` 写成 Codex 的 `Stop`、`PostToolUse`、`PreToolUse`、`UserPromptSubmit`、`SessionStart`，“运行命令”匹配 `Bash`，“修改文件”匹配 `apply_patch`，会话开始的五种方式（`startup`、`resume`、`clear`、`compact`、`fork`）同名；翻译由 Core 按声明完成，后端收到的就是 Codex 的写法。指令写进 `AGENTS.md`、技能链接进 `~/.agents/skills` 由 Core 完成，不经后端。子代理是清单声明的 `agents` 目录（`$CODEX_HOME` 或 `~/.codex` 下）里的角色文件，每个一个 `.toml`：`name`、`description` 和作为正文的 `developer_instructions`，资源库另存 `model` 和 `model_reasoning_effort`（推理强度），写入时只改这几个键，角色覆盖的其余设置（如 `sandbox_mode`）和注释原样保留。环境变量是 `config.toml` 的 `[shell_environment_policy.set]`，Codex 把它们加进自己运行的命令的环境；资源库的变量连值写进去、从中删掉。Codex 的自定义提示已被技能取代，它的 rules 是命令策略，所以不声明斜杠命令和规则 |
| 模型与供应商 | Lithe 的 AI 管理窗口读到 Codex `config.toml` 里的默认模型（`model`）、当前供应商（`model_provider`，没写时是内置的 `openai`）、Codex 内置的 6 个供应商和用户在 `[model_providers.<ID>]` 里定义的供应商（名称、地址、密钥变量、有没有写在配置里的密钥、协议，请求头和查询参数只给名字），以及 `$CODEX_HOME/<名字>.config.toml` 配置档里的模型和供应商（只显示）。用户在 Lithe 里加、改、删一个自定义供应商（可以填密钥，只写不读回），或换默认模型、推理强度、速度和当前供应商时，插件改 `config.toml`，其余内容、注释和格式原样保留。请求头可以在 Lithe 里连值加、改、删（值只写不读回）；加供应商时有一个协议预设 OpenAI Responses（Codex 只说这一种协议），地址由用户填。用户要求时，插件替他列出供应商提供的模型，或发一个最小的 Responses 请求试连接，只回答结果分类、状态码和服务器的错误代码 |
| 模型清单、推理强度和速度 | 用 OpenAI 自己的接口（`model_provider` 是 `openai`，也没有用 `openai_base_url` 换地址）时，AI 管理窗口列出 Codex 选择器里的模型（名字、说明、上下文窗口、支持的推理强度和速度及默认值），当前推理强度（`model_reasoning_effort`）和速度（`service_tier`，标准速度是 `default`）没写时用所选模型的默认值；用别的供应商时不列模型，Lithe 就不限制设哪个模型。清单的来源见下面的“工作方式”。Codex 没有能配置的模型菜单，所以不声明 `setModelMenu`；全局供应商模型由 Core 管理，插件只把当前供应商的清单提供给 Codex 的模型选择器，不覆盖用户自定义的 `model_catalog_json` |

只显示会话自己的线程：子代理在自己的线程里运行，它们的消息不进窗口，启动子代理的调用显示成一次工具调用。

## 隐私

- **Lithe 的日志里没有对话。** 后端只记录下面的类别代码；不记提示词、回答、命令和输出、CLI 的输出、账号或邮箱。
  `initialize` 的回答带 Codex 的目录和 User-Agent，后端不记录也不转发。
- **不读凭据。** 不打开 `auth.json`，不碰钥匙串。Codex 要求刷新 ChatGPT 登录令牌（`account/chatgptAuthTokens/refresh`）时按不支持拒绝。
- **MCP 服务器的变量值只交给 Core。** 清单的 `configuration.mcpServers` 声明 Codex 连 stdio 和 streamable HTTP，保存
  `environment`、`headers`、`enabled`、`disabledTools`、`startupTimeout` 和 `callTimeout`。MCP 服务器给出名称、传输方式、命令、参数、地址、
  开关（`enabled = false`）、`disabled_tools`、`startup_timeout_sec`（或旧的 `startup_timeout_ms`）和 `tool_timeout_sec`（整秒、1–86400 时），
  以及 `env` 里的环境变量和 `http_headers` 里的请求头连同值；值只出现在回答里，Core 存进只有本人能读的 `library.json`，
  它自己的读回答不再给值，后端不把值写进日志和错误。Codex 从自己的环境取值的 `env_vars`、`env_http_headers` 和
  `bearer_token_env_var`（以及 `bearer_token`）在文件里没有值，只给名字：前者是环境变量名，后两者是请求头名，令牌记作 `Authorization`。
  Hook 给出事件、匹配条件、命令和超时。技能给出名称和 `SKILL.md` 开头 frontmatter 里的 `description`，
  不含其余内容。`projects` 里的受信任目录不输出。命令和参数只在本机的资源库里显示，不写进日志。
- **环境变量的值只交给 Core。** `[shell_environment_policy.set]` 的每个变量连值报告给 Core，Core 拿值判断 Codex 里的变量是不是资源库写进去的、
  导入时连值导入；值存进只有本人能读的 `library.json`，它自己的读回答只说有没有值。后端不把值写进日志和错误；值不是 Core 能存的文本
  （不是字符串、超过 32 KiB、带 NUL）时只给名字，名字不是字母、数字和 `_`（不以数字开头）的不列。
- **只读声明的位置。** 资源库读取只打开 Core 传来的 `config.toml` 和 `hooks.json`（清单声明在 `$CODEX_HOME` 或 `~/.codex` 下），
  以及 Codex 目录下的 `skills/.system`、旧的用户技能目录 `skills` 和 `plugins/cache` 里启用的插件；插件里的相对路径不能指到插件目录外面。
  子代理只读 Core 列出的角色文件，最多读 1 MiB。
  不读项目里的 `.codex/`，也不读管理员的 `/etc/codex`。
- **模型与供应商也只给名字。** 供应商的地址只在不带用户名、密码、查询串和片段时给出；`http_headers`、`env_http_headers` 只给请求头名，`query_params` 只给参数名，`env_http_headers` 引用的环境变量只给名字；请求头、查询参数和环境变量的值都不输出。供应商表里的 `experimental_bearer_token` 只回答有没有（`keySet`），值不进回答、错误和日志。配置档只读 `$CODEX_HOME`（没设时 `~/.codex`）下的 `*.config.toml`，最多 64 个。模型清单另读 `$CODEX_HOME`（没设时 `~/.codex`）下的 `models_cache.json`，只取模型的 ID、名字、说明、推理强度、速度和上下文窗口。不运行 `codex`。读取不读进程环境、不联网；只有用户在 Lithe 里点了“获取模型”或“测试连接”时，`codex.providers.probe` 才从进程环境取这个供应商的密钥变量、`env_http_headers` 指向的变量和代理、证书设置，向供应商的地址发一个请求（不跟随重定向）；密钥、请求头的值和服务器的消息不进回答、错误和日志。
- **只写 Core 给的副本。** 修改时后端只改 Core 放在暂存目录里的副本，不知道真实文件的路径；Core 重新读一遍副本、确认改动生效，
  再在原文件没被别人改过时替换它。会话记录的读取进度也由 Core 保存。后端不在磁盘上保存别的数据，插件目录在运行时保持只读。

## 权限

| 权限 | 用途 |
| --- | --- |
| `agents.native` | 在 Agent 工具窗口里运行原生会话（`codex.launch` 给出命令行，后端翻译 app-server 协议） |
| `agents.run` | 在终端里运行 `codex` 和 `codex update` |
| `agents.sessions.read` | 用户在 **设置 → AI → Agent** 里打开“读取会话文件”后，Core 读取会话文件，交给 `codex.sessions.scan` 和 `codex.sessions.read` 解析 |
| `agents.configuration` | 用户允许后，Core 读写 Codex 的 `AGENTS.md`、把资源库的技能链接进 `~/.agents/skills`；后端经 `codex.configuration.read` 读 `config.toml` 和 `hooks.json`，经 `codex.configuration.edit` 改它们的暂存副本；模型与供应商经 `codex.providers.read` 读 `config.toml` 和配置档，经 `codex.providers.edit` 改 `config.toml` 的暂存副本；用户要求时经 `codex.providers.probe` 联网列出供应商的模型或试连接 |
| `backend.launch` | 启动后端 |
| `commands.install` | 用户在插件管理里确认后，用 npm 安装 `codex`（`commandInstallers`），不做别的 |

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
- `codex` 按工具定义查找：先 `PATH`，再 Homebrew、`/usr/local`、npm 的全局目录（Windows 的 `%APPDATA%\npm`，各平台的 `~/.npm-global`）和 Lithe 为本插件装过的目录。npm 装的 `codex` 是指向
  `lib/node_modules/@openai/codex/bin/codex.js` 的链接，这个入口也是工具定义的布局，所以 nvm 或 npm 前缀下装的 `codex` 能认出安装位置。
  安装方式（`commandInstallers`）用插件自己定义的 `npm` 运行 `npm install --global @openai/codex`；装进 Lithe 管理的目录时加
  `--prefix <目录>`，命令在它的 `bin` 下；装到 npm 默认位置时，用 `npm prefix --global` 找到 `bin`。
- 会话记录按 Core 切好的整行解析。子代理在自己的文件里运行，第一行 `session_meta` 的 `source.subagent` 说明它是谁启动的，Lithe 要线程时据此报出线程（见上面的“功能”）。带着上级历史分叉的子代理文件，`session_meta` 的 `subagent_history_start_ordinal` 给出它自己的第一条记录的序号，序号更小的记录（`ordinal`）和标着 `metadata.inherited_user_message` 的消息都是从上级抄来的，扫描时跳过，不计调用、不进搜索；这个序号随跨块状态交还 Core。旧版 Codex 的审核（guardian）文件把自己的 ID 写成会话 ID，插件按 `parent_thread_id` 归到被审核的会话；连它也没有的，按正文开头的 `Reviewed Codex session id:` 归。Codex 每次模型调用写一行 `token_usage_record`，对话在 `item_completed` 事件里；
  较早的文件没有这两种行，就按旧格式的事件读出对话，但不计用量。跨块的状态只有 ID、模型设置、几个标记和还没结束的那一轮的调用（ID、模型和 Token 计数，不含对话），交还 Core 保存。
  OpenAI 把缓存命中算在输入里，Lithe 的“输入”是去掉缓存读取后的部分；推理 Token 算在输出里。
- 输出速度来自一轮结束时的 `task_complete`：它带这一轮的时长 `duration_ms` 和首个令牌时间 `time_to_first_token_ms`。
  只有这一轮恰好调用一次模型、没有出错时，才把它们记成这次调用的计时；首个令牌时间不短于时长时只记时长。
  调用多次的轮次里夹着工具执行的时间，被中断（`turn_aborted`）的轮次没有完整计时，都不记。
  调用在之前的块里时，按同一个调用键再上报一次，带上计时，Core 用它替换先前的记录。
- 会话记录里的供应商只在它是内置的 `openai`、`ollama`、`lmstudio` 时记下；自定义供应商的 ID 是用户自己起的，不记，这些调用不按价格表估算费用。
- 资源库读取（`codex.configuration.read`）按 Codex 0.172 的格式：`[mcp_servers]` 里有 `command` 的是 stdio 服务器，有 `url` 的是
  HTTP 服务器（Codex 只支持这两种）；Hook 按 Codex 的 14 个事件读（`hookEvents`），只列 `type = "command"` 的处理器，
  Windows 上取 `commandWindows`。`hooks.json` 顶层只能有 `description` 和 `hooks`，和 Codex 一样，多了别的键就当整个文件不能用、计一次读不了。
  Codex 插件按 `[plugins."名字@市场"]` 找到 `plugins/cache/<市场>/<名字>/` 下生效的版本（有 `local` 用 `local`，否则取版本号最大的），
  读它的清单、`.mcp.json`、`hooks/hooks.json` 和 `skills/`；`enabled = false` 的插件不读。Core 不接受的条目（名称过长、参数超过 64 个等）跳过并计数。
- 资源库修改（`codex.configuration.edit`）每次改一项。MCP 服务器只写进 `config.toml`；新的服务器加在 `[mcp_servers]` 末尾，
  同名的服务器就地改写成资源库给的样子：`command`、`args` 和 `env`，或 `url` 和 `http_headers`，关闭时加 `enabled = false`，
  再加 `disabled_tools`、`startup_timeout_sec` 和 `tool_timeout_sec`；服务器原有的其他键随之去掉。文件里的写法不同（例如用子表写 `env`）
  但内容一样时不算改动。Core 不会发的服务器（缺值、名字不合规、请求头重名、超时不在 1–86400 等）整条拒绝，错误里不带值。新的 Hook 放进用户已经放 Hook 的文件：只有 `config.toml` 里有 Hook 时写进
  `[hooks]`，否则写进 `hooks.json`；`config.toml` 里 `[features] hooks = false` 时 Hook 只显示，不修改。
  环境变量只写进 `config.toml` 的 `[shell_environment_policy.set]`：同名的就地换值，新的加在末尾；没有这一节时新建
  `[shell_environment_policy.set]` 表，`shell_environment_policy` 写成行内表时 `set` 也写成行内表；删除时只去掉这个键。
- 子代理（Codex 0.173 的角色文件）：没有 `name`、`description` 或 `developer_instructions`，或不是合法 TOML 的文件 Codex 不加载，也不列；
  名字只列资源库能用的（小写字母、数字、`-`、`_`，最长 64 字节）。写入时 Core 给出整份子代理：`name`、`description` 和 `developer_instructions`
  就地改值（多行的正文能写成 `'''` 字面量时就这样写），`model` 和 `model_reasoning_effort` 没给就删掉，其余键、注释和顺序不变。
  Core 删除角色文件时不经后端。
- Codex 按文件路径、事件、组序号和处理器序号记 Hook 的信任和开关（`config.toml` 的 `[hooks.state]`）。后端从不写这一节，
  所以从 Lithe 加的 Hook 要在 Codex 的 `/hooks` 里信任后才运行；为了不让别的 Hook 的信任失效，新的 Hook 总是作为新的一组加在末尾，
  删掉一个 Hook 后留下的空组只在它后面没有别的组时才去掉。在 Codex 里关掉的 Hook 资源库照样列出：`[hooks.state]` 的键带着真实路径，
  后端读的可能是 Core 的副本，对不上这个键。
- 删除只对目标文件里的条目有效：Hook 同时放在两个文件里时，另一个文件里的 Hook 只显示，删除时回答 `codex.configuration.notFound`。
  Codex 插件带来的服务器、Hook 和技能都只显示。
- 模型与供应商（`codex.providers.read`、`codex.providers.edit`）按 Codex 0.173 的格式：内置供应商是 `openai`、`amazon-bedrock`、`gcp`、`amazon-bedrock-runtime`、`ollama`、`lmstudio`，只显示，不能改、删；`[model_providers]` 里用内置 ID 的表不当成新的供应商。Codex 只支持 `responses` 协议，供应商也没有开关，所以加、改时带别的协议或开关都被拒。正在用的供应商（`model_provider`）不能删，要先换一个。改一个供应商只写 `name`、`base_url`、`env_key`、`wire_api`、密钥，以及请求里带了 `headers` 时的请求头，查询参数等别的键原样留着；原来的地址不能显示（带凭据）而请求里没给地址时也留着它。配置档只能用 `codex --profile <名字>` 选，`config.toml` 里没有“当前配置档”，所以只显示，不修改。
- 模型清单（`codex.providers.read` 的 `models`、`efforts`、`speeds`）先用 Codex 自己的缓存 `$CODEX_HOME/models_cache.json`（Codex 联网时从 OpenAI 取来存下的，`{client_version, fetched_at, etag, models}`），
  只在写它的 Codex 不比插件快照的版本旧时用：旧版 Codex 写的缓存缺新模型。缓存没有、读不了或太旧时，用插件维护的快照
  `backend/src/model-catalog.json`（Codex 0.173.0 自带的清单）。两者都只取 `visibility` 是 `list` 的模型，按 `priority` 排序，字段照 Codex 的：
  `slug` 是 ID，`supported_reasoning_levels`、`default_reasoning_level` 是推理强度，`service_tiers`、`default_service_tier` 是速度，
  每个模型都有标准速度 `default`。读取这份清单不联网。
  Codex 升级后更新快照（不联网，用本机装好的 Codex 自带的清单）：

  ```bash
  codex debug models --bundled > /tmp/bundled.json
  node scripts/model-catalog.mjs "$(codex --version)" /tmp/bundled.json   # 改写 backend/src/model-catalog.json
  ```

  推理强度按 none、minimal、low、medium、high、xhigh、max、ultra 从低到高排，名字照 Codex 的叫法。
- 全局模型的激活列表只由 Core 管理。`setProviderModels` 只改 `$CODEX_HOME/lithe-models.json` 的暂存副本：`providers` 按供应商缓存 Core 最近下发的完整列表，供回读核对，空列表也保留为 `[]`。Codex 读的顶层 `models` 只取 `$CODEX_HOME/config.toml` 当前 `model_provider` 对应的列表；内置供应商或没有列表时为 `[]`，不合并同名模型。
  只有 `setProvider` 修改 `config.toml` 中的 `model_catalog_json`：目标自定义供应商有非空列表时指向 `lithe-models.json`，否则只移除 Lithe 自己的指针。首次为当前供应商写入清单后，Core 要再调用 `setProvider`；切换后要重发 `setProviderModels` 刷新顶层清单，即使模型 ID 没变。两个文件分步更新，不是一次原子操作。
  如果用户已指向其他清单，插件不读写该清单，拒绝写入非空列表或切到需要接管指针的供应商（`codex.providers.catalogConflict`）；仍可以清空 Lithe 的缓存。
- 换推理强度写顶层的 `model_reasoning_effort`，换速度写顶层的 `service_tier`，`setModel` 带着推理强度和速度时三项一起写；
  其余内容、注释和格式原样保留。列出了模型时，Core 按清单核对模型、推理强度和速度，插件只核对 ID 的格式。
- 供应商的密钥（清单 `listKeptBy` 是默认的 `cli`：供应商列表就在 `config.toml` 里）写进它那张表的 `experimental_bearer_token`。依据 openai/codex main `350d8a47` 的 `codex-rs/model-provider-info/src/lib.rs`（字段说明：“Value to use with `Authorization: Bearer <token>` header. Use of this config is discouraged in favor of `env_key`…”）和 `codex-rs/core/config.schema.json`：加、改时给了 `key` 就写，给了 `clearKey: true` 就删，都没给就原样留着；读取只回答 `keySet`。Codex 对有 `env_key` 的供应商先用变量（变量没设时报错，不退回这个字段），所以这次修改会让两者并存时拒绝（`codex.providers.keyWithVariable`）；`auth`、`aws` 登录的供应商不能同时写这个字段，Codex 会拒绝整个配置，所以也拒绝（`codex.providers.keyNotAllowed`）。密钥写在 `config.toml` 里，文件权限保持原样，不另收紧；Core 改文件前的备份里也会有它，只留在本机的 Lithe 资源库目录。
- 请求头（清单 `editsHeaders`）：读取时 `http_headers` 里写了值的请求头标 `valueSet`，`env_http_headers` 取值的带上变量名，两张表同名（不分大小写）的合成一个。加、改供应商时带上 `headers`，就是改完之后的整组请求头：给了值的写进 `http_headers`（同名的 `env_http_headers` 一并去掉），没给值的原样留着，没列出的从两张表里都删掉，删空的表整个去掉；不带 `headers` 的修改不碰请求头。值只写不读回。
- 预设（`presets`）只有协议预设，不列厂商或中转站：Codex 只说 OpenAI Responses，所以只有一个 `openai-responses`，不带地址和密钥变量，由用户填端点和密钥。预设带 Lithe 的基础协议名 `wire: "responses"`，Lithe 全局供应商清单里说 Responses 的供应商据此出现在本插件的模型选择里（[Lithe-core-rust#355](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/355)）。
- 探测（`codex.providers.probe`，清单的 `probe` 和 `probes`）：只在用户点了“获取模型”或“测试连接”时运行，按 Codex 的做法发一个请求。获取模型是 `GET <base_url>/models`，读 OpenAI 格式的 `data`；测试连接是 `POST <base_url>/responses`，内容是 `{model, input: "ping", max_output_tokens: 16, store: false}`，模型用这次给的，没给时只有正在用的供应商才用顶层的 `model`。密钥依次取这次填的、`env_key` 指向的环境变量（变量没设就是 `noKey`，什么都不发）、表里的 `experimental_bearer_token`，作为 `Authorization: Bearer` 发送；请求头取供应商自己的，这次给了 `headers` 就按它；查询参数带上 `query_params`。代理和证书和最新版本查询一样（`HTTPS_PROXY`、`NO_PROXY`、`CODEX_CA_CERTIFICATE`），本机地址不走代理。不跟随重定向（3xx 是 `redirected`），回答按状态码分类，出错时只取服务器 `error.code`（没有就 `error.type`）这类代码。内置的 `openai` 用 ChatGPT 登录或 `auth.json` 里的密钥，插件不读 `auth.json`，所以没填密钥时回答 `unsupported`；Amazon Bedrock 和 Vertex AI 用云厂商的签名，也是 `unsupported`。
- 指令写进 Codex 目录下的 `AGENTS.md`。Codex 优先读同一目录的 `AGENTS.override.md`，有这个文件时 Lithe 写的指令不生效。

## 诊断日志

后端经 `litheLogging` 发送诊断，Lithe 的日志窗口按插件显示。会话记录的解析不记成功日志；会话里的降级每个会话、每种代码只记一次，
资源库读取的降级每次读取汇总记一次。诊断只带下表的类别代码和次数，不带路径、文件内容、名称、命令、变量名或对话信息。

| 代码 | 含义 |
| --- | --- |
| `session.writeFailed` | 写给 CLI 的一行没有送达（CLI 已退出时除外） |
| `session.eventRefused` | Core 拒收了一个会话事件 |
| `configuration.unreadableFiles` | 资源库读取时有 Codex 插件的文件读不了或不是合法 TOML、JSON，或 `hooks.json` 不能用，次数为这类文件的个数 |
| `configuration.skippedItems` | 资源库读取时跳过了 Core 不接受或超出上限的条目，次数为条目个数 |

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
| `codex.configuration.unknownAgent` | 资源库请求的 Agent 不是 `codex` |
| `codex.configuration.invalidParams` | 资源库请求的参数不是契约的格式 |
| `codex.configuration.unknownFile` | 请求里的文件 ID 既不是 `config` 也不是 `hooks` |
| `codex.configuration.wrongFile` | 要改的类别不能写进这个文件（MCP 服务器只能写进 `config`） |
| `codex.configuration.unreadableFile` | `config.toml` 或 `hooks.json` 读不了或超过 16 MiB |
| `codex.configuration.invalidFile` | `config.toml` 不是合法 TOML，或要改的 `hooks.json` 不是 JSON 对象、它的 `hooks` 或某个事件的值类型不对 |
| `codex.configuration.unsupportedTransport` | 要加的 MCP 服务器是 Codex 不支持的 SSE |
| `codex.configuration.unsupportedEvent` | 要加的 Hook 的事件 Codex 不运行 |
| `codex.configuration.notFound` | 要删的 MCP 服务器或 Hook 不在这个文件里 |
| `codex.configuration.writeFailed` | 写暂存副本失败 |
| `codex.providers.wrongFile` | 要把模型或供应商写进 `hooks` 文件（只能写进 `config`） |
| `codex.providers.unsupportedChange` | Codex 没有的修改：开关供应商、选配置档 |
| `codex.providers.noEnabledState` | 要加或改的供应商带了开关，Codex 的供应商没有开关 |
| `codex.providers.unsupportedProtocol` | 要加或改的供应商的协议不是 `responses` |
| `codex.providers.providerExists` | 要加的供应商 ID 已经有了（内置或自定义） |
| `codex.providers.notFound` | 要改或删的供应商不在 `config.toml` 里 |
| `codex.providers.inUse` | 要删的供应商是 `model_provider` 正在用的 |
| `codex.providers.keyWithVariable` | 改完后供应商同时有 `env_key` 和写在配置里的密钥，Codex 只会用变量 |
| `codex.providers.keyNotAllowed` | 要给用 `auth` 或 `aws` 登录的供应商写密钥 |
| `codex.providers.unknownHeader` | 加、改或探测时，一个没给值的请求头不是这个供应商已有的 |

模型与供应商的三个函数对 Agent、参数、文件 ID 和读写失败沿用上表 `codex.configuration.*` 的错误码。探测连不上、被拒或超时不是错误，是回答里的结果分类（`connectFailed`、`unauthorized`、`timeout` 等）。

## 安装

1. 先安装 [Codex CLI](https://github.com/openai/codex)，在终端里运行一次 `codex` 完成登录。也可以先装插件：找不到 `codex` 时，
   插件管理的 Codex 卡片上有“安装”（需要 npm），装好后仍要在终端里运行一次 `codex` 登录。
2. 按下面的“本地构建和测试”在本目录打出对应平台的包（在 `dist/` 下）：macOS 用 `codex-<版本>-darwin.zip`，
   Windows x64 用 `codex-<版本>-windows-x64.zip`，Windows ARM64 用 `codex-<版本>-windows-arm64.zip`。
3. 在 Lithe 中打开 **设置 → 插件**，点击页面标题栏右侧的 **从文件安装…**，选中这个 zip，核对 SHA-256 和权限后确认。
4. 打开 Agent 工具窗口，选择 Codex。要统计用量和搜索历史，在 **设置 → AI → Agent** 打开它的“读取会话文件”。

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

- `plugin.json` 交给 Core 安装时用的清单校验（`lithe-plugin-manifest`），并核对 Agent ID、工具、会话来源、资源库文件和函数名与代码一致，`terminal.resumeArguments` 带 `${sessionID}`，不带时校验会拒绝；
- 一次完整的原生会话：用进程内管道模拟 Core，开始会话、握手并打开线程、发送提示词、收到审批请求、在 Lithe 里允许、本轮结束；
- 会话文件经 Core 自己的会话缓存（`lithe-agent-sessions`）读取：Core 对插件回答做的检查原样运行，任何一条记录被拒都算失败；要线程时子代理文件报出它的线程（类别、启动它的线程、时间），Core 记下的线程和合成数据对得上，不要时回答里没有 `threads`；分叉出来的子代理文件只收录它自己的对话和调用，从上级抄来的记录不进搜索，文件分成几块读时也一样；
- 资源库读取：示例配置里放了令牌、请求头、环境变量值和受信任目录，`env` 和 `http_headers` 的值只作为它们的 `value` 出现，
  令牌和受信任目录不出现；关闭的服务器带 `enabled: false`、禁用工具和超时，停用的技能和插件不列，Codex 插件带来的条目标出来源；
- 资源库修改：改 MCP 服务器和 Hook 后，`config.toml` 的注释、`[hooks.state]` 和其余内容不变，别的 Hook 的组序号不变，没有文件时新建；
  带全部字段的服务器写入后再读一遍和写入的一样，同样内容换个写法不算改动；Core 不会发的请求被拒，错误里没有值；
- 模型与供应商：回答先过一遍照抄 Core 的检查；示例配置里放了请求头、查询参数和带密码、查询串的地址，回答里只有名字，带凭据的地址不给；加、改、删供应商和换模型、供应商后 `config.toml` 的注释和其余内容逐字不变，改完再读一遍能看到改动；合成密钥 `test-key-not-real` 写进、留着、清掉后读回的 `keySet` 对得上，它不出现在任何回答和错误里；Codex 存不下的修改被拒；清单声明的每种修改都有处理；用 OpenAI 自己的接口时列出快照里的模型、推理强度和速度，回答过一遍照抄 Core 的模型检查，换推理强度、速度和带着它们换模型后 `config.toml` 的注释和其余内容逐字不变；请求头按给了值、没给值、没列出三种情况写进、留着、删掉，名字不分大小写，读回来对得上；
- 探测：用本机回环地址上的测试服务器，核对获取模型的请求行、密钥、请求头和查询参数，列出的模型去重并跳过不合规则的；测试连接发的请求体；401、403、404、429、400、500、302 和不是 JSON 的回答各归到对应分类，只带合规则的错误代码，回答里没有密钥和服务器消息，重定向不跟随；超出大小、端口关闭；没有密钥和 Codex 发不出的请求什么都不发；Core 不会发的请求被拒；
- 模型清单：快照的模型顺序和字段；比快照新的 `models_cache.json` 优先，旧的、坏的缓存退回快照。

Codex 改了会话文件或配置格式时，用本机的真实数据再跑一次（只输出计数，不输出路径、名称或内容）：

```bash
cd backend && CODEX_DIR=~/.codex cargo test real_ -- --ignored --nocapture
```

`CODEX_DIR` 只给会话文件的测试用；配置的测试和 Codex 一样读 `CODEX_HOME`，没设时读 `~/.codex`。它另外核对：令牌和请求头的值不出现在回答里，
环境变量的值没有被当成变量名，受信任目录只可能出现在命令、参数和地址里。

输出 `dist/codex-<版本>-<平台>.zip` 和它们的 SHA-256。每个包带 `bin/backend`（Windows 是 `bin/backend.exe`）和列出后端所用 crate
许可证的 `THIRD_PARTY_LICENSES.txt`；只在测试里用到的 crate 不列入。没带许可证文件的 Apache-2.0 crate（插件 SDK）
附 `shared/scripts/licenses/Apache-2.0.txt` 的全文。

## 功能矩阵

插件各项能力在 macOS 和 Windows 上的实现与验收状态见 [docs/feature-matrix.md](docs/feature-matrix.md)。

## 许可

[MIT](LICENSE)。Codex 是 OpenAI 的产品，本插件与 OpenAI 无关，只调用用户自己安装的 CLI。

Codex 图标（`icons/codex.svg` 和深色主题用的 `icons/codex-dark.svg`）取自 [lobe-icons](https://github.com/lobehub/lobe-icons)
（MIT，`@lobehub/icons-static-svg` 1.106.0），只把颜色写成属性，分黑白两版；许可证随包放在 `icons/LICENSE.txt`。

Lithe Store 列表用的图标是 `assets/codex-store.svg`：同一个 Codex 标志，填成蓝色（`#3941FF`，取 lobe-icons 彩色版渐变的深端，宿主只画纯色填充），放在白色圆角底上
（`>_` 是镂空的；有白底时深浅主题下都清楚）；它不在插件包里，许可证见 `assets/LICENSE.txt`。
