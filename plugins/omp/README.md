# OMP 插件

在 Lithe 的 Agent 工具窗口里使用 [OMP / oh-my-pi](https://omp.sh)（命令 `omp`），
把它的会话记录交给 Lithe Core，并读写 OMP 自己的 MCP 服务器配置。

OMP 是一个原生 TypeScript 的 coding agent，运行时是 Bun。插件通过 OMP 的 RPC 模式
（`omp --mode rpc-ui`）与它对话：标准输出先发 `ready` 帧，之后每行一条 JSON；
插件协商协议 v2，以分块帧接收大事件。提示由 `prompt` 接收，`prompt_result` 报告
这一轮的结果，`session_settled` 表示会话已经空闲。插件不启动 OMP，也不碰它的凭据；
Core 启动和回收进程。

## 安装

需要 Lithe 桌面端 `desktop-v0.8.21` 或更新版本（插件契约 v0，清单里声明了
`agents[].configuration`）。OMP 需要先安装：

- 官方安装脚本（推荐，macOS/Linux）：`curl -fsSL https://omp.sh/install | sh`
- Windows PowerShell：`irm https://omp.sh/install.ps1 | iex`
- Bun 全局包：`bun install -g @oh-my-pi/pi-coding-agent`（需要 Bun 1.4.4+）
- 插件管理里的 npm 安装器会安装 `@oh-my-pi/pi-coding-agent`；OMP 的启动器仍然需要
  PATH 里有 `bun`（Bun 1.4.4+），没有 Bun 时请改用官方安装脚本（Windows 用 PowerShell 脚本）。

- Lithe Store 收录后，在 设置 → 插件 → 插件市场 搜索 OMP 安装。
- 或下载对应平台的 ZIP，在 设置 → 插件 → 从文件安装… 中选择，核对 SHA-256 后确认。

插件按 `omp --version` 探测版本，测试过的版本是 OMP 19.3.0。

## 能做什么

| 能力 | 状态 | 说明 |
| --- | --- | --- |
| 原生会话 | 支持 | Agent 窗口里发提示、看回复、取消当前回合 |
| RPC 握手 | 支持 | 等 `ready`，协商协议 v2，拼接 `rpc_chunk` |
| 流式文本与思考 | 支持 | 文本和 thinking 增量到达；完成的消息不会重复显示 |
| 工具调用 | 支持 | 显示工具名、标题、路径、编辑 diff 和输出 |
| 权限确认 | 部分 | OMP 扩展的 `confirm` / `select` 变成 Lithe 权限请求；`ask` / `form` / `input` / `editor` 被取消 |
| 模型与思考等级 | 支持 | 模型列表来自 `get_available_models`，思考等级来自 `get_available_thinking_levels` |
| 恢复会话 | 支持 | 用 OMP 的会话 ID 以 `--resume=<id>` 重新打开 |
| 提示附件 | 支持 | 图片按 base64 交给 OMP（单条帧限制，缩到约 600 KB）；其他文件写成 `[@名称](file:///…)` |
| 会话记录 | 支持 | 读取 `~/.omp/agent/sessions/**/*.jsonl`：标题槽、标题变更、消息、模型调用、搜索 |
| 用量统计 | 支持 | assistant 消息和 `model_usage` 条目（技能描述等辅助请求）都计入 |
| MCP 服务器 | 支持 | 读、增、删用户级 `mcp.json`；stdio、http、sse；只交出变量和请求头名字 |
| 指令文件 | 支持 | 资源库写 `~/.omp/agent/AGENTS.md` |
| 技能目录 | 支持 | 资源库链接到 `~/.omp/agent/skills` |
| 终端 / 更新 | 支持 | 在终端里运行 `omp`；更新运行 `omp update` |

## 已知限制

- **OMP 的审批取决于 `tools.approvalMode`。** 插件用 `rpc-ui` 启动，所以扩展的
  `confirm` / `select` 能变成 Lithe 权限请求；`ask` / `form` 这类 Lithe 没有对应
  控件的对话框会回 `cancelled: true`，相关工具会失败。没有审批门的工具直接执行。
- **文本输入对话框会被取消。** Lithe 的权限请求只有选项，没有文本框，所以 `input` /
  `editor` 请求会回 `cancelled: true`，并显示一条提示。
- **扩展对话框的超时不单独计时。** OMP 可能按请求里的 `timeout` 自己选用默认值；
  此时再回答，OMP 会忽略，Lithe 的授权卡片会留到本回合结束。
- **只读写用户级 `mcp.json`。** 项目里的 `.omp/mcp.json` 属于项目，Lithe 的资源库不改它；
  从 Claude Code、Codex、OpenCode 和 OMP 插件导入的 MCP 也不列出。`disabledServers` /
  `enabledServers` 不在资源库里编辑；禁用的服务器不列出，allowlist 强制启用的会列出。
- **不覆盖 profile / `PI_CONFIG_DIR` / `sessionDir`。** 会话根只覆盖
  `PI_CODING_AGENT_SESSION_DIR`、`PI_CODING_AGENT_DIR/sessions` 和默认的
  `~/.omp/agent/sessions`；用 profile 或 `sessionDir` 把会话放到别处时，Lithe 不会跟过去。
- **只声明 `AGENTS.md`。** OMP 还读 `RULES.md`、`SYSTEM.md`、项目级上下文等；
  资源库只列用户级 `AGENTS.md`，其余仍由 OMP 自己读取。
- **不自动批准。** 插件不会传 `--auto-approve`，也不会替用户改 `approvalMode`；
  审批由 OMP 自己的设置和对话框决定。
- **OMP 扩展、插件、codemode、tool_search 等不由 Lithe 管理。** 它们仍按 OMP 自己的
  `settings.json` 加载；Lithe 只负责会话和 MCP 配置。
- **没有计划（plan）事件和额度窗口。** OMP 的 RPC 没有对应事件；用量按 token 和费用记录。
- **分支会话按文件顺序读。** OMP 的会话是树；会话记录按文件追加顺序扫描，切换分支后旧分支
  的消息仍会出现在历史里。搜索和统计因此可能比 OMP 自己的会话树多一点。

## 配置位置

插件只读清单里声明的路径；每个路径按下面的顺序查找，使用存在的那个：

| 内容 | 路径 |
| --- | --- |
| 会话 | `$PI_CODING_AGENT_SESSION_DIR`、`$PI_CODING_AGENT_DIR/sessions`、`~/.omp/agent/sessions` |
| 指令 | `$PI_CODING_AGENT_DIR/AGENTS.md`、`~/.omp/agent/AGENTS.md` |
| 技能 | `$PI_CODING_AGENT_DIR/skills`、`~/.omp/agent/skills` |
| MCP | `$PI_CODING_AGENT_DIR/mcp.json`、`~/.omp/agent/mcp.json` |

`PI_CODING_AGENT_DIR` 默认是 `~/.omp/agent`；OMP 也接受 `PI_CONFIG_DIR`、profile 和
`sessionDir`，但这些位置没有列入清单。

mcp.json 的格式与 OMP 一致：

```json
{
  "$schema": "https://raw.githubusercontent.com/can1357/oh-my-pi/main/packages/coding-agent/src/config/mcp-schema.json",
  "disabledServers": [],
  "mcpServers": {
    "files": { "type": "stdio", "command": "npx", "args": ["-y", "some-server"], "env": { "TOKEN": "…" } },
    "docs": { "type": "http", "url": "https://example.com/mcp", "headers": { "Authorization": "Bearer …" } },
    "legacy": { "type": "sse", "url": "https://example.com/sse" }
  }
}
```

Lithe 只读取服务器名、类型、命令、参数、URL，以及环境变量和请求头的**名字**；值留在文件里，
编辑时原样保留，新增的变量或请求头写成空字符串。`$schema`、`disabledServers`、
`enabledServers`、`oauth`、`exposure` 等 OMP 自己的键也原样保留。会话文件开头的
256 字节标题槽、`title_change` 和 `model_usage` 都会被扫描器识别。

## 兼容性

- 插件契约 v0（`schemaVersion 0`、`pluginAPIVersion 0`），需要支持
  `agents[].configuration` 的 Core（[Lithe-core-rust#223](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/223)）。
- OMP 19.3.0 的 RPC 协议 v1/v2。插件使用 `get_state`、`get_available_models`、`set_model`、
  `get_available_thinking_levels`、`set_thinking_level`、`prompt`、`abort`、扩展 UI
  响应和 `negotiate_protocol`。
- 会话文件格式版本 3；标题槽是固定 256 字节，扫描器把它和后续 JSONL 分开处理。

## 构建和测试

需要 Rust 工具链、Node.js 22+ 和 POSIX `zip`（打包时）：

```bash
cd plugins/omp
(cd backend && cargo test --locked && cargo clippy --all-targets --locked -- -D warnings && cargo fmt --check)
node scripts/build-backend.mjs darwin                       # 写到 .artifacts/backend-darwin/
node scripts/package.mjs --platforms darwin                 # 写到 dist/
node --test --test-timeout=60000 scripts/package/*.test.mjs  # 核对 dist/ 里的每个包
```

后端测试包含：ready 后协商协议、原生会话、提示流、工具事件、确认对话框、`prompt_result`
和标题槽扫描。另有一个被忽略的 `real_sessions_pass_cores_checks`：

```bash
PI_CODING_AGENT_DIR=~/.omp/agent cargo test real_sessions -- --ignored --nocapture
```

打印的只有文件数、会话数、调用数和失败码，不含路径和正文。

## 许可

[MIT](LICENSE)。OMP 自己的许可见其仓库。
