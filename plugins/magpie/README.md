# Magpie · 网关历史

0.2.0 起通过 `lithe.agentAdapter` 接入 Lithe Agent Manager，需要 Lithe 桌面端 `desktop-v0.9.0` 或更新版本，并启用该模块。

后端只解析 Core 在用户授权后传入的 `usage.jsonl` 新增行，不自己打开文件，也不访问 Magpie 配置、正文归档或其他 Agent 的数据库。终端使用本机已安装的 `magpie tui`，历史解析无需启动 CLI。SDK 基线为 Core `4938dd35fc926ebc2534c4b6292bcc0f7af05913`；跨来源去重另需支持以下命名约定的 Core。

| 能力 | 行为与验证 |
| --- | --- |
| 网关会话 | `gateway:<agentID>:<原始会话ID>`，优先 `native_session`，其次 `session`，保留原始 ID 中的冒号。原生优先由 Core 在查询时处理。无会话 ID、转交重试的中间行不计入。见 `backend/src/ledger.rs` 和 `only_named_final_requests_and_exact_native_identities`。 |
| 请求与用量 | 报告时间、模型、供应商、缓存、推理、取消和失败类别。标题标示来源与 ID；账本不含对话正文，`messages` 为空。见 `usage_is_not_a_transcript_and_errors_are_not_exported`。 |
| 增量读取 | Core 每次只传入上次同步之后新增的行（每块最多 512 KiB），账本总大小和会话数量不设上限。不使用 `convert`，因为转换后的快照受 Core 的 16 MiB 和 4096 个文件限制。每个会话只在首次出现时报告开始时间，避免被后面的数据块覆盖。见 `backend/src/ledger.rs` 的 `scan`、`a_full_chunk_of_dense_rows_fits_the_result_limit` 和 `a_session_reports_its_start_only_in_its_first_chunk`。 |
| 账本归档 | 账本超过 32 MiB 后，Magpie 会把它移到 `usage-archive/` 并压缩为 `.jsonl.gz`。0.2.1 起按 `usage-archive/*.jsonl` 读取归档，由 Core 解压（[Lithe-core-rust#437](https://github.com/Lithe-IDEA/Lithe-core-rust/pull/437)）。0.9.0 的 Core 还不支持 gzip，会忽略归档，其他功能不变。 |
| 图标与清单 | 浅色和深色图标使用 [Magpie 原始轮廓](https://github.com/yetone/magpie/blob/c369c70d006662d2c9bee254383f2170c3529b47/build/icon/magpie-small.svg)，仅修改填色，许可随图标分发。见 `manifest_and_icons_match_the_backend`。 |

日志：两个同步函数均关闭成功日志；跳过损坏行只报告 `magpie.invalidRows` 和数量。无会话的请求不是损坏行。

在 `backend` 下运行 `cargo test --locked`、`cargo clippy --locked --all-targets -- -D warnings`、`cargo fmt --check` 和 `cargo build --release --locked`。组装包时将发布版可执行文件放在清单相对路径 `bin/backend`（Windows 为 `bin/backend.exe`）。macOS 已验证插件测试与本地账本 RPC；Linux、Windows 和桌面安装未验证。
