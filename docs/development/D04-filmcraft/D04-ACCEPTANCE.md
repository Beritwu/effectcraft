# D04 验收记录（D04-01..D04-08 · T02–T09 实测，T10–T12 仅 C3 拒绝）

[开发总索引](../README.md) · [D04 任务包](README.md) · [验收索引](../ACCEPTANCE.md) · [联动原文 §2–5、§7](../../filmcraft-editing.zh-CN.md) · [测试向量](../../filmcraft-cases.v1.json) · [D00-04 记录](../D00-baseline/D00-04-ACCEPTANCE.md)

本记录留存 D04-01..D04-08 在本机的实际观测输出。所有数字均为实测；未运行项与仅拒绝路径如实分列（AGENTS.md Rule 15）。**T10–T12 只按 C3 拒绝记录，不计为 C4 正向通过**；C4 的完整正反例按 [FOLLOW-UP §C4](../FOLLOW-UP.md#c4) 另行验收。

## 0. 环境与代码基线

- 代码基线：分支 `feat/d04-filmcraft`，起点 `5661ef0bd`（与 D00-04 同一起点，同一提交交付）
- 双仓版本：EffectCraft 本仓 `feat/d04-filmcraft`；FilmCraft 锁版 [0.20.1 @ `e7345f6e04a9bb921c2613a6aa92d162edf39b3b`](https://github.com/storytold/filmcraft/tree/e7345f6e04a9bb921c2613a6aa92d162edf39b3b)（根 `Cargo.toml` `[workspace.dependencies]`，`cargo xtask lock-patches` 核验）
- Rust：rustc 1.100.1 (20ddd0171 2026-11-25)，cargo 1.100.1 (3acc79c0c 2026-11-05)；cargo-nextest 0.9.152 (26ebeda79 2026-11-13)
- 操作系统：Linux 6.14.0-37-generic x86_64 GNU/Linux（无桌面、无显示器；headless 实测）
- CPU：Intel Xeon Processor (Skylake, IBRS)，16 核；内存：31 GiB
- 构建约束实测：`CARGO_BUILD_JOBS=8`；**零新增第三方 crate**（`git diff 5661ef0bd -- Cargo.lock | grep '^+name = '` 为空；`Cargo.lock` 仅 `effectcraft-filmcraft` 包新增既有条目依赖）
- 架构变更：`filmcraft` 由 L3 移至 L5，新增同层单向边 `filmcraft → viewer`（`cargo xtask layers` 核验；`viewer` 不依赖 `filmcraft`，独立合成不启动 FC，见 [docs/architecture.md](../../architecture.md)）
- 全部验证只经真实受限工作进程子进程（`effectcraft-filmcraft-worker`）、真实 EC 渲染队列 / 类型化 SDK 与真实 FilmCraft 锁定媒体栈（`filmcraft-media` / `filmcraft-codecs` 解码、`filmcraft-color` 线性光混合）；没有任何 mock、合成帧占位或 MCP/CLI 适配器参与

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
| `CARGO_BUILD_JOBS=8 cargo nextest run -p effectcraft-filmcraft` | **73/73 通过**（lib 单元测试 40 + `tests/it` 集成测试 33：D00-03 冻结 5、D00-04 7、D04-01..08 21；0 失败、0 跳过；慢项均为真实渲染/导出测试，最慢 `the_interval_edit_changes_exactly_the_mapped_frames` ≈ 511 s） |
| `CARGO_BUILD_JOBS=8 cargo check --target wasm32-unknown-unknown -p effectcraft-filmcraft` | 通过（crate 与 worker bin 在 wasm32 上为空实现） |

包内测试共 **73**（`cargo nextest run -p effectcraft-filmcraft` 全数通过）：lib 单元测试 40 + 集成测试 33。集成测试为单一二进制 `crates/filmcraft/tests/it/main.rs`（Rule 30），含 D00-03 冻结模块（`generated_sample`、`worker_protocol`，原样保留，Rule 31）、D00-04（7 测试）与 D04-01..08（21 测试）。

## 2. D04-01 · T02 排片（4 测试，`tests/it/d04_01.rs`）

| 验收点 | 测试 | 实测 | 结论 |
| --- | --- | --- | --- |
| 30 fps、240 帧 A/B/C 粗剪与向量一致；剪点 90、210；A/B 同源素材两个片段 ID、源入点 30；两条音轨；`Sequence::check()` | `the_rough_cut_matches_the_vector_and_checks` | 快照 `frames=240`、`fps=[30,1]`、`1920×1080`；内部剪点恰为 `[90, 210]`（Tick `90×8 467 200 000`、`210×8 467 200 000`）；V1 三个片段 start `[0, 90, 210]`、source_in `[30, 30, 0]`；A 与 B 同 `item` 不同 `clip`，C 用尾部素材；2 条音轨（对话床带 link、音乐床独立）；2 个标记、2 条字幕；`check="ok"` | 实测通过 |
| 同一快照一次一致读：序列、字幕/标记、锁轨、绑定清单同至，ID 与 Tick 为十进制字符串 | `the_snapshot_carries_sequences_markers_captions_locks_and_bindings` | `set_lock` + `bind` 后的快照同时携带 `locked=true` 与 1 条绑定记录（`binding_id="1"`，源片段 = B）；`fc_generation`、`joint_revision` 均为字符串；清单按类型化 `Manifest` 解析成功 | 实测通过 |
| `.fcproj` 以**相对**媒体路径持久化并干净重开（新进程、新世代） | `the_fcproj_persists_relative_media_paths_and_reopens_cleanly` | 文件不含绝对读根路径、含 `media/source.png`；save 回执带 `sha256:` 真实字节哈希；全新 worker 进程 `open` 后 `check="ok"`、`offline=[]`（全部引用可解析）、240 帧、3 个画面片段、A/B 仍共享源素材；重开推进世代且快照携带同世代 | 实测通过 |
| 重开后旧引用失效：钉住旧世代的变更被类型化拒绝并给出可恢复版本 | `stale_references_are_invalidated_after_reopen` | 钉旧世代的 `razor` 被拒 `STALE_SELECTION`，`recoverable_revision` = 当前世代；协调器重同步后同一编辑成功；从未存在的片段 ID → `NOT_FOUND` | 实测通过 |

## 3. D04-02 · T02 基础 + T07 基础（4 测试，`tests/it/d04_02.rs`）

| 验收点 | 测试 | 实测 | 结论 |
| --- | --- | --- | --- |
| 缩放、代理比例、设备像素比等视图变化不改变解析；第 36、126 帧都指向源 66，分别选中 A、B | `view_changes_never_change_the_resolution` | 两帧 `source_frame=66`、角色 A/B、片段 ID 不同、`item` 相同；zoom 2.75 / dpr 3.0 / par 0.75 / pan / viewport 全部变更后解析逐项相等；共享的正是 `effectcraft_viewer` 的 `PlaybackState`/`ViewTransform`（scrub 126、loop 0–240 读回） | 实测通过 |
| 整片↔合成切换；真实显示帧绑定联合版本、序列 Tick、片段实例与媒体指纹 | `comp_mode_binds_the_frame_to_revision_tick_clip_and_fingerprint` | 绑定 B 后（comp_origin 18、seq_origin 78）：seq 126 → src 66 → EC comp 48；`toggle_mode` WholeFilm↔Comp 往返；`presented(126)` 携带 `joint_revision="7"`、`sequence_tick="1066867200000"`（126×8 467 200 000）、B 片段实例、`sha256:` 指纹；镜头分界 `(0,90) (90,210) (210,240)`；视频轨与两条音轨都是候选 | 实测通过 |
| 键盘与 Agent 共用五种计划（分割、修剪、移动、留空删除、波纹删除），干净副本重放逐项相同（人机剪点相同） | `keyboard_and_agent_plans_replay_to_identical_cuts_on_clean_twins` | 5 种意图各建一对干净孪生工作区：两入口产出**相同** `TimelinePlan`；各自重放后画面轨 items 逐项相等且 `check="ok"`；含尾标记约定：`[120,180)` → 入点 120、出点 179 | 实测通过 |
| 留空后段不动、波纹只移动一次、关联锁轨整次原子拒绝；预演列出各轨、标记和链接组 | `lift_keeps_the_tail_ripple_moves_once_and_locked_links_refuse_atomically` | `fc_out_inclusive(180)=179`、`fc_range_frames(120,179)=60`；lift 后片段跨度 `[(0,90),(90,120),(180,210),(210,240)]`（后段不动、留空 60 帧、`shifted=[]`）；ripple 后 `[(0,90),(90,120),(120,150),(150,180)]`（右段恰好左移 60 一次）；锁定对话床时整次拒绝 `LOCKED_TRACK` 且快照逐字节不变；预演列出 3 条受影响轨、锁轨前置拒绝、链接组、区间内 0 标记；锁床时分割 A 前置拒绝 `LOCKED_LINKED_TRACK` | 实测通过 |

## 4. D04-03 · T03 + T06 队列（2 测试，`tests/it/d04_03.rs`）

| 验收点 | 测试 | 实测 | 结论 |
| --- | --- | --- | --- |
| 144 帧全尺寸直通 Alpha 无音频 ProRes 4444 母版经**真实 EC 渲染队列**渲染；真实文件、帧数、透明度、哈希；预置队列项不受扰 | `the_master_renders_full_res_straight_alpha_with_no_audio` | 母版文件 >100 KB、状态 `Done`；预置（降优先级）队列项渲染前后逐字节不变；真实 FC 媒体栈解码：1920×1080、`has_alpha`、无音频流、解码帧数**恰为 144**；背景全透明（参照底图未泄入）；右光环 a=255；左光环 a∈[110,150]（~50%）且 RGB 逐通道保持其声明色的满强度（冷色光环 [0.30,0.76,1.00]，直通 Alpha：双重预乘会把每通道按 α 缩半，明显落在容限外）；黑底合成与双重预乘 a²·fg 差 >30，检查有牙；文件哈希 `sha256:`+64 hex | 实测通过 |
| 母版 `[12,132)` 覆盖序列 `[90,210)`；第 89/90/209/210 帧与两次返修后始终只有一条生效叠加；无底图、额外音轨或邻片改动；母版离线阻止交付且原成片完好 | `the_overlay_manifest_boundaries_and_reworks_hold_on_real_files` | 清单记录源片段 ≠ 回片片段、EC comp、handles `[12,12]`、comp_origin 18、seq_origin 78、母版真实 sha256、master_in 12；覆盖计数：帧 0/89→0，90/126/209→1，210/239→0；画面轨 items 与渲染前逐项相等；音轨仍恰为 2 条；序列内素材仅限 A/B/C/母版四项（底图未泄入）；首次交付（帧 85–95，10 帧）真实落地；两轮连续返修：每轮母版哈希改变、`rebind` 后清单携带新哈希与对应 `joint_revision`（记录按调用方 stamped 值原样入库）、叠加仍唯一、边界 89/90/209/210 保持、画面轨不动；删除母版后导出被拒 `MASTER_OFFLINE`（含 `restore_the_master` 可选项），先前导出帧仍在、无 `.staging-` 残留 | 实测通过 |

## 5. D04-04 · T03 反查 + T04（2 测试，`tests/it/d04_04.rs`）

| 验收点 | 测试 | 实测 | 结论 |
| --- | --- | --- | --- |
| 沿回片实例→绑定→合成实例路径→属性 UID 反查；歧义/未知先提示不猜测；过期代理与不可逆映射类型化拒绝 | `the_lookup_domains_and_picks_hold_together` | 回片片段反查命中绑定 1、真实 comp ID、真实 `.ecproj` 路径、实例路径与属性 `transform/scale`（右手光环 scale UID ≠ 0）；第二条绑定声称同一回片片段 → `Ambiguous`（2 候选），绝不按名字/位置裁决；未知片段 → `UnknownBinding`；代理哈希不符 → `StaleProxy`；95% 变速或 100% 反向 → `NonInvertible`；真实 viewer 选取：(1270,558) 按**图层身份**命中右光环、(600,540) 命中同名左光环、框选两光环 → `ambiguous`（≥2）；五种时间：真实 `time_probe` seq 126 → 源采样 66、FC 效果 66、`divergent=false`，组合出 sequence 126 / source 66 / effect 66 / EC comp 48 / EC layer 42（探针层原点 6）；跨边界 JSON 全为十进制字符串且往返相等 | 实测通过 |
| 序列 `[120,180)` 映射为合成 `[42,102)`，只把右手光环 XY 乘 1.2；对照全部帧核对 60 帧变化与 119、180 边界；同名另一光环、亮度、轨迹原样；返修后仍能点回同一目标 | `the_interval_edit_changes_exactly_the_mapped_frames` | 编辑前全部 144 个 comp 帧逐一哈希；经**真实类型化 SDK** 区间乘 1.2 后，变化帧集合**恰为 42..102**（边界 41、102 不变）；序列级受影响 60 帧、首 120 末 179（即边界 119/180 不动）；seq 126 仍映射源 66；轨迹键逐项不变；光环中心颜色不变而光环确实增大（中心右 300 px 处像素改变）；左光环在帧 50/70 的 3 个采样点逐像素不变；返修后选取仍命中同一图层；工程重载后 ×1.2 区间修饰符（`[42,102)`，评估期修饰符、不改写存储键）仍在、缩放曲线键与轨迹键数不变 | 实测通过 |

## 6. D04-05 · T05 + T06（2 测试，`tests/it/d04_05.rs`）

| 验收点 | 测试 | 实测 | 结论 |
| --- | --- | --- | --- |
| 隔离目录保存双工程+清单、关进程重开、复核引用；完整序列导出到终态、警告与离线素材检查、**真实解码**；声明容限下黑/白/彩底无重复预乘；编码前 PCM 48 kHz 每声道 384 000 采样与基线一致；B2 证据入口 | `the_isolated_reopen_full_export_and_evidence_hold` | `.fcproj`+绑定 sidecar+协调器清单三件落入隔离目录，worker 与 Session 关闭后全新进程重开：`check="ok"`、`offline=[]`、240 帧、3 画面片段、2 音轨、1 绑定携带同一母版哈希、全部媒体指纹与重开前逐项相同、EC 侧两个同名光环都在；完整导出回执 `state="done"`、240 帧、0 警告、0 离线素材；帧 0/126/239 PNG 真实解码 1920×1080、角部不透明；`audio_mix.wav` 经 A01 基线校验：48 kHz、2 声道、16 bit、**每声道 384 000 采样**（交织 768 000）；像素容限（事先声明：半透明 ±16、不透明 ±6、透明 ±3，线性光度量）：透明 a=0、半透明 a∈[110,150]、不透明 a=255 三个种群在黑/白/彩底上与声明混合一致，双重预乘值明显落在容限外；端到端：导出帧 126 = 底图与母版按种群混合（角部=底图、左光环一次混合、右光环精确落位）；B2 证据钩子 `effectcraft-filmcraft-export-evidence/v1`：状态、工件哈希齐备，键名不含任何计费面 | 实测通过 |
| 代理检查识别少一帧、缺 Alpha、同名异内容；代理与清缓存后一致；母版离线阻止交付且原成片完好 | `the_proxy_checks_detect_every_declared_defect`（代理/缓存腿）+ `the_isolated_reopen_full_export_and_evidence_hold`（离线腿） | 忠实代理校验通过且**全新 worker（清缓存）后结果逐项相同**；少帧 → `MISSING_FRAMES`（delta=143）；声明 Alpha 而文件不透明 → `MISSING_ALPHA`；真实透明 PNG → `has_alpha=true`、`verify_master` ok/无音频；同名异内容（尾素材冒充源哈希）→ `CONTENT_MISMATCH`；删除母版后 `offline_scan` 检出离线、导出拒绝 `MASTER_OFFLINE`、先前导出帧完好、无 staging 残留 | 实测通过 |

## 7. D04-06 · T07 联动（3 测试，`tests/it/d04_06.rs`）

| 验收点 | 测试 | 实测 | 结论 |
| --- | --- | --- | --- |
| B 内缩 6 帧后序列、源、母版入点为 96、36、18；序列 126 仍对准源 66；外延超余量时报**准确缺帧数** | `trim_in_follows_the_cut_and_the_handles_report_exactly` | trim-in +6：序列入点 96、源入点 36、尾部保持 210；`time_probe` seq 126 → 源 66；rebind `[36,150)` 后记录 seq start 96、`source_frame_at(96)=36`、母版入点 18；前向超余量 40 帧 → `INSUFFICIENT_HANDLES`，reason 含准确缺帧数（"front 4"、"4 frame(s)"），可选项含 `re_render_master_with_more_handles`，被拒修剪零改动；新片段 handles 算术：150−60=90，外延 90 允许、91 拒绝且报 "1 frame(s) missing" | 实测通过 |
| 序列 150 切开后右段源入点 90、母版入点 72；只改右段不污染左段；分段首次独立编辑隔离可写合成；EC 失效区间反投影（未知时扩大）并与清缓存重算对照 | `split_isolates_the_comp_and_the_dirty_spans_back_project` | razor seq 150：右段源入点 90（绑定记录 master in 72）；左段 start/duration 逐字节不动；`isolate_comp` 产出独立可写合成（不同 ItemId、全图层栈）；隔离合成上 ×1.2 区间编辑后**原合成帧 70 哈希不变**、左段片段状态不变；`dirty_spans` 反投影到序列帧非空；未知影响 → 扩大为整段绑定镜头 `(150,210)`；全新 Session 重载工程（清缓存重算）复现"区间内变、区间外不变"逐帧对照 | 实测通过 |
| 每项从干净基线开始：移动、复制、覆盖、留空/波纹（含锁定床拒绝）、解绑/重绑；解绑后原片可播、EC 工程可编辑 | `every_edit_op_updates_clips_and_bindings_without_polluting` | lift 开槽后 C 移到 150；复制产生新轨新片段、原件不动；覆盖空槽 `removed=[]`；锁定床时 `extract [180,210)`（B 右段，锁定床尾段仍在范围内）原子拒绝 `LOCKED_TRACK` 零改动，解锁后同一波纹 gap=30、`ripple=true`；解绑回执 `source_playable=true`、`media_resolves=true`，EC 编辑照常 Applied，清单中绑定归零；过期世代 rebind → `STALE_SELECTION` 且给出可恢复版本 | 实测通过 |

## 8. D04-07 · T08 + T09（2 测试，`tests/it/d04_07.rs`）

| 验收点 | 测试 | 实测 | 结论 |
| --- | --- | --- | --- |
| 副本核验与正式提交分开；写锁内复查；两份不可变工程+母版+清单+父版本+回执持久化后同文件系统原子切换唯一当前版本指针；一次联合操作对应一次撤销；三种状态分别返回；双客户端竞争只成功一次；断线重试返回原回执；同号异参冲突；迟到渲染不覆盖新版 | `the_joint_flow_commits_verifies_publishes_and_undoes_on_real_artifacts` | 真实工件 4 件（`.fcproj`、`.ecproj`、144 帧母版、绑定清单）；r1 修订号 1、无父、回执对每件工件记录真实字节 sha256、三状态初始分离（committed/pending/not_requested）；r2 链到父 1；一次 undo 恰回退一个联合操作（→1）、一次 redo（→2），修订目录内**每件工件逐字节存活**；同请求重试重放原回执且不产生第三修订；同号异参 → `RequestConflict`；版本冲突（期望 1 实际 2）→ `VersionConflict`；迟到渲染（stamp 1 < 当前 2）→ `LateRender`；持锁期间竞争写者 → `Locked`（只成功一次）；三状态可独立更新 | 实测通过 |
| 外部改盘后重开拒绝被篡改修订；对半成品、单边保存、校验失败、指针切换前后、取消逐处注入故障；重启只见完整旧版或新版；重试不重复编辑 | `fault_injection_at_every_point_leaves_only_complete_versions` | 外部篡改注入：提交本身完成（r3），但重开的存储以 `Tampered{revision:3}` 拒绝服务被篡改修订；`BeforeStage / AfterStage / VerifyFail / BeforePointerSwap / Cancel` 五处逐一注入：故障点类型化拒绝、重启后当前指针**始终停在完整旧版 1**、中止提交无回执（`BeforePointerSwap` 修订已持久化但保持惰性且工件完整）、无引用 staging 全部回收、恢复后重试链式接号且不重复编辑、一次 undo 恢复完整旧版 | 实测通过 |

## 9. D04-08 · T10–T12 仅 C3 拒绝（2 测试，`tests/it/d04_08.rs`）

**记录性质：以下全部为 C3 拒绝路径证明，不是 C4 正向通过。** 拒绝背后的正向行为（反向采样的 149/31/miss 命中、Hold Filters 效果时间求值、混合帧率对齐、插帧、转场、嵌套、整镜头替换的**正确执行**）本构建未被证明能复现，按 [README「T10–T12 仅验拒绝路径」](README.md#d04-08) 与 [ACCEPTANCE「T10–T12 分两次判定」](../ACCEPTANCE.md) 不计入任何通过结论；C4 完整正反例另行验收。

| 验收点 | 测试 | 实测（全部为拒绝） | 结论 |
| --- | --- | --- | --- |
| `reverse-2x`、`hold-filters`、`mixed-rates`（真实向量）+ 插帧、非方形像素、转场、嵌套、整镜头替换、余量不足、多机位、缺 FC 效果时间、误用源采样时间补充样例：在预演或发布前阻止不安全写入，明确受影响目标、原因、当前可恢复版本和可选操作；前后工程、素材和历史逐字节一致，原片可用 | `the_shipped_cases_and_supplements_refuse_before_any_write` | `reverse-2x`：真实 200% 反向片段（legacy speed 子计划落地），worker 从真实片段读回 speed=200/reverse=true，`safety_check` 拒绝 `UNSUPPORTED_MAPPING`（"200% reversed"）；`hold-filters`：真实定格（探针 `hold=true`、`divergent=true`），拒绝 `MISSING_FC_EFFECT_TIME`（"Hold Filters off"）；`mixed-rates`：真实 EC 渲染队列产出的 24 fps MP4 导入，事实 `source_fps=[24,1]` vs 序列 `[30,1]`，拒绝 `UNSUPPORTED_MAPPING`；插帧 OpticalFlow、多机位、整镜头替换、嵌套序列 → `UNSUPPORTED_MAPPING`；转场 → `IMPACT_OUT_OF_SCOPE`；余量不足 → `INSUFFICIENT_HANDLES`（准确 "1 frame(s) missing"）；误用源采样时间 → `SOURCE_SAMPLE_TIME_MISUSE`。**每条拒绝**：类型化码、非空 target、reason、可恢复版本、非空可选项；拒绝前后快照**逐字节相等**、`offline_scan` 零离线（原片可用） | C3 拒绝实测通过（非 C4） |
| 案例文档向量按声明事实过同一纯门禁；门禁是**定向**拒绝而非一刀切 | `the_case_document_vectors_refuse_on_the_pure_gate` | 文档声明的 reverse-2x / hold-filters / mixed-rates 事实逐一复现拒绝（hold 向量首拒为 200% 变速，正常速下改拒缺效果时间；Hold Filters 开启且效果时间可证时**放行**）；非方形像素（序列 [4,3]、素材 [10,11]）、插帧、转场、整镜头替换、余量不足（12 handles 外延 15 → "3 frame(s) missing"）、域误用逐一拒绝；干净片段通过全部四种操作（拒绝是定向的） | C3 拒绝实测通过（非 C4） |

## 10. 已知限制与未测项（Rule 15）

- **C4 未验**：T10–T12 的完整正反例（反向、定格、混合帧率、大 Tick、插帧与效果时间的正向行为；非方形像素、空间反解、透明孔、转场与嵌套来源的正向行为；整镜头替换、精剪与短素材的正向行为）按 [FOLLOW-UP §C4](../FOLLOW-UP.md#c4) 另行验收，本记录不含任何 C4 通过结论。
- **Windows 腿未测**：本记录全部为 Linux headless 实测（与 D00-04 记录相同基线机器）；Windows 平台状态为**未测**（非通过）。
- **真实浏览器页面腿未测**：D04-02 的"同一预览器"以共享 `effectcraft_viewer` 状态模型 + worker 侧证明（视图状态不进入解析）；真实浏览器页面行为未实测，按 D00-04 记录同样口径记为**未测**。
- **母版离线证据的解码计数腿**：144 帧母版的完整解码计数在 `d04_03` 真实执行；`d04_05`/`d04_06` 的清单哈希核对真实文件字节（`verify_master` 的解码腿在单帧真实 Alpha 静帧上执行，144 帧解码腿不重复）。
- **混合帧率门禁对静帧素材的豁免**：安全门禁的 mixed-rate 拒绝只针对**真实视频源**（`mixed-rates` 向量用真实渲染的 24 fps MP4 验证，照常拒绝）。静帧素材在锁定媒体栈里携带的是**名义默认帧率**（Premiere 式 5 s 放置偏好，29.97 默认），不是真实流帧率；单帧素材不存在需要证明的时域帧对齐，故 `safety_facts` 以 `source_is_still` 标记、门禁对静帧豁免该条——否则 30 fps 序列上的任何静帧片段（包括整个 B 镜头基线）都会被误拒。纯门禁的文档向量（`source_is_still=false`）不受影响。
- 冻结的 D00-03 `worker`/`probe`/`samples` 公共 API 与其全部测试未改动（Rule 31）；集成测试保持单一二进制（Rule 30）。