# 功能矩阵

本页记录 Codex 插件自己的跨平台功能状态。Lithe 主仓库的功能矩阵（`shared/platform-feature-matrix/`）
只记录宿主能力，不收录插件能力（[1lck/Lithe-IDEA#1915](https://github.com/1lck/Lithe-IDEA/pull/1915)）。
插件能力的状态、证据和验证方法在这里维护，改动插件行为的 PR 同时更新本页。

第一个发布版本是 0.0.1。发布前的开发构建依次编号为 0.1.0–0.7.0，都没有发布；下面的验证记录保留当时的编号，0.7.0 与 0.0.1 只差版本号。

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
| `codex-turn-interaction` | 运行中立即补充、Core 队列、停止暂停和结构化问答 | implemented / pending | implemented / pending | 2026-11-30 本地 Core / SDK 工作区：协议翻译定向 16 项通过，含 `turn/steer` 确认、问答原始标签及写入失败重试；SDK 已固定到 Core a38b3fc（#239）；Lithe 原生流程尚未验收 |
| `codex-native-session` | 原生会话：在 Agent 工具窗口里对话、流式回答和思考摘要、工具调用、计划、审批、用量、额度、取消、继续、切换模型、推理强度、权限档案和审批人，提示带文件、文件夹和图片 | implemented / pending | implemented / pending | 2026-11-29 提示带附件的后端测试通过：图片按 `turn/start` 的 `localImage` 输入传，对照过 Codex 0.172.0 的协议 schema，文件和文件夹以链接写进正文（插件 0.6.0）；2026-11-28 macOS 本地后端测试通过，并用 Codex CLI 0.172.0 在空的 `CODEX_HOME` 下跑通了握手和打开线程（插件 0.1.0）；模型和推理强度的端到端测试通过（插件 0.4.0）；权限档案和审批人的端到端测试通过，按档案开一轮只对照过 Codex 0.172.0 的协议 schema（插件 0.5.0）；还没有在 Lithe 里运行过 |
| `codex-cli-install` | 找不到 `codex` 时从插件管理用 npm 安装，装好的 `codex` 能被找到 | implemented / pending | missing / not-applicable | 2026-11-28 清单通过 #217 Core 的校验（插件 0.2.0）；还没有在 Lithe 里安装过 |
| `codex-cli-compatibility` | 识别旧版 Codex CLI 对 GPT-6.2 模型的版本不兼容并提供更新诊断 | implemented / verified | implemented / pending | 后端回归覆盖旧版拒绝、新版账号模型不可用、未知版本和普通连接错误。2026-12-11 在 macOS ARM64 上，分别从发送失败和供应商模型行将两份独立的 npm CLI 从 0.160.0 更新至 0.175.0，确认 Lithe 复查版本和模型列表，并用新版的 GPT-6.2 Sol 成功得到回复 |
| `codex-terminal` | 在 Lithe 终端里运行 `codex`、`codex update`，用 `codex resume <会话 ID>` 继续已记录的会话 | implemented / pending | implemented / pending | 2026-12-04 带 `terminal.resumeArguments` 的清单通过 Core `53649830` 的校验（未发布工作区）；2026-11-28 清单通过 Core 校验（插件 0.1.0）；还没有在 Lithe 里运行过 |
| `codex-latest-version` | AI 管理窗口的 Agent 页问 Codex CLI 的最新版本（按 Codex 自己的更新来源，走 `HTTPS_PROXY`、`NO_PROXY` 和 `CODEX_CA_CERTIFICATE`），给出发布说明；清单带安装说明页 `install.url` | implemented / pending | implemented / pending | 2026-12-04 macOS 本地后端测试通过（未发布工作区，固定 Core `78e2c8d2`，含 #268）；桌面端还没发布，没有在 Lithe 里运行过 |
| `codex-session-records` | 会话文件交给 Lithe 统计用量、输出速度、列出历史、全文搜索，Lithe 要线程时报出子代理线程，要提示范围时报出每次调用这一轮提示所在的行；每次调用报工具调用次数和用途（`main`、`compact`、子线程的来源，派出的代理为 `subagent`） | implemented / pending | implemented / pending | 2026-12-05 用途：macOS 用本机 182 个真实会话文件经 Core `b6957ad6` 的会话缓存读取，0 个失败；`records.rs` 的 `a_subagent_thread_reports_what_started_it_as_its_purpose`（未发布工作区）；2026-12-05 macOS 用本机 182 个真实会话文件经 Core `b6957ad6` 的会话缓存读取，0 个失败，8579 次调用里 7440 次有工具调用（未发布工作区；`records.rs` 的 `each_call_counts_the_tool_calls_recorded_before_its_usage`）；2026-12-04 macOS 用本机 182 个真实会话文件经 Core `485e3fba`（含 #276）的会话缓存读取并要提示范围，0 个失败，8579 次调用里 8328 次带提示范围（未发布工作区）；2026-12-04 macOS 用本机 181 个真实会话文件经 Core `53649830` 的会话缓存读取，0 个失败，记下 113 个子代理线程；4 个分叉出来的子代理文件里从上级抄来的 57 条记录不再收录，搜索片段从 4399 降到 4396（未发布工作区）；2026-11-28 macOS 用本机 129 个真实会话文件经 Core 会话缓存读取，0 个失败，418 次调用带计时（插件 0.3.0）；当时 Agent Hub（已退役）的宿主端到端测试装上插件 0.3.0 的包，用量、输出速度和额度和会话一致；原生窗口和 Windows 未验收 |
| `codex-agent-library` | Lithe 的 Agent 资源库读到 Codex 的 MCP 服务器、Hooks、子代理、环境变量和 Codex 自己装的技能，用户要求时把资源库的 MCP 服务器、Hook、子代理和环境变量写进 Codex 的配置 | implemented / pending | implemented / pending | 2026-12-04 清单的 `configuration.subagents` 通过 Core `b6957ad6`（含 #273）的清单校验，后端测试核对角色文件的读取、整份写入和保留其余键，`[shell_environment_policy.set]` 连值读写（未发布工作区）；2026-12-04 清单的 `configuration.mcpServers`（stdio、http；变量、请求头、开关、禁用工具和两种超时）通过 Core `485e3fba` 的清单校验，服务器全部字段连值读写，本机真实配置核对值只作为 `value` 出现（未发布工作区）；2026-12-04 清单的 `configuration.hooks` 通过 Core `485e3fba`（含 #272 和 #279）的清单校验，声明的事件都在 `hookEvents` 里（未发布工作区）；2026-11-29 macOS 本地后端测试通过，并用本机真实配置核对没有输出任何值（插件 0.7.0）；宿主的资源库界面还没合入，没有在 Lithe 里运行过 |
| `codex-providers` | Lithe 的 AI 管理窗口读到 Codex 的默认模型、推理强度、速度、当前供应商、内置和自定义供应商、配置档，用 OpenAI 自己的接口时列出 Codex 的模型清单，用户要求时加、改、删自定义供应商（可带密钥，写进 `experimental_bearer_token`，只写不读回，只回答 `keySet`），换默认模型、推理强度、速度和当前供应商；请求头连值加、改、删，加供应商时有 OpenAI Responses 协议预设，用户要求时列出供应商的模型或试连接 | implemented / pending | implemented / pending | 2026-12-05 请求头、协议预设和探测的 macOS 本地后端测试通过（未发布工作区，固定 Core `b6957ad6`，含 #266），探测只对本机测试服务器跑过；2026-12-04 macOS 本地后端测试通过（未发布工作区，固定 Core `53649830`）；列出模型和换推理强度、速度的桌面端还没发布，没有在 Lithe 里运行过 |
| `codex-usage-features` | 清单声明的用量功能：用户可以在 Lithe 的用量页给 Codex 的模型设自己的价格（`customPrices`），给它的额度窗口设提醒（`rateLimitAlerts`）；不提供当场读取额度和汇率的后端函数 | implemented / pending | implemented / pending | 2026-12-05 清单的 `usage` 通过 Core `b6957ad6`（含 #267）的清单校验，空的 `usage` 被拒（未发布工作区）；桌面端的价格和提醒界面还没合入，没有在 Lithe 里运行过 |

## codex-native-session

**能力**：Agent 工具窗口选择 Codex 时，Core 用 `codex.launch` 给出的命令行启动用户安装的 `codex app-server --listen stdio://`，
后端在两边翻译 app-server 协议：

- 握手发 `initialize`（`clientInfo` 为 `lithe`，退订不显示的增量通知）、`initialized`，再用 `thread/start` 打开线程，
  继续以前的会话时用 `thread/resume`；线程打开前的提示词先排队；
- 回答、计划和思考摘要按增量显示，随后完成的整项不重复显示；
- 工具调用带标题、类别（命令按 `commandActions` 分成读、搜索、执行；改动分成编辑、删除、移动；网页搜索；查看图片；MCP 工具）、
  文件位置、改动和输出末尾 64 KiB；`turn/plan/updated` 显示为计划；
- 审批请求变成 Lithe 的权限请求，选项是允许、本会话内都允许、拒绝；`item/tool/requestUserInput` 转成结构化问题，答案把不透明选项 ID 映射回原始标签；含秘密输入的问题和 MCP 服务器的输入请求仍按拒绝回答并提示；
- 每轮结束上报 Token 用量、上下文占用和结束原因（完成、取消、上下文超限、被拒绝、出错）；`account/rateLimits/updated` 上报额度窗口和套餐类型；
- 取消发送 `turn/interrupt`；子代理线程的消息不显示；ChatGPT 登录令牌的刷新请求按不支持拒绝；
- 线程打开后用 `model/list` 列出模型和每个模型支持的推理强度，上报为会话设置（`configOptions` 的 `model` 和 `thoughtLevel`）；
  用户选的模型和强度随之后每一次 `turn/start` 发出，换成不支持当前强度的模型时改用它的默认强度；
- `initialize` 声明 `experimentalApi`，同时用 `permissionProfile/list` 列出权限档案，上报为 `mode` 类别的设置：
  档案名单完全来自 Codex，内置档案用 Codex `/permissions` 菜单的名称和说明；当前档案来自 `activePermissionProfile`，
  为 null 时显示“Custom permissions”；审批人（`approvalsReviewer`：user、auto_review）是单独一项设置；
  完全访问和用户要求不允许的档案不提供，正在使用时照样显示；选好的档案和审批人随之后每一次 `turn/start` 的 `permissions`、`approvalsReviewer` 发出，
  不再发 `approvalPolicy`、`sandboxPolicy`。

**证据**：

- `plugin.json`：`agents[].native.function` 为 `codex.launch`，权限 `agents.native`。
- `backend/src/launch.rs`：`launches_the_declared_tool_as_an_app_server`、`resumes_only_a_thread_id`。
- `backend/src/translate.rs`：`the_handshake_opens_a_thread_and_a_waiting_prompt_follows`、
  `resuming_asks_for_the_thread_and_a_failed_open_fails_prompts`、`deltas_are_joined_and_not_repeated_by_the_completed_item`、
  `tool_items_carry_title_kind_location_diff_and_output`、`the_plan_update_is_the_plan`、
  `approvals_are_asked_answered_and_declined_when_unseen`、`the_completed_turn_reports_its_usage_and_how_it_ended`、
  `a_cancel_interrupts_once_codex_named_the_turn`、`rate_limits_merge_sparse_updates`、
  `models_are_listed_page_by_page_and_a_pick_goes_with_the_next_turn`、`a_failed_model_list_offers_nothing`、
  `a_picked_profile_and_reviewer_go_with_the_next_turn`、`a_failed_profile_list_offers_the_other_settings`；
  `backend/src/settings.rs`：`a_page_keeps_visible_models_with_efforts_from_least_to_most`、`the_options_name_the_model_and_its_efforts`、
  `an_unknown_effort_falls_back_and_an_unlisted_model_has_no_efforts`、`the_profiles_are_the_ones_codex_lists_named_as_codex_names_them`、
  `without_a_listing_no_profile_is_offered`。
- `backend/src/main.rs`：`a_native_session_translates_both_ways` 用进程内管道模拟 Core 走一次完整会话
  （开始、握手、提示词排队到线程打开、列出模型和权限档案并上报设置、审批请求、允许、本轮结束、用户改推理强度和权限档案后下一轮带上它们）。
- 2026-11-28 用 Codex CLI 0.172.0 实际运行 `codex app-server --listen stdio://`，`CODEX_HOME` 指向空的临时目录（不复制任何凭据），
  按后端的顺序发 `initialize`、`initialized`、`thread/start`：都得到结果，线程 ID 和模型都在，进程正常退出。只记录了字段名，没有记录内容。

**依赖的宿主能力**：Agent 能力（API-45）的原生会话（`agents` 0、`agents.native`），
在 [1lck/Lithe-IDEA#2492](https://github.com/1lck/Lithe-IDEA/pull/2492)（固定的 Core 包含 [Lithe-core-rust#216](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/216) 和 [#217](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/217)）里，还没有桌面端版本包含。
会话设置（`configOptions` 事件、`didSetConfigOption` 通知，`agents` 0 内的补充）需要 [Lithe-core-rust#220](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/220)。

**最近验证**：2026-11-28，macOS（Apple Silicon），插件 0.1.0。`cargo test --locked` 通过，`cargo clippy --all-targets -- -D warnings` 无警告，
`node scripts/package.mjs --platforms darwin` 和 `scripts/package/*.test.mjs` 通过，Lithe Store 的 `checkManifest` 通过。
还没有装进 Lithe 运行，也没有在 Windows 上运行。

**验证方法**（macOS 和 Windows 各一遍）：

1. 用包含 #2492 的桌面端安装插件包，本机已装好并登录 Codex。
2. 在 Agent 工具窗口选择 Codex，让它读一个文件、改一个文件、运行一条命令：回答逐字出现；需要审批的命令和改动先弹权限，允许后显示改动或输出；
   拒绝后 Codex 说明用户拒绝了；选“本会话内都允许”后同类请求不再询问。
3. 让它列计划：计划显示成清单并随进度更新。中途取消一轮：本轮标为取消，可以接着发下一条。
   在模型菜单里换一个模型、拖动推理强度：下一条提示词用新的模型和强度回答（CLI 的 `/status` 能看到）。
4. 本轮结束后用量和额度显示的数字和 CLI 里 `/status` 一致。
5. 关闭窗口再从历史里继续这个会话：对话接得上。
6. 中英文、浅色和深色外观下都看一遍；Lithe 的日志里只有类别代码，没有对话内容。安装目录的文件不变。

## codex-turn-interaction

**能力**：会话声明 `steering: true`、`questions: true`。运行中补充通过 Codex 的 `turn/steer`，携带当前 `threadId` 和 `expectedTurnId`；CLI 回答后才上报 `inputResolved`，拒绝时由 Core 恢复原文。下一轮队列和停止后的暂停由 Core 管理，插件仍用 `turn/start` 和 `turn/interrupt` 执行实际轮次。

`item/tool/requestUserInput` 的问题和选项转成不透明 ID，回答映射回 CLI 给出的原始标签；写入成功才移除待回答请求，写入失败可以重试。秘密输入不经过普通问题表单，MCP elicitation 仍拒绝。

**证据**：`backend/src/session.rs` 接收 SDK 的补充和回答；`backend/src/translate.rs` 的
`steering_targets_the_active_cli_turn_and_keeps_its_acknowledgement`、
`structured_answers_use_original_labels_and_remain_retryable_until_delivered` 覆盖确认、拒绝、标签映射、取消及交付失败重试。

**依赖与最近验证**：2026-11-30，macOS，当前未发布工作区。本地 Core / SDK 的协议翻译定向测试 16 项通过；2026-12-01 使用固定的远端 SDK 再次运行同一范围，16 项通过。依赖 API-45 的 `agents` 0 内交互扩展；SDK 与测试依赖已固定到 [`a38b3fc3867a85cb9aa27fb53bcd0541708db497`](https://github.com/Lithe-IDEA/Lithe-core-rust/commit/a38b3fc3867a85cb9aa27fb53bcd0541708db497)（[Core PR #239](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/239)，当时尚未合入；它已合入 Core main，现在固定的提交见 README 的“兼容性”）。需要配套的宿主交互改动与该 Core 修订；现有稳定宿主不能交付此扩展，本次不发布插件。没有在 Lithe 原生窗口或 Windows 上验收，状态保持 `pending`。

**日志接线**：补充由 CLI 接受时仅通过报告更新状态；CLI 拒绝或补充处理失败由 Core 记录一次终态。回答处理失败由 SDK 记录一次，Core 保留问题；主动取消不记错误。高频输出继续不记录成功，日志不带用户输入或 CLI 消息正文。

**验证方法**（macOS 和 Windows 各一遍）：

1. 在包含交互扩展的宿主中运行任务，立即补充范围限制；确认仍是同一轮，接受后才显示补充。制造拒绝时原文和附件恢复，用户新草稿保留。
2. 排队两项任务，完成后按顺序执行；停止当前任务，剩余队列保持暂停，删除一项后显式继续。
3. 触发 `requestUserInput`，分别提交选项、文字、取消；交付失败保留答案可重试，成功后表单消失；秘密输入和 MCP elicitation 仍拒绝。
4. 检查中英文与明暗主题、插件日志的唯一终态和隐私边界，完整流程前后插件安装目录的哈希一致。

## codex-terminal

**能力**：Agent 工具窗口的“在终端中打开”在 Lithe 终端里运行 `codex`；“更新”运行 `codex update`。Core 用 `toolDefinitions` 找到用户安装的 `codex`
（Homebrew、`/usr/local` 或 `PATH`），版本按 `codex-cli X.Y.Z` 识别。
在终端里继续一个已记录的会话时，Core 按清单的 `terminal.resumeArguments`（`["resume", "${sessionID}"]`）运行 `codex resume <会话 ID>`。

**证据**：`plugin.json` 的 `agents[].terminal`、`agents[].update`、`toolDefinitions`；`the_manifest_passes_cores_validation` 交给 Core 的清单校验。
2026-11-28 核对 Codex CLI 0.172.0 的 `--help` 有 `update` 子命令，`--version` 输出 `codex-cli 0.172.0`。
2026-12-04 核对 Codex CLI 0.173.0 的 `codex resume --help`：`codex resume [SESSION_ID]` 按会话 ID 继续；清单测试确认没有 `${sessionID}` 的 `resumeArguments` 被 Core 的校验拒绝。

**依赖的宿主能力**：Agent 能力（API-45）的终端会话（`agents.run`）和工具定义（`toolDefinitions` 0），同上；继续已记录的会话要 `agents` 0 内的补充 `terminal.resumeArguments`
（[Lithe-core-rust#262](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/262)），还没有发布的桌面端包含它。

**最近验证**：同 `codex-native-session`。

**验证方法**（macOS 和 Windows 各一遍）：

1. 在 **设置 → 工具** 里能看到 Codex 和它的版本；没装时提示安装。Windows 上用 npm 安装的 `codex.cmd` 也要能找到。
2. 在终端中打开：Lithe 的终端里出现 Codex 的界面，工作目录是当前项目。
3. 点“更新”：终端里运行 `codex update`，结束后版本号刷新。
4. 用包含 #262 的桌面端，在历史里选一个 Codex 会话在终端中继续：终端里运行 `codex resume <会话 ID>`，接着那个会话的对话。

## codex-cli-install

**能力**：`commandInstallers` 声明安装 `codex` 的方式，工具是插件自己定义的 `npm`：

- 默认位置：`npm install --global @openai/codex`，装好后用 `npm prefix --global` 加 `bin` 找到命令；
- Lithe 管理的目录：`npm install --global --prefix <目录> @openai/codex`，命令在 `<目录>/bin`，卸载插件时一起删除；
- 两种都会联网，用户在插件管理里看到完整命令行、会联网和安装位置并确认后才运行。

Agent 工具窗口找不到 `codex` 时提示并打开插件管理里的本插件，Codex 的 Agent 卡片上显示缺少的命令和“安装”。
工具定义多了 npm 的入口布局 `lib/node_modules/@openai/codex/bin/codex.js`，nvm 或任意 npm 前缀下装的 `codex` 都能认出安装位置。

**证据**：`plugin.json` 的 `commandInstallers`、`requires.commandInstallers`、权限 `commands.install`；
`the_manifest_passes_cores_validation` 核对安装的命令就是 Agent 工具的命令、npm 入口是这个工具的布局，并交给 #217 Core 的清单校验。
宿主一侧在 #2492 里有测试：受管目录里装好的命令行工具能被解析，缺少时 Agent 窗口打开插件管理的对应插件。

**依赖的宿主能力**：命令安装（`commandInstallers` 0 内为 Agent 命令行工具的补充，
[Lithe-core-rust#217](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/217)）和 #2492 的桌面端。

**Windows**：npm 在 Windows 上把命令放在前缀目录本身（`codex.cmd`），没有 `bin`，安装方式的目录只能写一个，
所以 `npm` 的布局只声明 macOS 和 Linux，Windows 上不提供安装，仍需用户自己安装。

**最近验证**：2026-11-28，macOS（Apple Silicon），插件 0.2.0。`cargo test --locked`、`cargo clippy --all-targets -- -D warnings` 通过。
还没有装进 Lithe 安装过。

**验证方法**（macOS）：

1. 在没有 `codex` 的环境（或把它移出 `PATH`）里用包含 #2492 的桌面端安装插件包。
2. Agent 工具窗口选择 Codex 开始会话：提示找不到命令行工具，点“打开插件管理”到本插件的功能页，Codex 卡片显示缺少 `codex` 和“安装”。
3. 选 Lithe 管理的目录安装：确认框里有完整命令行、会联网和目录；装完卡片不再显示缺少，Agent 会话能开始，**设置 → 工具** 里有版本。
4. 卸载插件后，受管目录被删除。

## codex-session-records

**能力**：用户在 **设置 → AI → Agent** 打开“读取会话文件”后，Core 读取 `${env:CODEX_HOME}` 和 `~/.codex` 下的
`sessions/**/*.jsonl`（来源 `sessions`）和 `archived_sessions/**/*.jsonl`（来源 `archived`），按整行分块交给 `codex.sessions.scan`：

- 每次模型调用（`token_usage_record` 行）：模型、推理强度、输入（去掉缓存读取）、输出（含推理）、缓存读取；
  供应商只在它是内置的 `openai`、`ollama`、`lmstudio` 时记下；
- 会话：标题（第一句提示词）、工作目录、CLI 版本、开始和最后活动时间、从哪个会话分叉；
- 子代理线程的文件里的调用归到启动它的会话，带线程 ID；
- Core 传 `threads: true` 时，子代理文件另报它的线程：线程 ID、类别（`session_meta` 的 `source.subagent`：`review`、`compact`、
  `memory_consolidation` 这类词，`{"other": 名字}` 的名字，或 `thread_spawn` 的 `agent_role`）、启动它的线程（`thread_spawn.parent_thread_id`，
  是会话主线程时不给）、开始和最后改动的时间；子代理的任务在开发者消息或固定的审查模板里，不给标题。不传时回答里没有 `threads`；
- 一轮结束（`task_complete`）时，这一轮恰好调用一次模型且没有出错，就把这一轮的时长和首个令牌时间记成这次调用的计时，给 Lithe 的输出速度排行；调用在之前的块里时用同一个调用键再上报一次，Core 替换先前的记录；
- 搜索用的文本片段；没有 `item_completed` 的较早文件按旧格式的事件读出对话，但不计用量；
- 带着上级历史分叉的子代理文件只收录它自己的内容：`session_meta` 的 `subagent_history_start_ordinal` 之前的记录（按 `ordinal`）和标着 `metadata.inherited_user_message` 的消息是从上级抄来的，扫描时跳过，不计调用、不出搜索片段；这个序号随跨块状态交还 Core，文件分几块读也一样。会话主线程自己的文件不受影响。

`codex.sessions.read` 按 Core 记下的位置读回标题或消息，给历史列表和继续对话用。

历史读取逐行兼容旧事件、`response_item` 和 `item_completed` 混合的文件，保留思考摘要、工具参数和工具输出，排除环境与指令注入。能够关联的镜像消息使用稳定 ID；只有 Core 显式传 `messageIDs: true` 时才返回 ID，旧宿主的普通读取保持原有结构。

Core 传 `toolCalls: true` 时（历史分页），工具消息带上实时 `toolCall` 的字段：`item_completed` 的工具条目先换成 app server 的实时条目形状，再交给实时翻译的 `tool_call` 算出类别、标题、文件位置、状态和输出；`function_call` 与它的输出按 `call_id` 共用 `toolCallID`，去掉统一执行输出的头部并按退出码判断失败；`update_plan` 不作为工具出现。所以历史轮次和当时实时看到的一样。

2026-11-30，macOS，本地未发布源码的 `records::tests` 13 项通过，覆盖混合格式、跨读取镜像 ID、分块扫描去重、旧读取兼容和 `toolCalls` 的实时字段（`tool_calls_carry_the_live_details_when_asked`）。双向历史分页和显示旧消息后继续原会话需要配套的 Core 与桌面端改动；尚未固定包含这些改动的发布版本，原生窗口和 Windows 验收保持 `pending`。单条历史文本仍受 256 KiB 上限限制。

**证据**：

- `plugin.json` 的 `sessionSources`，权限 `agents.sessions.read`。
- 会话来源声明 `parserVersion: 1`。支持此字段的宿主会在版本变化时重扫历史文件。旧宿主会拒绝含该字段的清单，插件须在支持它的宿主发布后再发布。
- `backend/src/records.rs`：`scans_sessions_calls_spans_and_limits`、`a_subagent_file_adds_calls_to_its_session_as_a_thread`、
  `a_fork_names_the_session_it_came_from`、`older_files_record_the_conversation_as_events`、`refuses_other_sources_and_skips_bad_lines`、
  `reads_titles_and_messages`、`a_turn_of_one_call_times_the_call`、`a_turn_completed_in_a_later_chunk_reports_its_call_again`、
  `only_a_completed_turn_of_one_call_is_timed`、`a_subagent_file_describes_its_thread_when_asked`、`a_forked_subagent_skips_the_history_it_inherited`（合成的分叉文件只留下自己的片段和调用，从中间分块后序号仍在状态里，没分叉但收到上级消息的子代理和会话主线程的文件各核对一次）；`backend/src/usage.rs` 的 `input_leaves_out_the_cache`、`a_turn_is_the_difference_of_two_totals`。
- `backend/src/core_cache.rs`：`cores_cache_accepts_every_record` 经 Core 自己的会话缓存（`lithe-agent-sessions`）同步示例文件
  （含子代理、归档和旧格式文件），Core 对插件回答的检查原样运行，并核对 Core 记下的子代理线程（类别 `explorer`、没有上级、开始和最后改动的时间）；`a_turn_completed_after_a_sync_times_its_call_in_cores_cache` 先同步一轮的调用、再追加 `task_complete` 同步，Core 只留一条带计时的调用，`rank_speed` 算出 240 t/s；`real_sessions_pass_cores_checks`（默认忽略）对本机真实会话做同样的同步，只输出计数。
- 2026-11-28 在 macOS 上对本机 `~/.codex` 运行 `real_sessions_pass_cores_checks`：129 个文件全部读入，0 个失败，0 行跳过，6468 次调用。
  归成 57 个会话，57 个有工作目录、54 个有标题、57 个有 CLI 版本、4 个是分叉出来的；调用全部有模型，515 次来自子代理。
  这些会话都用自定义供应商，所以没有一次调用记下供应商。
- 2026-12-04 未发布工作区（Core `53649830`）再运行一次：181 个文件全部读入，0 个失败，0 行跳过，8589 次调用，归成 68 个会话；
  Core 记下 113 个子代理线程，112 个有类别，0 个有上级（本机的子代理都由会话主线程启动）。
- 2026-12-04 跳过继承历史后再运行一次：4 个子代理文件带 `subagent_history_start_ordinal`（1 个 `thread_spawn` 分叉，3 个 `source.subagent` 为 `{"other": 名字}` 的子代理），其中 57 条记录是从上级抄来的；
  搜索片段从 4399 降到 4396，调用数不变（8589），其余计数不变。
- 2026-11-28 插件 0.3.0 再运行一次：Core 存下 6459 次调用，418 次带时长和首个令牌时间（只调用一次模型的轮次），其中 123 次输出不少于 100 令牌，进入输出速度排行。

**依赖的宿主能力**：Agent 能力（API-45）的会话记录（`sessionSources`、`agents.sessions.read`），同上；子代理线程要 `agents` 0 内的补充 `threads`
（[Lithe-core-rust#262](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/262)），每次调用这一轮提示的位置要 `agents` 0 内的补充 `promptRanges`
（[Lithe-core-rust#276](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/276)），还没有发布的桌面端包含它们。

**最近验证**：同 `codex-native-session`，另加上面的真实会话同步。宿主端到端测试（Agent Hub 已退役，这个测试随它删除，下面是当时的记录）：Agent Hub 仓库的 `node scripts/e2e-host.mjs` 按它的 `lithe-host.json` 取桌面端 f26ae47c3（[1lck/Lithe-IDEA#2492](https://github.com/1lck/Lithe-IDEA/pull/2492)，Core b801e8f），把 Agent Hub 0.1.0、Claude Code 0.2.0、Codex 0.3.0 的 macOS 包装进 Lithe 的无头窗口和真实 Core，在隔离的 `CODEX_HOME` 里写一份会话，由本插件的 `codex.sessions.scan` 解析；Agent Hub 用量页上 `gpt-5.5` 的调用、Token 和缓存命中率，输出速度 240.0 t/s（一轮只调用一次模型，带时长和首个令牌时间），额度页 Codex 的 5 小时窗口已用 42%、套餐和重置时间，都与会话里的数字一致，结束时插件包逐字节不变。这是无头窗口里的自动化测试，不算验收。

**验证方法**（macOS 和 Windows 各一遍）：

1. 打开“读取会话文件”，等 Lithe 读完。
2. Agent 工具窗口的历史列出最近的 Codex 会话，标题和 `codex resume` 里看到的一致；搜索一句说过的话能找到对应会话；归档的会话也在。
   打开长会话双向滚动，旧格式与新格式混合时问答和工具记录都能读回；从历史恢复后先显示旧消息，再沿原会话继续提问，重复恢复不新开会话。
3. Lithe 的 AI 管理窗口里，用量页按日、按模型的调用次数和 Token 与 Codex 的统计对得上；有子代理的会话，子代理的调用也算在内；
   输出速度排行列出用过的模型，只调用一次模型就回答的提问计入其中。
4. 用包含 #262 的桌面端打开一个启动过子代理的会话：子代理线程列出来，类别和 Codex 里看到的一致。
5. 关掉“读取会话文件”后，历史和用量里不再有 Codex 的记录。

## codex-agent-library

**能力**：清单的 `agents[].configuration` 声明 Codex 的指令文件（`AGENTS.md`）、用户技能目录（`~/.agents/skills`）和两个配置文件：
`config`（`config.toml`）和 `hooks`（`hooks.json`），都在 `$CODEX_HOME` 下，没设时在 `~/.codex` 下。指令和技能由 Core 读写；
两个配置文件由后端按 Codex 的格式解析和修改：

- `codex.configuration.read`：`[mcp_servers]` 的 stdio 和 HTTP 服务器（`enabled = false` 的带 `enabled: false`），`env` 和 `http_headers`
  连同值，`env_vars`、`env_http_headers`、`bearer_token_env_var` 只给名字，`disabled_tools`、整秒的 `startup_timeout_sec`（或 `startup_timeout_ms`）和 `tool_timeout_sec`；
  `hooks.json` 和 `config.toml` 的 `[hooks]` 里的命令 Hook，按 Codex 的 14 个事件（`hookEvents`）；Codex 自带的技能（`skills/.system`）
  和旧的用户技能目录（`skills`）里的技能，按 `skills.config` 去掉停用的；`[plugins."名字@市场"]` 启用的 Codex 插件带来的服务器、Hook 和技能，
  标为 `origin: agent`，`provider` 是插件的显示名；`targets` 说明 MCP 服务器写进 `config`，Hook 写进用户已经放 Hook 的那个文件，
  `[features] hooks = false` 时 Hook 只显示；
- `codex.configuration.edit`：在 Core 的暂存副本上加入或删除一个 MCP 服务器或 Hook，保留文件的其余内容、注释和格式；服务器写成
  `command`、`args`、`env` 或 `url`、`http_headers`，加上 `enabled = false`、`disabled_tools`、`startup_timeout_sec`、`tool_timeout_sec`，内容相同时不算改动；
  不写 `[hooks.state]`，新的 Hook 作为新的一组加在末尾，别的 Hook 的组序号不变，它们在 Codex 里的信任和开关不受影响；
- 令牌和 `projects` 的受信任目录不输出；MCP 服务器的环境变量和请求头的值只在回答的 `value` 里交给 Core，不进日志和错误；不打开 `auth.json`。
- 清单的 `configuration.mcpServers` 声明 Codex 连 stdio 和 http，保存 `environment`、`headers`、`enabled`、`disabledTools`、`startupTimeout`、`callTimeout`（[Lithe-core-rust#264](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/264)）：资源库关掉服务器时 Core 写入 `enabled = false`，不从 Codex 里取出。依据是 Codex 的 MCP 配置文档（`developers.openai.com/codex/mcp`：`enabled`、`disabled_tools`、`startup_timeout_sec`、`tool_timeout_sec`、`env`、`env_vars`、`http_headers`、`env_http_headers`、`bearer_token_env_var`）。
- 清单的 `configuration.subagents`（[Lithe-core-rust#273](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/273)）声明 `agents` 目录、扩展名 `toml` 和字段 `model`、`effort`；`codex.configuration.read` 读 Core 列出的角色文件，`codex.configuration.edit` 把整份子代理写进暂存副本（`effort` 写成 `model_reasoning_effort`）。不声明斜杠命令和规则。`read` 的 `targets.environment` 是 `config`：资源库的环境变量连值写进 `[shell_environment_policy.set]`，读回时连值报告。依据是 Codex 0.173 程序里角色文件的检查（要求 `name`、`description`、`developer_instructions`）和配置项 `shell_environment_policy.set`。
- 清单的 `configuration.hooks` 声明资源库通用 Hook 事件在 Codex 里的叫法：`turn-end` 是 `Stop`，`after-tool`、`before-tool` 是 `PostToolUse`、`PreToolUse`（`shell` 匹配 `Bash`，`edit` 匹配 `apply_patch`），`prompt-submit` 是 `UserPromptSubmit`，`session-start` 是 `SessionStart`（五种开始方式同名）。Core 按声明把通用事件翻译成 Codex 的写法再交给 `codex.configuration.edit`，读回时把符合声明的 Hook 标成通用事件；后端代码不变。依据是 Codex 的 `HookToolName`（openai/codex main，`codex-rs/core/src/tools/hook_names.rs`：改文件的工具在 Hook 里叫 `apply_patch`，`Write`、`Edit` 只是匹配时的别名）和 `codex-rs/hooks/src/events/session_start.rs`（五种开始方式）。

**证据**：

- `plugin.json` 的 `agents[].configuration`，权限 `agents.configuration`；`the_manifest_passes_cores_validation` 交给 Core 的清单校验，
  并核对文件 ID 和函数名与代码一致；`configuration.hooks` 声明的每个事件都在后端的 `EVENTS`（`hookEvents`）里，Core 不认识的通用事件过不了校验。
- `backend/src/configuration.rs`：`read_reports_what_codex_runs_and_no_value`（示例配置里放了令牌、请求头、环境变量值和受信任目录，
  变量和请求头的值只作为 `value` 出现，令牌和受信任目录不出现；关闭的服务器带 `enabled: false`、禁用工具和超时，停用的技能和插件不列；Codex 插件读版本号最大的那份，带来的条目标出来源）、`hooks_go_where_the_user_keeps_them`、
  `a_server_edit_keeps_the_rest_of_config_toml`、`a_server_put_writes_every_field_codex_keeps`、
  `a_server_put_core_would_not_send_is_refused_without_its_values`、`a_server_put_creates_config_toml`、`hooks_json_edits_keep_the_index_of_other_hooks`、
  `a_hook_put_creates_hooks_json`、`config_toml_hook_edits_keep_its_state_and_layout`、`inline_hook_arrays_are_edited_as_inline_tables`、
  `requests_core_would_not_send_are_refused`、`front_matter_reads_plain_quoted_and_block_scalars`、`versions_compare_by_number`；
  `real_configuration_leaks_no_value`（默认忽略）读本机真实配置，核对令牌不出现在回答里、变量和请求头的值只作为 `value` 出现、环境变量的值没被当成变量名、
  受信任目录只出现在命令、参数、地址和变量的值里，只输出计数。
- 2026-11-29 在 macOS 上对本机配置运行 `real_configuration_leaks_no_value`：7 个 MCP 服务器、14 个 Hook、20 个技能，
  `targets` 为 MCP 服务器写进 `config`、Hook 写进 `hooks`，0 个文件读不了，0 个条目跳过，没有值出现在回答里。

**依赖的宿主能力**：Agent 资源库（`agents` 0 内的补充 `configuration`、`agents.configuration`、`agentLibrary.*`，
[Lithe-core-rust#223](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/223)）和画资源库的桌面端界面；桌面端界面还没合入。通用 Hook 事件（`configuration.hooks`）需要 [Lithe-core-rust#272](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/272) 和画通用事件的桌面端（1lck/Lithe-IDEA#2682），都还没有发布。

**已知限制**：

- 从 Lithe 加的 Hook 要在 Codex 的 `/hooks` 里信任后才运行。
- 在 Codex 里关掉的 Hook 资源库照样列出：`[hooks.state]` 按真实路径记开关，后端读的可能是 Core 的副本，对不上这个键。
- Hook 同时放在 `config.toml` 和 `hooks.json` 里时，只能删除目标文件里的；另一个文件里的只显示。
- Codex 优先读 `AGENTS.override.md`，有这个文件时 Lithe 写进 `AGENTS.md` 的指令不生效。
- Codex 不支持 SSE 的 MCP 服务器，资源库里的 SSE 服务器写不进 Codex（`codex.configuration.unsupportedTransport`）。
- 用户自己写成 `Edit|Write`（Codex 认的别名）的 Hook 读回时不算“修改文件”，按 Codex 的原样显示；只有 `apply_patch` 算。

**最近验证**：2026-11-29，macOS（Apple Silicon），插件 0.7.0。`cargo test --locked` 通过，`cargo clippy --all-targets -- -D warnings` 无警告，
另加上面的真实配置核对。还没有装进 Lithe 运行，也没有在 Windows 上运行。

**验证方法**（macOS 和 Windows 各一遍）：

1. 用含资源库界面的桌面端安装插件包，允许 `agents.configuration`。`config.toml` 里有几个 MCP 服务器（其中一个 `enabled = false`、一个带 `env`），
   `hooks.json` 里有几个 Hook，装一个带技能或 MCP 服务器的 Codex 插件。
2. 资源库里 Codex 的 MCP 服务器和 Codex 里 `/mcp` 看到的一致，停用的不列；带 `env` 的服务器只显示变量名。Hook 与 `/hooks` 一致；
   Codex 插件带来的条目标出插件名，不能修改。
3. 从资源库给 Codex 打开一个 MCP 服务器和一个 Hook：`config.toml` 和 `hooks.json` 里出现它们，其余内容和注释不变；
   在 Codex 的 `/hooks` 里信任新的 Hook 后它会运行，原来已信任的 Hook 不用重新信任。再关掉它们：文件回到原样（末尾的空组被去掉）。
4. 在资源库里改指令、给 Codex 链接一个技能：`AGENTS.md` 和 `~/.agents/skills` 跟着变，Codex 新会话里能用。
5. Lithe 的日志里只有类别代码和次数，没有名称、命令、路径或值。安装目录的文件不变。

## codex-providers

**能力**：清单的 `agents[].configuration.providers` 声明 `codex.providers.read`、`codex.providers.edit` 和支持的修改
`addProvider`、`updateProvider`、`removeProvider`、`setModel`、`setEffort`、`setSpeed`、`setProvider`。按 Codex 0.173 的源码：

- `codex.providers.read`：`config.toml` 顶层的 `model`（来源 `user`）和 `model_provider`（没写时是内置的 `openai`，来源 `default`）；
  Codex 内置的 `openai`、`amazon-bedrock`、`gcp`、`amazon-bedrock-runtime`、`ollama`、`lmstudio`（`builtIn`，协议 `responses`）；
  `[model_providers.<ID>]` 里用户定义的供应商：名称（没写时用 ID）、`base_url`（不带凭据时才给）、`env_key`、`wire_api`，
  `http_headers` 和 `env_http_headers` 的请求头名、`query_params` 的参数名，`env_http_headers` 引用的变量名进 `environmentNames`；
  `$CODEX_HOME/<名字>.config.toml` 配置档的模型和供应商（来源 `profile`，带路径，最多 64 个，只显示）；`targets` 指向 `config`；
- 推理强度 `model_reasoning_effort` 和速度 `service_tier`（来源 `user`；没写时是所选模型在清单里的默认值，来源 `default`）；
  用 OpenAI 自己的接口（`model_provider` 是 `openai`、没有 `openai_base_url`）时列出模型清单 `models`：先用 `$CODEX_HOME/models_cache.json`
  （写它的 Codex 不比快照旧时），否则用插件的快照 `backend/src/model-catalog.json`（Codex 0.173.0 `codex debug models --bundled` 里
  `visibility: "list"` 的 11 个模型，由 `scripts/model-catalog.mjs` 生成）；`efforts` 按 none 到 ultra 排，`speeds` 是标准速度 `default` 加上模型的
  `service_tiers`（如 `priority`，Codex 叫 Fast）。用别的供应商时 `models` 为空。Codex 没有能配置的模型菜单，不回答 `modelMenu`；
- `codex.providers.edit`：在 Core 的暂存副本上加、改、删一个自定义供应商，或换 `model`（可带推理强度和速度）、`model_reasoning_effort`、
  `service_tier`、`model_provider`，其余内容、注释和格式不变；
  改供应商只写 `name`、`base_url`、`env_key`、`wire_api`，带 `key` 时写 `experimental_bearer_token`、带 `clearKey` 时删掉它
  （[openai/codex `350d8a47`](https://github.com/openai/codex/blob/350d8a47/codex-rs/model-provider-info/src/lib.rs#L177-L180)），
  别的键和原来不能显示的地址都留着；
- 每个非内置供应商回答 `keySet`（`experimental_bearer_token` 非空）；
- 请求头（`editsHeaders`）：读取回答 `headers`（写了值的标 `valueSet`，取自环境变量的带 `variable`）；加、改供应商带上 `headers` 时，
  给了值的写进 `http_headers`、同名的 `env_http_headers` 去掉，没给值的留着，没列出的删掉，没有这个请求头时拒绝（`codex.providers.unknownHeader`）；
- 预设 `presets` 只有一个协议预设 `openai-responses`（Codex 只说 Responses），不列厂商或中转站；带基础协议名 `wire: "responses"`，全局供应商据此匹配（Lithe-core-rust#355）；
- `codex.providers.probe`（`probes`：`fetchModels`、`testConnection`）：用户要求时 `GET <base_url>/models` 或向 `<base_url>/responses`
  发 `{model, input: "ping", max_output_tokens: 16, store: false}`，密钥按 Codex 的次序找，不跟随重定向，按状态码归类，只回答分类、状态码、
  服务器的错误代码和耗时；`openai` 没填密钥、Bedrock、Vertex AI 和别的协议回答 `unsupported`，要变量里的密钥而变量没设回答 `noKey`，都不发请求；
- 请求头、查询参数、环境变量和密钥的值、带凭据的地址都不输出，密钥只写不读回；不打开 `auth.json`，不运行 `codex`；
  只有探测读进程环境、联网。

**证据**：`plugin.json` 的 `agents[].configuration.providers`；`the_manifest_passes_cores_validation` 交给 Core `53649830` 的清单校验，
核对函数名和修改名单与代码一致，并确认不认识的修改会被拒。`backend/src/providers.rs`：`read_reports_models_and_providers_and_no_value`、
`an_absent_config_reports_the_defaults`、`edits_keep_the_rest_of_config_toml`、`changes_codex_cannot_hold_are_refused`、
`a_key_is_written_into_config_toml_and_never_read_back`、`every_declared_operation_is_handled`、
`openai_lists_its_models_with_the_effort_and_speed_in_use`、`effort_and_speed_edits_keep_the_rest_of_config_toml`、
`request_headers_are_written_kept_and_removed_as_listed`；`backend/src/probe.rs` 的 9 个测试（本机回环测试服务器）；
`backend/src/models.rs`：`the_snapshot_lists_codex_0_173_models_in_its_order`、`a_cache_of_this_codex_or_a_newer_one_wins`、
`an_older_or_unreadable_cache_falls_back_to_the_snapshot`；每个回答先过一遍照抄 Core
`ProvidersSnapshot::check` 的检查（含 #263 的模型、推理强度和速度），每次修改后再读一遍，像 Core 那样核对改动显示出来；密钥只用合成的 `test-key-not-real`，
核对回答和错误都不含它。

**依赖的宿主能力**：Agent 资源库的模型与供应商（`agents` 0 内的补充 `configuration.providers`，
[Lithe-core-rust#248](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/248)，密钥和 `listKeptBy` 是 [#249](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/249)，Lithe 桌面端 0.8.25 起包含）；模型清单、推理强度和速度
（[#263](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/263)，已合入 Core main，还没有发布的桌面端包含它）；
请求头、预设和探测（[#266](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/266)，已合入 Core main，还没有发布的桌面端包含它）。

**已知限制**：

- Codex 的供应商没有开关，加、改时带 `enabled` 被拒（`codex.providers.noEnabledState`）；不声明 `setProviderEnabled`。
- 配置档只能用 `codex --profile <名字>` 选，`config.toml` 里没有“当前配置档”，所以不回答 `profile`，不声明 `setProfile`。
- 正在用的供应商不能删，要先换一个（`codex.providers.inUse`）。
- `CODEX_OSS_PORT`、`CODEX_OSS_BASE_URL` 能改 Ollama、LM Studio 的地址，它们是 Codex 进程的环境变量，后端看不到，地址按默认值显示。
- 不回答 `cliVersion`：后端拿不到 `codex` 的路径，版本由 Lithe 按 `toolDefinitions` 自己识别。
- Codex 先用 `env_key`：同一个供应商带 `env_key` 又写密钥时拒绝（`codex.providers.keyWithVariable`）；用 `auth`、`aws` 登录的供应商不能写密钥
  （`codex.providers.keyNotAllowed`）。用户自己已同时写了两者时，不涉及密钥的修改不拒。
- 密钥明文写在 `config.toml`，插件不改文件权限；Core 改文件前的备份也会含密钥。
- 模型清单只在用 OpenAI 自己的接口时列出；用别的供应商或换了 `openai_base_url` 时不列，Lithe 不限制设哪个模型。
- `models_cache.json` 比快照旧时不用。Codex 升级后要用 `scripts/model-catalog.mjs` 更新快照。
- 全局模型由 Core 决定激活列表。`setProviderModels` 只改 `lithe-models.json` 的暂存副本，`providers` 缓存各供应商的完整投影供回读（含 `[]`），顶层 `models` 只列当前供应商的模型。`setProvider` 只改 `config.toml` 的暂存副本，按目标供应商是否有模型挂接或移除 Lithe 清单。用户的其他清单不会被替换，冲突时拒绝同步非空列表（`codex.providers.catalogConflict`）。
- 依赖 Core 在首次为当前供应商写目录后调用 `setProvider`，并在切换后重发 `setProviderModels`。两次操作之间，或在插件外手动切换后，目录可能尚未刷新；清空列表只清空目录内容，移除 Lithe 指针需 `setProvider`。
- Codex 没有能配置的模型菜单，不声明 `setModelMenu`；Lithe 里隐藏模型只影响 Lithe 自己的选择器。

**最近验证**：2026-12-04，macOS（Apple Silicon），未发布工作区，固定 Core `53649830`。`cargo test --locked`、
`cargo clippy --all-targets --locked -- -D warnings`、`cargo fmt --check` 通过。还没有装进 Lithe 运行，也没有在 Windows 上运行。

**验证方法**（macOS 和 Windows 各一遍）：

1. 用含模型与供应商界面、包含 #248 的桌面端安装插件包，允许 `agents.configuration`。`config.toml` 里设好 `model`、
   一个带 `env_key`、`http_headers` 和 `query_params` 的自定义供应商，再放一个 `<名字>.config.toml` 配置档。
2. AI 管理窗口里的模型、当前供应商、供应商列表和配置档与 `config.toml` 一致；请求头和查询参数只显示名字。
3. 在 Lithe 里加一个供应商、改它的地址、换成它、换默认模型：`config.toml` 里出现对应的改动，其余内容和注释不变；
   `codex` 新会话用的是新模型和供应商。删掉正在用的供应商被拒，换回 `openai` 后再删成功。
4. 给一个没有 `env_key` 的供应商填密钥：`config.toml` 出现 `experimental_bearer_token`，界面只显示“已设置”；清除后这一行消失。
5. 用包含 #263 的桌面端：用 `openai` 时模型清单和 Codex 的 `/model` 一致，换推理强度、速度后 `config.toml` 的 `model_reasoning_effort`、
   `service_tier` 跟着变，`codex` 新会话用的是它们；换成自定义供应商后不再列模型。
6. Lithe 的日志里没有地址、变量值、密钥或请求头值。安装目录的文件不变。

## codex-usage-features

**能力**：清单的 `agents[].usage` 声明 `{"customPrices": true, "rateLimitAlerts": true}`。Lithe 据此允许用户给 Codex 的模型设自己的价格（每百万 Token 的美元价），给 Codex 上报的额度窗口设提醒（每个窗口最多 4 个 1–100 的百分比）。价格和提醒由 Core 校验并保存在 Lithe 的数据目录
（`usage-settings.json`），插件的后端不参与，也不读写这份文件。没有声明 `rateLimits` 和 `exchangeRates`：
插件没有当场读取额度和汇率的后端函数，Lithe 点“刷新额度”或获取汇率时提示该插件不支持。

**证据**：`plugin.json` 的 `agents[].usage`；`the_manifest_passes_cores_validation` 交给 Core `b6957ad6` 的清单校验，
核对声明的取值，并确认空的 `usage` 被拒。

**依赖的宿主能力**：Agent 的用量功能声明与 `agentUsage.*`（`agents` 0 内的补充，
[Lithe-core-rust#267](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/267)，已合入 Core main，还没有发布的桌面端包含它）。

**验证方法**：

1. 装上插件，在 Lithe 的 AI 管理窗口打开用量页。设置提醒后，额度卡片的窗口下方显示“提醒 50% · 90%”；用量达到时显示“已到 N% 提醒”。
2. 给 Codex 的一个模型设价格后，这个模型的请求费用按新价格重算；删掉价格后回到原来的费用。
3. 点“刷新额度”提示该插件不支持，Core 没有调用插件。
