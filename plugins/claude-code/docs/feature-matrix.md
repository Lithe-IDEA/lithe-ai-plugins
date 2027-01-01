# 功能矩阵

本页记录 Claude Code 插件自己的跨平台功能状态。Lithe 主仓库的功能矩阵（`shared/platform-feature-matrix/`）
只记录宿主能力，不收录插件能力（[1lck/Lithe-IDEA#1915](https://github.com/1lck/Lithe-IDEA/pull/1915)）。
插件能力的状态、证据和验证方法在这里维护，改动插件行为的 PR 同时更新本页。

第一个发布版本是 0.0.1。发布前的开发构建依次编号为 0.1.0–0.6.0，都没有发布；下面的验证记录保留当时的编号，0.6.0 与 0.0.1 只差版本号。

## 状态取值

沿用主仓库功能矩阵的取值：

| 字段 | 取值 |
| --- | --- |
| 实现 | `implemented` 已实现；`partial` 部分实现；`missing` 未实现；`not-applicable` 该平台不适用 |
| 验证 | `verified` 已按“验证方法”完整验收；`pending` 尚未完整验收；`not-applicable` 无需验收 |

只有按“验证方法”完整走过一遍，并写明日期、插件版本和宿主版本，才能标 `verified`。
自动化测试的结果写在“最近验证”里，不能代替验收。

## 总览

| ID | 能力 | macOS | Windows | 最近验证 |
| --- | --- | --- | --- | --- |
| `claude-turn-interaction` | Core 下一轮队列、停止暂停和 AskUserQuestion 结构化问答；不支持立即补充 | implemented / pending | implemented / pending | 2026-11-30 本地 Core / SDK 工作区：协议翻译定向 13 项通过，含问题选项原始标签、toolUseID 与取消；SDK 已固定到 Core a38b3fc（#239）；Lithe 原生流程尚未验收 |
| `claude-native-session` | 原生会话：在 Agent 工具窗口里对话、流式回答、工具调用、计划、权限、用量、额度、取消、继续、切换模型、推理强度和模式，提示带文件、文件夹和图片 | implemented / pending | implemented / pending | 2026-11-29 提示带附件的后端测试通过：图片块按 Messages API 的 base64 格式写，超出限制的图片缩小后再发，文件和文件夹以链接写进正文；还没有用真实 CLI 发过附件（插件 0.5.0）；2026-11-28 macOS 本地后端测试通过，并用 Claude Code 2.1.332 核对了命令行、权限往返和额度格式（插件 0.1.0），以及模型、推理强度和模式的控制请求（插件 0.3.0），`set_permission_mode` 接受 `auto` 和 `dontAsk`（插件 0.4.0）；还没有在 Lithe 里运行过 |
| `claude-cli-install` | 找不到 `claude` 时从插件管理用 npm 安装，装好的 `claude` 能被找到 | implemented / pending | missing / not-applicable | 2026-11-28 清单通过 #217 Core 的校验（插件 0.2.0）；还没有在 Lithe 里安装过 |
| `claude-terminal` | 在 Lithe 终端里运行 `claude`、`claude update`，用 `claude --resume <会话 ID>` 继续已记录的会话 | implemented / pending | implemented / pending | 2026-12-04 带 `terminal.resumeArguments` 的清单通过 Core `53649830` 的校验（未发布工作区）；2026-11-28 清单通过 Core 校验（插件 0.1.0）；还没有在 Lithe 里运行过 |
| `claude-latest-version` | AI 管理窗口的 Agent 页问 Claude Code CLI 的最新版本（按 Claude Code 自己的更新来源，走用户的代理和 `NODE_EXTRA_CA_CERTS`），给出发布说明；清单带安装说明页 `install.url` | implemented / pending | implemented / pending | 2026-12-04 macOS 本地后端测试通过（未发布工作区，固定 Core `78e2c8d2`，含 #268）；桌面端还没发布，没有在 Lithe 里运行过 |
| `claude-session-records` | 会话文件交给 Lithe 统计用量、列出历史、全文搜索，Lithe 要线程时报出子代理线程，要提示范围时报出每次调用这一轮提示所在的行；每次调用报工具调用次数和用途（`main`、`subagent`），回复写到一半被用户停止的报为已取消 | implemented / pending | implemented / pending | 2026-12-05 用途：macOS 用本机 823 个真实会话文件经 Core `b6957ad6` 的会话缓存读取，0 个失败（未发布工作区）；2026-12-05 macOS 用本机 814 个真实会话文件经 Core `b6957ad6` 的会话缓存读取，0 个失败，177725 次调用里 175338 次有工具调用、25 次已取消（未发布工作区）；2026-12-04 macOS 用本机 830 个真实会话文件经 Core `485e3fba`（含 #276）的会话缓存读取并要提示范围，0 个失败，180125 次调用里 172830 次带提示范围（未发布工作区）；2026-12-04 macOS 用本机 824 个真实会话文件经 Core `53649830` 的会话缓存读取，0 个失败，记下 347 个子代理线程（未发布工作区）；2026-11-28 macOS 用本机 756 个真实会话文件经 Core 会话缓存读取，0 个失败（插件 0.1.0）；当时 Agent Hub（已退役）的宿主端到端测试装上插件 0.2.0 的包，用量页的数字和会话一致；原生窗口和 Windows 未验收 |
| `claude-agent-library` | Lithe 的 Agent 资源库读到 Claude Code 的 MCP 服务器、Hooks、子代理、斜杠命令、规则、环境变量和 Claude Code 插件带来的技能，用户要求时把资源库的 MCP 服务器、Hook、文档和环境变量写进 Claude Code 的配置 | implemented / pending | implemented / pending | 2026-12-04 清单的 `configuration.subagents`、`commands`、`rules` 通过 Core `b6957ad6`（含 #273）的清单校验，后端测试核对三类文档的读取、整份写入和保留其余 front matter 键，`settings.json` 的 `env` 连值读写（未发布工作区）；2026-12-04 清单的 `configuration.mcpServers`（stdio、http、sse；`environment`、`headers`）通过 Core `485e3fba` 的清单校验，服务器的变量和请求头连值读写，本机真实配置核对值只作为 `value` 出现（未发布工作区）；2026-12-04 清单的 `configuration.hooks` 通过 Core `485e3fba`（含 #272 和 #279）的清单校验，声明的事件都在 `hookEvents` 里（未发布工作区）；2026-11-29 macOS 本地后端测试通过，并用本机真实配置核对没有输出任何值、原样改写逐字节不变（插件 0.6.0）；宿主的资源库界面还没合入，没有在 Lithe 里运行过 |
| `claude-providers` | Lithe 的 AI 管理窗口读到 Claude Code 的模型、推理强度、速度、`/model` 菜单、当前供应商、内置供应商和 `ANTHROPIC_BASE_URL` 自定义接口、登录账号，用 Anthropic 自己的接口时列出别名、订阅带来的额外模型和用户的菜单行，用户要求时换模型、推理强度、速度和菜单里的模型；全局供应商激活的模型写进 `modelPicker`（`via Lithe` 行，用户自己的菜单行不覆盖），切回 Anthropic 自己的接口时删掉 Lithe 写的菜单；Lithe 记保存的供应商列表，切换时写 `env` 的地址、密钥和模型，密钥存进本插件的系统凭据、只写不读回；加供应商时有 Anthropic Messages 协议预设，用户要求时列出供应商的模型或试连接 | implemented / pending | implemented / pending | 2026-12-05 协议预设和探测的 macOS 本地后端测试通过（未发布工作区，含 Core #266），探测只对本机测试服务器跑过；2026-12-04 macOS 本地后端测试通过（未发布工作区，固定 Core `53649830`）；本机 `.claude.json` 只读核对：缓存 1 行额外模型，和内置阵容同一个模型，不另列；列出模型和换推理强度、速度、菜单的桌面端还没发布，没有在 Lithe 里运行过 |
| `claude-usage-features` | 清单声明的用量功能：用户可以在 Lithe 的用量页给 Claude Code 的模型设自己的价格（`customPrices`），给它的额度窗口设提醒（`rateLimitAlerts`）；不提供当场读取额度和汇率的后端函数 | implemented / pending | implemented / pending | 2026-12-05 清单的 `usage` 通过 Core `b6957ad6`（含 #267）的清单校验，空的 `usage` 被拒（未发布工作区）；桌面端的价格和提醒界面还没合入，没有在 Lithe 里运行过 |

## claude-native-session

**能力**：Agent 工具窗口选择 Claude Code 时，Core 用 `claude.launch` 给出的命令行启动用户安装的 `claude`，后端在两边翻译 stream-json：

- 回答和思考按 `--include-partial-messages` 的流式事件显示，随后整条消息不重复显示；
- 工具调用带标题、类别（读、改、执行、搜索、取网页、思考）、文件位置、`Edit`/`Write`/`MultiEdit` 的改动和输出末尾 64 KiB；`TodoWrite` 显示为计划；
- `can_use_tool` 请求变成 Lithe 的权限请求，选项是允许、拒绝，CLI 给出建议时还有“总是允许”；其中 `AskUserQuestion` 转成结构化问题，支持选项、多选、补充文字与取消，回答保留原始问题、选项标签和 `toolUseID`；
- 每轮结束上报 Token 用量和结束原因（完成、取消、出错、达到轮数或预算上限）；`rate_limit_event` 上报额度窗口；
- 取消发送 `interrupt`；继续以前的会话加 `--resume <会话 ID>`；子代理的消息不显示；
- `initialize` 的回答列出模型和推理强度、`get_settings` 读当前生效的值，上报为会话设置（`configOptions` 的 `model`、`thoughtLevel`、`mode`）；
  用户的修改用 `set_model`、`apply_flag_settings`（`effortLevel`）、`set_permission_mode` 发给 CLI，改动被回答后再读回上报，CLI 拒绝时提示并显示仍在生效的值。

**证据**：

- `plugin.json`：`agents[].native.function` 为 `claude.launch`，权限 `agents.native`。
- `backend/src/launch.rs`：`launches_the_declared_tool_in_stream_json`、`resumes_only_a_session_id`。
- `backend/src/translate.rs`：`streamed_text_is_joined_and_not_repeated_by_the_whole_message`、`tool_calls_carry_title_kind_location_diff_and_output`、
  `permissions_are_asked_answered_and_denied_when_unseen`、`the_result_reports_usage_and_how_the_turn_ended`、
  `rate_limits_report_every_window_seen`、`unified_windows_report_all_windows_in_one_event`、`todo_write_is_the_plan`、
  `settings_are_read_after_initialize_and_a_pick_is_read_back`、`a_pick_not_offered_or_refused_shows_the_settings_in_force`；
  `backend/src/settings.rs`：`the_models_keep_their_efforts_from_least_to_most`、`the_event_names_the_model_effort_and_mode_in_force`、
  `values_in_force_but_not_offered_are_shown_and_can_be_left`。
- `backend/src/main.rs`：`a_native_session_translates_both_ways` 用进程内管道模拟 Core 走一次完整会话（开始、提示词、权限请求、允许、本轮结束、
  列出模型并上报设置、用户改推理强度后发给 CLI 并读回、退出）。
- 2026-11-28 用 Claude Code 2.1.332 实际运行同一套参数，核对了 `can_use_tool` 的字段、Lithe 的允许回答被 CLI 接受、
  额度改为 `unifiedWindows` 一次给出所有窗口（插件已按新格式解析），只记录了字段名，没有记录内容。
- 2026-11-28 用 Claude Code 2.1.332 不发提示词（不调用模型）地发控制请求：`initialize` 列出 5 个模型，每个都支持 low 到 max 的推理强度，
  当前权限模式在 `current_permission_mode`；`get_settings` 的 `applied` 给出解析后的模型 ID 和推理强度；`set_model`、`apply_flag_settings`、
  `set_permission_mode` 都被接受。回答不按发出顺序到达；不认识的模型和模式被拒绝，不认识的推理强度却被静默接受，所以后端只发列出过的值。
  只输出了模型 ID、推理强度和模式，没有输出账号和 `effective` 的内容。

**依赖的宿主能力**：Agent 能力（API-45）的原生会话（`agents` 0、`agents.native`），
在 [1lck/Lithe-IDEA#2492](https://github.com/1lck/Lithe-IDEA/pull/2492)（固定的 Core 包含 [Lithe-core-rust#216](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/216) 和 [#217](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/217)）里，还没有桌面端版本包含。
会话设置（`configOptions` 事件、`didSetConfigOption` 通知，`agents` 0 内的补充）需要 [Lithe-core-rust#220](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/220)。

**最近验证**：2026-11-28，macOS（Apple Silicon），插件 0.1.0。`cargo test --locked` 通过，`cargo clippy --all-targets -- -D warnings` 无警告，
`node scripts/package.mjs --platforms darwin` 和 `scripts/package/*.test.mjs` 通过，Lithe Store 的 `checkManifest` 通过。
还没有装进 Lithe 运行，也没有在 Windows 上运行。

**验证方法**（macOS 和 Windows 各一遍）：

1. 用包含 #2492 的桌面端安装插件包，本机已装好并登录 Claude Code。
2. 在 Agent 工具窗口选择 Claude Code，让它读一个文件、改一个文件、运行一条命令：回答逐字出现；每次工具调用先弹权限，允许后显示改动或输出；
   拒绝后 Claude Code 说明用户拒绝了。
3. 让它列计划：计划显示成清单并随进度更新。中途取消一轮：本轮标为取消，可以接着发下一条。
4. 本轮结束后用量和额度显示的数字和 CLI 的 `/cost`、`/status` 一致。
   在模型菜单里换一个模型、拖动推理强度、切到计划模式：下一条提示词用新的设置（计划模式下只给计划、不改文件），CLI 的 `/status` 能看到同样的模型。
5. 关闭窗口再从历史里继续这个会话：对话接得上。
6. 中英文、浅色和深色外观下都看一遍；Lithe 的日志里只有类别代码，没有对话内容。安装目录的文件不变。

## claude-turn-interaction

**能力**：会话声明 `steering: false`、`questions: true`。现有公开 stream-json 接口没有本次可使用的当前轮次补充能力，因此宿主不提供立即补充；用户可以使用 Core 的下一轮队列。停止仍发送 `interrupt`，Core 等待真实结束并暂停剩余队列。

`AskUserQuestion` 的题目和选项转成不透明 ID，回答映射成以原始问题为键的 `updatedInput.answers`；多选保留原始标签并按 CLI 格式连接，附带 `toolUseID`，取消返回 deny。写入成功才移除待回答请求，失败可以重试。

**证据**：`backend/src/session.rs` 接收 SDK 的问答；`backend/src/translate.rs` 的
`structured_questions_return_labels_in_updated_input_and_can_be_cancelled` 覆盖题目、多选、文字、原始标签、`toolUseID` 和取消。

**依赖与最近验证**：2026-11-30，macOS，当前未发布工作区。本地 Core / SDK 的协议翻译定向测试 13 项通过；2026-12-01 使用固定的远端 SDK 再次运行同一范围，13 项通过。依赖 API-45 的 `agents` 0 内交互扩展；SDK 与测试依赖已固定到 [`a38b3fc3867a85cb9aa27fb53bcd0541708db497`](https://github.com/Lithe-IDEA/Lithe-core-rust/commit/a38b3fc3867a85cb9aa27fb53bcd0541708db497)（[Core PR #239](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/239)，当时尚未合入；它已合入 Core main，现在固定的提交见 README 的“兼容性”）。需要配套的宿主交互改动与该 Core 修订；现有稳定宿主不能交付此扩展，本次不发布插件。没有在 Lithe 原生窗口或 Windows 上验收，状态保持 `pending`。

**日志接线**：回答写入成功由 SDK 报告交付，处理失败由 SDK 记录一次，Core 保留问题；主动取消不记错误。高频输出继续不记录成功，日志不带问题、答案或 CLI 消息正文。

**验证方法**（macOS 和 Windows 各一遍）：

1. 运行任务时只显示下一轮排队；排入两项，正常完成后按顺序执行，停止后保留暂停，删除或显式继续生效。
2. 触发 `AskUserQuestion`，分别回答单选、多选、补充文字并取消一批问题；CLI 收到原始题目与标签，成功后表单消失。
3. 制造回答写入失败，原表单与答案保留且可以重试；轮次结束后旧答案不能作用于下一轮。
4. 检查中英文与明暗主题、插件日志的唯一终态和隐私边界，完整流程前后插件安装目录的哈希一致。

## claude-terminal

**能力**：Agent 工具窗口的“在终端中打开”在 Lithe 终端里运行 `claude`；“更新”运行 `claude update`。Core 用 `toolDefinitions` 找到用户安装的 `claude`
（`~/.local`、Homebrew、`/usr/local` 或 `PATH`），版本按 `X.Y.Z (Claude Code)` 识别。
在终端里继续一个已记录的会话时，Core 按清单的 `terminal.resumeArguments`（`["--resume", "${sessionID}"]`）运行 `claude --resume <会话 ID>`。

**证据**：`plugin.json` 的 `agents[].terminal`、`agents[].update`、`toolDefinitions`；`the_manifest_passes_cores_validation` 交给 Core 的清单校验，
并确认没有 `${sessionID}` 的 `resumeArguments` 被拒。2026-12-04 核对 Claude Code 2.1.335 的 `claude --help`：`-r, --resume` 带会话 ID 时继续那个会话。

**依赖的宿主能力**：Agent 能力（API-45）的终端会话（`agents.run`）和工具定义（`toolDefinitions` 0），同上；继续已记录的会话要 `agents` 0 内的补充 `terminal.resumeArguments`
（[Lithe-core-rust#262](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/262)），还没有发布的桌面端包含它。

**最近验证**：同 `claude-native-session`。

**验证方法**（macOS 和 Windows 各一遍）：

1. 在 **设置 → 工具** 里能看到 Claude Code 和它的版本；没装时提示安装。
2. 在终端中打开：Lithe 的终端里出现 Claude Code 的界面，工作目录是当前项目。
3. 点“更新”：终端里运行 `claude update`，结束后版本号刷新。
4. 用包含 #262 的桌面端，在历史里选一个 Claude Code 会话在终端中继续：终端里运行 `claude --resume <会话 ID>`，接着那个会话的对话。

## claude-cli-install

**能力**：`commandInstallers` 声明安装 `claude` 的方式，工具是插件自己定义的 `npm`：

- 默认位置：`npm install --global @anthropic-ai/claude-code`，装好后用 `npm prefix --global` 加 `bin` 找到命令；
- Lithe 管理的目录：`npm install --global --prefix <目录> @anthropic-ai/claude-code`，命令在 `<目录>/bin`，卸载插件时一起删除；
- 两种都会联网，用户在插件管理里看到完整命令行、会联网和安装位置并确认后才运行。

Agent 工具窗口找不到 `claude` 时提示并打开插件管理里的本插件，Claude Code 的 Agent 卡片上显示缺少的命令和“安装”。
工具定义多了 npm 的入口布局 `lib/node_modules/@anthropic-ai/claude-code/bin/claude.exe`（2026-11-28 核对 npm 上 2.1.332 的 `bin`），
nvm 或任意 npm 前缀下装的 `claude` 都能认出安装位置；原生安装的 `~/.local/bin/claude` 照旧按 `~/.local` 找到。

**证据**：`plugin.json` 的 `commandInstallers`、`requires.commandInstallers`、权限 `commands.install`；
`the_manifest_passes_cores_validation` 核对安装的命令就是 Agent 工具的命令、npm 入口是这个工具的布局，并交给 #217 Core 的清单校验。
宿主一侧在 #2492 里有测试：受管目录里装好的命令行工具能被解析，缺少时 Agent 窗口打开插件管理的对应插件。

**依赖的宿主能力**：命令安装（`commandInstallers` 0 内为 Agent 命令行工具的补充，
[Lithe-core-rust#217](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/217)）和 #2492 的桌面端。

**Windows**：npm 在 Windows 上把命令放在前缀目录本身（`claude.cmd`），没有 `bin`，安装方式的目录只能写一个，
所以 `npm` 的布局只声明 macOS 和 Linux，Windows 上不提供安装，仍需用户自己安装。

**最近验证**：2026-11-28，macOS（Apple Silicon），插件 0.2.0。`cargo test --locked`、`cargo clippy --all-targets -- -D warnings` 通过。
还没有装进 Lithe 安装过。

**验证方法**（macOS）：

1. 在没有 `claude` 的环境（或把它移出 `PATH`）里用包含 #2492 的桌面端安装插件包。
2. Agent 工具窗口选择 Claude Code 开始会话：提示找不到命令行工具，点“打开插件管理”到本插件的功能页，卡片显示缺少 `claude` 和“安装”。
3. 选 Lithe 管理的目录安装：确认框里有完整命令行、会联网和目录；装完卡片不再显示缺少，Agent 会话能开始，**设置 → 工具** 里有版本。
4. 卸载插件后，受管目录被删除。

## claude-session-records

**能力**：用户在 **设置 → AI → Agent** 打开“读取会话文件”后，Core 读取 `${env:CLAUDE_CONFIG_DIR}/projects` 和 `~/.claude/projects` 下的 `**/*.jsonl`，
按整行分块交给 `claude.sessions.scan`：

- 每次模型调用：模型、输入、输出、缓存读取、5 分钟和 1 小时缓存写入；同一请求写了多行时只算一次；
- 会话：标题（依次取 `/rename` 起的名字、自动生成的标题、第一句提示词，起过名字后生成的标题不再替换它）、
  工作目录（中途换过目录时取和项目目录对应的那个）、CLI 版本、开始和最后活动时间；
- 子代理文件（`subagents/agent-*.jsonl`）里的调用归到所在会话，带子代理 ID；
- Core 传 `threads: true` 时另报子代理线程：子代理文件给出线程 ID（`agentId`）、开始和最后改动的时间、标题（第一句回答之前的提示词，即启动它的 `Agent` 调用的 `prompt`；
  从上下文分叉的子代理没有，不给）；启动它的调用的结果行（`toolUseResult.agentId`）给出类别（`toolUseResult.agentType`，没有时取那次 `Agent`/`Task` 调用的
  `subagent_type`，都没有时不给），这行在子代理文件里时，它的 `agentId` 是新线程的上级。等结果的调用最多记 64 个，满了先丢最早的。不传时回答里没有 `threads`；
- 搜索用的文本片段；CLI 自己生成的消息不算。

`claude.sessions.read` 按 Core 记下的位置读回标题或消息，给历史列表和继续对话用。

另外两个来源是 CLI 自己不看的位置，里面的会话只能查看：

- `elsewhere`（根是用户目录）：`.claude?*/projects`，以及 `Library/Application Support`、`.config`、`AppData/Roaming`、`AppData/Local` 下名字带 `Claude` 或 `claude` 的文件夹里的
  `local-agent-mode-sessions/<账号>/<组织>/<会话>/.claude/projects`（Claude Desktop 的 Cowork 会话）；
- `packaged`（根是 `%LOCALAPPDATA%\Packages`）：以 MSIX 安装的 Claude Desktop。单独一个来源，是因为从用户目录算起，子代理文件会超过宿主最多进入的 16 层。

宿主对每个来源只用第一个能解析的根目录，所以各系统的位置写在 `include` 里。`include` 不用花括号和方括号：宿主遇到它们会进入根目录下的所有文件夹。

Cowork 会话的 `cwd` 是沙盒里的空目录，工作目录和标题取自桌面端的 `local_*.json`；没选文件夹时不报工作目录。继续这些会话时 `claude.launch` 回答 `claude.launch.readOnlySession`。

历史里的 `tool_result` 作为工具输出展示，支持字符串和文本块，不当作用户提问或标题，也不读取图片数据。

Core 传 `toolCalls: true` 时（历史分页），`tool_use` 和 `tool_result` 带上实时 `toolCall` 的字段：调用与结果共用 `toolCallID`，类别、标题、文件位置和失败状态由实时翻译的同一份代码（`tool_use_details`、`tool_result_details`）算出，`TodoWrite` 不作为工具出现，所以历史轮次和当时实时看到的一样。没传时保持原来的结果形状。

2026-11-30，macOS，本地未发布源码的 `records::tests` 9 项通过，覆盖工具结果、标题与提示词的区分。双向历史分页和显示旧消息后继续原会话需要配套的 Core 与桌面端改动；尚未固定包含这些改动的发布版本，原生窗口和 Windows 验收保持 `pending`。单条历史文本仍受 256 KiB 上限限制。

**证据**：

- `plugin.json` 的 `sessionSources`，权限 `agents.sessions.read`。
- 会话来源声明 `parserVersion: 1`。支持此字段的宿主会在版本变化时重扫历史文件。旧宿主会拒绝含该字段的清单，插件须在支持它的宿主发布后再发布。
- `backend/src/records.rs`：`scans_sessions_calls_and_spans`、`a_subagent_file_adds_calls_to_its_session_as_a_thread`、`reads_titles_and_messages`、`tool_calls_carry_the_live_details_when_asked`、
  `the_users_name_outranks_the_generated_title_across_chunks`、`the_working_directory_is_the_files_project`、
  `the_state_stays_within_cores_limit`、`refuses_other_sources_and_skips_bad_lines`、`the_session_file_names_the_kind_of_each_subagent`、
  `a_subagent_file_describes_its_thread_and_the_agents_it_started`、`the_state_waits_for_a_bounded_number_of_agent_calls`；`backend/src/usage.rs` 的缓存写入拆分。
- `backend/src/elsewhere.rs`：`the_declared_sources_select_every_place`（用 Core 的发现代码核对清单里的模式，含子代理文件，不选其他应用和 CLI 自己的目录）、
  `a_cowork_session_has_the_folder_and_title_of_desktops_record`、`only_sessions_the_cli_cannot_find_are_elsewhere`；`backend/src/launch.rs` 的 `a_session_kept_elsewhere_is_not_resumed`；
  `backend/src/core_cache.rs` 的 `a_cowork_session_belongs_to_the_folder_the_user_chose`。Windows、Linux 的位置只有这些测试，没有在真实安装上核对。
- `backend/src/core_cache.rs`：`cores_cache_accepts_every_record` 经 Core 自己的会话缓存（`lithe-agent-sessions`）同步示例文件，
  Core 对插件回答的检查原样运行，并核对 Core 记下的子代理线程（类别、时间）和读回的标题；`real_sessions_pass_cores_checks`（默认忽略）对本机真实会话做同样的同步，只输出计数和错误码。
- 2026-11-28 在 macOS 上对本机 `~/.claude/projects` 运行 `real_sessions_pass_cores_checks`：756 个文件全部读入，0 个失败，0 行跳过；
  473 个会话中 435 个有工作目录（全部是会话文件所在项目的目录）、427 个有标题、435 个有 CLI 版本；
  156790 次调用中 156572 次有模型、22708 次来自子代理。
- 2026-12-04 未发布工作区（Core `53649830`）再运行一次：824 个文件全部读入，0 个失败，0 行跳过；485 个会话，176249 次调用（29947 次来自子代理）；
  Core 记下 347 个子代理线程，253 个有类别，320 个有标题，1 个有上级。没有类别的是调用时没指定 `subagent_type`（用 CLI 默认类型）和由 Skill 工具运行的子代理：
  同一批文件里 431 次 `Agent` 调用有 111 次没指定 `subagent_type`，342 条带 `toolUseResult.agentId` 的结果行只有 1 条带 `agentType`。
- 2026-12-05 未发布工作区（Core `b6957ad6`）再运行一次，并统计工具调用和已取消：814 个文件全部读入，0 个失败；177725 次调用里 175338 次报了工具调用（其余是一轮结束时不再调用工具的回复），25 次已取消。
  只有紧跟在没有 `stop_reason` 的回复后面的“[Request interrupted by user]”算已取消（回复写到一半被停止）；在请求排队或工具运行时停止的，前一条回复已经写完，不算。
  `records.rs` 的 `counts_the_tool_calls_each_reply_asks_for_across_its_lines_and_chunks` 和 `a_reply_the_user_stopped_while_it_was_written_is_cancelled` 覆盖这两项。

**依赖的宿主能力**：Agent 能力（API-45）的会话记录（`sessionSources`、`agents.sessions.read`），同上；子代理线程要 `agents` 0 内的补充 `threads`
（[Lithe-core-rust#262](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/262)），每次调用这一轮提示的位置要 `agents` 0 内的补充 `promptRanges`
（[Lithe-core-rust#276](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/276)），还没有发布的桌面端包含它们。

**最近验证**：同 `claude-native-session`，另加上面的真实会话同步。宿主端到端测试（Agent Hub 已退役，这个测试随它删除，下面是当时的记录）：Agent Hub 仓库的 `node scripts/e2e-host.mjs` 按它的 `lithe-host.json` 取桌面端 f26ae47c3（[1lck/Lithe-IDEA#2492](https://github.com/1lck/Lithe-IDEA/pull/2492)，Core b801e8f），把 Agent Hub 0.1.0、Claude Code 0.2.0、Codex 0.3.0 的 macOS 包装进 Lithe 的无头窗口和真实 Core，在隔离的 `CLAUDE_CONFIG_DIR` 里写一份会话，由本插件的 `claude.sessions.scan` 解析；Agent Hub 用量页上 `claude-opus-5-5` 的调用、输入、输出、缓存读写和缓存命中率与会话里的数字一致，Claude Code 不出现在额度页（会话里没有额度），结束时插件包逐字节不变。这是无头窗口里的自动化测试，不算验收。

**验证方法**（macOS 和 Windows 各一遍）：

1. 打开“读取会话文件”，等 Lithe 读完。
2. Agent 工具窗口的历史列出最近的 Claude Code 会话，标题和 CLI 里 `/resume` 看到的一致；搜索一句说过的话能找到对应会话。
   打开长会话双向滚动，工具输出与问答按记录顺序显示；从历史恢复后先显示旧消息，再沿原会话继续提问，重复恢复不新开会话。
3. Lithe 的 AI 管理窗口里，用量页按日、按模型的调用次数和 Token 与 Claude Code 的统计对得上；有子代理的会话，子代理的调用也算在内。
4. 用包含 #262 的桌面端打开一个用过子代理的会话：子代理线程列出来，类别、标题（给它的任务）和 Claude Code 里看到的一致。
5. 关掉“读取会话文件”后，历史和用量里不再有 Claude Code 的记录。

## claude-agent-library

**能力**：清单的 `agents[].configuration` 声明 Claude Code 的指令文件（`CLAUDE.md`）、用户技能目录（`skills`）和两个配置文件：
`state`（`.claude.json`）和 `settings`（`settings.json`）。设置了 `CLAUDE_CONFIG_DIR` 时都在它下面；没设时 `CLAUDE.md`、`skills`
和 `settings.json` 在 `~/.claude` 下，`.claude.json` 在用户目录下。指令和技能由 Core 读写；两个配置文件由后端按 Claude Code 2.1.332 的格式解析和修改：

- `claude.configuration.read`：`.claude.json` 顶层 `mcpServers` 里的 stdio、HTTP 和 SSE 服务器（WebSocket、IDE 和 SDK 的服务器不列），
  环境变量和请求头连同值（Core 存不下的值只给名字）；`settings.json` 的 `hooks` 里的命令 Hook，按 Claude Code 的 34 个事件（`hookEvents`）；
  `enabledPlugins` 打开、在 `plugins/installed_plugins.json` 里装在用户范围的 Claude Code 插件带来的服务器、Hook 和技能，
  标为 `origin: agent`，`provider` 是插件的显示名；`targets` 说明 MCP 服务器写进 `state`、Hook 写进 `settings`，
  `disableAllHooks: true` 或 `settings.json` 解析不了时 Hook 只显示（后者连同插件都不列）；
- `claude.configuration.edit`：在 Core 的暂存副本上加入或删除一个 MCP 服务器或 Hook，同名服务器就地改写成 `claude mcp add` 写的样子，
  环境变量和请求头连同值换成资源库给的；新的 Hook 作为新的一组加在这个事件已有的组后面；其余内容、键的顺序、缩进、文件末尾有没有换行和每个数字的写法都不变；
- 账号、邮箱、`projects` 的项目历史都不输出；MCP 服务器的环境变量和请求头的值只在回答的 `value` 里交给 Core，不进日志和错误；不打开 `.credentials.json`，不读钥匙串。
- 清单的 `configuration.mcpServers` 声明 Claude Code 连 stdio、http、sse，保存 `environment` 和 `headers`（[Lithe-core-rust#264](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/264)）：Core 把带变量的服务器连值交给 `claude.configuration.edit`，用读回的值核对是否已写入，并能把服务器连值导入资源库；Claude Code 没有服务器开关，资源库关掉服务器时 Core 从 Claude Code 里取出它。
- 清单的 `configuration.subagents`、`commands`、`rules`（[Lithe-core-rust#273](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/273)）声明 `agents`、`commands`、`rules` 三个目录（`$CLAUDE_CONFIG_DIR` 下或 `~/.claude/` 下）、扩展名 `md` 和各自保存的字段；`claude.configuration.read` 读 Core 列出的文件，`claude.configuration.edit` 把整份文档写进暂存副本，只改名字、说明、资源库字段和正文。`read` 的 `targets.environment` 是 `settings`：资源库的环境变量连值写进 `settings.json` 的 `env`，读回时连值报告，Core 用值判断是否已写入。
- 清单的 `configuration.hooks` 声明资源库通用 Hook 事件在 Claude Code 里的叫法：`turn-end` 是 `Stop`，`after-tool`、`before-tool` 是 `PostToolUse`、`PreToolUse`（`shell` 匹配 `Bash`，`edit` 匹配 `Edit|Write`），`prompt-submit` 是 `UserPromptSubmit`，`session-start` 是 `SessionStart`（五种开始方式同名）。Core 按声明把通用事件翻译成 Claude Code 的写法再交给 `claude.configuration.edit`，读回时把符合声明的 Hook 标成通用事件；后端代码不变。依据是 Claude Code 的 Hook 文档（`code.claude.com/docs/en/hooks`：`SessionStart` 的匹配值是 `startup`、`resume`、`clear`、`compact`、`fork`，改文件的例子用 `Edit|Write`）。

**证据**：

- `plugin.json` 的 `agents[].configuration`，权限 `agents.configuration`；`the_manifest_passes_cores_validation` 交给 Core 的清单校验，
  并核对文件 ID 和函数名与代码一致；`configuration.hooks` 声明的每个事件都在后端的 `EVENTS`（`hookEvents`）里，Core 不认识的通用事件过不了校验。
- `backend/src/configuration.rs`：`read_reports_what_claude_code_runs_and_no_value`（示例 `.claude.json` 里放了账号、邮箱、项目历史、
  环境变量和请求头的值，变量和请求头的值只作为 `value` 出现、其余不出现；停用的插件和只为项目装的插件不列，插件带来的条目标出来源；WebSocket 服务器和非命令的 Hook 不列）、
  `a_server_put_writes_its_variables_and_headers_with_their_values`、`a_server_put_with_variables_core_would_not_send_is_refused_without_its_values`、
  `a_value_claude_code_keeps_but_core_does_not_is_reported_by_name`、
  `hooks_are_edited_only_where_claude_code_runs_them`、`a_server_edit_keeps_the_rest_of_the_state_file`（17 位有效数字的数原样写回）、
  `puts_create_the_files_as_the_cli_writes_them`、`hook_edits_keep_the_rest_of_the_settings_and_their_indent`、
  `requests_core_would_not_send_are_refused`、`front_matter_reads_plain_quoted_and_block_scalars`；
  `real_configuration_leaks_no_value`（默认忽略）读本机真实配置，核对账号、密钥不出现在回答里，环境变量和请求头的值只作为 `value` 出现、
  值没被当成变量名、项目目录只出现在命令、参数和地址里，再把两个文件原样改写一遍，和原文件逐字节比较；只输出计数，有差异时只说明位置和字符类别。
- 2026-11-29 在 macOS 上对本机配置运行 `real_configuration_leaks_no_value`：3 个 MCP 服务器、23 个 Hook、0 个技能（本机没有装 Claude Code 插件），
  0 个文件读不了，0 个条目跳过，没有值出现在回答里，`.claude.json` 和 `settings.json` 的原样改写和原文件逐字节相同。

**依赖的宿主能力**：Agent 资源库（`agents` 0 内的补充 `configuration`、`agents.configuration`、`agentLibrary.*`，
[Lithe-core-rust#223](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/223)）和画资源库的桌面端界面；桌面端界面还没合入。通用 Hook 事件（`configuration.hooks`）需要 [Lithe-core-rust#272](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/272) 和画通用事件的桌面端（1lck/Lithe-IDEA#2682），都还没有发布。

**已知限制**：

- 本机没有装过 Claude Code 插件，`installed_plugins.json` 的格式还没有用真实数据核对过。
- 只读写用户范围的配置：项目的 `.mcp.json`、`.claude/settings.json`、`settings.local.json` 和 `.claude.json` 里按项目记的服务器不读，
  管理员下发的设置也不读。
- Claude Code 的服务器值里写 `${VAR}` 时，资源库存的是这段文字本身，不是展开后的值。
- `disableAllHooks: true` 或 `settings.json` 解析不了时，Hook 只显示，不能修改。
- 指令写进 Claude Code 目录下的 `CLAUDE.md`；项目里的 `CLAUDE.md` 和 `CLAUDE.local.md` 不受资源库管理。
- 用户自己写成 `Edit`、`Edit|MultiEdit|Write` 等别的组合的 Hook 读回时不算“修改文件”，按 Claude Code 的原样显示；只有 `Edit|Write` 算。“修改文件”不含 `NotebookEdit`。

**最近验证**：2026-11-29，macOS（Apple Silicon），插件 0.6.0。`cargo test --locked` 通过，`cargo clippy --all-targets -- -D warnings` 无警告，
另加上面的真实配置核对。还没有装进 Lithe 运行，也没有在 Windows 上运行。

**验证方法**（macOS 和 Windows 各一遍）：

1. 用含资源库界面的桌面端安装插件包，允许 `agents.configuration`。用 `claude mcp add --scope user` 加几个 MCP 服务器（其中一个带 `--env`、
   一个 HTTP），`settings.json` 里有几个 Hook，装一个带技能或 MCP 服务器的 Claude Code 插件。
2. 资源库里 Claude Code 的 MCP 服务器和 `claude mcp list` 看到的用户范围服务器一致；带 `env` 的服务器显示变量名，值已保存但不回显。Hook 与 `/hooks` 一致；
   Claude Code 插件带来的条目标出插件名，不能修改。
3. 从资源库给 Claude Code 打开一个 MCP 服务器和一个 Hook：`.claude.json` 和 `settings.json` 里出现它们，其余内容不变，`claude mcp list` 和
   `/hooks` 能看到，新会话里 Hook 会运行。再关掉它们：文件回到原样（空的组和事件被去掉）。
4. 在资源库里改指令、给 Claude Code 链接一个技能：`CLAUDE.md` 和 `skills` 跟着变，Claude Code 新会话里能用。
5. Lithe 的日志里只有类别代码和次数，没有名称、命令、路径或值。安装目录的文件不变。

## claude-providers

**能力**：清单的 `agents[].configuration.providers` 声明 `claude.providers.read`、`claude.providers.edit` 和支持的修改
`addProvider`、`updateProvider`、`removeProvider`、`setProvider`、`setModel`、`setEffort`、`setSpeed`、`setModelMenu`，以及 `listKeptBy: "lithe"`（用户保存的自定义供应商列表由 Core 记），
并声明 `credentials.store` 权限存供应商密钥。按 Claude Code 2.1.333 本机安装的程序和[官方环境变量文档](https://code.claude.com/docs/en/env-vars)：

- `claude.providers.read`：
  - 模型：`settings.json` 的 `env` 块里有 `ANTHROPIC_MODEL` 时用它（来源 `environment`，它盖过 `model`），否则用顶层 `model`（来源 `user`），都没有时不回答；
  - 当前供应商：`env` 块里按 `CLAUDE_CODE_USE_BEDROCK`、`_FOUNDRY`、`_ANTHROPIC_AWS`、`_ANTHROPIC_GOOGLE_CLOUD`、`_MANTLE`、`_VERTEX`
    的顺序第一个取值为 `1`、`true`、`yes`、`on` 的变量（来源 `environment`）；都没有时，有 `ANTHROPIC_BASE_URL` 就是自定义接口，否则是 Anthropic 自己的接口（`firstParty`，来源 `default`）；
  - 供应商：7 个内置供应商用 Claude Code 自己的 ID 和显示名，块里有它的接口地址变量（如 `ANTHROPIC_BEDROCK_BASE_URL`）时带上地址；
    `ANTHROPIC_BASE_URL` 是 ID 为 `custom`、名称为 `ANTHROPIC_BASE_URL` 的自定义接口，带地址、`keySet`（`ANTHROPIC_AUTH_TOKEN` 或 `ANTHROPIC_API_KEY` 非空）、
    在用时的模型和 `ANTHROPIC_CUSTOM_HEADERS` 里的请求头名；地址和 Lithe 保存的供应商相同时，Core 显示成那个保存的供应商；
  - 账号：用 Anthropic 自己的接口、`env` 块没配密钥变量也没有 `apiKeyHelper` 时，给出 `.claude.json` 的 `oauthAccount.emailAddress`；`.claude.json` 只读，从不写；
  - `env` 块里没作为地址回答的变量只给名字，进 `environmentNames`；没有配置档；`targets` 的供应商、当前供应商、模型和 `modelMenu` 指向 `settings`，`settings.json` 解析不了时不给；
  - 模型清单（按 Claude Code 2.1.335，插件维护，见 README 的“工作方式”）：用 Anthropic 自己的接口时列出别名 `opus`、`sonnet`、`haiku`、`fable` 和 `modelPicker.options` 里用户的行，
    推理强度 low、medium、high、xhigh（默认 medium），速度 standard，Opus 和 Fable 另有 fast，上下文窗口 1,000,000；用别的供应商时 `models` 为空；
    别名和用户的行之间是订阅带来的额外模型：`.claude.json` 的 `additionalModelOptionsCache` 里 `value` 是模型 ID、没停用、和内置阵容不是同一个模型
    （别名本身、它指向的模型、带 `[1m]` 或日期后缀的写法）的行，给 ID、名字、说明和 `provider: "firstParty"`（契约的模型条目没有来源字段，用它标出来自订阅），
    不给推理强度和速度；和 CLI 2.1.335 的 `/model` 菜单一样，`modelPicker` 替换内置阵容时不列；
  - 推理强度：`env.CLAUDE_CODE_EFFORT_LEVEL`（来源 `environment`），否则 `modelSettings.<规范名>.effortLevel`（来源 `user`），
    旧模型（`LEGACY_EFFORT_MODELS`；较早装的 Claude Code 里 `claude-opus-4-7`、`claude-opus-4-8`、`claude-fable-5` 固定用默认值，除非 `.claude.json` 对应的 `unpin...LaunchEffort` 为 `true`）
    和不是 Claude 模型名的模型再看顶层的 `effortLevel`（来源 `user`，只认 low、medium、high、xhigh），否则列出的模型的默认值（来源 `default`）；
    速度：`env.CLAUDE_CODE_DISABLE_FAST_MODE` 打开时是 standard（来源 `environment`），否则顶层 `fastMode`（来源 `user`），否则 standard（来源 `default`）；
  - `modelMenu`：`modelPicker.replaceBuiltInOptions` 为 `true` 时是有行的模型，否则是列出的全部模型；
  - 预设 `presets` 只有一个协议预设 `anthropic-messages`（名称 Anthropic Messages，不带协议、地址和密钥变量），不列厂商或中转站（[Lithe-core-rust#266](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/266)）；带基础协议名 `wire: "anthropicMessages"`，全局供应商据此匹配（[Lithe-core-rust#355](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/355)）；
- `claude.providers.edit`（在 Core 的暂存副本上改，其余内容、键的顺序和缩进不变；密钥经宿主凭据服务存在本插件命名空间，键名 `provider:<供应商 ID>`）：
  - `addProvider` 有密钥时存凭据，`removeProvider` 删凭据，都不改文件；`updateProvider` 不在用时只改凭据；
  - `setProvider` 到保存的供应商：写 `env.ANTHROPIC_BASE_URL`，存了密钥时写 `env.ANTHROPIC_AUTH_TOKEN`，删掉 `env.ANTHROPIC_API_KEY`，没存密钥时两个密钥变量都删；
    带模型时写进 `env.ANTHROPIC_MODEL`（块里有它时）或 `model`；`env` 块打开了 `CLAUDE_CODE_USE_*` 时拒绝（`claude.providers.cloudProviderOn`）；
  - `updateProvider` 在用时同样写地址、密钥和模型，先改凭据再写文件，写文件失败时把凭据改回原样；
  - `setProvider` 到 `firstParty` 只删 `env.ANTHROPIC_BASE_URL` 和 `env.ANTHROPIC_AUTH_TOKEN`；其他内置供应商拒绝；`setModel` 换顶层 `model`，带推理强度和速度时一起写；
  - `setEffort` 和 CLI 的 `/effort` 一样只写 `modelSettings.<规范名>.effortLevel`，不动顶层的 `effortLevel`（CLI 先读 `modelSettings`，同一个模型不会有两个生效值），规范名不确定时拒绝（`claude.providers.effortNeedsModel`）；`setSpeed` 换成 fast 写 `fastMode: true`，换回 standard 时只在原来是 `true` 时写 `false`；
  - `setModelMenu` 打开 `replaceBuiltInOptions` 并按列出的顺序留下显示的模型的行（没有行的别名和额外模型加一行 `{model, label}`），四个别名和全部额外模型都显示时恢复原样；要藏用户自己写的行时拒绝（`claude.providers.menuRowKept`）；
    修改只拿到 `settings.json`，额外模型用后端内存里最近一次读取的结果（Core 改之前总会先读）；没读过时照样写行，但不撤掉替换；
- `claude.providers.probe`（`probes`：`fetchModels`、`testConnection`）：用户要求时 `GET <地址>/v1/models?limit=1000` 或向 `<地址>/v1/messages`
  发 `{model, max_tokens: 1, messages: [{role: "user", content: "ping"}]}`，带 `anthropic-version: 2023-06-01`；密钥依次取这次填的、本插件凭据里保存的、
  `env.ANTHROPIC_BASE_URL` 这个接口的 `ANTHROPIC_AUTH_TOKEN`（以上作为 Bearer）和 `ANTHROPIC_API_KEY`（作为 `x-api-key`），请求头取 `ANTHROPIC_CUSTOM_HEADERS`；
  不跟随重定向，按状态码归类，只回答分类、状态码、服务器的错误代码和耗时；`firstParty` 没填密钥、云服务商和没有模型的试连接回答 `unsupported`，
  找不到密钥回答 `noKey`，都不发请求；给的请求头没有值、这个接口也没有时拒绝（`claude.providers.unknownHeader`）；
- 令牌、密钥、请求头的值和带凭据的地址都不输出，密钥只写不读回：不进回答、错误和日志；不打开 `.credentials.json`，不读钥匙串里 Claude Code 的条目，不运行 `claude`；
  只有探测读进程环境（代理和证书）、联网。

**证据**：`plugin.json` 的 `agents[].configuration.providers`；`the_manifest_passes_cores_validation` 交给 Core `53649830` 的清单校验，
核对函数名和修改名单与代码一致，并确认不认识的修改会被拒。`backend/src/providers.rs`：`a_custom_endpoint_reports_its_address_and_only_names`、
`a_credentialed_address_is_not_reported`、`a_cloud_switch_picks_the_provider_in_the_clis_order`、
`the_signed_in_account_and_the_model_of_settings`、`saved_providers_keep_their_keys_in_the_plugins_credentials`、
`the_model_goes_where_the_cli_reads_it`、`a_failed_credential_store_changes_nothing`、`a_failed_write_puts_the_key_back`、
`changes_claude_code_cannot_hold_are_refused`、`an_unparsable_settings_file_is_shown_but_not_changed`、`every_declared_operation_is_handled`、
`anthropic_lists_the_aliases_and_the_users_menu_rows`、`effort_speed_and_model_edits_keep_the_rest_of_settings`、`the_clis_menu_follows_the_models_lithe_shows`、
`the_subscriptions_extra_models_follow_the_aliases`、`hiding_an_extra_model_follows_in_the_clis_menu`、`the_top_level_effort_counts_where_claude_code_reads_it`；
`backend/src/probe.rs` 的 5 个测试（本机回环测试服务器）：`the_configured_endpoint_lists_models_with_its_token_and_headers`、
`a_saved_provider_tests_its_model_with_the_key_lithe_keeps`、`an_api_key_goes_as_x_api_key_and_errors_carry_only_the_code`、
`nothing_is_sent_without_a_key_or_a_request_claude_code_can_make`、`requests_breaking_cores_rules_are_refused`；
额外模型的去重和先后按 Claude Code 2.1.335 用合成的 `.claude.json` 跑 `initialize` 核对；`real_providers_list_the_subscriptions_extra_models`（默认忽略）只读本机 `.claude.json`，只输出计数，并核对文件一个字节都没变；
每个回答先过一遍照抄 Core `ProvidersSnapshot::check` 的检查（含 #263 的模型、推理强度、速度和菜单），每次修改后再读一遍，像 Core `ProviderChange::shows_in`（Lithe 记列表时）那样核对改动显示出来；
凭据用内存里的假实现，密钥只用合成的 `test-key-not-real`，每个回答和错误都核对不含它。

**依赖的宿主能力**：Agent 资源库的模型与供应商（`agents` 0 内的补充 `configuration.providers`，
[Lithe-core-rust#248](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/248)，密钥和 `listKeptBy` 是 [#249](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/249)，Lithe 桌面端 0.8.25 起包含）；模型清单、推理强度、速度和菜单
（[#263](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/263)，已合入 Core main，还没有发布的桌面端包含它）；
预设和探测（[#266](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/266)，已合入 Core main，还没有发布的桌面端包含它）。

**已知限制**：

- 只读用户 `settings.json`，不读项目设置、管理员下发的设置和进程环境（探测只从进程环境取代理和证书），所以在 shell 里 `export` 的 `ANTHROPIC_*`、`CLAUDE_CODE_USE_*` 看不到；
  Claude Code 还按宿主策略选“Cloud gateway”，后端也看不到。
- 保存的供应商按地址认：`env.ANTHROPIC_BASE_URL` 和某个保存的供应商地址相同才算在用它。不声明 `setProviderEnabled`；切到 Anthropic 以外的内置供应商要打开 `CLAUDE_CODE_USE_*`，插件不做。
- 换到保存的供应商会删掉用户原来的 `env.ANTHROPIC_API_KEY`（原值在 Core 改文件前的备份里），免得它发到新地址。
- 插件改完凭据后，若 Core 后面的核对或替换失败（`editNotApplied`、`fileChanged`、备份失败），凭据可能已经变了而文件没变；Core 会把保存的列表改回去。
- 保存的供应商的模型写进用户 `settings.json`；管理员设置或命令行 `--model` 会盖过它。Claude Code 只有一种协议，`protocol` 不写进配置。
- `ANTHROPIC_FOUNDRY_RESOURCE` 推出来的 Foundry 地址不显示。
- 不回答 `cliVersion`：后端拿不到 `claude` 的路径，版本由 Lithe 按 `toolDefinitions` 自己识别。
- 模型清单由插件维护，Claude Code 换了阵容要手动更新 `models.rs`；只在用 Anthropic 自己的接口时列出。列出模型后，Lithe 只能换成列出的模型（别名或菜单行），
  要用完整 ID 时先把它加进 `modelPicker.options`。
- 额外模型只来自 `.claude.json` 的 `additionalModelOptionsCache`：CLI 在服务器下发完整模型目录的运行模式里另算菜单，那份目录不落盘，插件看不到，这时 Lithe 列出的和 `/model` 可能不同；
  带日期的 Fable 额外模型 CLI 会换掉内置 Fable 的那一行，插件仍用别名 `fable` 表示它。缓存里没有推理强度和速度，额外模型不给。
- 契约的模型条目没有来源字段，额外模型用 `provider: "firstParty"` 标出；`claude.providers.edit` 只拿到 `settings.json`，额外模型靠后端内存里最近一次读取的结果，
  没读过时 `setModelMenu` 不撤掉替换。要去掉这两点，需要 Core 给模型条目加来源字段，或把声明的其他文件也传给 `edit`。
- 顶层的 `effortLevel` 只读不写；插件不读项目、本地和管理员下发的设置层，那里的 `effortLevel` 会盖过用户设置。
- 藏起全部模型时写成 `replaceBuiltInOptions: true` 加空的 `options`，CLI 遇到空的 `options` 照样显示内置阵容（之前就有的行为）。
- 用户自己在 `modelPicker.options` 里写的行不删，要藏它的模型时拒绝。

**最近验证**：2026-12-04，macOS（Apple Silicon），未发布工作区，固定 Core `53649830`。`cargo test --locked`、
`cargo clippy --all-targets --locked -- -D warnings`、`cargo fmt --check` 通过。本机 `real_providers_list_the_subscriptions_extra_models`：
缓存 1 行额外模型，列出 4 个模型（额外模型 0 个，那一行和内置阵容是同一个模型），菜单 4 个，推理强度来源 `user`，`.claude.json` 没变。还没有装进 Lithe 运行，也没有在 Windows 上运行。

**验证方法**（macOS 和 Windows 各一遍）：

1. 用含模型与供应商界面、包含 #248 的桌面端安装插件包，允许 `agents.configuration` 和 `credentials.store`。
2. 用 Anthropic 账号登录、`settings.json` 只有 `model` 时：窗口里是 Anthropic、这个模型和登录邮箱；在 Lithe 里换模型，`settings.json` 的 `model` 跟着变，
   其余内容和缩进不变，`claude` 新会话用新模型。
3. `env` 块里设 `ANTHROPIC_BASE_URL`、`ANTHROPIC_AUTH_TOKEN` 和 `ANTHROPIC_CUSTOM_HEADERS`：窗口里当前供应商是这个自定义接口，只显示地址、变量名和请求头名，
   不显示账号，密钥只显示“已设置”。再设 `ANTHROPIC_MODEL`：模型显示来自环境变量，Lithe 不让单独改。
4. 在 Lithe 里保存一个带密钥和模型的供应商，切换过去：`settings.json` 的 `env` 有它的地址和 `ANTHROPIC_AUTH_TOKEN`，`claude` 新会话走这个地址；
   钥匙串（Windows 是凭据管理器）里有 `app.lithe.viva.plugin-credentials.io.github.lithe-idea.claude-code` 下的 `provider:<ID>`。
   切回 Anthropic：只少了这两个变量。删掉这个供应商：凭据条目消失。
5. 设 `CLAUDE_CODE_USE_BEDROCK=1`：当前供应商是 Amazon Bedrock，切换到保存的供应商被拒。
6. 用包含 #263 的桌面端、Anthropic 自己的接口：模型清单是四个别名加上 `modelPicker.options` 的行；换推理强度后 `modelSettings.<模型>.effortLevel` 跟着变，
   `claude` 的 `/effort` 显示同一个值；换成 Fast 后 `fastMode` 为 `true`；在 Lithe 里藏一个别名后 `claude` 的 `/model` 菜单里也没有它，全部显示后 `settings.json` 回到原样。
7. Lithe 的日志里没有地址、令牌、密钥或请求头值，也没有邮箱。安装目录的文件不变。

## claude-usage-features

**能力**：清单的 `agents[].usage` 声明 `{"customPrices": true, "rateLimitAlerts": true}`。Lithe 据此允许用户给 Claude Code 的模型设自己的价格（每百万 Token 的美元价），给 Claude Code 上报的额度窗口设提醒（每个窗口最多 4 个 1–100 的百分比）。价格和提醒由 Core 校验并保存在 Lithe 的数据目录
（`usage-settings.json`），插件的后端不参与，也不读写这份文件。没有声明 `rateLimits` 和 `exchangeRates`：
插件没有当场读取额度和汇率的后端函数，Lithe 点“刷新额度”或获取汇率时提示该插件不支持。

**证据**：`plugin.json` 的 `agents[].usage`；`the_manifest_passes_cores_validation` 交给 Core `b6957ad6` 的清单校验，
核对声明的取值，并确认空的 `usage` 被拒。

**依赖的宿主能力**：Agent 的用量功能声明与 `agentUsage.*`（`agents` 0 内的补充，
[Lithe-core-rust#267](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/267)，已合入 Core main，还没有发布的桌面端包含它）。

**验证方法**：

1. 装上插件，在 Lithe 的 AI 管理窗口打开用量页。设置提醒后，额度卡片的窗口下方显示“提醒 50% · 90%”；用量达到时显示“已到 N% 提醒”。
2. 给 Claude Code 的一个模型设价格后，这个模型的请求费用按新价格重算；删掉价格后回到原来的费用。
3. 点“刷新额度”提示该插件不支持，Core 没有调用插件。
