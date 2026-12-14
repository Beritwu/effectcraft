# D03-01 外部 SDK 与 Code Mode：协议、性能与验收记录

[开发总索引](../README.md) · [D03 任务包](README.md) · [验收索引](../ACCEPTANCE.md)

本记录留存 D03-01（外部 SDK 与 Code Mode，验收 S07）与 D03-05（MCP/CLI 适配，验收 S09 与 A01 兼容部分）在本机的实际观测输出，并补齐 [D01-07](../D01-native-sdk/ACCEPTANCE-RECORD.md) 的外部 SDK 对照。所有数字均为实测，未运行项如实注明（AGENTS.md Rule 15）。

## 0. 环境与代码基线

- 代码基线（本记录提交前 HEAD）：`eba403d54`，分支 `feat/d03-sdk-adapters`；D03-01/D03-05 代码与本记录随同一提交进入仓库（提交号见 `git log`）
- Rust：rustc 1.100.1 (20ddd0171 2026-11-25)，cargo 1.100.1 (3acc79c0c 2026-11-05)
- 操作系统：Linux 6.14.0-37-generic x86_64 GNU/Linux
- CPU：16 核（`nproc`）；内存：31 GiB
- cargo-nextest 0.9.152 (26ebeda79 2026-11-13)

## 1. 运行与采样规则

沿用 [D01-07 性能工程及采样规则](../../native-sdk.zh-CN.md#sdk-benchmark)（固定输入、热测 3 预热 + 20 测量、冷测 20 个全新子进程、百分位取升序第 `ceil(p × 样本数)` 项，从 1 起）：

```sh
CARGO_BUILD_JOBS=8 cargo run --release --locked -p effectcraft-sdk-client --example d03_external_bench
```

- 固定输入：`bench_720` 夹具（D00-01 无音轨双光环工程的 720 帧性能副本），`sha256=4ade9d5f8668937d3d698d63359867a3dc394cf9649629c7ede3866745d50232`，`ecproj=94551 B`——与 D01-07 §6 同一摘要；测试层 `transform/scale` 静态 `(100,100,100)%`、0 键
- N ∈ {1, 60, 600}；写键组为共享契约样例 `benchmark_keys`（图层 tick `(60+i) × 8 467 200 000`、XYZ 百分数 `(101+i%7, 102+i%5, 100)`）；区间组自同一无键快照起 `[60, 60+N)` XY ×1.2
- 每组：热测 3 次预热 + 20 次测量，每次测量前重置快照（外部入口经线路 `reset`，进程内入口经 `Session::replace_project`，均在测量区之外）并取新 request id；冷测 20 个全新子进程，分别测 startup / commit / first frame，子进程 300 s 看门狗
- 四个入口：`external.write_keys`、`external.multiply`（本次新增的外部 SDK）对照 `sdk.write_keys`、`sdk.multiply`（D01-07 进程内基线，同形态重测）；旧入口 `prop.addKey`/`engine.batch` 本次未重测，其 D01-07 §6 数字仍为兼容对照
- 测量期间无并发负载（基准跑完后才开始 wasm 检查）

## 2. 协议与编码（实测输出原文）

```
protocol: length-prefixed JSON (u32 LE + UTF-8) over one reused loopback TCP connection (127.0.0.1); contract-native serde JSON with exact integers; base64 only for rendered pixels
```

- 每帧 `[u32 LE 长度][UTF-8 JSON]`；连接首帧 `hello` 出示会话令牌（版本协商 `WIRE_PROTOCOL = 1`），之后 `call`/`reply` 成对复用同一连接；64 MiB 帧上限，超限前缀在读取主体之前拒绝
- 计划、快照、回执、错误均为 `effectcraft-contracts` 的规范 serde JSON（精确整数）；仅渲染像素用 base64（RGBA8 直 Alpha）
- 预算（`WireBudgets`/`ClientBudgets`）：单计划操作数上限 4096（引擎同值）、请求帧 16 MiB、响应帧 64 MiB、取消记录 256 条；客户端发送前与接收时各自强制

## 3. 正确性（先于测速，全部通过）

```
  N=1   write-keys + interval multiply OK (external == in-process keys and 720 frames; 1 history step, 1 revision, 0 journal entries on both)
  N=60  write-keys + interval multiply OK (external == in-process keys and 720 frames; 1 history step, 1 revision, 0 journal entries on both)
  N=600 write-keys + interval multiply OK (external == in-process keys and 720 frames; 1 history step, 1 revision, 0 journal entries on both)
```

每个 N：外部线路写入经批读回读（N 个键含元数据 + 全部 720 帧有效值），与进程内基线逐键、逐帧一致；两个入口各 1 次历史步骤、外部另证版本 +1、**0 条旧命令日志**。区间组自同一无键快照：区间内 `(120,120,100)%`、区间外 `(100,100,100)%`、原键数 0、±1 tick 边界探针（`crates/sdk-client/examples/d03_external_bench.rs` 的 `correctness`）。

## 4. 热测（warm，ms，20 样本 + 3 预热，0 失败）

每提交一次的计数器（`Counters` 差值、服务器 journal/历史差值、`memory_stats` 峰值 RSS）：

| 入口 | N | p50 | p95 | p99 | 往返/提交 | 发送/接收 B | 工作副本 | 事务 | 分发 | 日志 | 峰值 RSS MB |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| external.write_keys | 1 | 0.457 | 0.828 | 1.857 | 1 | 321/513 | 1 | 1 | 0 | 0 | 146.9 |
| external.write_keys | 60 | 1.128 | 4.386 | 5.344 | 1 | 4276/515 | 1 | 1 | 0 | 0 | 147.0 |
| external.write_keys | 600 | 10.530 | 16.977 | 18.323 | 1 | 40997/517 | 1 | 1 | 0 | 0 | 149.0 |
| external.multiply | 1 | 0.579 | 2.456 | 3.739 | 1 | 298/489 | 1 | 1 | 0 | 0 | 149.0 |
| external.multiply | 60 | 0.290 | 0.820 | 0.882 | 1 | 300/490 | 1 | 1 | 0 | 0 | 149.0 |
| external.multiply | 600 | 0.348 | 1.001 | 1.394 | 1 | 301/491 | 1 | 1 | 0 | 0 | 149.0 |
| sdk.write_keys（进程内） | 1 | 0.042 | 0.057 | 0.061 | 0 | 0/0 | 1 | 1 | 0 | 0 | 149.0 |
| sdk.write_keys（进程内） | 60 | 0.290 | 0.437 | 0.761 | 0 | 0/0 | 1 | 1 | 0 | 0 | 149.0 |
| sdk.write_keys（进程内） | 600 | 2.396 | 6.165 | 6.904 | 0 | 0/0 | 1 | 1 | 0 | 0 | 149.0 |
| sdk.multiply（进程内） | 1 | 0.048 | 0.079 | 0.091 | 0 | 0/0 | 1 | 1 | 0 | 0 | 149.0 |
| sdk.multiply（进程内） | 60 | 0.039 | 0.088 | 0.515 | 0 | 0/0 | 1 | 1 | 0 | 0 | 149.0 |
| sdk.multiply（进程内） | 600 | 0.045 | 0.061 | 0.071 | 0 | 0/0 | 1 | 1 | 0 | 0 | 149.0 |

## 5. 冷测（cold，ms，20 个全新子进程，0 失败 0 超时）

外部入口的子进程内同时运行线路服务器与客户端（startup = 进程启动→会话 + 夹具 + 服务器 bind + 令牌握手；first frame = 编辑后经线路拉取第 60 帧、1920×1080 全分辨率 CPU 渲染，base64 传输）；进程内入口为 D01-07 基线形态（first frame 直接返回渲染缓冲）：

| 入口 | N | startup p50/p95/p99 | commit p50/p95/p99 | first frame p50/p95/p99 |
| --- | --- | --- | --- | --- |
| external.write_keys | 1 | 2.767/3.993/10.613 | 0.712/1.923/3.498 | 251.383/299.345/327.529 |
| external.write_keys | 60 | 2.885/4.808/5.432 | 2.052/6.347/8.975 | 259.889/315.968/335.489 |
| external.write_keys | 600 | 2.881/8.517/9.611 | 16.394/24.024/24.253 | 250.668/299.158/333.167 |
| external.multiply | 1 | 2.869/4.610/5.229 | 0.567/1.478/1.987 | 261.682/304.588/331.388 |
| external.multiply | 60 | 3.149/7.706/8.175 | 0.586/1.220/1.413 | 262.109/334.345/340.536 |
| external.multiply | 600 | 2.982/6.187/10.315 | 0.587/1.606/4.636 | 283.982/317.323/338.147 |
| sdk.write_keys | 1 | 1.923/3.884/6.954 | 0.258/0.317/0.578 | 137.254/166.001/194.876 |
| sdk.write_keys | 60 | 1.587/2.521/3.283 | 0.622/1.084/1.522 | 136.656/162.378/170.157 |
| sdk.write_keys | 600 | 1.644/2.858/4.849 | 5.319/7.820/15.710 | 125.199/150.726/152.746 |
| sdk.multiply | 1 | 1.631/3.815/4.529 | 0.173/0.371/0.645 | 138.983/226.678/367.802 |
| sdk.multiply | 60 | 1.801/3.055/4.426 | 0.163/0.251/0.267 | 134.371/161.750/172.031 |
| sdk.multiply | 600 | 1.667/2.781/2.826 | 0.179/0.285/2.206 | 132.852/162.448/171.947 |

## 6. 与 D01-07 进程内 SDK 的对照（要点，均为上表实测）

- **进程内基线可复现**：`sdk.write_keys` N=600 热测 p50 本次 **2.396 ms**（D01-07 §6 为 2.274 ms）；`sdk.multiply` 冷测 commit p50 本次 **0.173/0.163/0.179 ms**（D01-07 为 0.164/0.180/0.190 ms）——同机同夹具，量级一致
- **外部开销集中在计划序列化与线路**：写键热测 p50 外部 0.457/1.128/10.530 ms 对进程内 0.042/0.290/2.396 ms（N=1/60/600）。发送字节随 N 增长（321→4276→40997 B，即计划 JSON），接收恒为回执（513→517 B）；每次提交**恰好 1 次往返、1 份请求、1 份结果**
- **区间乘法与 N 无关**（一个持久化修饰符）：外部热测 p50 0.579/0.290/0.348 ms，进程内 0.048/0.039/0.045 ms——外部耗时是线路往返本身（≈0.2–0.6 ms/次），不随键数增长
- **冷测 startup**：外部 2.767–3.149 ms（会话 + 720 帧夹具 + 服务器 bind + 令牌握手）对进程内 1.587–1.923 ms；**冷测 commit**：外部写键 N=600 为 16.394 ms 对进程内 5.319 ms（40 KB 计划的编码/解码 + 同一原生事务）
- **冷测 first frame**：外部 250.668–283.982 ms 对进程内 125.199–138.983 ms——差额是 1920×1080 RGBA8（8 294 400 B）经 base64（≈11.06 MB 文本）跨进程传输与解码的线路成本，渲染本身两侧相同
- **事务完整性在全部 12 组、全部测量样本成立**：每提交 1 次工作副本、1 个原生事务、**0 次旧命令分发、0 条日志**（服务器 journal 差值逐样本断言）；峰值 RSS 146.9→149.0 MB（`memory_stats` 物理内存）
- 对照 D01-07 的旧入口结论不变：N=600 写键 `prop.addKey` 18.820 ms / `engine.batch` 20.571 ms（热测 p50）——类型化路径（进程内 2.396 ms、外部含线路 10.530 ms）仍约为旧入口的 1/8 与 1/2

## 7. S07 / S09 / A01 验收结果

测试面（`CARGO_BUILD_JOBS=8 cargo nextest run -p effectcraft-sdk-client -p effectcraft-automation -p effectcraft-cli --no-fail-fast`，**202/202 通过，0 跳过**）：

- `effectcraft-sdk-client` **30**（wire 单元 2 + S07 集成 18 + Code Mode 集成 10）
- `effectcraft-automation` **100**（其中新增 `sdk_tests` 7）
- `effectcraft-cli` **72**（新增 D03-05/S09/A01 公共面 8 + 原 CLI 回归 `cli` 44 与 `qa_template` 14 + 二进制单元 6；一个集成测试二进制 `tests/it/main.rs`，Rule 30）

**S07（外部 SDK 与 Code Mode）**——`crates/sdk-client/tests/it/{s07,code_mode}.rs`，全部经真实回环线路（非内存替身）：

- 查询/预演/提交/取图分别往返：`one_connection_carries_every_call_with_zero_dispatches`（一条连接承载全部调用且 0 分发）、`batch_read_is_one_round_trip`（多目标多帧一次往返，逐帧循环无隐藏调用）、`commit_is_one_request_one_result`、`render_frame_returns_frameref_and_pixels`、`undo_redo_round_trip`
- 取消、超额及过期预演不发布：`cancel_publishes_nothing`、`cancel_next_refuses_only_the_next_call`、`over_budget_operations_publish_nothing`、`over_budget_duration_publishes_nothing`、`over_budget_payload_is_refused_before_sending`、`over_budget_response_is_refused`、`stale_preview_publishes_nothing`、`plan_ref_is_single_use`、`wrong_epoch_after_replacement_publishes_nothing`、`request_dedup_across_connections`
- Code Mode（用户代码留在进程外）：`batch_read_filter_compose_submit`、`sixty_keys_are_one_round_trip`、`unobserved_name_is_refused_before_sending`、`non_numeric_kind_is_refused`、`key_order_and_finiteness_are_validated`、`budgets_publish_nothing`、`cancel_during_composition_publishes_nothing`、`stale_baseline_publishes_nothing`；另有 `handshake_refuses_a_foreign_token`、`capabilities_are_reported_truthfully`、`harness_targets_name_the_fixture`
- 运行时只接收已支持操作：服务器直接经 `Session::sdk()` 分发，从不序列化或派发旧命令（journal 恒空即证明）；能力缺失为规范能力表的如实报告，无任何回退

**S09（MCP 与 CLI 适配）**——`crates/automation/src/sdk_tests.rs`（7）与 `apps/effectcraft-cli/tests/it/main.rs`（8）：

- MCP 重跑 S02/S04/S05：`mcp_sdk_replays_s02_on_both_operations`（区间乘法与写键两形态，经 `sdk_edit`/`sdk_preview`+`sdk_commit`）、`mcp_sdk_replays_s04_errors_and_idempotency`（错误与幂等）、`mcp_sdk_confines_paths_and_still_edits`（读写根目录限制内可编辑、限制外类型化拒绝）
- 拒绝而非回退：`bridge_without_the_sdk_channel_is_refused_without_fallback`（桥接应用无 `sdk.*` 通道时显式能力错误，绝不静默退回逐帧旧命令）、`bridge_carries_a_typed_refusal_through`（类型化 `SdkError` JSON 原样穿越）、`sdk_tools_refuse_malformed_arguments`、`sdk_tools_are_listed_with_annotations`
- CLI：`sdk_edit_persists_and_the_snapshot_verifies_it`（S02 形态：`--save` 落盘后新会话快照验证 119/126/180 帧）、`sdk_capabilities_report_the_runtime_and_the_cli`（CLI 适配器自报可用、缺失能力带原因）、`sdk_requires_an_explicit_session`（无显式会话即用法错误）、`sdk_commit_of_another_sessions_refusal_is_typed`（异会话 planRef 类型化 `STALE_PLAN`/`WRONG_EPOCH`、`nothing_published: true`、工程未动）、`sdk_edit_refuses_a_wrong_target_with_the_typed_error`（`UNKNOWN_TARGET`）、`sdk_read_root_confines_the_offline_session`（根目录外工程先行拒绝）
- 旧命令仅兼容回归且显式时间域：`legacy_commands_keep_working`（`commands --json` 含 `sdk.edit`、`render-frame` 真实出帧、`set --time-base layer|comp` 显式合成时间域、错误时间域为用法错误）；原 44 + 14 项 CLI/模板回归全部通过
- 关闭两个适配器后 SDK 仍独立可用：`confined_headless_mcp_keeps_its_guarantee`（带读根目录的无头 MCP 经 stdio 应答 `sdk_capabilities`，Rule 18 保持）；外部 SDK 本身不依赖 MCP/CLI——线路服务器与客户端在自有进程内运行（本记录 §4–§5 的 240 个冷测子进程即证），S07 集成测试不经任何适配器

**A01（兼容部分）**：SDK 无头成片部分由 D01-07 §5 留存（`d01_07_s06_and_a01_export_lifecycle_decodes_to_the_exact_pcm` 等，随本次全量运行未变）；本任务证明旧入口独立回归（上列 CLI 回归套件）且适配器未吞掉其他入口的事件（`mcp_sdk_replays_s02_on_both_operations` 逐样本断言 journal 与历史，旧命令路径的事件计数不变）。

## 8. 门禁（全部实测通过）

- `cargo fmt --check`：通过
- `cargo xtask layers`：通过（`sdk-client` 注册为 L5，依赖 engine L4 合规）
- `cargo xtask lock-patches`：通过（`Cargo.lock` 仅新增 `effectcraft-sdk-client` 自身，无新第三方 crate）
- `cargo xtask test-binaries`：通过（19 个集成测试二进制，每 crate 一个）
- `cargo clippy -p effectcraft-sdk-client -p effectcraft-automation -p effectcraft-cli --all-targets -- -D warnings`：通过
- `cargo nextest run -p effectcraft-sdk-client -p effectcraft-automation -p effectcraft-cli --no-fail-fast`：**202/202 通过**
- `cargo check --target wasm32-unknown-unknown -p effectcraft-contracts -p effectcraft-engine -p effectcraft-host`：通过（L0–L4 wasm 约束不受影响）

## 9. 原始样本（JSON，240 个热测 + 720 个冷测样本，0 失败 0 超时）
```json
{"cold":[{"commit_ms":[0.432,0.448,0.452,0.459,0.463,0.571,0.645,0.647,0.711,0.712,0.718,0.748,0.858,0.87,0.992,1.344,1.459,1.674,1.923,3.498],"commit_p50_ms":0.712,"commit_p95_ms":1.923,"commit_p99_ms":3.498,"entry":"external.write_keys","failures":0,"first_frame_ms":[214.472,214.95,219.637,227.184,229.386,233.686,245.672,247.714,250.547,251.383,251.601,254.22,255.214,259.587,265.649,267.836,275.106,297.637,299.345,327.529],"first_frame_p50_ms":251.383,"first_frame_p95_ms":299.345,"first_frame_p99_ms":327.529,"n":1,"samples":20,"startup_ms":[2.14,2.2,2.215,2.3,2.407,2.467,2.633,2.69,2.71,2.767,2.848,2.925,3.002,3.106,3.2,3.251,3.321,3.534,3.993,10.613],"startup_p50_ms":2.767,"startup_p95_ms":3.993,"startup_p99_ms":10.613,"timeouts":0},{"commit_ms":[1.14,1.267,1.315,1.34,1.383,1.42,1.491,1.617,1.988,2.052,2.122,2.222,2.551,2.587,2.925,4.067,4.075,4.09,6.347,8.975],"commit_p50_ms":2.052,"commit_p95_ms":6.347,"commit_p99_ms":8.975,"entry":"external.write_keys","failures":0,"first_frame_ms":[233.142,240.594,243.568,246.538,246.812,250.742,251.241,258.087,258.452,259.889,260.214,261.903,263.671,263.762,264.682,266.023,276.356,286.803,315.968,335.489],"first_frame_p50_ms":259.889,"first_frame_p95_ms":315.968,"first_frame_p99_ms":335.489,"n":60,"samples":20,"startup_ms":[2.149,2.216,2.328,2.468,2.496,2.541,2.652,2.659,2.798,2.885,2.946,2.97,3.202,3.316,4.084,4.238,4.398,4.497,4.808,5.432],"startup_p50_ms":2.885,"startup_p95_ms":4.808,"startup_p99_ms":5.432,"timeouts":0},{"commit_ms":[8.256,10.347,12.568,12.612,12.726,13.287,13.381,14.604,15.762,16.394,16.61,16.804,17.496,19.024,20.482,20.743,21.884,23.18,24.024,24.253],"commit_p50_ms":16.394,"commit_p95_ms":24.024,"commit_p99_ms":24.253,"entry":"external.write_keys","failures":0,"first_frame_ms":[209.366,228.436,228.856,233.539,233.843,235.131,238.618,244.03,247.781,250.668,261.604,264.259,267.075,270.94,272.104,273.712,278.646,297.595,299.158,333.167],"first_frame_p50_ms":250.668,"first_frame_p95_ms":299.158,"first_frame_p99_ms":333.167,"n":600,"samples":20,"startup_ms":[2.038,2.109,2.25,2.451,2.528,2.611,2.628,2.782,2.801,2.881,2.969,3.148,3.186,3.241,3.75,4.526,4.537,5.024,8.517,9.611],"startup_p50_ms":2.881,"startup_p95_ms":8.517,"startup_p99_ms":9.611,"timeouts":0},{"commit_ms":[0.348,0.393,0.467,0.496,0.506,0.518,0.533,0.545,0.563,0.567,0.587,0.623,0.725,0.745,0.809,0.864,0.871,1.042,1.478,1.987],"commit_p50_ms":0.567,"commit_p95_ms":1.478,"commit_p99_ms":1.987,"entry":"external.multiply","failures":0,"first_frame_ms":[222.698,228.592,231.934,243.224,245.524,250.056,251.395,258.503,260.398,261.682,266.826,267.818,272.519,273.415,273.772,279.395,299.132,304.342,304.588,331.388],"first_frame_p50_ms":261.682,"first_frame_p95_ms":304.588,"first_frame_p99_ms":331.388,"n":1,"samples":20,"startup_ms":[1.911,2.039,2.125,2.448,2.533,2.591,2.616,2.666,2.681,2.869,2.876,2.94,3.286,3.346,3.356,3.488,3.494,4.018,4.61,5.229],"startup_p50_ms":2.869,"startup_p95_ms":4.61,"startup_p99_ms":5.229,"timeouts":0},{"commit_ms":[0.375,0.379,0.389,0.42,0.448,0.469,0.509,0.518,0.56,0.586,0.599,0.63,0.651,0.739,0.816,0.943,0.97,1.1,1.22,1.413],"commit_p50_ms":0.586,"commit_p95_ms":1.22,"commit_p99_ms":1.413,"entry":"external.multiply","failures":0,"first_frame_ms":[229.946,240.292,246.908,250.197,251.763,255.254,257.982,259.842,261.048,262.109,274.55,275.143,280.712,283.912,290.727,291.716,291.728,311.742,334.345,340.536],"first_frame_p50_ms":262.109,"first_frame_p95_ms":334.345,"first_frame_p99_ms":340.536,"n":60,"samples":20,"startup_ms":[2.334,2.348,2.358,2.518,2.577,2.634,2.875,2.912,2.986,3.149,3.151,3.151,3.215,3.497,3.555,3.743,3.807,4.003,7.706,8.175],"startup_p50_ms":3.149,"startup_p95_ms":7.706,"startup_p99_ms":8.175,"timeouts":0},{"commit_ms":[0.311,0.434,0.437,0.45,0.5,0.516,0.521,0.538,0.546,0.587,0.599,0.605,0.608,0.633,0.764,0.808,0.904,0.98,1.606,4.636],"commit_p50_ms":0.587,"commit_p95_ms":1.606,"commit_p99_ms":4.636,"entry":"external.multiply","failures":0,"first_frame_ms":[230.335,230.711,237.669,240.863,243.005,250.926,256.779,272.378,276.046,283.982,288.341,290.76,296.593,298.543,306.922,309.849,316.7,317.202,317.323,338.147],"first_frame_p50_ms":283.982,"first_frame_p95_ms":317.323,"first_frame_p99_ms":338.147,"n":600,"samples":20,"startup_ms":[1.687,2.111,2.134,2.412,2.725,2.734,2.741,2.831,2.931,2.982,3.018,3.129,3.141,3.646,3.931,4.217,4.907,5.671,6.187,10.315],"startup_p50_ms":2.982,"startup_p95_ms":6.187,"startup_p99_ms":10.315,"timeouts":0},{"commit_ms":[0.183,0.191,0.213,0.217,0.217,0.221,0.233,0.243,0.243,0.258,0.268,0.278,0.282,0.286,0.291,0.292,0.296,0.314,0.317,0.578],"commit_p50_ms":0.258,"commit_p95_ms":0.317,"commit_p99_ms":0.578,"entry":"sdk.write_keys","failures":0,"first_frame_ms":[123.964,126.076,129.839,133.942,134.387,135.713,136.184,136.35,136.418,137.254,143.46,144.04,146.272,147.413,155.394,160.626,162.919,163.084,166.001,194.876],"first_frame_p50_ms":137.254,"first_frame_p95_ms":166.001,"first_frame_p99_ms":194.876,"n":1,"samples":20,"startup_ms":[1.225,1.27,1.301,1.358,1.395,1.475,1.721,1.766,1.766,1.923,1.933,1.977,2.072,2.094,2.267,2.383,2.853,3.022,3.884,6.954],"startup_p50_ms":1.923,"startup_p95_ms":3.884,"startup_p99_ms":6.954,"timeouts":0},{"commit_ms":[0.399,0.426,0.427,0.51,0.513,0.559,0.574,0.602,0.612,0.622,0.641,0.69,0.755,0.812,0.846,0.881,0.906,0.95,1.084,1.522],"commit_p50_ms":0.622,"commit_p95_ms":1.084,"commit_p99_ms":1.522,"entry":"sdk.write_keys","failures":0,"first_frame_ms":[119.13,120.833,126.321,130.034,130.793,133.885,133.99,135.651,136.058,136.656,138.813,140.4,143.1,144.514,146.621,157.694,159.198,161.31,162.378,170.157],"first_frame_p50_ms":136.656,"first_frame_p95_ms":162.378,"first_frame_p99_ms":170.157,"n":60,"samples":20,"startup_ms":[1.029,1.074,1.121,1.221,1.416,1.486,1.519,1.542,1.55,1.587,1.664,1.774,1.877,1.9,1.913,2.036,2.393,2.487,2.521,3.283],"startup_p50_ms":1.587,"startup_p95_ms":2.521,"startup_p99_ms":3.283,"timeouts":0},{"commit_ms":[3.326,3.444,3.644,4.021,4.049,4.151,4.706,5.097,5.307,5.319,5.323,5.355,5.54,5.598,5.749,5.888,6.013,7.452,7.82,15.71],"commit_p50_ms":5.319,"commit_p95_ms":7.82,"commit_p99_ms":15.71,"entry":"sdk.write_keys","failures":0,"first_frame_ms":[101.503,105.032,109.237,115.028,119.039,122.351,123.026,124.608,125.129,125.199,126.771,128.908,130.356,132.563,133.762,134.726,136.696,145.258,150.726,152.746],"first_frame_p50_ms":125.199,"first_frame_p95_ms":150.726,"first_frame_p99_ms":152.746,"n":600,"samples":20,"startup_ms":[1.157,1.185,1.294,1.37,1.416,1.596,1.601,1.627,1.642,1.644,1.664,1.718,1.913,2.027,2.053,2.093,2.108,2.622,2.858,4.849],"startup_p50_ms":1.644,"startup_p95_ms":2.858,"startup_p99_ms":4.849,"timeouts":0},{"commit_ms":[0.121,0.122,0.137,0.145,0.146,0.157,0.158,0.16,0.172,0.173,0.179,0.182,0.187,0.217,0.221,0.238,0.238,0.258,0.371,0.645],"commit_p50_ms":0.173,"commit_p95_ms":0.371,"commit_p99_ms":0.645,"entry":"sdk.multiply","failures":0,"first_frame_ms":[103.293,120.145,121.514,125.831,129.669,130.93,136.59,136.779,137.45,138.983,141.873,142.922,146.248,146.358,147.561,148.736,165.389,168.857,226.678,367.802],"first_frame_p50_ms":138.983,"first_frame_p95_ms":226.678,"first_frame_p99_ms":367.802,"n":1,"samples":20,"startup_ms":[1.043,1.26,1.275,1.299,1.426,1.457,1.465,1.502,1.617,1.631,1.737,1.831,1.837,1.974,1.996,2.015,2.054,2.745,3.815,4.529],"startup_p50_ms":1.631,"startup_p95_ms":3.815,"startup_p99_ms":4.529,"timeouts":0},{"commit_ms":[0.102,0.126,0.128,0.135,0.137,0.142,0.144,0.147,0.163,0.163,0.166,0.174,0.174,0.189,0.203,0.213,0.222,0.245,0.251,0.267],"commit_p50_ms":0.163,"commit_p95_ms":0.251,"commit_p99_ms":0.267,"entry":"sdk.multiply","failures":0,"first_frame_ms":[107.521,114.993,120.075,120.766,126.143,127.263,129.309,129.527,134.28,134.371,142.41,143.273,144.565,146.155,149.597,152.756,158.735,159.906,161.75,172.031],"first_frame_p50_ms":134.371,"first_frame_p95_ms":161.75,"first_frame_p99_ms":172.031,"n":60,"samples":20,"startup_ms":[1.132,1.227,1.348,1.396,1.471,1.516,1.533,1.636,1.781,1.801,1.83,1.889,1.921,2.031,2.07,2.209,2.374,2.959,3.055,4.426],"startup_p50_ms":1.801,"startup_p95_ms":3.055,"startup_p99_ms":4.426,"timeouts":0},{"commit_ms":[0.099,0.1,0.109,0.114,0.12,0.121,0.125,0.15,0.169,0.179,0.182,0.183,0.184,0.189,0.206,0.219,0.244,0.261,0.285,2.206],"commit_p50_ms":0.179,"commit_p95_ms":0.285,"commit_p99_ms":2.206,"entry":"sdk.multiply","failures":0,"first_frame_ms":[121.09,123.343,124.13,124.633,126.533,129.075,131.144,131.4,132.652,132.852,133.841,138.331,139.224,139.656,145.12,151.225,154.217,161.619,162.448,171.947],"first_frame_p50_ms":132.852,"first_frame_p95_ms":162.448,"first_frame_p99_ms":171.947,"n":600,"samples":20,"startup_ms":[1.086,1.104,1.105,1.253,1.272,1.402,1.432,1.546,1.56,1.667,1.852,1.959,2.101,2.264,2.311,2.322,2.508,2.545,2.781,2.826],"startup_p50_ms":1.667,"startup_p95_ms":2.781,"startup_p99_ms":2.826,"timeouts":0}],"fixtures":{"bench_720":{"ecproj_bytes":94551,"sha256":"4ade9d5f8668937d3d698d63359867a3dc394cf9649629c7ede3866745d50232"}},"protocol":"length-prefixed JSON (u32 LE + UTF-8) over one reused loopback TCP connection (127.0.0.1); contract-native serde JSON with exact integers; base64 only for rendered pixels","warm":[{"bytes_received":513,"bytes_sent":321,"dispatches":0,"entry":"external.write_keys","failures":0,"journal_entries":0,"n":1,"p50_ms":0.457,"p95_ms":0.828,"p99_ms":1.857,"peak_rss_mb":146.899,"protocol":"length-prefixed JSON (u32 LE + UTF-8) over one reused loopback TCP connection (127.0.0.1); contract-native serde JSON with exact integers; base64 only for rendered pixels","raw_ms":[0.195,0.205,0.326,0.424,0.717,0.6,0.672,0.457,0.438,0.792,0.828,0.814,1.857,0.292,0.56,0.371,0.521,0.346,0.444,0.604],"round_trips":1,"samples":20,"transactions":1,"warmups":3,"working_copies":1},{"bytes_received":515,"bytes_sent":4276,"dispatches":0,"entry":"external.write_keys","failures":0,"journal_entries":0,"n":60,"p50_ms":1.128,"p95_ms":4.386,"p99_ms":5.344,"peak_rss_mb":146.964,"protocol":"length-prefixed JSON (u32 LE + UTF-8) over one reused loopback TCP connection (127.0.0.1); contract-native serde JSON with exact integers; base64 only for rendered pixels","raw_ms":[0.796,0.775,2.319,1.052,2.451,1.236,1.612,0.881,0.973,0.793,0.722,5.344,1.39,1.073,4.386,1.292,1.128,1.045,1.54,1.777],"round_trips":1,"samples":20,"transactions":1,"warmups":3,"working_copies":1},{"bytes_received":517,"bytes_sent":40997,"dispatches":0,"entry":"external.write_keys","failures":0,"journal_entries":0,"n":600,"p50_ms":10.53,"p95_ms":16.977,"p99_ms":18.323,"peak_rss_mb":149.041,"protocol":"length-prefixed JSON (u32 LE + UTF-8) over one reused loopback TCP connection (127.0.0.1); contract-native serde JSON with exact integers; base64 only for rendered pixels","raw_ms":[10.53,13.617,16.484,11.711,16.977,13.385,8.087,6.799,9.324,18.323,7.629,11.229,8.49,12.244,10.015,8.96,11.162,7.315,14.41,4.708],"round_trips":1,"samples":20,"transactions":1,"warmups":3,"working_copies":1},{"bytes_received":489,"bytes_sent":298,"dispatches":0,"entry":"external.multiply","failures":0,"journal_entries":0,"n":1,"p50_ms":0.579,"p95_ms":2.456,"p99_ms":3.739,"peak_rss_mb":149.041,"protocol":"length-prefixed JSON (u32 LE + UTF-8) over one reused loopback TCP connection (127.0.0.1); contract-native serde JSON with exact integers; base64 only for rendered pixels","raw_ms":[0.205,0.184,1.79,3.739,2.456,0.186,0.213,0.499,2.138,0.55,0.327,0.579,0.361,0.709,1.016,2.362,1.061,1.047,1.105,0.531],"round_trips":1,"samples":20,"transactions":1,"warmups":3,"working_copies":1},{"bytes_received":490,"bytes_sent":300,"dispatches":0,"entry":"external.multiply","failures":0,"journal_entries":0,"n":60,"p50_ms":0.29,"p95_ms":0.82,"p99_ms":0.882,"peak_rss_mb":149.041,"protocol":"length-prefixed JSON (u32 LE + UTF-8) over one reused loopback TCP connection (127.0.0.1); contract-native serde JSON with exact integers; base64 only for rendered pixels","raw_ms":[0.668,0.293,0.289,0.682,0.277,0.238,0.633,0.263,0.29,0.212,0.165,0.282,0.82,0.768,0.293,0.882,0.386,0.182,0.263,0.297],"round_trips":1,"samples":20,"transactions":1,"warmups":3,"working_copies":1},{"bytes_received":491,"bytes_sent":301,"dispatches":0,"entry":"external.multiply","failures":0,"journal_entries":0,"n":600,"p50_ms":0.348,"p95_ms":1.001,"p99_ms":1.394,"peak_rss_mb":149.041,"protocol":"length-prefixed JSON (u32 LE + UTF-8) over one reused loopback TCP connection (127.0.0.1); contract-native serde JSON with exact integers; base64 only for rendered pixels","raw_ms":[0.21,0.211,0.502,0.263,0.382,1.001,0.757,0.577,0.263,1.394,0.31,0.279,0.227,0.348,0.382,0.227,0.207,0.595,0.418,0.405],"round_trips":1,"samples":20,"transactions":1,"warmups":3,"working_copies":1},{"bytes_received":0,"bytes_sent":0,"dispatches":0,"entry":"sdk.write_keys","failures":0,"journal_entries":0,"n":1,"p50_ms":0.042,"p95_ms":0.057,"p99_ms":0.061,"peak_rss_mb":149.041,"protocol":"in-process typed SDK call (no IPC)","raw_ms":[0.057,0.051,0.052,0.047,0.044,0.044,0.046,0.053,0.061,0.039,0.041,0.038,0.037,0.037,0.036,0.038,0.038,0.056,0.034,0.042],"round_trips":0,"samples":20,"transactions":1,"warmups":3,"working_copies":1},{"bytes_received":0,"bytes_sent":0,"dispatches":0,"entry":"sdk.write_keys","failures":0,"journal_entries":0,"n":60,"p50_ms":0.29,"p95_ms":0.437,"p99_ms":0.761,"peak_rss_mb":149.041,"protocol":"in-process typed SDK call (no IPC)","raw_ms":[0.328,0.304,0.262,0.277,0.301,0.273,0.326,0.29,0.259,0.272,0.761,0.437,0.311,0.309,0.285,0.357,0.28,0.288,0.315,0.278],"round_trips":0,"samples":20,"transactions":1,"warmups":3,"working_copies":1},{"bytes_received":0,"bytes_sent":0,"dispatches":0,"entry":"sdk.write_keys","failures":0,"journal_entries":0,"n":600,"p50_ms":2.396,"p95_ms":6.165,"p99_ms":6.904,"peak_rss_mb":149.041,"protocol":"in-process typed SDK call (no IPC)","raw_ms":[2.344,2.236,2.239,2.221,3.248,2.568,2.348,2.385,6.904,3.02,2.414,2.207,3.282,3.452,3.366,2.236,2.212,2.396,6.165,2.51],"round_trips":0,"samples":20,"transactions":1,"warmups":3,"working_copies":1},{"bytes_received":0,"bytes_sent":0,"dispatches":0,"entry":"sdk.multiply","failures":0,"journal_entries":0,"n":1,"p50_ms":0.048,"p95_ms":0.079,"p99_ms":0.091,"peak_rss_mb":149.041,"protocol":"in-process typed SDK call (no IPC)","raw_ms":[0.06,0.063,0.058,0.053,0.046,0.061,0.091,0.059,0.057,0.079,0.047,0.042,0.041,0.06,0.048,0.044,0.039,0.037,0.037,0.035],"round_trips":0,"samples":20,"transactions":1,"warmups":3,"working_copies":1},{"bytes_received":0,"bytes_sent":0,"dispatches":0,"entry":"sdk.multiply","failures":0,"journal_entries":0,"n":60,"p50_ms":0.039,"p95_ms":0.088,"p99_ms":0.515,"peak_rss_mb":149.041,"protocol":"in-process typed SDK call (no IPC)","raw_ms":[0.046,0.041,0.038,0.035,0.037,0.031,0.032,0.032,0.035,0.031,0.049,0.039,0.515,0.088,0.06,0.085,0.059,0.048,0.042,0.039],"round_trips":0,"samples":20,"transactions":1,"warmups":3,"working_copies":1},{"bytes_received":0,"bytes_sent":0,"dispatches":0,"entry":"sdk.multiply","failures":0,"journal_entries":0,"n":600,"p50_ms":0.045,"p95_ms":0.061,"p99_ms":0.071,"peak_rss_mb":149.041,"protocol":"in-process typed SDK call (no IPC)","raw_ms":[0.061,0.052,0.055,0.05,0.047,0.045,0.059,0.046,0.042,0.053,0.071,0.045,0.051,0.034,0.033,0.026,0.034,0.023,0.022,0.026],"round_trips":0,"samples":20,"transactions":1,"warmups":3,"working_copies":1}],"working_copies_per_commit":1}

```
