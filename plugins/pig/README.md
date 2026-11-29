# PiG 插件

在 Lithe 的 Agent 工具窗口里使用 [PiG](https://pi-in-go.dev)（命令 `pig`），
把它的会话记录交给 Lithe Core，并读写 PiG 自己的 MCP 服务器配置。

PiG 是 Pi 的 Go 移植。插件通过 PiG 的 RPC 模式（`pig --mode rpc`）与它对话：
每行一条 JSON，标准输入是命令，标准输出是回答和事件。插件不启动 PiG，也不碰它的凭据；
Core 启动和回收进程，用户自己的提示、对话框回答和设置选择经插件转成 RPC 命令。

## 安装

需要 Lithe 桌面端 `desktop-v0.8.21` 或更新版本（插件契约 v0，清单里声明了
`agents[].configuration`）。PiG 需要先安装：插件不下载二进制，但可以在插件管理里用 npm 安装
`@pi-in-go/pig`（macOS/Linux）；Windows 请手动安装。

- Lithe Store 收录后，在 设置 → 插件 → 插件市场 搜索 PiG 安装。
- 或下载对应平台的 ZIP，在 设置 → 插件 → 从文件安装… 中选择，核对 SHA-256 后确认。

插件按 `pig --version` 探测版本，测试过的版本是 PiG 1.6.0。更早的版本可能缺少
RPC 命令或字段；升级 PiG 后如果会话打不开，先看下面的“已知限制”。

## 能做什么

| 能力 | 状态 | 说明 |
| --- | --- | --- |
| 原生会话 | 支持 | Agent 窗口里发提示、看回复、取消当前回合 |
| 流式文本与思考 | 支持 | 文本和 thinking 增量到达；完成的消息不会重复显示 |
| 工具调用 | 支持 | 显示工具名、标题、路径、编辑 diff 和输出；PiG 自带工具默认不询问 |
| 权限确认 | 部分 | PiG 扩展的 `confirm` / `select` 对话框会变成 Lithe 的权限请求；`input` / `editor` 会被取消 |
| 模型与思考等级 | 支持 | 模型列表来自 `get_available_models`，思考等级来自 `get_available_thinking_levels` |
| 恢复会话 | 支持 | 用 PiG 的会话 ID 以 `--session <id>` 重新打开 |
| 提示附件 | 支持 | 图片按 base64 交给 PiG；其他文件以 `[@名称](file:///…)` 链接写进提示 |
| 会话记录 | 支持 | 读取 `~/.pig/agent/sessions/**/*.jsonl`：标题、工作目录、消息、用量、搜索 |
| 用量统计 | 支持 | 每个 assistant 消息的 input/output/cache/reasoning 计入；工具结果自己的模型调用不计 |
| MCP 服务器 | 支持 | 读、增、删用户级 `mcp.json`；只交出环境变量和请求头的名字，不交出值 |
| 指令文件 | 支持 | 资源库写 `~/.pig/agent/AGENTS.md` |
| 技能目录 | 支持 | 资源库链接到 `~/.pig/agent/skills` |
| 终端 / 更新 | 支持 | 在终端里运行 `pig`；更新运行 `pig update` |

## 已知限制

- **PiG 自带工具不会先问用户。** PiG 1.6.0 的 `read`、`bash`、`edit`、`write` 等工具
  在 RPC 模式里直接执行；Lithe 只能在工具执行后显示调用和结果。只有 PiG 扩展主动发起的
  `confirm` / `select` 对话框会变成 Lithe 的权限请求。需要逐条确认时，请在 PiG 里配置
  带权限门的扩展，或使用 PiG 自己的交互模式。
- **文本输入对话框会被取消。** Lithe 的权限请求只有选项，没有文本框，所以扩展的
  `input` / `editor` 请求会回 `cancelled: true`，并显示一条提示。
- **扩展对话框的超时不单独计时。** PiG 可能按请求里的 `timeout` 自己选用默认值；
  此时再回答，PiG 会忽略，Lithe 的授权卡片会留到本回合结束。
- **只读写用户级 `mcp.json`。** 项目里的 `.pig/mcp.json` 属于项目，Lithe 的资源库不改它。
- **不支持 legacy SSE 传输。** 与 PiG 一样，只支持 stdio 和 streamable HTTP；在资源库里
  放 SSE 服务器会被拒绝，并提示改用 HTTP URL。
- **不读 Pi 的 `~/.pi` 共享目录。** 插件按 PiG 自己的 `PIG_CODING_AGENT_DIR`、
  `PIG_CODING_AGENT_SESSION_DIR` 和 `~/.pig` 找配置；Pi 和 PiG 共用 `~/.pi` 时，
  共享目录里的会话不在声明范围内。
- **没有计划（plan）事件和额度窗口。** PiG 的 RPC 没有对应事件；用量按 token 和费用记录，
  额度面板由 Lithe Core 汇总。
- **分支会话按文件顺序读。** 会话记录按追加顺序扫描；切换分支后旧分支的消息仍会出现在
  历史里。搜索和统计因此可能比 PiG 自己的会话树多一点。

## 配置位置

插件只读清单里声明的路径；每个路径按下面的顺序查找，使用存在的那个：

| 内容 | 路径 |
| --- | --- |
| 会话 | `$PIG_CODING_AGENT_SESSION_DIR`、`$PIG_CODING_AGENT_DIR/sessions`、`~/.pig/agent/sessions` |
| 指令 | `$PIG_CODING_AGENT_DIR/AGENTS.md`、`~/.pig/agent/AGENTS.md` |
| 技能 | `$PIG_CODING_AGENT_DIR/skills`、`~/.pig/agent/skills` |
| MCP | `$PIG_CODING_AGENT_DIR/mcp.json`、`~/.pig/agent/mcp.json` |

`PIG_CODING_AGENT_SESSION_DIR` 是 PiG 自己的会话目录覆盖变量；默认目录是
`$PIG_CODING_AGENT_DIR/sessions`，而 `PIG_CODING_AGENT_DIR` 默认是 `~/.pig/agent`。


mcp.json 的格式与 PiG 一致：

```json
{
  "mcpServers": {
    "files": { "command": "npx", "args": ["-y", "some-server"], "env": { "TOKEN": "…" } },
    "docs": { "url": "https://example.com/mcp", "headers": { "Authorization": "Bearer …" } }
  }
}
```

Lithe 只读取服务器名、命令、参数、URL，以及环境变量和请求头的**名字**；值留在文件里，
编辑时原样保留，新增的变量或请求头写成空字符串。

## 兼容性

- 插件契约 v0（`schemaVersion 0`、`pluginAPIVersion 0`），需要支持
  `agents[].configuration` 的 Core（[Lithe-core-rust#223](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/223)）。
- PiG 1.6.0 的 RPC 协议。PiG 的 RPC 命令几乎全部来自 Pi 1.6.0；插件只使用其中
  `get_state`、`get_available_models`、`set_model`、`get_available_thinking_levels`、
  `set_thinking_level`、`prompt`、`abort` 和扩展 UI 响应。
- 会话文件格式在 PiG 的 `session-format` 里是版本 3；扫描器按 `type` 分派，不依赖
  文件里的字段顺序。

## 构建和测试

需要 Rust 工具链、Node.js 22+ 和 POSIX `zip`（打包时）：

```bash
cd plugins/pig
(cd backend && cargo test --locked && cargo clippy --all-targets --locked -- -D warnings && cargo fmt --check)
node scripts/build-backend.mjs darwin                       # 写到 .artifacts/backend-darwin/
node scripts/package.mjs --platforms darwin                 # 写到 dist/
node --test --test-timeout=60000 scripts/package/*.test.mjs  # 核对 dist/ 里的每个包
```

后端测试包含一个端到端的原生会话：模拟 Core 启动会话、回答 `get_state` / 模型 / 思考等级，
发提示，收到文本增量、工具事件和扩展 UI 对话框，回答权限请求，然后结束回合、切换模型。
另有一个被忽略的 `real_sessions_pass_cores_checks`，在本机读取真实 PiG 会话：

```bash
PIG_AGENT_DIR=~/.pig/agent cargo test real_sessions -- --ignored --nocapture
```

打印的只有文件数、会话数、调用数和失败码，不含路径和正文。

## 许可

[MIT](LICENSE)。PiG 自己的许可见其仓库。
