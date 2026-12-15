# D00-04 验收记录（T01 · 两种启动模式）

[开发总索引](../README.md) · [D00 任务包](README.md#d00-04) · [验收索引](../ACCEPTANCE.md) · [联动原文 §7 T01](../../filmcraft-editing.zh-CN.md)

本记录留存 D00-04（用 SDK 验收两种启动模式）在本机的实际观测输出。所有数字均为实测，未运行项如实注明（AGENTS.md Rule 15）。预期应拒绝的用例同时证明拒绝理由正确且无越权副作用。

## 0. 环境与代码基线

- 代码基线：分支 `feat/d04-filmcraft`，起点 `5661ef0bd`（`feat/d00-03-filmcraft` 并入 `feat/m2-core` 的合并提交）；D00-04 代码、测试与本记录随同一提交进入仓库（提交号见 `git log`）
- 双仓版本：EffectCraft 本仓 `feat/d04-filmcraft`；FilmCraft 锁版 [0.20.1 @ `e7345f6e04a9bb921c2613a6aa92d162edf39b3b`](https://github.com/storytold/filmcraft/tree/e7345f6e04a9bb921c2613a6aa92d162edf39b3b)（根 `Cargo.toml` `[workspace.dependencies]`，`cargo xtask lock-patches` 核验）
- Rust：rustc 1.100.1 (20ddd0171 2026-11-25)，cargo 1.100.1 (3acc79c0c 2026-11-05)；cargo-nextest 0.9.152 (26ebeda79 2026-11-13)
- 操作系统：Linux 6.14.0-37-generic x86_64 GNU/Linux（无桌面、无显示器；headless 实测）
- CPU：Intel Xeon Processor (Skylake, IBRS)，16 核；内存：31 GiB
- 构建约束实测：`CARGO_BUILD_JOBS=8`；**零新增第三方 crate**（`git diff 5661ef0bd -- Cargo.lock | grep '^+name = '` 为空；`Cargo.lock` 的差异仅一个 hunk：`effectcraft-filmcraft` 包新增 18 条既有条目依赖——11 个 `effectcraft-*`、6 个锁版 `filmcraft-*` 与 `image`，全部为工作区既有依赖）
- MCP 与 CLI 全程关闭：所有验证只经 SDK（`effectcraft_host::session()`）与协调器（`effectcraft_filmcraft::coord::Coordinator`），没有任何 MCP/CLI 适配器参与

## 1. 门禁与测试总数

复现命令（仓库根目录）：

```sh
cargo fmt --all -- --check
CARGO_BUILD_JOBS=8 cargo xtask layers
CARGO_BUILD_JOBS=8 cargo xtask lock-patches
CARGO_BUILD_JOBS=8 cargo xtask test-binaries
CARGO_BUILD_JOBS=8 cargo clippy -p effectcraft-filmcraft --all-targets -- -D warnings
CARGO_BUILD_JOBS=8 cargo nextest run -p effectcraft-filmcraft
CARGO_BUILD_JOBS=8 cargo check --target wasm32-unknown-unknown -p effectcraft-filmcraft
```

| 门禁 | 实测结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过（零差异） |
| `CARGO_BUILD_JOBS=8 cargo xtask layers` | 通过（`layers: ok`；`filmcraft` 位于 L5，同层单向边 `filmcraft → viewer` 生效） |
| `CARGO_BUILD_JOBS=8 cargo xtask lock-patches` | 通过（`Cargo.lock` 每个 `[patch]` 条目均被使用；FilmCraft 锁版 `e7345f6…` 零漂移） |
| `CARGO_BUILD_JOBS=8 cargo xtask test-binaries` | 通过（23 个集成测试二进制、每 crate 一个；本 crate 仅 `tests/it/main.rs` 单一二进制） |
| `CARGO_BUILD_JOBS=8 cargo clippy -p effectcraft-filmcraft --all-targets -- -D warnings` | 通过（零告警；`unwrap/expect/panic/unimplemented/todo/unreachable` deny 全保留，零 silenced lints） |
| `CARGO_BUILD_JOBS=8 cargo nextest run -p effectcraft-filmcraft` | **73/73 通过**（lib 单元测试 40 + `tests/it` 集成测试 33：D00-03 冻结 5、D00-04 7、D04-01..08 21；0 失败、0 跳过；慢项均为真实渲染/导出测试） |
| `CARGO_BUILD_JOBS=8 cargo check --target wasm32-unknown-unknown -p effectcraft-filmcraft` | 通过（crate 与 worker bin 在 wasm32 上为空实现） |

## 2. 架构：真实受限工作进程（闭包 mock 已移除）

证据位置：`crates/filmcraft/src/{wire,process,worker_main,coord,fcstate}.rs`、`crates/filmcraft/src/bin/worker.rs`、`crates/filmcraft/tests/it/d00_04.rs`。

- **进程边界**：`effectcraft-filmcraft-worker` 是真实 OS 子进程（`src/bin/worker.rs`），宿主侧 `WorkerProcess::connect` 以 `--read-root`/`--write-root` argv 传入授权目录；缺少根目录时进程以退出码 3 + stderr 上的类型化拒绝退出（`worker_main::REFUSAL_EXIT_CODE`），协调器把它映射为"能力不可用 + 明确原因"，绝不静默降级。
- **IPC 协议**：长度前缀 JSON（`[u32 LE][UTF-8]`，64 MiB 上限，`wire.rs`）；请求/响应严格串行，因此每次快照都是进程内一致读。D00-03 冻结的 `worker::Worker` 策略层经 `WorkerClient::legacy_transport()` 桥接驱动**同一真实进程**（mock 已替换；冻结 API 与其测试原样保留，Rule 31）。
- **路径受限**：直接路径、`.fcproj` 内的间接素材引用、软链接与悬空软链接、暂存路径与源-输出覆写保护全部经 `effectcraft_engine::confine::Confinement` + `output_guard` 校验（越界即拒，带类型化拒绝码）。
- **后台任务与重连**：worker 内任务注册表（Mutex+BTreeMap+Condvar，`fcstate::Tasks`）承载导出等后台任务；客户端 `detach()` 只丢弃句柄，任务继续运行，重连后按句柄读到终态结果。
- **进程纪律**：stdin 干净关闭后阻塞 `wait`（无 `try_wait` 轮询）、stderr 独立排空线程（拒绝路径先 join 再读日志）、`Drop` 收割全部子进程（无僵尸、无测试挂起）。

## 3. T01 实测结果（联动 §7）

证据位置：`crates/filmcraft/tests/it/d00_04.rs`（7 测试）。每项从干净临时目录起步；"零越权读写"以金丝雀文件逐字节比对证明。

| 验收点 | 测试 | 期望 | 实测 | 结论 |
| --- | --- | --- | --- | --- |
| 纯 EC 模式：不启动 FC 工作进程，EC SDK 与 Viewer 模型完全可用，FC 能力报告不可用 + 明确原因 | `standalone_ec_stays_usable_and_reports_fc_unavailable_with_a_reason` | 不可用带原因；SDK 编辑照常提交 | `FcAvailability::Unavailable` 原因含 "editing mode is off"；`comp.new` + SDK 区间编辑回执 Applied；`PlaybackState`/`ViewTransform` 正常 | 实测通过 |
| 工作进程二进制缺失/不存在 | `a_missing_worker_binary_reports_unavailable_naming_the_path`、coord 单测 `open_with_a_missing_binary_falls_back_to_standalone_naming_the_path` | 命名路径的回退，不崩溃 | `SpawnError::BinaryNotFound` 携带真实路径；协调器回退 standalone 且原因含 "not found" | 实测通过 |
| 联动模式：类型化最小子计划、读回结果、能力表与资源差 | `coordinated_probe_records_the_capability_table_and_resource_delta` | 能力表 + 启动延迟 + 子进程在场 | 探针返回协议版本、`filmcraftRevision`（= 锁版 `e7345f6…`）、能力清单、worker pid；`startup_ms` 为实测 spawn→probe 延迟；`subprocess_present`（Linux `/proc/<pid>`）为真；create/snapshot 往返一致 | 实测通过 |
| D00-03 冻结协议在真实子进程上运行 | `the_d003_worker_protocol_runs_over_the_real_subprocess` | 冻结 `Worker` 策略层驱动真实进程 | 探针、真实文件 `ProbeMedia`（1920 宽 Still）、越界路径被**真实子进程**类型化拒绝（冻结策略层的本地根集放宽到含 `/etc`，确保拒绝只能来自子进程） | 实测通过 |
| 关闭页面（断开前端）后任务继续，重连读回结果 | `detach_during_background_work_then_reconnect_reads_the_result` | 任务不因断开而中止；重连按句柄读终态 | 导出任务在 detach 期间完成（同一 pid 存活）；重连 `wait_task` 读回 done、12 帧、交付文件真实落地 | 实测通过 |
| 移除授权根 | `missing_roots_refuse_the_integration_with_an_explicit_reason` | 整组集成拒绝 + 明确原因 | 不存在的根：worker 退出码 3，stderr 类型化拒绝（`ROOTS_UNAVAILABLE`/`NO_AUTHORIZED_ROOTS`），协调器映射为不可用 + 原因 | 实测通过 |
| 工程中的越界引用（间接素材、软链接、悬空软链接、越界保存） | `out_of_root_references_are_refused_with_zero_unauthorized_io` | 全部拒绝，零越权读写 | 根外导入、软链接逃逸、悬空链接、越界保存逐一类型化拒绝；根外金丝雀文件逐字节不变 | 实测通过 |

## 4. 已知限制与未测项（Rule 15）

- **Windows 腿未测**：本记录全部为 Linux headless 实测。D00-baseline README 要求的"Windows 关闭 MCP/CLI 后两种启动模式"未在本机运行，状态为**未测**（非通过）。`subprocess_present` 在非 Linux 平台退化为 pid 不等式判断（代码内已注明）。
- **真实浏览器页面腿未测**：T01 的"分别关闭浏览器后核对任务仍能继续"以 worker 侧 detach/重连证明（任务与前端句柄解耦）；真实浏览器页面行为未实测，按 D00-baseline README「页面行为尚未实测时，T01 相应项保持待验」记为**未测**。纯 EC 复用 D02-01 的 A08 记录。
- 进程启动方式为 `std::process::Command`（stdin/stdout/stderr 三管道，argv 传根目录）；权限样例即上表"越界引用"行；失败日志为 worker stderr 上的类型化拒绝 JSON（协调器 `stderr_log()` 可读）。
- 冻结的 D00-03 `worker`/`probe`/`samples` 公共 API 与其全部测试未改动（`git diff` 中 `src/worker.rs`、`src/probe.rs`、`src/samples.rs` 及既有集成测试模块无行为变更）。