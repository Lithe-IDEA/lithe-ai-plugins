# agentHub 函数，版本 1

Agent Hub 的“资源”和“模型与供应商”两页，内容由各个 Agent 插件提供。Agent 插件导出下面三个跨插件函数
（插件 API 的 API-35，见 Rust Core 插件契约的
[Cross-plugin calls](https://github.com/Lithe-IDEA/Lithe-core-rust/blob/main/shared/plugins/contract/v1/README.md#cross-plugin-calls)），
Agent Hub 在运行时找到所有提供者并逐个调用。以后新增一个 Agent 插件，只要实现这三个函数，Agent Hub 不用改。

| 函数 | 版本 | 返回 |
| --- | --- | --- |
| `agentHub.describe` | 1 | 插件里有哪些 Agent，各自的显示名称 |
| `agentHub.resources` | 1 | 每个 Agent 的指令、记忆、MCP 服务器、技能、Hooks、环境变量、子代理、斜杠命令、规则 |
| `agentHub.providers` | 1 | 每个 Agent 当前的模型和供应商、配置里的其他供应商和配置档 |

三个函数都只回答名称、位置和状态。**不回答任何值或凭据**：环境变量、请求头、API Key、令牌、登录状态里的账号和邮箱都不返回；
也不回答对话内容、会话标题、会话 ID 和会话所在目录。会话只在宿主的 Agent 工具窗口里显示（API-34、API-45）。

## 声明与注册

提供者的 `plugin.json`：

```json
"requires": { "backend": 0, "pluginFunctions": 0 },
"pluginFunctions": {
  "exports": [
    { "id": "agentHub.describe", "version": 1, "context": "workspace" },
    { "id": "agentHub.providers", "version": 1, "context": "workspace" },
    { "id": "agentHub.resources", "version": 1, "context": "workspace" }
  ]
}
```

后端用 `lithe/function/register` 注册这三个函数（Rust SDK 是 `Backend::function`）。只导出不注册的函数，调用会得到
`plugin.function.notExported`。导出函数不需要页面、命令或 `onWorkspaceOpen`：调用会启动提供者的后端。

## 调用方式

- Agent Hub 先用 `lithe/host/functions/providers` 列出导出了这三个函数之一、版本为 1 的插件，最多 32 个，按插件 ID 排序。
- 每个插件按 describe、resources、providers 的顺序调用它导出的函数，`params` 固定是 `{}`；提供者忽略不认识的参数。
- 每次调用都带调用时工作区的上下文（`context: "workspace"`）。没有打开项目时，Agent Hub 不调用，页面提示先打开项目。
- 每个插件的第一次调用最多等 40 秒（可能要先启动后端），之后每次最多等 15 秒；最多同时问 4 个插件。
- 任何一个函数失败、超时或回答格式不对，这个插件就记为“没有回答”，页面顶部列出它的插件 ID，其余插件照常显示。
- 用户点“刷新”或第一次打开某个上下文时重新调用；Agent Hub 不缓存到磁盘。

回答的 `value` 最多 256 KiB（Core 的跨插件结果上限）。下面的数量和长度上限之外的部分被丢弃；字段类型不对、取值不在列表里的条目整条丢弃；
不认识的字段忽略，以便以后在版本 1 内补充可选字段。

## 通用字段

`agentID`：插件清单 `agents[].id` 那样的 ID：小写字母、数字和中间的连字符，最长 64 个字符。一个回答里重复的 `agentID`
只取第一个；每个插件最多 16 个 Agent。Agent Hub 用 `<插件 ID>/<agentID>` 区分不同插件的 Agent，和 Core
`lithe/host/agents/usage` 的分组键一致。

文本字段都按一行显示：换行和控制字符换成空格，超过上限的部分截掉并加省略号。

## agentHub.describe

```json
{
  "agents": [
    { "agentID": "claude", "displayName": "Claude Code" }
  ]
}
```

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `agents[].agentID` | 字符串 | 必填 |
| `agents[].displayName` | 字符串，最长 64 字符 | 可选；没有时显示 `agentID` |

## agentHub.resources

```json
{
  "agents": [{
    "agentID": "claude",
    "truncated": false,
    "resources": [
      { "category": "instructions", "name": "CLAUDE.md", "scope": "project",
        "location": { "kind": "workspace", "rootIndex": 0, "rootName": "app", "path": "CLAUDE.md" } },
      { "category": "mcpServers", "name": "github", "scope": "user", "detail": "stdio",
        "location": { "kind": "user", "display": "~/.claude.json" }, "enabled": true },
      { "category": "environment", "name": "ANTHROPIC_MODEL", "scope": "user",
        "location": { "kind": "user", "display": "~/.claude/settings.json" } }
    ]
  }]
}
```

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `agents[].resources` | 数组 | 每个 Agent 最多 2000 条，多出的丢弃并显示“条目太多” |
| `agents[].truncated` | 布尔 | 可选；提供者自己截断了列表时为 `true` |
| `category` | 字符串 | 必填，取值见下表 |
| `name` | 字符串，最长 240 字符 | 必填。显示名称：文件名、服务器名、技能名、命令名、变量名 |
| `scope` | 字符串 | 可选：`user`（用户级）、`project`（项目级、随仓库共享）、`local`（项目里只属于本机的）、`managed`（管理员下发）、`plugin`（来自 Agent 自己的插件） |
| `detail` | 字符串，最长 240 字符 | 可选。一行摘要，例如 MCP 服务器的传输方式、技能的描述、Hook 的事件名 |
| `location` | 对象 | 可选，见下文 |
| `enabled` | 布尔 | 可选；`false` 时标为“已停用” |

`category` 的取值，也是资源页里的分组顺序：

| 取值 | 显示为 | 例子 |
| --- | --- | --- |
| `instructions` | 指令 | `CLAUDE.md`、`AGENTS.md` |
| `memory` | 记忆 | Agent 自己记下的记忆文件 |
| `mcpServers` | MCP 服务器 | 配置里的 MCP 服务器名 |
| `skills` | 技能 | 技能目录 |
| `hooks` | Hooks | 配置里的 Hook，`detail` 写事件名 |
| `environment` | 环境变量 | 配置里设置的环境变量，**只给名字** |
| `subagents` | 子代理 | 子代理定义文件 |
| `commands` | 斜杠命令 | 自定义斜杠命令、提示词文件 |
| `rules` | 规则 | 权限规则、规则文件 |

**`location`** 说明资源在哪里，有两种：

- `{ "kind": "workspace", "rootIndex", "rootName", "path" }`：打开的项目里的文件。`rootIndex` 是它在
  `lithe/host/workspace/getFolders` 返回的文件夹列表里的位置（从 0 开始），`rootName` 是那个文件夹的 `name`，
  `path` 是相对这个文件夹的路径：用 `/` 分隔，不能以 `/` 开头，不能含 `\`、`.`、`..`、空段或控制字符，最长 4096 字节。
  用户双击这一行时，Agent Hub 用 `lithe/host/editor/open` 打开它。文件夹的 Root ID 每个插件各不相同，所以提供者给的是位置和名称，
  不是 Root ID；Agent Hub 自己按位置找到文件夹，名称对不上（比如调用之后工作区变了）就不打开。
- `{ "kind": "user", "display" }`：项目以外的文件，例如 `~/.claude/settings.json`。`display` 最长 240 字符，只显示、不打开。
  用户主目录写成 `~`，不要写出用户名。

## agentHub.providers

```json
{
  "agents": [{
    "agentID": "codex",
    "model": "gpt-5.5",
    "modelSource": "~/.codex/config.toml",
    "provider": "openai",
    "providers": [
      { "id": "openai", "name": "OpenAI", "active": true, "source": "内置" },
      { "id": "azure", "name": "Azure", "baseURL": "https://example.openai.azure.com/openai",
        "keyVariable": "AZURE_OPENAI_API_KEY", "active": false, "source": "~/.codex/config.toml" }
    ],
    "profiles": [
      { "name": "fast", "model": "gpt-5.5-mini", "provider": "openai", "active": false }
    ]
  }]
}
```

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `model` | 字符串，最长 120 字符 | 可选。当前会用的模型；没有设置时不填，显示“默认” |
| `modelSource` | 字符串，最长 120 字符 | 可选。模型来自哪里，例如配置文件、环境变量名 |
| `provider` | 字符串，最长 120 字符 | 可选。当前供应商的名称或 ID |
| `providers[]` | 数组，最多 64 个 | `id` 或 `name` 至少一个；`name` 优先显示 |
| `providers[].baseURL` | 字符串 | 可选。Agent Hub 显示前去掉用户名、密码、查询参数和片段：`https://u:p@host/v1?key=…` 显示为 `https://host/v1` |
| `providers[].keyVariable` | 字符串 | 可选。存放密钥的**环境变量名**（字母、数字、下划线，最长 128）；不是密钥本身 |
| `providers[].active` | 布尔 | 可选；当前在用的为 `true` |
| `providers[].source` | 字符串，最长 120 字符 | 可选。在哪里定义 |
| `profiles[]` | 数组，最多 64 个 | 配置档：`name` 必填，`model`、`provider`、`active` 可选 |

## 提供者必须遵守

- 只读 Agent 自己的真实配置文件（用户目录和项目里的），读到什么报什么；不维护影子配置，回答时不写任何文件。
- 不读凭据文件（例如 `~/.claude/.credentials.json`、`~/.codex/auth.json`），不读系统钥匙串。
- 环境变量、请求头、MCP 服务器的 `env` 和 `headers` 只给名字；任何值都不返回，也不写进日志。
- 不运行调用方指定的程序，不读调用方指定的路径；`params` 里的内容不影响读哪些文件。
- 只看当前工作区上下文里的项目文件夹（`lithe/host/workspace/getFolders`），不读别的项目。
- 要按调用方区分时，读 Core 写入的顶层 `caller.pluginID`，不读 `params` 里的插件 ID。
- 日志只记受控的类别代码和数量，不记路径、文件内容、变量名或回答本身。

## 版本演进

在版本 1 里只增加可选字段；Agent Hub 忽略不认识的字段，所以旧的 Agent Hub 照样能用新提供者。字段改名、改类型、删除必填字段，
或者改变已有字段的含义，要发版本 2。清单里一个函数 ID 只能导出一个版本，Core 只转发版本相同的调用，
所以 Agent Hub 只调用导出版本 1 的插件，导出别的版本的插件不调用、也不算“没有回答”；版本 2 要 Agent Hub 和提供者一起升级。
