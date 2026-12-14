# D03 精确修改、增量反馈与交互验收记录（D03-02 ~ D03-04）

[开发总索引](../README.md) · [D03 任务包](README.md) · [验收索引](../ACCEPTANCE.md) · [SDK 原文 §1、§4–5](../../native-sdk.zh-CN.md) · [Viewer 原文 §4–6](../../agent-viewer.zh-CN.md)

本记录留存 D03-02（数值栏与 Agent 共用预演和应用）、D03-03（增量失效与二进制反馈）与 D03-04（完整交互验收）在本机的实际观测输出。所有数字均为实测；未运行或受限项如实注明（AGENTS.md Rule 15）。

## 0. 环境与代码基线

- 代码基线（本交付提交前 HEAD）：`6e568ff7440351343e209dc0a059b2c15f5ad3a3`，分支 `feat/d03-interactive`；D03-02/03/04 的代码与本记录随同一提交进入仓库
- Rust：rustc 1.100.1 (20ddd0171 2026-11-25)，cargo 1.100.1 (3acc79c0c 2026-11-05)
- cargo-nextest 0.9.152 (26ebeda79 2026-11-13)
- 操作系统：Linux 6.14.0-37-generic x86_64 GNU/Linux；CPU 16 核（`nproc`）；内存 31 GiB
- `ffprobe`/`ffmpeg` 在本机存在（`~/.local/bin`）：导出成片除 Rust 读取器（`effectcraft_media::probe`）核对外，另经 ffprobe 核对容器包数
- 构建一律 `CARGO_BUILD_JOBS=8`；零新增第三方 crate（`Cargo.lock` 仅新增两条工作区内部依赖边：`effectcraft-viewer` → `effectcraft-media`（dev）、`effectcraft-viewer-web` → `effectcraft-keyframe`）

## 1. 交付的模块与路由

### D03-02 · 共用预演和应用（A04、A05）

- **唯一计划构造**（`crates/engine/src/sdk.rs`）：`EditBaseline`（`session_id` + `project_epoch` + `expected_revision`）、`SelectionChange`（Multiply / WriteKeys）与 `plan_from_selection(selection, target, range, change, request_id, baseline)`。Viewer 数值栏路径与外部 SDK Agent 路径都经**同一函数**从同一 `SelectionRef` + `CompFrameRange` + 基线构造同一 `EditPlan`（A04 平价：同一输入 → 同一计划，两侧测试各自钉住自己的调用链）。拒绝全部类型化且不发布：他会话/代次的选区或基线 `WrongEpoch`、选区不确认的层 `StaleSelection`、非根实例路径 `UnsupportedMapping`、空/倒置区间 `InvalidRange`。
- **`crates/viewer/src/edit.rs`**（可移植，native + wasm32）：共用编排——`preview_numeric`（结构化预演：目标含 uid 路径/名称/种类/**单位**、选区、基线、受影响帧范围、`start-1`/`start`/`end-1`/`end` 边界与段内前后值对照、单次 `PlanRef`、按需对照帧 `extraFrames`，默认不强制）、`apply_numeric`（`(plan_ref, request_id, expected_revision)` 经 `Session::sdk().commit_preview` 提交；请求号先对已备计划核验（`inspect_plan`），幂等去重；返回变更、前后版本、`UndoRef`、`dirty_spans` 与帧摘要）、`undo_numeric`/`redo_numeric`。过期/已用 `PlanRef` 干净拒绝（`StalePlan`/`VersionConflict`/`WrongEpoch`，`nothing_published: true`），要求重新预演——已提交计划永不重复乘系数。
- **四个独立状态槽**（`StatusBoard`：`edit_status`、`refresh_status`、`save_status`、`export_status`）：Viewer 服务 `viewer.state` 随线报告，页面视图模型同构展示；一项失败不覆盖另一项结果。
- **`crates/viewer/src/server.rs` 类型化路由**：`edit.preview`、`edit.apply`、`edit.undo`、`edit.redo`、`project.save`、`project.reopen`、`project.export`。零任意命令执行、零旧命令分发：文件操作走引擎类型化 SDK 的 `SdkSession::save/reopen/export`（`crates/engine/src/sdk.rs`，Viewer 路由与外部 SDK 线方法**共用同一实现**），全部路径先经会话限制检查（`check_read_path`/`check_write_path`，S05）；无导出编码器时如实报 `InsufficientResources`。
- **`apps/effectcraft-viewer-web`**：`viewmodel` 增加 `NumericBar`（数值栏收集目标/区间/系数，`plan()` 经共用构造器出同一计划）、`preview_rows`/`value_text`（预演展示行）、`status_lines`（四槽展示）；`glue`（wasm32）增加 `show_edit_status`/`show_preview`。纯 Rust，无手写 JS/TS。
- **外部 SDK 路径**（`crates/sdk-client`）：`ExternalSdkClient::selection_plan`（客户端本地构造计划，Code Mode 语义）、`preview_selection`、`apply_selection`。

### D03-03 · 增量失效与二进制反馈（A09、S08 渲染部分）

- **`crates/project/src/layer.rs` `Layer::keyframe_spans`**：`bare` 同时剥离 `modifiers`；静态值变化 → `None`（整层）；键变化沿用原键区间逻辑；**修饰符变化**（含原先静态属性新增区间修饰）按两列的最长公共前/后缀取差异中段，对每个有效修饰符（`end > start`）发出夹取到 `[in_point, out_point]` 的合成时刻区间，含末Tick `Tick(m.end - 1)`——半开 `[start, end)` 使区间内每一帧失效而快门为 0 时不误伤第 `end` 帧（`Comp::changed_spans` 再加快门边距）；反向拉伸层按 `min`/`max` 次序安全夹取。
- **`crates/project/src/dirty.rs`（实测暴露的真实缓存缺陷）**：合成所画**条目**在层不变的情况下被修改（共享源改色/重载）时，原 `dirty_spans` 对指针相等的合成早退 `Some([])`——像素已变而失效范围为零。现改为：所画非 Comp 条目或项目设置变化 → `None`（未知，扩大重算）；嵌套预 Comp 仍由既有 `shown` 映射处理。
- **`crates/engine`**：`plan::commit_dirty_spans(old, new, comp)`（提交前 `Arc` 快照、`heard` 取新旧并集、`outside` 检测目标合成之外的变化）；`sdk.rs::publish` 与 `cmd/sdk.rs` 提交后计算真实 `dirty_spans`：真 NoOp → `Some([])`；有变更 → `Project::dirty_spans` 的精确结果（`None` = 未知全算，`Some(spans)` = 有界）。`plan::Receipt` 持久化 `dirty_spans`（`dirtySpans` 入 JSON），幂等重放返回完全相同的区间。
- **`crates/viewer/src/cache.rs` `FrameCache`**：有界（条目数 + 字节，LRU 逐出）增量帧缓存，**写入版本与画面复用分开判断**——条目记录渲染时版本，复用由失效对齐决定而非版本相等。`invalidate` 按提交区间执行三规则：`None` → 该合成全部丢弃（全算）；`Some([])` → 全部保留（确认零像素影响）；`Some(spans)` → 仅丢弃帧时刻窗口与区间重叠的帧。逐出/失效/清空全部计数并可核验释放（`released_bytes`）。`edit.apply` 在会话锁内对缓存所持**每个合成**按提交前后快照对齐（嵌套编辑的回执区间指向内层合成，外层合成经预 Comp 行走映射）。
- **二进制反馈端点**：Viewer `viewer.frame_region`（ROI 裁剪字节）、`viewer.frame_diff`（`changed_pixels`、`max_channel_delta`、`dirty_bbox`、可选差异图字节、`transferred_bytes`、`affected_frames`、`cache_hits/misses`、`latency_us`）、`viewer.cache_stats`、`viewer.cache_purge`（核验释放）；外部 SDK `fetch_frame_region`、`fetch_frame_diff`、`cache_stats`、`cache_purge`（SDK 服务的帧复用为引擎内容键控 `LayerCache`，统计/清空经其报告并核验）。默认编辑/预演回复从不携带整幅 RGBA：调用方显式选择区域字节或紧凑差异报告。
- **`crates/sdk-client`**：上述四个线方法与客户端方法；渲染路径重构为共用 `render_with_ref`（行为不变）。

### D03-04 · 完整交互验收

- Viewer 侧 `tests/it/edit_acceptance.rs` + `cache_acceptance.rs`、SDK 侧 `tests/it/interactive_acceptance.rs`，全部接入既有单一 `tests/it/main.rs`（Rule 30）；覆盖 A04–A09 与 S08 渲染部分（见 §4）。

## 2. 验证门禁（实测，`CARGO_BUILD_JOBS=8`）

| 命令 | 结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 退出 0（无差异） |
| `cargo xtask layers` | `layers: ok` |
| `cargo xtask lock-patches` | `Cargo.lock: every [patch] entry is used`，退出 0 |
| `cargo xtask test-binaries` | `test-binaries: ok (22 integration-test binaries, one per crate)` |
| `cargo clippy -p effectcraft-project -p effectcraft-engine -p effectcraft-viewer -p effectcraft-viewer-web -p effectcraft-sdk-client --all-targets -- -D warnings` | 退出 0（`Finished`；两 crate 的 `lib.rs` 与本交付新模块均 `#![deny(clippy::unwrap_used, …)]`，非测试代码零 `unwrap`/`expect`/`panic`/`unreachable`/`todo`，零 silenced lints） |
| `cargo nextest run -p effectcraft-project -p effectcraft-engine -p effectcraft-viewer -p effectcraft-viewer-web -p effectcraft-sdk-client` | **1684 tests run: 1684 passed, 0 failed, 0 skipped** |
| `cargo check --target wasm32-unknown-unknown -p effectcraft-project -p effectcraft-engine -p effectcraft-viewer -p effectcraft-viewer-web` | 退出 0（`Finished`） |

`Cargo.lock` 仅新增三条工作区内部依赖边（`effectcraft-viewer` dev → `effectcraft-media`、`effectcraft-viewer-web` → `effectcraft-keyframe`、`effectcraft-sdk-client` dev → `effectcraft-media`），零新增第三方 crate。

## 3. 测试计数（实测）

`cargo nextest run` 五个受影响 crate 共 **1684 tests run: 1684 passed, 0 failed, 0 skipped**（其中本交付新增 55）：

| Crate | 库单测 | 集成测试（`tests/it/main.rs` 单一二进制） | 小计 | 本交付新增 |
| --- | ---: | ---: | ---: | ---: |
| `effectcraft-project` | 85 | — | 85 | +8（修饰符区间 7、共享源条目失效 1） |
| `effectcraft-engine` | 1438 | 34 | 1472 | +6（计划构造 3、导出格式 1、dirtySpans 持久化 2） |
| `effectcraft-viewer` | 31 | 42 | 73 | 库 +9（缓存 5、编排 4）；集成 +21（编辑验收 11、缓存验收 10） |
| `effectcraft-viewer-web` | 10 | 7 | 17 | +4（数值栏 2、状态行 1、预演行 1） |
| `effectcraft-sdk-client` | 2 | 35 | 37 | +7（A04 孪生、A06 争写/旧引用、A07 末项失败、A08 反馈端点、类型化拒绝、D03-04 线路流程） |

集成测试全部针对 D00-01 双光环基线（`effectcraft_host::fixtures::halo_fixture(false)`）或按其构造的等效小工程，经 `headless_session_with` 装配、真实 CPU 渲染器出帧；线路验收经真实 `127.0.0.1` TCP 套接字（Viewer 长度前缀 JSON 协议与 SDK 线协议）。

## 4. 验收覆盖

### A04 · 数值栏与 Agent 同基线改同一光环（`[120,180)` XY × 1.2）

- **平价链**：`plan_from_selection` 是唯一构造器。页面侧 `the_numeric_bar_builds_the_one_plan_the_agent_also_builds`（数值栏 == 共用构造器）；Agent 侧 `a04_sdk_agent_path_commits_the_one_plan_and_matches_a_twin_session`（`client.selection_plan` == 共用构造器；同一计划提交到**孪生会话**得到相同回执、相同 `dirty_spans`、逐字节相同画面）。
- **Viewer 路径**（`a04_viewer_path_multiplies_only_the_target_halo_over_60_frames`，D00-01 双光环夹具、第 126 帧重叠点选区）：预演给出目标（uid 路径、`%` 单位、`vec3`）、`start-1/start/end-1/end` 边界对照（120 帧 after = before XY × 1.2、Z 不变；119/180 before == after）、受影响范围 `[[120,180))`、单次 `PlanRef`；预演零发布（版本与历史不变）。应用后：120/126/150/179 帧画面改变，0/119/180/239 帧逐字节不变；仅 B 光环覆盖的像素点（[1350,450]，A 放大后仍不触及）逐字节不变；已用 `PlanRef` 再提交 → 409 `STALE_PLAN`、`nothing_published: true`、版本不动；同请求号重试 → 原回执、画面不变（1.2× 而非 1.44×）；一次撤销还原改前画面、一次重做还原改后画面。
- **Agent 路径属性级探针**：240 帧中 8 个探针帧经批量快照核对（段内 = 键值 × 1.2 XY、段外 = 键值、Z 不变、4 个原始键不动、恰一个合成时刻区间修饰符）；**另一光环缩放、跟手轨迹（位置键）、不透明度（亮度）均不变**（无修饰、原值）。
- **A05**（`a05_fractional_rate_offset_stretch_reverse_and_single_frame`）：30000/1001 fps 工程，偏移层（`start_time` = 帧 30）、150% 拉伸层、−100% 反向层（首键末放）、段外已选键层；选区 `[100,200)` 宽于编辑区间 `[120,180)`。每层 240 帧全探针：段内 = 键值 × 1.2（XY）、段外 = 键值，原始键逐一不变（含段外已选键），修饰符为唯一且落在合成时刻区间。单帧 `[150,151)`：恰只改第 150 帧（0..240 全探针）。空 `[f,f)` 与倒置 `[180,120)` 在线路上被拒（`INVALID_RANGE`、`nothing_published: true`、422、版本与历史不动）。

### A06 · 删层留位、撤销复用、切工程、争写与重试

- `a06_deleted_layer_refuses_the_stale_selection_and_undo_restores_it`：夹具第 2 位（索引 2）为 Halo B；`edit.clear` 删除后**另一层（背景）占据索引 2**；引用 Halo B 的旧选区 → `StaleSelection`（类型化、不发布、版本不动，绝不落到新占据者）；一次撤销还原被删层 ID，同一请求随后预演+应用成功。
- `a06_project_switch_refuses_earlier_generation_references`：`replace_project` 推进代次后，旧选区（新基线下）与旧 `PlanRef` 均 `WrongEpoch`、不发布；新代次的选区正常提交。
- `a06_competing_clients_conflict_and_the_retry_is_idempotent`（SDK 线路）：同一基线两个客户端、不同请求号——恰一个提交成功，另一个 `VersionConflict`（`nothing_published: true`）；版本只进一格、历史只一步。同请求号网络重试 → 原回执、不二次放大（快照核对 1.2× 而非 1.44×、修饰符仅一个）。`PlanRef` 竞速：双方同基线预演，一方提交后另一方 `StalePlan`。全程 `journal_len == 0`（零旧命令分发）。
- `a06_stale_selections_and_project_switches_are_typed_refusals`（构造期拒绝）：选区不确认的层 `StaleSelection`；他会话/他代次选区 `WrongEpoch`；空区间 `InvalidRange`——均不发布。

### A07 · 末项失败、撤销深度 8、保存重开

- `a07_a_failing_second_sub_operation_publishes_nothing`（SDK 线路）： multiply + 同刻双键写入的计划 → `DuplicateKeyTime` 拒绝；零部分发布：版本、历史、日志、回执计数全不动，属性无修饰符、4 个原有键不变。
- `a07_undo_depth_eight_one_undo_one_redo_over_the_routes`：`undo_levels = 8`；60 帧修改为一步历史（深度 1 ≤ 8）；一次 `edit.undo` 还原改前画面（逐字节），一次 `edit.redo` 还原改后画面（逐字节）。
- `a07_save_reopen_isolates_references_and_matches_pre_save` 与 `d03_04_end_to_end_flow_over_the_typed_routes`（Viewer 线路）及 `d03_04_sdk_end_to_end_flow_over_the_wire`（SDK 线路）：观看 → 选中 → 限时修改 → 核对 → 撤销 → 重做 → （SDK 侧另含导出）→ 保存 → 重开。重开后：旧选区/旧计划引用被拒（`WrongEpoch`/403/409），复开画面与保存前逐字节一致；保存前与重开后两次导出均经 `effectcraft_media::probe` 解码（1920×1080、8 秒、30/1 fps、无音轨），ffprobe 在场时另核容器包数 = 240，两份成片结构一致。全程零旧命令分发（`journal_len == 0`）。

### A08 · 关页续渲、重连、限制与隔离

- `a08_background_render_lands_after_reconnect_with_refresh_status`：后台渲染发起后断开页面；重连读到未变版本，渲染完成后落入最新帧槽（帧 126、历史 0），`refreshStatus` 槽如实报告结果。
- `a08_confinement_refuses_paths_outside_the_roots`：会话限制于临时目录后，`project.save`/`project.reopen`/`project.export` 越界 → 403 `POLICY_REFUSED`（不写、不开、不导出）；界内保存成功；观看/拾取/选区路由不受影响。
- 既有 D02 越权拒绝（Origin 白名单、令牌集、跨会话 403、非 Viewer 路由 404）在本交付后原样通过；SDK 侧 `a08_wire_feedback_methods_deliver_regions_diffs_and_verified_release` 另核外部令牌握手拒绝。

### A09 / S08 · 迟到帧、增量与全算逐像素一致（9 例全矩阵）

- `a09_a_late_frame_never_overwrites_a_newer_presented_one`：真实服务器帧 + 单调 `request_seq` 帧门——较新响应先呈现，迟到响应被拒，呈现帧不回退。
- `cache_acceptance.rs` 九例平价协议（同一驱动）：经缓存渲染 → 编辑 → 按 `dirty_spans` 失效 → 增量重渲 → **清空帧缓存与 `LayerCache` 全算重渲** → 逐帧逐字节一致：
  1. `a09_case1_...`：原先**静态**属性（不透明度）新增区间修饰——区间内帧失效并重渲（像素变），区间外帧**缓存复用**（逐字节不变）；失效分割（dropped ≥ 4 / kept ≥ 3）如实报告。
  2. `a09_case2_...`：代理 0.5 / 0.25——各代理序列平价成立且与全分辨率序列互相独立。
  3. `a09_case3_...`：透明帧（真实 Alpha 洞，直线 Alpha）经增量路径平价成立。
  4. `a09_case4_...`：180° 快门 + 运动模糊层——快门边距把失效扩到模糊采样的帧，平价成立。
  5. `a09_case5_...`：Echo 跨帧时间特效——影响不可有界，合成区间扩至整段可见范围，**全部**缓存帧失效，平价成立。
  6. `a09_case6_...`：表达式依赖（Reader 不透明度读 Driver 缩放）——表达式把影响扩至 Reader 整段，平价成立。
  7. `a09_case7_...`：共享源条目修改（两层同一实体，改条目颜色）——`dirty_spans = None`（未知），全部缓存帧丢弃，平价成立（本例即 §1 所述 `dirty.rs` 缺陷修复的回归证明）。
  8. `a09_case8_...`：嵌套预 Comp 内层编辑——区间经 `shown` 映射到外层两实例的时序，外层缓存按映射区间失效（内/外分层核对），平价成立。
  9. `a09_case9_...`：未知影响（两层换序，层集变化）——`dirty_spans = None` 扩大为全算，全部缓存帧丢弃，重叠区像素随新层序改变，平价成立。
- **S08 渲染部分**：Viewer 与 SDK 从同一基线（D00-01 双光环）执行同一计划——孪生会话回执一致、`dirty_spans` 一致、探针帧画面逐字节一致；二进制传输字节（`transferred_bytes`）、失效范围（`dirtySpans`/`invalidated`）与资源释放（`released: true`、`released_bytes`、清空后 `entries == 0`）均可核查；旧帧不覆盖新帧（A09 帧门）。

### 线路端点行为（`d03_03_binary_feedback_endpoints_...`、`a08_wire_feedback_methods_...`）

- `viewer.frame_region`/`fetch_frame_region`：ROI 字节与整幅子矩形逐行相等；头部携带 `FrameRef`、区域、`pixelLength`、`cached`、`latencyUs`、`transferredBytes`、缓存计数。
- `viewer.frame_diff`/`fetch_frame_diff`：同帧 → `changedPixels: 0`、`dirtyBbox: null`；跨编辑帧对 → 变更像素、包围盒、通道差与 `affectedFrames`；`diffImage` 时差异图字节 = 宽×高×4（变更像素品红不透明、未变透明）。
- `viewer.cache_stats`/`cache_purge`、`cache_stats`/`cache_purge`：条目/字节/计数/逐合成版本摘要；清空后 `released: true` 且 `entries == 0`（核验释放），下次渲染回到未命中。

## 5. 受限与未测项（如实注明，AGENTS.md Rule 15）

- **浏览器驱动**：页面仍以可移植视图模型的原生单测/集成测覆盖（数值栏、状态槽、预演行）；未经真实浏览器 harness 驱动页面（与 D02 记录相同口径）。`glue` 的 `show_edit_status`/`show_preview` 经 wasm32 编译核对。
- **SDK 服务的缓存端点**报告引擎内容键控 `LayerCache`（统计/清空/核验）；按写入版本 + `dirty_spans` 对齐的帧级缓存（`FrameCache`）在 Viewer 服务侧。两侧渲染都经同一 `Session` 渲染器，增量与全算一致的保证对两者成立（九例矩阵在Viewer侧逐帧证明；SDK 侧 `render_frame` 与孪生会话逐字节一致证明）。
- **选区获取**：外部 SDK 线路无 pick/selection 路由（选区由用户经 Viewer 分享后交给 Agent，与需求 §4.1 一致）；Agent 测试以同一夹具身份直接构造 `SelectionRef`。
- **运动模糊用例**为单层移动固体 + 180° 快门的代表性覆盖；更复杂的快门/模糊组合（3D、透视）未单列。
- **表达式用例**为"读另一层缩放"的代表性依赖；表达式宿主缺失时快照如实报错（既有 D01 行为），未在本交付重复验收。
- **ffprobe**：本机在场并已核包数；缺失机器上该子项自动注明跳过（Rust 读取器核对仍然执行）。
- 嵌套实例路径的目标编辑仍按既有能力表如实报 `UnsupportedMapping`（`TimeRemap` 不可用），本交付未扩大该能力。

## 6. 复现

```sh
CARGO_BUILD_JOBS=8 cargo nextest run -p effectcraft-project -p effectcraft-engine -p effectcraft-viewer -p effectcraft-viewer-web -p effectcraft-sdk-client
CARGO_BUILD_JOBS=8 cargo clippy -p effectcraft-project -p effectcraft-engine -p effectcraft-viewer -p effectcraft-viewer-web -p effectcraft-sdk-client --all-targets -- -D warnings
CARGO_BUILD_JOBS=8 cargo xtask layers && CARGO_BUILD_JOBS=8 cargo xtask lock-patches && CARGO_BUILD_JOBS=8 cargo xtask test-binaries
CARGO_BUILD_JOBS=8 cargo check --target wasm32-unknown-unknown -p effectcraft-project -p effectcraft-engine -p effectcraft-viewer -p effectcraft-viewer-web
cargo fmt --all -- --check
```