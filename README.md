# Lithe AI 插件

[Lithe](https://github.com/1lck/Lithe-IDEA) 的 AI 相关插件。每个插件在 `plugins/` 下占一个目录：

| 目录 | 插件 | ID | 作用 |
| --- | --- | --- | --- |
| [`plugins/codex`](plugins/codex) | Codex | `io.github.lithe-idea.codex` | 在 Lithe 的 Agent 工具窗口里使用 Codex CLI，交出会话记录，读写 Codex 自己的 MCP 服务器和钩子配置 |
| [`plugins/claude-code`](plugins/claude-code) | Claude Code | `io.github.lithe-idea.claude-code` | 在 Lithe 的 Agent 工具窗口里使用 Claude Code，交出会话记录，读写 Claude Code 自己的 MCP 服务器和钩子配置 |
| [`plugins/pig`](plugins/pig) | PiG | `io.github.lithe-idea.pig` | 在 Lithe 的 Agent 工具窗口里使用 PiG，交出会话记录，读写 PiG 自己的 MCP 服务器配置 |
| [`plugins/pi`](plugins/pi) | Pi | `io.github.lithe-idea.pi` | 在 Lithe 的 Agent 工具窗口里使用 Pi，交出会话记录，读写 Pi 自己的 MCP 服务器配置 |
| [`plugins/omp`](plugins/omp) | OMP | `io.github.lithe-idea.omp` | 在 Lithe 的 Agent 工具窗口里使用 OMP，交出会话记录，读写 OMP 自己的 MCP 服务器配置 |

> English: Lithe's AI plugins, one directory each under `plugins/`: Codex, Claude Code, PiG, Pi and OMP run the CLIs inside
> Lithe's Agent tool window, hand their session records to Lithe Core, and read and edit the CLIs' own MCP server
> settings and, where the CLI has them, hook settings, through the agent configuration contract. Each plugin builds,
> tests and installs on its own.

插件之间互不依赖：各自的 `plugin.json`、Rust 后端和 `Cargo.lock`、打包脚本、测试、功能矩阵和截图都在自己的目录里，
可以单独构建和安装。

Lithe 的 AI 管理界面（用量、请求、会话、资源库）由宿主自己画，不认识具体的 Agent：

- 用量、请求和会话来自 Lithe Core 汇总的本机会话记录，会话文件由各插件的解析函数读取。
- 资源库里的指令文件和技能目录由插件在清单的 `agents[].configuration` 里声明位置，Core 自己列出和读取；
  MCP 服务器和钩子由插件的 `read` 函数从 CLI 自己的配置文件解析出来，用户在 Lithe 里改动后，
  Core 把配置文件复制一份交给插件的 `edit` 函数修改，确认改动生效、原文件没被别人改过，才替换原文件。

插件只读写清单里声明的配置文件，拿不到真实路径以外的位置；环境变量和请求头只交出名称，不交出值。
契约见 Core 仓库的
[插件契约 v0](https://github.com/Lithe-IDEA/Lithe-core-rust/tree/main/shared/plugins/contract/v1)。

## 兼容性

五个插件都按插件契约 v0 编写，需要 Core 支持 Agent 配置声明（`agents[].configuration`，
[Lithe-core-rust#223](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/223)）的桌面端；早于它的 Core 会拒绝这份清单。
包含它的桌面端自 `desktop-v0.8.21` 起发布。各插件需要的其余 Core 改动写在各自 README 的“兼容性”里。

## 构建和测试

需要 Rust 工具链、Node.js 22+ 和 `zip`（macOS 或 Linux）。在插件目录里运行，以 Codex 为例：

```bash
cd plugins/codex
(cd backend && cargo test --locked && cargo clippy --all-targets --locked -- -D warnings && cargo fmt --check)
node scripts/build-backend.mjs darwin                       # 写到 .artifacts/backend-darwin/
node scripts/package.mjs --platforms darwin                 # 写到 dist/
node --test --test-timeout=60000 scripts/package/*.test.mjs  # 核对 dist/ 里的每个包
```

## CI

[`.github/workflows/plugin.yml`](.github/workflows/plugin.yml) 为一个插件在 macOS、Windows x64、Windows ARM64 上测试和构建后端，
再打包、核对包内容，并按 Lithe Store 的规则检查清单。`codex.yml`、`claude-code.yml`、
`pig.yml`、`pi.yml`、`omp.yml` 只在对应插件目录或工作流本身改动时调用它。新增插件时照现有目录的结构放进 `plugins/<目录>/`，再照这些文件加一个调用工作流。

[`.github/workflows/release.yml`](.github/workflows/release.yml) 在推送发版标签时运行：按标签找到插件，
用 `plugin.yml` 测试、构建和打包，核对标签和 `plugin.json` 的版本一致，再把各平台 ZIP 和 SHA-256 发布成 GitHub Release。
新增插件时在它的 `on.push.tags` 和 `resolve` 里各加一项。

## 版本

版本写在每个插件的 `plugin.json` 和 `backend/Cargo.toml`，两处必须一致（`scripts/package.mjs` 会检查）。
修复升修订号，加功能升次版本号。

发版标签是 `<目录>-v<版本>`，例如 `codex-v0.0.1`、`claude-code-v0.0.1`、`pig-v0.0.1`、`pi-v0.0.1`、`omp-v0.0.1`。一个仓库发布多个插件，
Lithe Store 和 Lithe 靠这个前缀分辨每个插件自己的 Release，所以同一个插件的标签必须一直用同一个前缀。
`plugins/<目录>/docs/releases/v<版本>.md` 写这一版的改动，发版时放进 Release 说明。
`release.yml` 里 `PRERELEASE_TAGS` 列出的标签发成预发布，Lithe Store 的自动追踪会跳过它们。

## 许可

[MIT](LICENSE)
