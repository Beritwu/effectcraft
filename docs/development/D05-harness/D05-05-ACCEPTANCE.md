# D05-05 验收记录（H3：审片、局部返修、人工基线刷新与重启恢复）

[开发总索引](../README.md) · [D05 任务包](README.md) · [验收索引](../ACCEPTANCE.md) · [框架原文 §3–5](../../video-harness-skills.zh-CN.md) · [执行契约](../../native-sdk.zh-CN.md) · [商业审片路径](../../business-requirements.zh-CN.md#b6-review) · [D05-02/03/04 记录](D05-ACCEPTANCE.md)

本记录留存 D05-05（H3）在本机的实际观测输出。所有数字均为实测，未运行项如实注明（AGENTS.md Rule 15）。审片把客观验证（六个确定性 `AutomatedCheck`，读真实画面、真实音频与真实结构差异）与创作判断（`SubjectiveNote`，节奏/叙事/意图匹配）严格分开；返修在预算内经同一 SDK 完成；重启后仅凭持久化记录恢复原任务，技能升级不改变已锁定版本，已提交操作绝不重复执行。

## 0. 环境与代码基线

- 分支 `feat/d05-h3-review`，基线 `5661ef0bd`；D05-05 代码（`crates/harness/src/review.rs`）、测试（`crates/harness/tests/it/d05_05.rs`）与本记录随同一提交进入仓库（提交号见 `git log`）
- Rust：rustc 1.100.1 (20ddd0171 2026-11-25)，cargo 1.100.1 (3acc79c0c 2026-11-05)
- cargo-nextest 0.9.152 (26ebeda79 2026-11-13)
- git 2.43.0（重启恢复用例在临时目录中真实 `git init`、提交 v1.0.0、升级提交 v2.0.0，`git show <rev>:<path>` 解析历史钉版内容）
- 操作系统：Linux 6.14.0-37-generic x86_64 GNU/Linux
- 构建约束实测：`CARGO_BUILD_JOBS=8`；**零新增第三方 crate**：`crates/harness/Cargo.toml` 依赖项零变化（仅包描述文本），`Cargo.lock` 零改动；`review` 模块只用既有依赖（serde/serde_json/image 与 effectcraft-* 工作区 crate）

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
| `cargo xtask layers` | `layers: ok` |
| `cargo xtask lock-patches` | `Cargo.lock: every [patch] entry is used` |
| `cargo xtask test-binaries` | `ok (23 integration-test binaries, one per crate)`；harness 仍为单一二进制 `tests/it/main.rs`（子模块 `common`/`d05_02`/`d05_03`/`d05_04`/`d05_05`/`registry`） |
| `cargo clippy … --all-targets -- -D warnings` | 0 错误 0 警告（crate 级 `deny(unwrap_used/expect_used/panic/unimplemented/todo/unreachable)` 未在任何非测试代码触发；零 lint 屏蔽） |
| `cargo nextest run -p effectcraft-harness` | **86 通过 / 0 失败 / 0 跳过**，总耗时约 13.1 s |

测试构成：库单元测试 **37**（既有 30 未动 + `review` 新增 7：像素辅助、三态判定、issue 定位 id、标记检测、scope 映射、宿主矩阵、记录持久化与根约束）；集成测试 **49**（既有 35 未动 + `d05_05` 新增 14）。D05-01..04 全部既有 API 与测试零改动：`git diff` 仅触及 `src/lib.rs`（模块文档段）、`tests/it/main.rs`（+1 行 `mod d05_05;`）、`Cargo.toml`（描述文本）、`README.md`，新增 `src/review.rs` 与 `tests/it/d05_05.rs`。

## 2. 依赖独立性（S01 式证明，延续 D05-04）

- `cargo tree --locked -p effectcraft-harness` 直接依赖与 D05-04 完全一致：contracts、effects、engine、keyframe、project、render、time、image、serde、serde_json、thiserror（dev：host、tempfile）。
- 对 `effectcraft-automation`、egui、eframe、winit、rfd、cpal 的命中数：**0**（grep 实测）；无 MCP、无 CLI。审片、返修与恢复全部走进程内 `Session::sdk()`（`preview`/`commit_preview`/`save`/`reopen`/`export`）与只读 `&Session` 借用的证据采样。
- 返修环内 `execute_plans` 的运行时能力表只读核验通过（preview/apply 可用）；MCP/CLI 缺席口径由 D05-04 实测延续（本 crate 不链接任何适配器）。

## 3. 六个确定性检查实测（框架 §4 客观验证）

证据位置：`crates/harness/src/review.rs`、`crates/harness/tests/it/d05_05.rs`。会话来自 D00-01 夹具（`effectcraft_host::fixtures::halo_fixture`，内存装配）与自制动态文字场景（320×180@30、60 帧、"MOVE" 48 px、位置键 (0,100)→(59,220)、不透明度 10%→100% 淡入）。像素辅助（centroid/opaque coverage/Rec.709 luma/mean diff/bounding box）按 `crates/automation/tests/it/{harness,kinetic}.rs` 的验证方法在 harness 内独立实现，不依赖 automation。

| 验收点 | 测试 | 期望 | 实测 | 结论 |
| --- | --- | --- | --- | --- |
| 1 时长与帧率/时基 | `the_six_automated_checks_pass_on_a_clean_deliverable`、`framing_duration_and_audio_checks_detect_real_violations` | 实测值对照任务承诺 | 240 帧 @30/1 = 8.000 s，余数 0 ticks，与承诺一致 → Passed；错报 200 帧 → Failed 指名 `composition/duration`；错报 24 fps → Failed 指名 `composition/frame_rate` | 实测通过 |
| 2 A01 音画同步与标记对齐 | 同上 | 音频时长对视频时长、合同三标记逐一对齐 | 音频 8.000 s vs 视频 8.000 s，漂移 0.0 s（容差 1 帧 = 0.0333 s）；真实 PCM 中检出三处标记 run：(帧 30, 声道 0, 起始采样 48000)、(帧 126, 声道 1, 201600)、(帧 210, 声道 0, 336000)，各 480 采样、全部落在帧边界 → Passed；标记错报 1 帧 → Failed（`not detected` + `unexpected` 双指名）；截断 PCM（380 000×2 采样 → 7.917 s）→ `audio/sync` Failed；指纹换介质 → `audio/media` Failed（过期证据拒测，绝不量错轨） | 实测通过 |
| 3 越界/裁切取景 | `the_six_automated_checks_pass…`、`framing_duration_and_audio_checks_detect_real_violations` + 单元测试 `pixel_helpers_measure_synthetic_buffers` | 目标可见盒在承诺区域内且不触帧边 | 全帧区域：halo A 实测盒 @126 (722,136)-(1325,629)、@150 (875,212)-(1420,629)（底边被前景条 y≥630 遮挡，按约定不判底边）→ Passed；区域收窄为 {800,100,1200,600} → 两个控制帧各一条 Failed，逐帧指名；单元测试：合成缓冲触边盒 → `touches_frame_edge` 为真、区域外 → `inside` 为假 | 实测通过 |
| 4 控制帧目标位置/尺度精度 | `the_six_automated_checks_pass…`、`the_kinetic_text_scene_verifies_frame_to_frame_motion_centroid_and_luma`、`the_checks_detect_a_seeded_scale_defect…` | 真实像素质心/盒边/宽度对属性树有效值（键+修饰符）与承诺带 | **双光环夹具 @126/150**：centroid_x 1023.5 vs 属性树 1023.75（偏 0.25 px）、1147.5 vs 1147.90（偏 0.40 px）；盒顶边 vs `pos_y − 缩放高/2` 偏 ≤0.22 px；帧 150 渲染宽 456 px = 480×95%（返修前）；**动态文字场景**：centroid (147.9,71.9)@25 → (176.8,71.8)@40 → (216.6,71.8)@59 严格随位置键移动，逐帧对 Δcentroid vs Δposition 偏 ≤1.61 px（容差 3.5），字形平均 luma 1.000 ∈ [0.8,1.0]，淡入覆盖 0 → 0.0288 严格增长；**播种缺陷**：req-1（×1.2 [120,180)）后尺度 (126.0,128.4)@126、(114.0,126.0)@150 超承诺带 [80,110] → TargetAccuracy Failed，两条 Blocking issue 逐帧定位到 layer/property/evidence，issue id 位置派生、两次审片间稳定 | 实测通过 |
| 5 授权范围合规 | `the_six_automated_checks_pass…`、`the_rework_loop_repairs…` + 单元测试 `scope_compliance_maps_diff_ops_to_authorized_layers` | 结构差异零越权 | req-1 与 req-2 的 `.ecproj` 结构差异各恰 1 个 op，位于授权层子树 `items/1/kind/layers/#1`（halo A）内 → Passed（测量记录 op 数、授权前缀与允许清单）；单元测试：改同合成其他层/其他合成/合成级设置各构成违规并被逐条指名；缺输入 → NotRun（绝不静默通过） | 实测通过 |
| 6 导出完整性 | `export_completeness_verifies_real_files_and_detects_gaps`、`the_rework_loop_repairs…` | 真实输出文件 + 解码帧数与尺寸 | **引擎真实导出管线**（host `FileExporter` → `effectcraft_export` PNG 序列，写根约束内）：240 帧 1920×1080 全片导出，报告 frames=240、尺寸一致，耗时约 6.1 s；从磁盘读回逐一解码 240/240 文件、尺寸全符 → Passed。**harness 自有帧导出**（`write_frame_pngs`，渲染真实像素 → PNG 落盘）：4 帧 → Passed。缺口检测：删 1 文件 → `export/completeness` Failed（实测 2/3）；写坏 1 文件 → `export/decodable` Failed；16×16 冒充 1920×1080 → `export/dimensions` Failed；写根之外（或无写根）→ 拒绝且零文件创建 | 实测通过 |
| 主客观分离 | `automated_checks_and_subjective_material_never_mix` + 单元测试 `issue_ids_are_location_derived_and_stable` | 审片意见绝不冒充自动通过 | 三条 note（pacing/narrative/intent）只作为 notes 原样携带，不进入任何 check 结果；check issue 全部 origin=Automated；主观 Blocking issue 是唯一 open 项 → 结果只能是 `PendingHumanSignoff`（全绿交付物也不自动通过）；`requires_human_signoff` 同样把全绿交付物 held 在待人工确认 | 实测通过 |

## 4. 局部返修与显式停止态（框架 §4：预算内自动返修，禁止无限重试）

证据位置：`run_rework_loop`（`crates/harness/src/review.rs`）、`crates/harness/tests/it/d05_05.rs`。返修与原始编辑走**同一 SDK 路径**：`compile_plans`（技能锁、任务范围、新鲜证据、预算门）→ `execute_plans`（`preview` → `commit_preview`，请求去重，单事务）。

| 验收点 | 测试 | 期望 | 实测 | 结论 |
| --- | --- | --- | --- | --- |
| 一轮返修成功 | `the_rework_loop_repairs_the_seeded_defect_in_one_round_and_passes` | 预算内检出→修复→复审通过 | 两条 issue 共用一个请求 `req-2`（overwrite ×0.95 替换越权 ×1.2）：1 轮、1 事务、revision +1、history +1；修饰符原位替换（引擎规则：同范围异因子必须 overwrite、因子 1.0 按 NoOp 跳过——实测发现并如实遵循）；净尺度 @150 = 90.25 ∈ [80,110]；复审六检查全绿 → `Passed`；技能状态保持 `Candidate`（单次成功从不自我晋级）；最终交付物再导出通过完整性 | 实测通过 |
| 预算耗尽零额外变更 | `budget_exhaustion_stops_cleanly_preserving_every_issue_and_evidence` | 停止并保留全部待审内容 | `max_rounds=0`、`max_operations=0`、`max_elapsed_ms=0` 三种预算各自 → `StoppedBudgetExhausted`：0 轮、revision/history/receipts/prepared-plans/journal 全部逐项不变（**耗尽后零额外变更**）、两条 open issue 标记 `HandedToHuman` 且证据引用保留、初始审查与证据清单完整保留、未执行的修复请求如实记入 `unused_repairs` | 实测通过 |
| 一轮未修复即停 | `a_round_that_does_not_repair_stops_on_the_exhausted_round_budget` | 不无限重试 | ×1.3 overwrite 实际执行（Applied，进度与回执保留）但 123.5% 仍超带 → 同位置 issue 保持 open（id 不变）→ `max_rounds=1` 耗尽 → `StoppedBudgetExhausted`，issue 移交人工 | 实测通过 |
| 判断不清干净移交 | `an_ambiguous_judgment_stops_cleanly_and_hands_off_to_a_human` | 低置信判断停止并保留待审 | 动态文字场景 x 锚偏移设 0（实际 ≈−3.6 px）、容差 2.5×模糊系数 3 → 三个控制帧全部落入模糊带 → TargetAccuracy `Inconclusive` → 环在**第一轮之前**停止：`StoppedAmbiguous`、0 轮、会话零变更、待审判断逐条 `HandedToHuman` 保留 | 实测通过 |
| 人工带外修改刷新基线 | `a_human_out_of_band_edit_refreshes_the_baseline_without_overwriting` | 刷新计划基线且不覆盖人工修改 | 人工移动 halo B in_point（revision +1）后启动：`BaselineRefresh{expected, found, resampled>0}` 如实记录 → 证据重采样、计划按 live revision 编译；scope 快照取自刷新之后（人工改动不计为 harness 违规，scope=Passed）；人工修改完整保留（in_point 不变）；干净场景无返修轮 → `Passed`，会话零额外变更 | 实测通过 |
| 主观问题永不自动返修 | `automated_checks_and_subjective_material_never_mix` | 环不修复创作判断 | 针对主观 issue 提供的修复请求从未执行：`unused_repairs=[req-subj]`、0 轮、会话状态逐项不变 → `PendingHumanSignoff` | 实测通过 |

## 5. 重启恢复：技能升级后脱离聊天历史恢复（框架 §4：恢复）

证据位置：`resume_review` / `ReviewSessionRecord`（`crates/harness/src/review.rs`）、`restart_recovery_resumes_from_the_record_alone_across_a_skill_upgrade`、`a_resume_with_diverged_content_does_not_pass_and_reports_the_gap`。

| 验收点 | 期望 | 实测 | 结论 |
| --- | --- | --- | --- |
| 记录持久化 | `ReviewSessionRecord` 经 `Confinement` 校验写入授权写根 | task 记录、技能锁、spec、issue 台账、notes、轮次、`committed_request_ids`、outcome、sign-off 占位、证据引用、宿主矩阵、session_id/epoch/revision/`project_digest` 全量落盘；写根之外拒绝且零文件（单元测试覆盖）；`.ecproj` 另经 `sdk.save` 落盘 | 实测通过 |
| 丢弃全部内存状态 | 零聊天历史 | 阶段 A 作用域结束：会话、锁、证据、环报告全部丢弃；仅剩记录 JSON、工程文件、导出文件与 Git 仓库 | 实测通过 |
| 升级后重建索引 | 索引显示新版本 | 仓库提交 v2.0.0（新 rev）→ 重建索引 HEAD=rev2、条目版本 2.0.0 | 实测通过 |
| 核对实际会话与代次 | 恢复时核对 live 会话身份/代次 | 全新 `Session` reopen 保存工程：epoch 2→3（`transitioned=true` 如实报告）、recorded_session ≠ live_session（新进程新身份） | 实测通过 |
| 内容同一性 | 已提交编辑在场，无需重跑 | live 工程规范 JSON 摘要 == 记录 `project_digest`（字节级一致）→ `content_matches_record=true` | 实测通过 |
| 原锁定版本解析 | `read_pinned` 从 Git 历史取 v1.0.0，绝非 v2.0.0 | `load_locked_content` 按钉住 rev 解析：版本 `1.0.0`、摘要与锁一致、正文含 `BODY-rework-pulse-1.0.0` 原文；索引中的 2.0.0 不影响已锁任务 | 实测通过 |
| 已提交操作不重复执行 | 零双重编辑、零额外 revision/undo | 新进程 receipt/undo 存储全空（重提交会真实生效）；`resume` 跳过 `committed_request_ids=[req-1, req-2]`、`resubmitted_requests=0`；resume 前后 revision/history/receipts/prepared-plans/journal 逐项不变；`resume_review` 只持 `&Session`（构造上无法变更） | 实测通过 |
| 最终检查与人工确认 | 从记录单独重跑检查并完成签认 | duration/framing/accuracy/scope/export 五检查从记录 spec 重跑全 Passed；audio 因样本未随记录持久化 → `NotRun`（如实，不冒充通过）；signoff → `PendingHumanSignoff` 落为 `Passed`；settled 记录再落盘并往返一致 | 实测通过 |
| 内容分歧不通过 | 记录后人工再编辑 → 不得自动通过 | digest 不一致 → scope `NotRun`（无法归因）、signoff 不落（`signoff_recorded=false`）、outcome 保持 `PendingHumanSignoff`、req-1 仍被跳过、会话零变更 | 实测通过 |

## 6. B6 审片路径矩阵（docs/business-requirements.zh-CN.md#b6-review）

`HostReviewMatrix`（`review.rs`）：4 宿主 × 4 能力 = 16 格，每格独立三态 `Untested`/`Failed`/`Passed`，`Passed` 必须附证据引用；测试 `the_host_matrix_marks_only_the_combinations_actually_exercised` 与 `restart_recovery…` 实测：

| 宿主 | 人工确认 | 自动检测 | 自动返修 | 重启恢复 |
| --- | --- | --- | --- | --- |
| `InProcessRustSdk` | **Passed**（signoff 落定记录：`restart_recovery…`） | **Passed**（播种缺陷检出：`the_checks_detect…`；六检查全绿：`the_six_automated_checks…`） | **Passed**（一轮修复成功：`the_rework_loop…`） | **Passed**（脱离聊天历史恢复：`restart_recovery…`） |
| `ExternalAgentMcp` | Untested | Untested | Untested | Untested |
| `BrowserViewer` | Untested | Untested | Untested | Untested |
| `WindowsHost` | Untested | Untested | Untested | Untested |

- 四列分别验收、互不蕴含：人工确认（sign-off 落定）不依赖也不冒充自动检测；自动检测（检出预设问题）与自动返修（实际完成修复）分别有独立实测；恢复（重启续接、无重复提交、超预算转人工、锁定版本不变）独立成列。
- 全新矩阵恒为全 `Untested`（单元测试实测）；未测宿主在任何列都不出现 `Passed`（B6：只记录实测过的宿主组合，宣称超出实测范围即阻断）。
- `Failed` 状态可记录且带证据（单元测试实测）；本包所有实测组合均为 `Passed`，无 `Failed` 项。

## 7. 已知限制与未测项（如实注明）

- **导出验证的媒体形态**：本包导出完整性用 PNG 序列验证（引擎 `effectcraft_export` 管线 + harness 自有 PNG 写入器，均为真实渲染像素落盘再解码）；未使用 ffmpeg/H.264 视频容器（视频编码不在 D05 范围；A01 成片解码由 D01-07/D03 路径覆盖）。
- **音频输入不随记录持久化**：`resume` 的音画同步检查因样本缺席而 `NotRun`（如实报告，绝不静默通过）；提供样本的调用方可在同一记录上补跑。
- **模糊带阈值由任务 spec 提供**（容差 × 模糊系数）：三态判定（通过/模糊/否定）的数值来自 D00-01 夹具与自制动态文字场景的实测关系，不是普适审美判断；创作判断永远走 `SubjectiveNote`/主观 issue 通道。
- **宿主覆盖**：仅进程内 Rust SDK 实测；MCP 中继、浏览器 Viewer、Windows 宿主未测（矩阵显式 `Untested`，见 §6）。
- **技能升级回退**：回退场景已由 D05-02 实测覆盖；本包重启用例覆盖升级（v1.0.0 → v2.0.0）后旧任务钉版不变。
- **引擎规则观察**（实测发现，测试注释如实记录）：因子 1.0 的 Multiply 被引擎按 NoOp 跳过、同范围异因子修饰符必须 `overwrite: true` 替换——返修语义据此设计（×0.95 替换 ×1.2，净尺度回到承诺带内）。
- **既有警告（非本包引入）**：根 `Cargo.toml` 的 `[workspace.dependencies]` 触发 cargo `unused_workspace_dependencies` 警告——基线即如此，根 `Cargo.toml` 不在本包可写范围；不影响任何门禁退出码。
- 测试均在内存与临时目录中进行：无网络、无外部媒体工具依赖（ffmpeg/ffprobe 未使用；D00-01 夹具为纯数据生成；动态文字场景为自制夹具，渲染走引擎自带字体回退）。