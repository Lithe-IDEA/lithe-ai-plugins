# Pi 插件

在 Lithe 的 Agent 工具窗口里使用 [Pi](https://pi.dev)（命令 `pi`）和
[Oh My Pi](https://github.com/can1357/oh-my-pi)（命令 `omp`），
把它们的会话记录交给 Lithe Core，并读写 Pi 自己的 MCP 服务器、供应商、默认模型和思考等级配置。

一个插件提供两个 Agent：装了哪个就能用哪个，在 Agent 列表、对话和用量里分别显示为 Pi 和 Oh My Pi。

Pi 是一个开源的 coding agent，原生 TypeScript 实现，RPC 模式和 SDK 都在
`@earendil-works/pi-coding-agent` 里。插件通过 Pi 的 RPC 模式（`pi --mode rpc`）与它对话：
每行一条 JSON，标准输入是命令，标准输出是回答和事件。插件不启动 Pi，也不碰它的凭据；
Core 启动和回收进程，用户自己的提示、对话框回答和设置选择经插件转成 RPC 命令。

## 安装

需要 Lithe 桌面端 `desktop-v0.8.21` 或更新版本（插件契约 v0，清单里声明了
`agents[].configuration`）。Pi 需要先安装：插件不下载二进制，但可以在插件管理里用 npm 安装
`@earendil-works/pi-coding-agent`（macOS/Linux，需要 Node.js 22.19+）；Windows 请用 Pi 官方
安装脚本或手动安装。

- Lithe Store 收录后，在 设置 → 插件 → 插件市场 搜索 Pi 安装。
- 或下载对应平台的 ZIP，在 设置 → 插件 → 从文件安装… 中选择，核对 SHA-256 后确认。

插件按 `pi --version` 探测版本。RPC 会话按 Pi 1.7.0 编写，模型列表、思考等级和恢复命令
按 Pi 1.8.0 核对。更早的版本可能缺少 RPC 命令或字段；升级 Pi 后如果会话打不开，
先看下面的“已知限制”。

## 能做什么

| 能力 | 状态 | 说明 |
| --- | --- | --- |
| 原生会话 | 支持 | Agent 窗口里发提示、看回复、取消当前回合 |
| 流式文本与思考 | 支持 | 文本和 thinking 增量到达；完成的消息不会重复显示 |
| 工具调用 | 支持 | 显示工具名、标题、路径、编辑 diff 和输出；Pi 自带工具默认不询问 |
| 权限确认 | 支持 | Pi 扩展的 `confirm` / `select` 对话框会变成 Lithe 的权限请求 |
| 文本问题 | 支持 | Pi 扩展的 `input` / `editor` 对话框会变成一个文本问题；回答后交回 Pi，回合结束时仍未回答的会被取消 |
| 回合中补充输入 | 支持 | 回合进行中发送的内容交给 Pi 的 `steer`；Pi 接受后才显示为已接受 |
| 执行命令 | 支持 | Core 支持时，`bash`、`powershell`、`shell` 等执行类工具的命令行随工具调用显示 |
| 模型与思考等级 | 支持 | 模型列表来自 `get_available_models`，思考等级来自 `get_available_thinking_levels` |
| 模型与供应商 | 支持 | 读写 `models.json` 里的自定义供应商，以及 `settings.json` 里的默认模型和默认供应商；密钥只写入，不回显。`models.json` 的 `//` 注释和尾逗号照 Pi 的规则读取，修改时保留（见“配置文件的写法”）。加供应商时有四个协议预设：OpenAI Chat Completions（`openai-completions`）、OpenAI Responses（`openai-responses`）、Anthropic Messages（`anthropic-messages`）、Google Gemini（`google-generative-ai`），地址和密钥由用户填；不列厂商或中转站。每个预设带 Lithe 的基础协议名 `wire`（`chatCompletions`、`responses`、`anthropicMessages`、`geminiGenerateContent`），Lithe 全局供应商清单里说同一协议的供应商据此出现在本插件的模型选择里（Lithe-core-rust#355）。用户在 Lithe 里为 Pi 激活全局供应商的模型时，Core 先加上或更新该供应商在 `models.json` 里的条目，再用 `setProviderModels` 把条目的 `models` 改成激活的那些模型（按激活顺序；已有模型保留它的其他字段，没激活的删掉；全部取消时留下空的 `models` 和条目本身），Pi 自己的模型切换也就只列这些；读取时每个供应商报告它 `models` 里的模型 ID（Lithe-core-rust#356）。用户要求时，插件替他列出供应商提供的模型，或按供应商的协议发一个最小的请求试连接，只回答结果分类、状态码和服务器的错误代码（见“已知限制”） |
| 模型列表 | 部分 | 默认供应商是 `models.json` 里的自定义供应商时，列出它的模型、各自可用的思考等级和上下文长度；内置供应商不列（见“已知限制”） |
| 默认思考等级 | 支持 | 读写 `settings.json` 的 `defaultThinkingLevel`，模型有自己的 `modelThinkingLevels` 条目时读写该条目 |
| 速度 | 不适用 | Pi 没有速度设置 |
| 模型菜单 | 不支持 | 不改 `enabledModels`（见“已知限制”） |
| 恢复会话 | 支持 | Agent 窗口用 Pi 的会话 ID 以 `--session <id>` 重新打开；终端里运行 `pi --session <id>` |
| 子代理线程 | Oh My Pi 支持 | Oh My Pi 的子代理归到启动它的会话；Pi 的会话文件不记录子代理（见“已知限制”） |
| 提示附件 | 支持 | 图片按 base64 交给 Pi；其他文件以 `[@名称](file:///…)` 链接写进提示 |
| 会话记录 | 支持 | 读取 `~/.pi/agent/sessions/**/*.jsonl`：标题、工作目录、消息、用量、搜索；Lithe 要提示范围时每次调用（压缩除外）另报它之前最近一句用户提示所在的行；每次调用报回复里的工具调用数（`toolUses`），`stopReason` 为 `aborted`（用户停止）的报为已取消（`cancelled`）；每次调用报用途（`purpose`），对话是 `main`，压缩和离开分支时的摘要是 `compact`，Lithe 按它分组和筛选用量 |
| 用量统计 | 支持 | 每个 assistant 消息的 input/output/cache/reasoning 计入；工具结果自己的模型调用不计 |
| 自定义价格 | 支持 | 清单在 Agent 上声明 `usage.customPrices`：用户可以在 Lithe 的用量页给 Pi 的模型设自己的价格，由 Core 保存；Pi 没有额度窗口，不声明额度提醒，也没有当场读取额度和汇率的后端函数 |
| MCP 服务器 | 支持 | 读、增、删用户级 `mcp.json`；环境变量和请求头连同值交给 Core，资源库能连值写入和导入 |
| 指令文件 | 支持 | 资源库写 `~/.pi/agent/AGENTS.md` |
| 技能目录 | 支持 | 资源库链接到 `~/.pi/agent/skills` |
| 斜杠命令 | 支持 | 资源库的命令写成 `~/.pi/agent/prompts/<名字>.md` 提示模板（`$PI_CODING_AGENT_DIR` 下时跟着走），读写 `description` 和 `argument-hint`，其余 front matter 键原样保留 |
| 子代理、规则、环境变量 | 不支持 | Pi 没有子代理和规则，也没有给它启动的进程设变量的设置 |
| 终端 / 更新 | 支持 | 在终端里运行 `pi`，恢复会话运行 `pi --session <id>`；更新运行 `pi update` |

## 已知限制

- **Pi 自带工具不会先问用户。** `read`、`bash`、`edit`、`write` 等工具在 RPC
  模式里直接执行；Lithe 只能在工具执行后显示调用和结果。只有 Pi 扩展主动发起的
  `confirm` / `select` 对话框会变成 Lithe 的权限请求。需要逐条确认时，请在 Pi 里配置
  带权限门的扩展，或使用 Pi 自己的交互模式。启动参数 `permissions` 是 `full` 或 `unattended: true`
  时加 `--auto-approve`。
- **文本问题只有一个文本框。** Pi 的 `input` / `editor` 对话框每次只问一个问题，Lithe 把它
  显示成一个文本问题；Pi 没有选项式的对话框，所以不会出现选项。
- **供应商列表只含 `models.json` 里的供应商。** Pi 内置的供应商（如 `anthropic`）不在文件里，
  不列出，也不能在 Lithe 里设为默认供应商；要用它们，在 Pi 里选。
- **模型列表只在默认供应商是自定义供应商时给出。** Pi 的 `/model` 列出所有凭据可用的供应商的模型：
  Pi 安装里自带的内置目录、`models.json` 的供应商和扩展注册的供应商。凭据是否可用要看
  `auth.json`、环境变量和登录状态，插件不读；内置目录在 Pi 的安装目录里，后端拿不到。列不全的
  列表会让 Lithe 拒绝设置没列出的模型，所以只在 `settings.json` 的 `defaultProvider` 是
  `models.json` 里的自定义供应商（不是内置供应商 ID、没有 `oauth` 登录）时列出它的模型，那正是
  Pi 对这个供应商的完整列表；其余情况列表为空，Lithe 不限制可设的模型。同 ID 的后一个模型替换
  前一个，`modelOverrides` 叠加在上面；任一模型缺 `api` 或 `baseUrl`、或长度不是正数时，Pi 不加载
  这个供应商，Lithe 也不列。
- **思考等级写到决定它的那个设置。** Pi 启动时取 `modelThinkingLevels["<供应商>/<模型>"]`，
  没有就取 `defaultThinkingLevel`，再没有就用 `medium`，然后按模型能用的等级就近调整。Lithe 显示
  的是存下来的值，不是调整后的值；修改时模型有自己的条目就改那一条，否则改
  `defaultThinkingLevel`（Pi 的 `/thinking` 也存这里），所以切模型时带上的等级可能对其他模型也生效。
  没有 `reasoning` 的模型不能选思考等级，Pi 会关闭思考。`settings.json` 的其他键和顺序原样保留，
  缩进和有无末尾换行照原文件（Pi 自己写的文件是两格缩进、没有末尾换行）。
- **不改模型菜单。** Pi 最接近菜单的是 `enabledModels`：`/scoped-models` 保存的模式（通配符、
  模糊名、`:<等级>` 后缀），对所有供应商生效，决定启动模型和 Ctrl+P 的循环。它不是 Lithe 列出的
  模型清单，写它会替换用户为其他供应商写的模式，所以不声明 `setModelMenu`。
- **Pi 不报告子代理线程。** Pi 本身没有子代理：会话文件里只有一棵消息树，分支是同一个会话的不同
  路径，不是子代理；扩展另起的 Pi 进程有自己的会话文件，不记录父会话；用量条目也没有线程 ID。
  Lithe 要求线程时，插件不返回 Pi 的线程。
- **在终端里恢复别的项目的会话会先问。** 终端恢复在会话的工作目录里运行
  `pi --session <id>`；会话属于另一个项目时，Pi 1.8.0 会先问是否复制一份到当前项目。
- **供应商密钥只写入，不读取。** `auth.json`（Pi 的登录凭据）从不打开。`apiKey` 为
  `!命令` 的，Lithe 不执行命令，也不显示其结果；`$NAME` 只显示变量名。Pi 没有供应商的启用开关，
  所以没有启用和停用。
- **获取模型和测试连接只在用户要求时联网，只发 Pi 会发的请求。** `pi.providers.probe` 按供应商的 `api` 照 pi-ai 1.8.0
  的写法发一个请求：OpenAI 两种协议是 `GET <baseUrl>/models`，以及 `POST <baseUrl>/chat/completions`（`max_completion_tokens`，
  `compat.maxTokensField` 是 `max_tokens` 时用它）或 `POST <baseUrl>/responses`，最多 16 个输出令牌；Anthropic 是
  `GET <baseUrl>/v1/models` 和 `POST <baseUrl>/v1/messages`（`x-api-key`，`sk-ant-oat` 令牌作为 Bearer，带 `anthropic-version`）；
  Gemini 是 `GET <baseUrl>/models` 和 `POST <baseUrl>/models/<模型>:generateContent`（`x-goog-api-key`），后两种最多 1 个输出令牌。
  `authHeader: true` 时另带 Bearer。密钥依次取这次填的、`apiKey` 指向的环境变量（没设就是 `noKey`，什么都不发）、写在
  `apiKey` 里的值；`!命令` 形式的密钥或请求头从不执行，回答 `unsupported`。测试连接的模型用这次给的，没给时默认供应商用
  `defaultModel`，否则用 `models.json` 里它的第一个模型。不跟随重定向；代理和证书与最新版本检查相同（`HTTPS_PROXY`、
  `settings.json` 的 `httpProxy`、`NODE_EXTRA_CA_CERTS`、`NO_PROXY`）。密钥、请求头的值和服务器的消息不进回答、错误和日志；
  `auth.json` 仍不打开，所以用 Pi 登录的内置供应商不能在 Lithe 里探测。
- **扩展对话框的超时不单独计时。** Pi 可能按请求里的 `timeout` 自己选用默认值；
  此时再回答，Pi 会忽略，Lithe 的授权卡片会留到本回合结束。
- **带注释的 `models.json` 个别修改会被拒绝。** 插件改完后按 Pi 的方式重新读一遍，结果不完全
  符合这次修改、或会丢掉别处的注释时不写文件，返回 `pi.providers.commentsNotKept`，需要直接编辑
  文件；详见“配置文件的写法”。
- **删除供应商不会改默认供应商。** 删除 `models.json` 里的供应商时，`settings.json` 的
  `defaultProvider` 不会同步修改，因为一次变更只写一个文件。若删的是默认供应商，默认项会继续指向
  已删除的 ID，需要重新设置默认供应商。
- **只读写用户级 `mcp.json`。** 项目里的 `.pi/mcp.json` 属于项目，Lithe 的资源库不改它。
  `enabled: false` 的服务器仍在文件里，但不会列在资源库。
- **不自动批准项目信任。** Pi 的项目本地 `.pi` 配置要项目信任后才加载；插件不会传
  `--approve`，所以这些内容由用户在 Pi 里自己信任。项目 `AGENTS.md` 等上下文文件仍由 Pi
  自己读取；用户级配置不受影响。
- **只声明 `AGENTS.md`。** Pi 还支持 `AGENTS.override.md`、`CLAUDE.md` 和项目级上下文；
  资源库只列用户级 `AGENTS.md`，其余仍由 Pi 自己读取。
- **不读 `settings.json` 里的 `sessionDir`。** 会话根只覆盖 `PI_CODING_AGENT_SESSION_DIR`
  和默认的 `<agent-dir>/sessions`；用 `sessionDir` 把会话移到别处时，Lithe 不会跟过去。
- **不支持 legacy SSE 传输。** 与 Pi 一样，只支持 stdio 和 streamable HTTP；在资源库里
  放 SSE 服务器会被拒绝，并提示改用 HTTP URL。
- **Pi 扩展、Pi 包、codemode 和 tool_search 不由 Lithe 管理。** 它们仍按 Pi 自己的
  `settings.json` 加载；Lithe 只负责会话和 MCP 配置。
- **没有计划（plan）事件和额度窗口。** Pi 的 RPC 没有对应事件；用量按 token 和费用记录，
  额度面板由 Lithe Core 汇总。
- **分支会话按文件顺序读。** Pi 的会话是树；会话记录按文件追加顺序扫描，切换分支后旧分支
  的消息仍会出现在历史里。搜索和统计因此可能比 Pi 自己的会话树多一点。

## Oh My Pi

Oh My Pi 由 Pi 分出，RPC 协议和会话文件大体相同，插件按 19.8.14 核对，处理了这些差别：

- **回合结束**：以 `prompt_result` 为准；后台任务还没完时（`sessionSettled: false`）等到 `session_settled`。
- **工具审批**：在 Lithe 里显示允许、本会话内都允许、拒绝。是否要审批由 Oh My Pi 自己的配置决定。
- **命令和技能**：由 `available_commands_update` 推送，不需要另外询问。
- **会话记录**：读标题、思考等级、耗时和首个令牌时间；标题生成等对话以外的调用（`model_usage`）按它自己的用途计入用量。
- **子代理**：文件在所属会话的同名目录里，归到最外层会话，类别取 `session_init.agent`。
- **分叉**：从别的会话分叉出来的会话报告来源会话；只是换文件继续（`continuationOf`）的不算分叉。

| 内容 | 路径 |
| --- | --- |
| 会话 | `$PI_CODING_AGENT_DIR/sessions`、`~/.omp/agent/sessions`；另读 `~/.omp/profiles/*/agent/sessions` 和 `$XDG_DATA_HOME/omp/sessions` |
| 指令 | `$PI_CODING_AGENT_DIR/AGENTS.md`、`~/.omp/agent/AGENTS.md` |
| 技能 | `$PI_CODING_AGENT_DIR/skills`、`~/.omp/agent/skills` |

`PI_CODING_AGENT_DIR` 对两个 CLI 都生效。两者共用一个目录时，插件按文件开头的 `title` 行分辨，各自只收自己的会话。
Oh My Pi 的 MCP 服务器、供应商和默认模型（`mcp.json`、`models.yml`、`config.yml`）暂不在 Lithe 里管理，
对话里可以切换它提供的模型和思考等级。插件不提供安装 Oh My Pi，请按它的说明安装。

## Pi 的配置位置

插件只读清单里声明的路径；每个路径按下面的顺序查找，使用存在的那个：

| 内容 | 路径 |
| --- | --- |
| 会话 | `$PI_CODING_AGENT_SESSION_DIR`、`$PI_CODING_AGENT_DIR/sessions`、`~/.pi/agent/sessions` |
| 指令 | `$PI_CODING_AGENT_DIR/AGENTS.md`、`~/.pi/agent/AGENTS.md` |
| 技能 | `$PI_CODING_AGENT_DIR/skills`、`~/.pi/agent/skills` |
| MCP | `$PI_CODING_AGENT_DIR/mcp.json`、`~/.pi/agent/mcp.json` |
| 供应商 | `$PI_CODING_AGENT_DIR/models.json`、`~/.pi/agent/models.json` |
| 默认模型、供应商与思考等级 | `$PI_CODING_AGENT_DIR/settings.json`、`~/.pi/agent/settings.json` |

`PI_CODING_AGENT_SESSION_DIR` 是 Pi 自己的会话目录覆盖变量；默认目录是
`$PI_CODING_AGENT_DIR/sessions`，而 `PI_CODING_AGENT_DIR` 默认是 `~/.pi/agent`。

mcp.json 的格式与 Pi 一致：

```json
{
  "mcpServers": {
    "files": { "command": "npx", "args": ["-y", "some-server"], "env": { "TOKEN": "…" } },
    "docs": { "url": "https://example.com/mcp", "headers": { "Authorization": "Bearer …" } }
  }
}
```

清单的 `configuration.mcpServers` 声明 Pi 连 stdio 和 streamable HTTP，保存 `environment` 和 `headers`。
Lithe 读取服务器名、命令、参数、URL，以及 stdio 服务器 `env` 里的环境变量、网络服务器 `headers` 里的请求头，连同它们的值；
值只交给 Core（Core 存进只有本人能读的 `library.json`，它自己的读回答不再给值），不写进日志和错误。名字不是 Core 收的写法
（ASCII 字母、数字、`_`、`-`，最长 128）的变量不列；值不是 Core 能存的文本时只给名字。资源库写入时变量和请求头连同值换成资源库给的，
另一种随传输方式去掉；`description`、`exposure`、`toolExposure`、`oauth` 等 Pi 自己的键原样保留，但不在资源库里显示。

清单的 `configuration.commands`（[Lithe-core-rust#273](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/273)）声明 Pi 的提示模板目录
`prompts`、扩展名 `md` 和字段 `argumentHint`。Core 列目录，`pi.configuration.read` 按 Pi 1.8.0 的读法读 Core 列出的文件（最多 1 MiB）：
命令用文件名命名，开头 `---` 到下一个 `\n---` 之间是 YAML front matter，之后去掉首尾空白是正文；front matter 解析不了的文件 Pi 不加载，也不列；
名字只列资源库能用的（小写字母、数字、`-`、`_`，最长 64 字节）。没写 `description` 时 Pi 显示正文第一行，资源库不当作说明。
`pi.configuration.edit` 把整份命令写进暂存副本：`description` 和 `argument-hint` 就地改值（需要时加双引号），没给就删掉，
其余键和注释不变，正文整个换成资源库的；没有 front matter 键时写成纯 Markdown。Core 删除命令文件时不经后端。

## 配置文件的写法

插件按 Pi 1.8.0 读取每个文件的方式读取：Pi 读不了的内容，插件也报 `invalidFile`（空文件按空配置处理）。

| 文件 | Pi 接受的写法 | 插件修改时 |
| --- | --- | --- |
| `models.json` | JSON 加 `//` 行注释和 `}`、`]` 前的尾逗号；不接受 `/* */` 块注释 | 严格 JSON 的文件整体重写；用了注释或尾逗号的文件只改动这次修改涉及的值，其余文本原样保留 |
| `settings.json` | 严格 JSON | 整体重写 |
| `mcp.json` | 严格 JSON | 整体重写 |

三个文件开头的 UTF-8 BOM 都被 Pi 忽略，插件读取时同样跳过，写回时保留。整体重写沿用原文件空格缩进的
宽度、换行符（`\n` 或 `\r\n`）、有无末尾换行和键的顺序。字符串里不必转义的 `\uXXXX`（如别的工具写的 `\u0026`）
写回为字符本身，Pi 读到的值不变。

带注释或尾逗号的 `models.json` 这样修改：

- 改值时只换掉那个值，同一行的注释留在原处；新增的供应商、字段和模型沿用文件的缩进和尾逗号习惯。
- 删除供应商，或清除 `baseUrl`、`api`、`apiKey` 时，写在被删属性里面和它那一行末尾的注释随它删除；
  其他注释原样保留。
- 设置供应商的模型会把新模型插到 `models` 最前面；紧跟在 `[` 后面同一行的注释会落到新模型之后，
  文字不变。
- 激活的模型写进 `models` 时，留下的模型保持原位，去掉的模型连同写在它里面和它那一行末尾的注释一起删除，
  新模型插到它在激活顺序里的位置；留下的模型换了先后次序时整个列表重写，里面的注释保不住，于是拒绝。
- 改完后插件按 Pi 的方式重新解析：结果与这次修改不完全一致（例如文件里有重复的键，Pi 只认最后一个），
  或别处的注释会丢失时，不写文件，返回 `pi.providers.commentsNotKept`。

## 兼容性

0.2.0 起通过 `lithe.agentAdapter` 接入 Lithe Agent Manager，需要 Lithe 桌面端 `desktop-v0.9.0` 或更新版本，并启用该模块。下面是 0.1.1 及更早版本的说明。

- 插件契约 v0（`schemaVersion 0`、`pluginAPIVersion 0`）。0.1.0 的后端固定 Core `main` 的提交
  `c44c97671d414f34de684e40deca46acfac60586`，与其余三个插件相同；它含终端恢复参数和子代理线程
  （[#262](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/262)）、插件注入的模型列表与思考等级
  （[#263](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/263)）、供应商协议预设和获取模型与测试连接
  （[#266](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/266)）、用量功能与会话扫描扩展
  （[#267](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/267)、[#276](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/276)）、回答 CLI 最新版本的 `latestVersion`
  和安装说明页 `install.url`（[#268](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/268)；Pi 问 `https://pi.dev/api/latest-version`，设了 `PI_OFFLINE` 时不问），以及斜杠命令
  （[#273](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/273)）。以上能力均已包含在 Lithe 桌面端 `desktop-v0.8.27` 及更新版本中（`0.8.27` 固定 Core `ea8bf0d7`）；较早的桌面端会拒绝 0.0.2 的清单。
- 清单声明 `setProviderModels`（`agents` 0 内的补充），后端改为固定 Core 提交
  `1ff89f87c32d2a09d4cacc83a0b156098246ce27`（[#356](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/356)，合入后换成合入提交）；
  不认识这个操作的旧版 Core 会拒绝清单，需要搭配含 #356 的 Lithe 桌面端。
- Pi 1.7.0 的 RPC 协议。插件使用 `get_state`、`get_available_models`、`set_model`、
  `get_available_thinking_levels`、`set_thinking_level`、`prompt`、`steer`、`abort` 和扩展 UI 响应。
- Pi 1.8.0 的 `models.json` 和 `settings.json`：模型列表、思考等级的取值和优先级、内置供应商 ID
  都按 1.8.0 的文档和实际运行核对。三个配置文件接受的写法按 1.8.0 发行包的 `utils/json.js`
  （`stripJsonComments`）、`core/model-config.js`、`core/settings-manager.js` 和
  `extensions/mcp/config.js` 核对，Pi 升级后按这几个文件重新核对。
- 会话文件格式版本 3；扫描器按 `type` 分派，不依赖字段顺序，也接受字符串形式的用户消息
  （Pi 的 user content 可以是字符串，PiG 是数组）。
- [Lithe-IDEA/Lithe-core-rust#300](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/300) 的 API-45
  输入框候选/引用扩展不改 `pluginAPIVersion`、`schemaVersion` 或 `requires.agents`，随 0.1.0 发布，需搭配 Lithe 桌面端 `desktop-v0.8.30` 或更新版本使用。
  只有 `didStart.composerItems: true` 时，启动和 `agent_settled` 后才调用 `get_commands` 并报告结果；
  `data.commands[].source` 为 `extension` / `prompt` 的是命令，为 `skill` 的是技能（去掉 `skill:` 名称前缀）。
  按 Pi 1.8.0 安装包 `docs/rpc-commands.md`、`dist/modes/rpc/rpc-types.d.ts` 和 `rpc-mode.js` 核对。
  RPC 不列出 MCP 服务器和仅 TUI 可用的内置命令，不补静态名单。
  `prompt` 和 `steer` 都只把选中的完整 `$<skill>` token 转成 `/skill:<name>`，保留 `/command`，
  MCP 资源库引用转为 `[MCP server: <name>]` 文本；图片和文件链接继续按原协议发送。
  在 `desktop-v0.8.27`–`0.8.29` 上仍可安装和正常运行，没有新增报告或请求。

## 构建和测试

需要 Rust 工具链、Node.js 22+ 和 POSIX `zip`（打包时）：

```bash
cd plugins/pi
(cd backend && cargo test --locked && cargo clippy --all-targets --locked -- -D warnings && cargo fmt --check)
node ../../shared/scripts/build-backend.mjs darwin        # 写到 .artifacts/backend-darwin/
node ../../shared/scripts/package.mjs --platforms darwin  # 写到 dist/
# 核对 dist/ 里的每个包和清单
node --test --test-timeout=60000 ../../shared/scripts/*.test.mjs scripts/package/*.test.mjs
```

后端测试包含一个端到端的原生会话：模拟 Core 启动会话、回答 `get_state` / 模型 / 思考等级，
发提示，收到文本增量、工具事件和扩展 UI 对话框，回答权限请求，然后结束回合、切换模型。
另有四个被忽略的测试读取本机的真实数据。`real_sessions_pass_cores_checks` 读取真实 Pi 会话，
`real_omp_sessions_pass_cores_checks` 读取真实 Oh My Pi 会话；
`real_configuration_lists_models_and_levels_and_changes_nothing` 读取真实的 `models.json` 和
`settings.json`，按 Core 的规则核对模型列表和思考等级，确认密钥和请求头的值不会出现在回答里，
原样写回的文本与原文件逐字节相同（带注释和尾逗号的 `models.json` 也一样），文件本身也没被改动；
`real_mcp_configuration_reads_and_changes_nothing` 对 `mcp.json` 做同样的读取和写回核对：

```bash
PI_CODING_AGENT_DIR=~/.pi/agent cargo test real_sessions -- --ignored --nocapture
OMP_AGENT_DIR=~/.omp/agent cargo test real_omp -- --ignored --nocapture
cargo test real_configuration -- --ignored --nocapture   # 未设 PI_CODING_AGENT_DIR 时读 ~/.pi/agent
cargo test real_mcp -- --ignored --nocapture
```

它们打印的只有文件数、会话数、调用数、线程数、模型数、服务器数、注释和尾逗号的个数和失败码，
不含路径、正文和配置值。

Pi 发布新版本后，内置供应商列表（`models.rs` 的 `BUILT_IN`）按下面的方法重新生成，再加上
Pi 自带 llama 扩展注册的 `llama.cpp`：

```bash
PI="$(npm root -g)/@earendil-works/pi-coding-agent"   # 用 npm 全局安装的 Pi；其他安装方式换成实际目录
node --input-type=module -e "const m = await import('$PI/node_modules/@earendil-works/pi-ai/dist/providers/all.js'); console.log(m.builtinProviders().map(p => p.id))"
```

## 许可

[MIT](LICENSE)。Pi 自己的许可见其仓库。
