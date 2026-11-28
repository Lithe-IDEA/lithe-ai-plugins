# 功能矩阵

本页记录 Agent Hub 插件自己的跨平台功能状态。Lithe 主仓库的功能矩阵（`shared/platform-feature-matrix/`）
只记录宿主能力，不收录插件能力（[1lck/Lithe-IDEA#1915](https://github.com/1lck/Lithe-IDEA/pull/1915)）。
插件能力的状态、证据和验证方法在这里维护，改动插件行为的 PR 同时更新本页。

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
| `agent-hub-usage` | 用量页和额度页：按日、Agent、模型统计调用、Token、费用和速度，额度窗口和重置时间 | implemented / pending | implemented / pending | 2026-11-28 macOS 后端测试和宿主端到端测试通过（插件 0.1.0，桌面端 #2492 的 6066c6a5d，Core 76ab475）；原生窗口和 Windows 未验收 |
| `agent-hub-resources` | 资源页和模型与供应商页：经 `agentHub.*` 函数汇总各 Agent 插件的资源、模型和供应商，双击打开项目文件 | implemented / pending | implemented / pending | 2026-11-28 macOS 后端测试和宿主端到端测试通过（插件 0.1.0，和 Claude Code 0.4.0、Codex 0.5.0 一起，桌面端 6066c6a5d）；原生窗口和 Windows 未验收 |

## agent-hub-usage

**能力**：工具窗口“Agent Hub”的用量页和额度页。后端用 `lithe/host/agents/usage` 读 Core 汇总的本机会话记录：

- 用量：范围为今天、近 7 天、近 30 天、近 90 天，按本机时区的整天计算；按日、Agent、模型分组，列出调用次数、失败次数、
  输入、输出、缓存读写、推理 Token、缓存命中率和按 API 价格折算的费用，并给出合计；Core 返回 `speeds` 时按模型列出输出速度中位数。
- 额度：每个 Agent 各额度窗口的已用比例、重置时间、套餐名和更新时间，用到 70% 标黄、90% 标红。
- 用户还没有允许读取会话记录、记录正在更新、读取失败，各有一句说明；点“刷新”重新读取。

画面在回答视图事件时立即给出，用量在后台线程读取，读完后用 `lithe/host/views/refresh` 请宿主重画。

**证据**：

- `io.github.lithe-idea.agent-hub/plugin.json`：`toolWindows` 的 `io.github.lithe-idea.agent-hub.hub`，权限 `agents.usage.read`、`views.refresh`。
- `backend/src/usage.rs`：解析 `agents/usage` 的回答，未知字段忽略、数字和比例超出范围的丢弃。
- `backend/src/render.rs`：`every_view_passes_cores_check` 把四页在六种用量状态、五种插件状态、三种分组、两种语言下的画面交给
  Core 的 `lithe_plugin_ui::check`；`usage_tab_sums_rows_and_ranks_models_by_calls`、`quota_tab_names_the_agent_and_warns_near_the_limit`。
- `backend/src/hub.rs`：`usage_params_cover_whole_local_days`（范围从本地零点到明天零点）、
  `plans_read_usage_on_change_and_peers_per_context`（改范围或分组重读用量，换工作区上下文重读插件）。
- `backend/src/main.rs`：`the_view_loads_in_the_background_and_asks_for_a_refresh`，用进程内管道模拟 Core 走一次完整会话。
- `e2e/host/desktop/internal/workbench/agent_hub_e2e_test.go`：`TestAgentHubShowsUsageQuotaResourcesAndProvidersOfTheAgents`，
  在 Lithe 桌面端的无头窗口和真实 Core 里装上本插件和 Claude Code、Codex 插件的包，从隔离 HOME 里的两份会话读到
  用量（按日、按模型、输出速度）和额度，检查画面上的数字，结束时三个插件包逐字节不变。
- `e2e/host/desktop/internal/workbench/agent_hub_visual_e2e_test.go`：`TestVisualAgentHub`，同一套数据在深色英文、浅色中文下的截图，
  四页都拍，放在 `docs/assets/e2e/`。

**依赖的宿主能力**：Agent 能力（API-45）的 `lithe/host/agents/usage` 和 `agents.usage.read` 权限
（[1lck/Lithe-IDEA#2492](https://github.com/1lck/Lithe-IDEA/pull/2492)，固定的 Core 包含 [Lithe-core-rust#216](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/216)
和 [#217](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/217)），还没有桌面端版本包含；输出速度来自 #217，Core 不返回时这一节不显示。
插件视图（`ui` 0）和视图刷新。

**最近验证**：2026-11-28，macOS（Apple Silicon），插件 0.1.0。`cargo test --locked` 30 项通过，
`cargo clippy --all-targets -- -D warnings` 无警告，`node scripts/package.mjs --platforms darwin` 和 `scripts/package/*.test.mjs` 通过，
Lithe Store 的 `checkManifest` 通过。宿主端到端测试：`node scripts/e2e-host.mjs` 按 `lithe-host.json` 取桌面端
6066c6a5d（#2492，Core 76ab475），装上本插件 0.1.0、Claude Code 0.4.0、Codex 0.5.0 的 macOS 包，`TestAgentHubShowsUsageQuotaResourcesAndProvidersOfTheAgents` 通过；
`TestVisualAgentHub` 两组截图已检查。这是无头窗口里的自动化测试，不算验收；原生窗口里的验证方法还没走，也没有在 Windows 上运行。

**验证方法**（macOS 和 Windows 各一遍）：

1. 用包含 #2492 的桌面端安装插件包和至少一个 Agent 插件（Claude Code 或 Codex），在 **设置 → AI → Agent** 打开它的“读取会话文件”。
2. 打开底部的 Agent Hub：用量页按日列出最近的调用，合计和 CLI 自己的统计对得上；切到按 Agent、按模型，换四个范围，每次都很快出现“正在读取…”再变成数据。
3. 关掉“读取会话文件”后点刷新：用量页说明要去设置里打开，不报错。
4. 在 Agent 会话里用掉一些额度后打开额度页：显示窗口、已用比例和重置时间，和 CLI 的 `/status` 一致。
5. 中英文、浅色和深色外观下都看一遍，文字不裁切。安装目录的文件不变。

## agent-hub-resources

**能力**：资源页和模型与供应商页。后端用 `lithe/host/functions/providers` 找到导出 `agentHub.describe`、`agentHub.resources`、
`agentHub.providers`（版本 1）的插件，在当前工作区上下文里逐个调用（[docs/agent-hub-functions.md](agent-hub-functions.md)）：

- 资源页：九个类别的树，标出范围和是否停用；资源在打开的项目里时，双击用 `lithe/host/editor/open` 打开；项目以外的只显示位置。
- 模型与供应商页：当前模型、模型来源、当前供应商，配置里的供应商（地址去掉凭据部分、存放密钥的环境变量名）和配置档。
- 多个 Agent 时可以只看一个；没有回答的插件在顶部列出；没有打开项目时提示先打开项目。

**证据**：

- `plugin.json`：`pluginFunctions.calls`，权限 `workspace.metadata`、`editor.open`。
- `backend/src/peers.rs`：逐字段检查插件回答（`describe_keeps_valid_distinct_agents` 等），地址去掉用户名、密码、查询参数和片段，
  环境变量名只接受合法名字，项目路径只接受普通相对路径。
- `backend/src/render.rs`：`resources_tab_groups_by_category_and_maps_project_files`、`a_renamed_folder_is_not_opened`、
  `providers_tab_shows_names_without_values`、`full_resource_lists_fit_the_tree_budget`（三个插件各 2000 条资源仍在树的预算内）。
- `backend/src/main.rs`：模拟会话里，导出版本 2 的插件不被调用，其中一个函数超时的插件列为没有回答，双击资源发出带正确 Root ID 的打开请求。
- `e2e/host/desktop/internal/workbench/agent_hub_e2e_test.go`：同一个宿主端到端测试里，隔离 HOME 下写了两个 CLI 的用户配置和项目里的
  `AGENTS.md`、`CLAUDE.md`、`.mcp.json`（名称和地址都是编的，不含密钥）。资源库页列出两个插件找到的指令和 MCP 服务器，标明 Agent 和范围，
  用户目录下的位置是 `~/…`、不出现 HOME 的真实路径；供应商页显示两个 Agent 的当前模型和模型来源，以及 Codex 配置里自定义供应商的地址和密钥变量名。

**依赖的宿主能力**：跨插件调用（`pluginFunctions` 0）、工作区服务、编辑器打开，都在固定 Core #216 的 #2492 里；
还需要至少一个导出 `agentHub.*` 的 Agent 插件。

**最近验证**：同 `agent-hub-usage`，Claude Code 0.4.0、Codex 0.5.0 的包和本插件一起装在无头窗口里，两页的检查都通过。
这是自动化测试，不算验收；没有在原生窗口里双击打开过文件，也没有在 Windows 上运行。

**验证方法**（macOS 和 Windows 各一遍）：

1. 装好 Agent Hub 和 Claude Code、Codex 插件，打开一个有 `CLAUDE.md`、`AGENTS.md`、`.mcp.json` 的项目。
2. 资源页列出两个 Agent 的指令、MCP 服务器、技能、命令等，和 CLI 里 `/memory`、`/mcp` 看到的一致；双击 `CLAUDE.md` 在编辑器里打开；
   用户目录里的文件只显示 `~/...` 位置。
3. 模型与供应商页显示的模型和供应商与 CLI 配置一致；环境变量和密钥只有名字，没有值。
4. 停用其中一个 Agent 插件后点刷新：它从列表里消失；关闭项目后两页提示先打开项目。
5. 多根工作区里，资源显示“文件夹名/路径”，双击打开对应文件夹里的文件。
