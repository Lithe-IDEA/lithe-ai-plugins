# 插件共用的代码

- `*.rs` 和 `testing/`：几个插件的后端都要做的事，例如读写 Core 传来的暂存副本、检查 MCP 服务器和钩子、
  回答供应商探测、把事件报给 Core。新插件先看这里有没有，再写自己的。
- `scripts/`：所有插件的构建和打包脚本。

## 构建和打包脚本

在插件目录里运行，以 `plugins/codex` 为例：

```bash
node ../../shared/scripts/build-backend.mjs darwin        # 写到 .artifacts/backend-darwin/
node ../../shared/scripts/package.mjs --platforms darwin  # 写到 dist/
node --test ../../shared/scripts/*.test.mjs scripts/package/*.test.mjs
```

脚本里没有插件名：插件 ID、版本和显示名称取自 `plugin.json`，压缩包和发版标签的前缀就是插件在 `plugins/` 下的目录名。
只属于一个插件的检查写在它自己的 `scripts/package/manifest.test.mjs` 里，每个插件都要有这个文件。

## Rust 源文件

没有 `Cargo.toml`，不是单独的库。插件在 `backend/src/main.rs` 里按路径引用要用的文件，编进自己的后端：

```rust
// What this plugin shares with the others; `shared/README.md` says how.
#[path = "../../../../shared/staging.rs"]
mod staging;
#[cfg(test)]
#[path = "../../../../shared/testing/scratch.rs"]
mod scratch;
```

这样每个插件仍然用自己固定的 SDK 版本、自己的 `Cargo.lock` 单独构建和发布，也不多出一份要写进许可清单的库。

### 规则

- **只放两个以上插件用同一写法的代码。** 某个 CLI 自己的格式、命令、文案和错误码留在那个插件里。
  文件里不出现按插件名或 CLI 名走的分支；有差别的地方由调用方传参数或闭包。
- **引用一个文件，就要用到里面的全部内容。** clippy 不允许没用到的代码，所以只有一部分插件用到的内容另放一个文件。
- **要插件提供什么，写在文件开头的说明里。** 文件用 `crate::` 引用其他共用文件和插件自己的模块，插件要提供的汇总在下一节。
- **测试跟着文件走。** 文件里的测试在每个引用它的插件里运行。改了这里的文件，就要测试引用它的每个插件；
  它们的 CI 在 `shared/` 改动时都会运行。
- **改了行为，用到它的插件都算改了**，发版时各自升版本。

### 插件要提供的

插件的错误码以自己的 ID 开头，所以共用文件不自己写错误，而是调用插件里固定名字的函数。用到哪个文件才需要哪些：

| 模块 | 内容 |
| --- | --- |
| `configuration` | 请求不合规的 `invalid_params`；用到相应文件时还有 `unknown_file`、`invalid_file`、`not_found`、`write_failed`、`unsupported_event`，CLI 会触发的钩子事件 `EVENTS`，读函数的名字 `READ`，以及 CLI 的 `Server` |
| `documents` | 资源库文档的 `refused`、`write_failed` |
| `providers` | 供应商 ID 太长、存不进凭据的 `id_too_long` |
| `latest_version` | 函数名 `FUNCTION`、CLI 在提示里的名字 `NAME`、请求的 `USER_AGENT` |
| `launch` | `AGENT` |

测试用的文件在 `testing/` 里，还要用插件的 `backend()`（`host.rs`）和 `records::scan`（`store.rs`）。

每个文件做什么、有什么限制，见它开头的说明。
