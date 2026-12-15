# D05-02 / D05-03 / D05-04 验收记录（H1 / H2）

[开发总索引](../README.md) · [D05 任务包](README.md) · [验收索引](../ACCEPTANCE.md) · [框架原文 §1–5](../../video-harness-skills.zh-CN.md) · [执行契约](../../native-sdk.zh-CN.md) · [D05-05 验收记录（H3）](D05-05-ACCEPTANCE.md)

本记录留存 D05-02（H1 按需检索、解析依赖并锁定版本）、D05-03（H2 可回查证据）与 D05-04（H2 类型化 SDK 计划与受控执行）在本机的实际观测输出。所有数字均为实测，未运行项如实注明（AGENTS.md Rule 15）。预期应拒绝的用例同时证明拒绝理由正确且无越权副作用。D05-05（H3 审片、局部返修、人工基线刷新与重启恢复）的实测记录另见 [D05-05-ACCEPTANCE.md](D05-05-ACCEPTANCE.md)。

## 0. 环境与代码基线

- 代码基线（本文档提交前 HEAD）：`6e568ff74`，分支 `feat/d05-harness`；D05-02/03/04 代码、测试与本记录随同一提交进入仓库（提交号见 `git log`）
- Rust：rustc 1.100.1 (20ddd0171 2026-11-25)，cargo 1.100.1 (3acc79c0c 2026-11-05)
- cargo-nextest 0.9.152 (26ebeda79 2026-11-13)
- 操作系统：Linux 6.14.0-37-generic x86_64 GNU/Linux
- CPU：Intel Xeon Processor (Skylake, IBRS)，16 核；内存：31 GiB
- git 2.43.0（D05-02 升级/回退用例在临时目录中真实 `git init`、提交、回退）
- 构建约束实测：`CARGO_BUILD_JOBS=8`；零新增第三方 crate（`Cargo.lock` 仅为 `effectcraft-harness` 包追加既有工作区依赖条目：contracts/effects/engine/host/keyframe/project/render/time/image/tempfile，无新包名）

## 1. 门禁与测试总数

复现命令（仓库根目录）：

```sh
cargo fmt --all -- --check
CARGO_BUILD_JOBS=8 cargo xtask layers
CARGO_BUILD_JOBS=8 cargo xtask lock-patches
CARGO_BUILD_JOBS=8 cargo xtask test-binaries
CARGO_BUILD_JOBS=8 cargo clippy -p effectcraft-harness --all-targets -- -D warnings
CARGO_BUILD_JOBS=8 cargo nextest run -p effectcraft-harness
```

| 门禁 | 实测结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过（无差异） |
| `cargo xtask layers` | `layers: ok`（`harness` 已按本包要求移至 L5，见 `xtask/src/main.rs` 与 `docs/architecture.md` §1） |
| `cargo xtask lock-patches` | `Cargo.lock: every [patch] entry is used` |
| `cargo xtask test-binaries` | `ok (22 integration-test binaries, one per crate)`；harness 仍为单一二进制 `tests/it/main.rs`（子模块 `common`/`d05_02`/`d05_03`/`d05_04`/`registry`） |
| `cargo clippy … --all-targets -- -D warnings` | 0 错误 0 警告（crate 级 `deny(unwrap_used/expect_used/panic/unimplemented/todo/unreachable)` 未在任何非测试代码触发；零 lint 屏蔽） |
| `cargo nextest run -p effectcraft-harness` | **64 通过 / 0 失败 / 0 跳过**（库单元测试 29：digest 4、evidence 4、sheet 4、resolve 2、semver 2、plan 1、D05-01 tests 12；集成测试 35：registry 6（D05-01 原样保留）、d05_02 11、d05_03 7、d05_04 11），总耗时约 1.1 s |

D05-01 全部既有 API 与测试未改动（`git diff` 中 `src/samples.rs`、`src/tests.rs`、`tests/it/registry.rs` 无变更）；`SkillMeta` 新增字段全部 `#[serde(default)]`，旧元数据块照常解析。

## 2. 依赖独立性（S01 式证明，D05-04 前提）

- `cargo tree --locked -p effectcraft-harness -e normal`：直接依赖仅 `effectcraft-contracts`、`effectcraft-effects`、`effectcraft-engine`、`effectcraft-keyframe`、`effectcraft-project`、`effectcraft-render`、`effectcraft-time`、`image`、`serde`、`serde_json`、`thiserror`。
- 对 `effectcraft-automation`、`egui`、`eframe`、`winit`、`rfd`、`cpal`、CLI 的命中数：**0**（grep 实测）。
- `effectcraft-host` 与 `tempfile` 仅为 dev-dependency（D00-01/A01 夹具与临时目录），不在 normal 依赖树中。
- 测试内实测（`d05_04::the_runtime_reports_mcp_and_cli_unavailable_while_the_sdk_edit_commits`）：编辑提交成功后，`session.sdk().capabilities()` 报告 `mcp_adapter`、`cli_adapter` 不可用，而 `apply`/`preview` 可用——SDK 路径在 MCP 与 CLI 缺席下完成真实编辑；`session.journal` 为空（零旧命令分发）。

## 3. D05-02（H1）实测结果

证据位置：`crates/harness/src/{digest,semver,index,resolve}.rs`、`crates/harness/tests/it/d05_02.rs`。

| 验收点 | 测试 | 期望 | 实测 | 结论 |
| --- | --- | --- | --- | --- |
| 从本地目录/本地 Git 仓库重建索引，记录 `git_rev` | `the_index_rebuilds_from_a_directory_with_bodies_unloaded_and_bytes_accounted`、`a_real_git_repo_keeps_an_old_task_pin_across_upgrade_and_rollback` | 目录重建无 provenance；仓库重建记录 HEAD | 实测一致；摘要为真实内容摘要 `sha256:<hex>`，与文件字节逐位核对 | 实测通过 |
| 渐进加载：先摘要后正文，字节核算精确 | 同上 | `summary_bytes` 等于摘要 JSON 精确长度；`body_bytes` 只计数不加载；未选正文不进上下文 | 报告与摘要序列化均不含正文标记（`BODY-…`）；`loaded_body_bytes` 等于闭包文件+资产字节和 | 实测通过 |
| 显式指定优先，再按任务/素材条件/能力/SDK 过滤，记录拒绝原因 | `retrieval_puts_explicit_selections_first_and_records_every_rejection_reason` | 显式项排首；retired/SDK/能力/素材/查询各自记录原因 | 6 候选全部扫描；显式项第一；4 类拒绝原因逐条命中；`candidates_scanned`、`summary_bytes` 核算一致 | 实测通过 |
| 模式 1 缺失依赖 | `a_missing_dependency_is_refused_naming_the_dependency` | 拒绝并指名 | `MissingDependency{ghost, required_by=NS/composite}` | 实测通过 |
| 模式 2 循环依赖 | `a_cyclic_dependency_is_refused_naming_the_cycle` | 拒绝并指名环 | `CyclicDependency{cycle=[NS/cycle-a, NS/cycle-b, NS/cycle-a]}` | 实测通过 |
| 模式 3 版本冲突 | `a_version_conflict_names_both_ranges` | 拒绝并指名冲突范围 | `VersionConflict` 同时指名 `^2.0`（p2）与 `^1.0`（p1，锁定 1.0.0）；无候选时 `NoSatisfyingVersion` 列出可用版本 | 实测通过 |
| 模式 4 停用技能 | `a_real_git_repo_keeps_an_old_task_pin_across_upgrade_and_rollback`（retire 段） | 新选择拒绝；历史 pin 仍可加载 | 选择被拒 `RetiredSkill`（含按旧 key 选择时同样给出停用拒绝）；两份历史 lock 仍读回各自精确内容 | 实测通过 |
| 模式 5 SDK 不兼容 | `an_sdk_incompatible_skill_is_refused` | 拒绝 | `SdkIncompatible{>=99.0.0 vs 0.26.0}` | 实测通过 |
| 模式 6 宿主扩展缺失 | `a_missing_required_host_extension_is_refused_and_an_optional_one_degrades_explicitly` | 必需→拒绝；可选→显式降级记录 | `MissingHostExtension{timeline.markers}`；`?audio.spectrum` 缺失时 lockfile 记录降级通告（含"never silently substituted"），提供时零降级 | 实测通过 |
| 前置条件/I-O 兼容/组合能力 | `preconditions_io_and_capabilities_gate_the_lock` | 各自拒绝；依赖输出可满足输入 | `UnmetPrecondition`、`UnproducibleInput`、`CapabilityUnavailable`、`CapabilityVersionMismatch` 均实测；组合锁含 Selected+Dependency 两角色 | 实测通过 |
| 依赖版本选择（跨同名源） | `dependencies_pick_the_highest_satisfying_version_across_sources` | 最高满足版本，确定性 | `>=1.0,<2.0`→1.0.0(alpha)、`^2.0`→2.0.0(beta)、`*`→2.0.0、`=1.0.0`→1.0.0 | 实测通过 |
| 锁定记录与只加载闭包 | `the_lockfile_loads_only_the_selected_closure_and_pins_every_content_digest` | `unselected_body_bytes_loaded == 0`；JSON 往返；pin 可重解析 | 实测：2/3 技能入锁，字节和精确等于闭包，未选技能字节为 0；`SkillLockfile` 序列化往返相等；逐 pin 重解析摘要一致 | 实测通过 |
| 真实 Git 升级与回退 | `a_real_git_repo_keeps_an_old_task_pin_across_upgrade_and_rollback` | 升级后旧任务仍定位原内容；回退后重建索引，新旧任务各得其所 | 实测全流程：v1 提交→锁 A→升级 v2 提交→重建→锁 B→A 仍读 v1（rev1 pin，含 `BODY-pulse-1.0.0` 原文）→回退 v1 提交→重建（索引见 1.0.0）→A、B 两 pin 各读回原版本→`read_pinned` 字节与摘要一致→篡改摘要被拒 `DigestMismatch` | 实测通过 |
| SHA-256 真实性 | `digest::tests::*`（4 测试） | NIST FIPS 180-4 向量 + 块边界向量 | 全部通过；期望值先经系统 `sha256sum` 交叉核对再嵌入；开发期曾借此发现并修复长度字段落位缺陷（56..63 字节消息路径），边界向量已固化为回归测试 | 实测通过 |

## 4. D05-03（H2）实测结果

证据位置：`crates/harness/src/{evidence,sheet}.rs`、`crates/harness/tests/it/d05_03.rs`。会话来自 D00-01 夹具（`effectcraft_host::fixtures::halo_fixture`，内存装配，无文件、无 ffmpeg）。

| 验收点 | 测试 | 期望 | 实测 | 结论 |
| --- | --- | --- | --- | --- |
| 从证据返回实际帧、目标及分析来源 | `frame_stats_sample_the_real_pixels_without_touching_the_session` | 真实渲染像素 + 完整绑定 | 帧 126 全分辨率 1920×1080；中心区域（光环重叠处）与角落（背景）平均亮度差 > 0.01；不透明覆盖 > 0.99；每条证据带 epoch/revision/comp/instance/时间域（帧+精确 Tick）/坐标域/来源/可信度；id 内容派生且稳定 | 实测通过 |
| 运动/属性轨迹事实 | `motion_trajectory_measures_the_keys_and_the_sampled_values` | 键、修饰符、采样值可回查 | halo A 4 键曲线：键时间=夹具常量（图层 Tick=comp 帧−30）、键值逐一相等；采样帧 Tick 精确；帧间值变化；modifier 0；实例时序已记录 | 实测通过 |
| 音频事实（D00-01/A01 夹具） | `audio_facts_measure_the_a01_fixture_pcm` | 声道/采样率/RMS 实测 | WAV 经 `verify_a01_wav` 核验（2 声道、48 kHz、768 000 交织采样）；峰值精确等于合同幅度 8192/32768；RMS 与合同推导值（3×480 样本 ±8192）差 < 1e-12；指纹=WAV 字节 `sha256:`；标记对齐（交织索引 96000 = 帧 30 左声道 +8192）实测 | 实测通过 |
| 可选带标签多帧缩略图 | `the_contact_sheet_renders_labeled_frames_into_one_image` | 渲染真实帧并拼版 | 3 帧 160×90 → 近方形 2×2 网格 320×180（automation/sheet.rs 布局约定，harness 独立实现，不依赖 automation）；PNG 可解码且尺寸一致；动画帧单元差 > 1.0 | 实测通过 |
| 原始/测量/推断可区分 | `raw_measured_and_inferred_evidence_are_distinguishable` | 三类明确区分 | `raw_media`/`measured_fact`/`model_inference` 序列化互异；推断项可信度 < 1 且来源命名模型 | 实测通过 |
| 过期引用识别（换素材/移实例/重开工程） | `staleness_detects_media_swap_instance_move_delete_and_reopen`、`a_bundle_reports_the_first_stale_item_with_its_id` | 三类过期均检出，类型化原因 | `MediaSwapped`（指名新旧指纹）、`MediaMissing`、`InstanceMoved`（field=in_point，新旧 Tick）、`InstanceDeleted`、`ProjectReplaced`（新旧 epoch）全部实测；bundle 报告首个过期项 id+原因 | 实测通过 |
| 采样零变更 | 全部 d05_03 测试 | 不改工程、不写撤销历史 | 每次采样/检查前后断言：`revision` 不变、`history.undo`/`history.redo` 长度不变、`journal` 为空 | 实测通过 |

## 5. D05-04（H2）实测结果

证据位置：`crates/harness/src/plan.rs`、`crates/harness/tests/it/d05_04.rs`。

| 验收点 | 测试 | 期望 | 实测 | 结论 |
| --- | --- | --- | --- | --- |
| 关闭 MCP/CLI 后完成真实 SDK 编辑，取得可核对结构差异与回执 | `a_real_sdk_edit_commits_one_applied_receipt_with_one_transaction`、`the_edit_leaves_a_checkable_structural_diff_changed_pixels_and_an_untouched_curve`、`the_runtime_reports_mcp_and_cli_unavailable_while_the_sdk_edit_commits` | 一次真实编辑 + 结构差异 + 回执 | 回执 `Applied`（request `req-halo-pulse-1`，before/after 版本各一增）；单事务：history 1 步（"SDK Edit"）、`ProjectChanged` 事件 1 个、`journal` 0；`.ecproj` JSON 前后差异非空（`remote::diff`）；修饰符落在 `[tick_of(120), tick_of(180))`、XY、×1.2，键数不变（4）；帧 150 像素改变、帧 60（区间外）与全新会话逐字节一致；能力表报 MCP/CLI 不可用而编辑成功 | 实测通过 |
| 过期目标拒绝且无副作用 | `a_stale_target_is_refused_with_zero_side_effects` | 拒绝、零副作用 | `StaleBaseline{expected, current}` 指名两个版本；拒绝前后 revision/history/receipts/plans/journal 全部不变 | 实测通过 |
| 未授权写入拒绝且无副作用 | `an_unauthorized_write_is_refused_with_zero_side_effects` | 拒绝、零副作用 | `UnauthorizedTarget` 指名越权 layer（策略只授权 halo B，计划指向 halo A）；会话状态逐项不变 | 实测通过 |
| 重复请求幂等、不重复剪辑不叠加 | `a_duplicate_request_is_replayed_with_zero_double_edit` | 重试不重复 | 同 id 同意图：重放回执与首次**全字段相等**（含警告），`replays=1`、`round_trips=0`，revision/history/receipts 不变，修饰符仍恰 1 个（不叠加）；同 id 不同意图：`RequestConflict` 拒绝且零副作用 | 实测通过 |
| 任务记录持久化 | `the_record_carries_the_plans_evidence_costs_and_lock`、`the_task_record_persists_and_writes_stay_inside_the_authorized_roots` | 记录完整、JSON 落盘、根约束 | 记录含 task_id/goal/target/scope/constraints/budgets/media_versions/epoch/before+after revision/skill_lock/plans/previews/receipts/evidence_refs/cost_metrics（candidates=7、op=1、round_trips=1、loaded_bytes>0、elapsed_ms）；JSON 往返相等；write_roots 外保存被拒 `WriteOutsideRoots` 且文件未创建 | 实测通过 |
| 有技能 vs 无技能对照 | `the_with_skill_and_without_skill_runs_compare_inputs_results_evidence_and_cost` | 记录输入、结果、检查证据与成本 | 同一任务/请求在两个同构会话各跑一次：技能绑定运行锁非空、基线运行锁为空；两者各提交 1 次修订、计划（类型化操作）相等；技能运行 `loaded_bytes` 更高（锁文件字节）；证据引用一致；对照记录可序列化为 JSON 评估记录 | 实测通过 |
| 编译门与过期证据门 | `compile_gates_refuse_unlocked_skills_undeclared_outputs_and_unscoped_targets`、`stale_evidence_is_refused_before_any_session_call` | 各自拒绝 | `UnlockedSkill`、`UndeclaredOutput`、`TargetOutOfScope`、`NoEvidenceForComp`、`Budget`、执行前 `StaleEvidence` 全部实测；过期证据拒绝时会话零副作用 | 实测通过 |

## 6. 已知限制与未测项（如实注明）

- **能力 id 域**：技能声明的能力 id 只有能映射到 contracts `CapabilityId` 枚举（serde snake_case 名）时才被运行时表核验；自由格式 id（如 `sdk.edit_plan`）按"运行时未报告"拒绝——这是只读核验的诚实姿态（绝不发明能力），不是缺陷。
- **依赖解析为确定性贪心**：同名多源按"最高版本→source→path"选定，不做全局回溯。多父约束与已锁版本不可调和时报 `VersionConflict`（指名双方范围），而非回溯改选另一源；单源场景无此限制。
- **资产历史解析**：lockfile 对资产记录路径、字节数与锁时摘要；`load_locked_content` 的 pin 重解析覆盖 `SKILL.md` 正文（Git rev 或摘要核验文件），资产不随 rev 重解析。
- **contact sheet**：布局常量与标签约定沿用 `crates/automation/src/sheet.rs`（64 格上限、7680 px、320 px 默认格、ADVANCE 6/PAD 1.5/BOX_ALPHA 0.6、8% 字高标签、笔画字体），但为 harness 独立实现；未对 automation 输出做像素级一致性断言（两个 crate 无依赖关系，约定一致即验收口径）。
- **未测**：D05-05（审片、局部返修、重启恢复）不在本包；生产技能库导入/训练/蒸馏不在本包（框架 §6）；跨进程 SDK（sdk-client）路径未在本包复测（harness 走进程内 `Session::sdk()`，符合 D05-04"关闭 MCP 和 CLI"口径）。
- **既有警告（非本包引入）**：根 `Cargo.toml` 的 `[workspace.dependencies]` 中 `effectcraft-harness` 条目触发 cargo `unused_workspace_dependencies` 警告——HEAD 即如此（无成员依赖 harness），根 `Cargo.toml` 不在本包可写范围，未处理；不影响任何门禁退出码。
- 测试均在临时目录与内存中进行：无网络、无外部媒体工具依赖（ffmpeg/ffprobe 未使用；D00-01 夹具为纯数据生成）。