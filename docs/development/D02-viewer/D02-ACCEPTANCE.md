# D02 观看、定位与精确选取验收记录（D02-01 ~ D02-05）

[开发总索引](../README.md) · [D02 任务包](README.md) · [验收索引](../ACCEPTANCE.md) · [Viewer 原文 §2–5](../../agent-viewer.zh-CN.md)

本记录留存 D02-01 ~ D02-05（轻量 Viewer：回环会话服务、真实帧传送、视口↔合成坐标映射、重叠候选解析与稳定选区）在本机的实际观测输出。所有数字均为实测；未运行或受限项如实注明（AGENTS.md Rule 15）。

## 0. 环境与代码基线

- 代码基线（本文档提交前 HEAD）：`eba403d540de8bdc64c7c51c195a73d522838b4a`，分支 `feat/d02-viewer`；D02 代码与本记录随同一提交进入仓库（提交号见 `git log`）。Pass B 审计修复（多令牌重开、`writableProps` 上线、逐层 Alpha 洞隔离）随后续提交进入，本记录的 §2–§5 数字均为该修复后的复测值
- Rust：rustc 1.100.1 (20ddd0171 2026-11-25)，cargo 1.100.1 (3acc79c0c 2026-11-05)
- 操作系统：Linux 6.14.0-37-generic x86_64 GNU/Linux；CPU 16 核（`nproc`）；内存 31 GiB
- cargo-nextest 0.9.152 (26ebeda79 2026-11-13)
- 新增工作区 crate：`effectcraft-viewer`（L5，`crates/viewer`）、`effectcraft-viewer-web`（L6，`apps/effectcraft-viewer-web`）；二者均 `[lints] workspace = true`，已登记 `xtask/src/main.rs` 的 `LAYERS` 与 [`docs/architecture.md`](../../architecture.md) §1

## 1. 交付的模块与路由

`crates/viewer`（纯 Rust，无 egui/eframe/winit/rfd/cpal；可移植模块同时构建于 native 与 wasm32）：

| 模块 | 节点 | 内容 |
| --- | --- | --- |
| `geom` | D02-03 | 视口↔合成坐标变换（黑边、像素宽高比、DPR、缩放、平移、代理比例）及其从已呈现 `FrameRef` 的严格反算；图层/父级/相机/特效偏移投影；`check_frame` 对过期/跨代帧返回类型化错误 |
| `playback` | D02-02 | 可移植播放与帧控制器：播放、暂停、拖动、±1 帧、`[start,end)` 循环、缩放与复位；单调 `request_seq` 帧门（乱序/迟到帧不覆盖更新帧）；`[start,end)` → 含末帧 `PreviewPlan` 用 `end-1`；代理比例与实际速率披露 |
| `frame` | D02-02 | 经引擎会话渲染器（`Session::render`，真实 CPU 合成）产出帧并绑定 `FrameRef`（会话、代次、版本、合成、请求帧/呈现帧、Tick、帧率分数、原图/显示尺寸、代理比例、步幅、色彩空间、Alpha、渲染指纹）；`isolated_layer_alpha` 逐层隔离 Alpha 探针（`Renderer::layer_content`，供拾取落空判定） |
| `pick` | D02-04 | 按当前时间、出入点、可见性、独显与层级筛选候选；区分包围区域、形状填充、遮罩覆盖（**按渲染器语义合成遮罩模式**：Add/Subtract/Intersect/Lighten/Darken/Difference、反转与不透明度）、透明洞（落空；经 `LayerAlphaProbe` 逐层隔离 Alpha 判定，前置层洞不被后方不透明层掩盖）与特效扩散；点选、框选、多选、轮换高亮、可写叶属性、从对象反查画面 |
| `selection` | D02-05 | 稳定、无凭证的 `SelectionRef`；Web 边界 64 位 ID/版本/Tick 采用十进制字符串；图层/属性删除或工程替换后失效；浏览/拾取/高亮/复制/清除全程零工程历史 |
| `server`（native only） | D02-01 | `std::net::TcpListener` 严格绑定 `127.0.0.1:0`；路由 `viewer.open`/`viewer.frame`/`viewer.pick`/`selection.get`/`selection.share`/`viewer.state`；每路由校验 Origin 白名单与**有界活动令牌集**（重开/第二页签签发新令牌且不作废旧令牌，超 32 淘汰最旧）；`viewer.pick` 候选随线携带 `writableProps`；后台渲染在客户端断开后继续 |

`apps/effectcraft-viewer-web`（`crate-type = ["cdylib","rlib"]`，纯 Rust + `wasm-bindgen`/`web-sys`，无手写 JS/TS）：可移植视图模型 `viewmodel`（时间选区、黑边适配、域→行转换，native 单测）+ `wasm32` DOM/Canvas 粘合 `glue`（`CanvasRenderingContext2d`/`ImageData` 帧 blit、播放条、候选列表、属性栏）。

**路由面收窄**：服务只暴露上述读取/选区路由；`layer.*`、`script.*`、`file.*`、`engine.*`、`prop.*` 等命令/脚本/文件路由一律 404 拒绝（实测见 §5）。工程路径仍受会话装配的 confine 治理，Viewer 不新增任何文件读写面。

## 2. 验证门禁（实测，`CARGO_BUILD_JOBS=8`）

| 命令 | 结果 |
| --- | --- |
| `cargo fmt --check` | 退出 0（无差异） |
| `cargo xtask layers` | `layers: ok` |
| `cargo xtask lock-patches` | `Cargo.lock: every [patch] entry is used`，退出 0 |
| `cargo xtask test-binaries` | `test-binaries: ok (20 integration-test binaries, one per crate)` |
| `cargo clippy -p effectcraft-viewer -p effectcraft-viewer-web --all-targets -- -D warnings` | 退出 0（`Finished`） |
| `cargo nextest run -p effectcraft-viewer -p effectcraft-viewer-web --no-fail-fast` | **56 tests run: 56 passed, 0 skipped** |
| `cargo check --target wasm32-unknown-unknown -p effectcraft-viewer -p effectcraft-viewer-web` | 退出 0（`Finished`） |
| `cargo build --release --target wasm32-unknown-unknown -p effectcraft-viewer-web` | 退出 0（`Finished`） |

`clippy.toml` 已允许测试代码使用 `unwrap`/`expect`/`panic`（`allow-*-in-tests`），故非测试代码全程无 `unwrap`/`expect`/`panic`/`unreachable`/`todo`（两 crate 的 `lib.rs` 均 `#![deny(clippy::unwrap_used, …)]`），工作区 `unsafe_code = "forbid"` 下无 `unsafe`。

## 3. 测试计数（实测 56）

- `effectcraft-viewer` 库单元测试：**22**（`geom` 5、`playback` 6、`pick` 3、`selection` 4、`server` 4）
- `effectcraft-viewer` 集成测试 `tests/it/main.rs`：**21**（A02 ×4、A03 ×12、A08 ×5）
- `effectcraft-viewer-web` 库单元测试：**6**（视图模型）
- `effectcraft-viewer-web` 集成测试 `tests/it/main.rs`：**7**（视图模型公共 API）

集成测试全部针对 `effectcraft_host::fixtures::halo_fixture(false)`（D00-01 双光环基线工程：1920×1080、30 fps、240 帧，背景/遮挡前景/两个同名 "Halo"/第 126 帧局部重叠），经 `headless_session_with(HeadlessConfig::minimal())` 装配、真实 CPU 渲染器出帧；A08 经真实 `127.0.0.1` TCP 套接字。

## 4. 验收覆盖

### A02（观看与定位）

- `a02_coordinate_round_trip_is_within_half_a_source_pixel`：第 126 帧真实 `FrameRef`，缩放 0.5×/1×/2.5×、DPR 1.0/2.0、代理 1.0/0.5 共 12 组合，合成点→屏幕→合成往返误差 **≤ 0.5 原图像素**（纯仿射反算，实测误差 ≪ 0.5）。
- `a02_out_of_order_frames_never_overwrite_a_newer_one`：真实渲染的第 126 帧与第 10 帧，较新请求先呈现后，迟到响应被帧门拒绝，呈现帧不回退。
- `a02_requested_and_shown_frames_are_distinct`：请求帧 9999 被钳入合成，`requested_frame` 保留请求值、`frame` 为呈现值，二者不同。
- `a02_a_stale_or_foreign_frame_is_refused`：跨会话/代次 → `WrongEpoch`；旧版本 → `StalePlan`（类型化）。

### A03（精确选取）

- `a03_overlapping_same_name_halos_are_distinct_ambiguous_candidates`：第 126 帧重叠区两点选返回两个同名 "Halo"，**ID 相异**、标记歧义、按栈序排列。
- `a03_locked_foreground_is_read_only`：锁定前景后点选其中心 → 候选 `locked: true`、`writable: false`（只读）。
- `a03_a_point_off_every_halo_is_the_background_alone`：角落点仅背景命中，无歧义。
- `a03_marquee_selects_both_halos`：框选覆盖两光环的矩形 → 两者均入选。
- `a03_highlight_cycles_through_the_candidates`：`cycle` 递增高亮不同候选。
- `a03_identity_is_consistent_across_views`：同一点经 1× 与 2.5× 视图往返映射后选中**同一对象身份**。
- `a03_writable_leaf_properties_are_listed`：光环 `transform/scale`、`transform/position` 列为可写，每叶命名种类。
- `a03_reverse_lookup_maps_an_object_to_its_screen_box`：选定对象反查得有限、有面积的屏幕框。
- `a03_a_transparent_hole_is_not_claimed_by_a_halo`：真实全分辨率渲染在重叠点 Alpha 置零 → 该点**不归给任何光环**（检测为 `AlphaHole`，光环不主张）。
- `a03_a_subtractive_mask_hole_falls_through_to_the_layer_behind`（Pass B 审计修复）：整幅实体层置于不透明背景之上并以 `mask.new`（`mode: Subtract`）挖洞，**正常渲染**后实测：洞内合成图 Alpha ≥ 0.02（背景在不透明填充，整帧 Alpha 检查天然看不到洞）；逐层隔离探针（`frame::isolated_layer_alpha`，`Renderer::layer_content` 单独渲染该层）实测该层自身像素 Alpha < 0.02；点选洞内 → 前置层 `basis == AlphaHole`（不主张），`primary()` **落空到后面的背景层**。遮罩模式（Add/Subtract/Intersect/Lighten/Darken/Difference + 反转 + 遮罩不透明度）在 `pick::mask_coverage` 中按渲染器 `masks::apply` 同语义合成，Subtract 洞不再被 `mask_covers` 误判为覆盖。
- `a03_a_shape_layer_is_pickable`：`shape.newShape` 创建的形状层在其中心可被点选。
- `a03_browsing_picking_and_selection_make_zero_undo_steps`：浏览/点选/框选/轮换高亮/分享/清除选区全程 `revision` 与 `history.undo.len()` **不变（零工程历史）**。

### A08（回环服务、无头续渲与越权拒绝）

- `a08_server_opens_frames_state_and_shares_selections`：`viewer.open` 返回回环地址、`SessionId`、`ProjectEpoch`、`Revision` 与会话令牌；重复 open **复用同一会话/工程**；`viewer.frame` 返回原始二进制 RGBA8 + `FrameRef`（十进制字符串版本/帧号）；`viewer.pick` 返回有序候选；`selection.share`+`selection.get` 往返稳定无凭证选区；`viewer.state` 报告实时版本、`historyDepth: 0` 与最新帧。服务绑定地址 `is_loopback()` 为真。
- `a08_unauthorized_origin_token_route_and_cross_session_are_refused`：越权 Origin（含 `127.0.0.1.evil.example` 伪装）→ 401；缺令牌/错令牌 → 401；`layer.setSwitch`/`script.run`/`file.open`/`engine.batch`/`prop.set` 等非 Viewer 路由 → 404；跨会话 `sessionId` 引用 → 403。
- `a08_reopen_keeps_earlier_tokens_valid`（Pass B 审计修复）：第二次 `viewer.open`（第二个页签/重连）签发**新令牌且不作废旧令牌**——`token1` 在 open2 之后仍可通过 `viewer.state` 鉴权；空令牌 → 401；连续 open 超过 32 个活动令牌后**最旧令牌被淘汰**（401），最新令牌仍有效（有界令牌集，防重连风暴无限增长）。
- `a08_pick_exposes_writable_props_per_candidate`（Pass B 审计修复，D02-04）：`viewer.pick` 的每个候选随线路携带 `writableProps`（`property` 十进制字符串 uid、`matchId`、`kind`、`path`、`writable`）——未锁定光环的 `scale`/`position` 叶 `writable: true`；锁定背景层仍列出全部叶且**全部 `writable: false`**（只读）。调用方从 `viewer.pick` 同时拿到候选数与每个候选的可写叶属性。
- `a08_background_render_survives_a_client_disconnect`：发起后台渲染、读取 ack 后**断开页面**；重连读到**未变的实时版本**，后台渲染在断开后完成并落入最新帧槽（帧 126，`historyDepth: 0`）。

## 5. WASM 体积（实测）

```sh
CARGO_BUILD_JOBS=8 cargo build --release --target wasm32-unknown-unknown -p effectcraft-viewer-web
```

- `target/wasm32-unknown-unknown/release/effectcraft_viewer_web.wasm`：**785 467 字节（767.06 KiB）**（Pass B 修复后重新构建复测：体积不变——逐层隔离探针与令牌集不在页面导出可达集内，经死代码消除不进入 `.wasm`）
- 该 cdylib 的可达面为视图模型 + `wasm-bindgen`/`web-sys` 粘合；引擎合成/媒体/脚本等重路径不在导出可达集内，故轻量页面体积远小于带 egui/eframe 的 `effectcraft-web`。体积为 `--release`（LTO thin、codegen-units=1）实测，未额外经 `wasm-bindgen` CLI 二次裁剪（本机未安装该 CLI；门禁只要求 `.wasm` 构建与体积）。

## 6. 受限与未测项（如实注明，AGENTS.md Rule 15）

- **特效辉光扩散**：`Basis::EffectSpread` 已在 `pick.rs` 实现（特效域投影），但双光环夹具只含不透明实体层（无特效），辉光扩散未做端到端验收；完整的辉光扩散覆盖需要带特效的工程。**遮罩覆盖**已部分端到端验收：Subtract 遮罩洞（`a03_a_subtractive_mask_hole_falls_through_to_the_layer_behind`，含遮罩模式合成语义）经真实工程与真实渲染验收；`Basis::Mask`（加性覆盖主张）与羽化/反转/多遮罩组合的端到端验收仍待带遮罩的完整夹具。形状填充依据 `group_at` 要求启用顶层形状组 ≥ 2（`crates/render/src/shapes.rs` 既有限制），单组形状按包围区域命中。
- **逐层覆盖探针（Pass B 已接入）**：透明洞判定不再只依赖已呈现合成帧的 Alpha——`frame::isolated_layer_alpha`（`Renderer::layer_content` 单独渲染该层：源→遮罩→特效，其后无合成）经 `pick` 的 `LayerAlphaProbe` 接入 `route_pick` 与 `selection.share`，前置层在不透明背景上的 Subtract 洞/透明像素也能落空（实测见 §4 A03）。为任意层按需计算完整 ID 缓冲（Cryptomatte 式逐层标识图）仍留待后续节点。
- **浏览器/Agent 侧窗**：A02「普通浏览器与可用 Agent 侧窗」以真实回环 TCP 客户端验收，未经真实浏览器驱动；`wasm32` 页面 DOM/Canvas 粘合已编译并度量 `.wasm` 体积，但本记录未以浏览器 harness 实际驱动页面，可移植视图模型经 native 单测与集成测覆盖。未实测宿主单列于此。
- **实际速率披露**：`PlaybackState::disclose_rate` 为状态式（调用方写入实测速率，`below_realtime` 据此披露）；慢端实时播放速率计未在本机实测。
- **页面网络编排**：`glue` 提供帧 blit 与 DOM 渲染 API；页面到回环服务的 fetch 编排（异步拉帧）不在本次度量门禁内，故 `wasm-bindgen-futures`/`js-sys` 未纳入依赖（保持轻量、无未用依赖）。

## 7. 复现

```sh
CARGO_BUILD_JOBS=8 cargo nextest run -p effectcraft-viewer -p effectcraft-viewer-web --no-fail-fast
CARGO_BUILD_JOBS=8 cargo clippy -p effectcraft-viewer -p effectcraft-viewer-web --all-targets -- -D warnings
CARGO_BUILD_JOBS=8 cargo xtask layers && CARGO_BUILD_JOBS=8 cargo xtask test-binaries && CARGO_BUILD_JOBS=8 cargo xtask lock-patches
CARGO_BUILD_JOBS=8 cargo check --target wasm32-unknown-unknown -p effectcraft-viewer -p effectcraft-viewer-web
CARGO_BUILD_JOBS=8 cargo build --release --target wasm32-unknown-unknown -p effectcraft-viewer-web
stat -c '%s' target/wasm32-unknown-unknown/release/effectcraft_viewer_web.wasm
```