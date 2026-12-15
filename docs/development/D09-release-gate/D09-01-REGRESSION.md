# D09-01 同环境 Linux 回归与能力/性能矩阵

[开发总索引](../README.md) · [D09 任务包](README.md#d09-01) · [验收索引](../ACCEPTANCE.md) · [发布就绪台账](RELEASE-READINESS.md)

本记录留存 D09-01（原版与轻量版同环境回归）在集成基线上的实际观测输出：构建与架构门禁、依赖树与运行时隔离、发布包体、原版 CLI 对照、无头 SDK 与外部 SDK 的 `--release` 规模测速、整合测试套件，以及逐项能力差异表。所有数字均为本次在 `bd6541d49` 上实测；未运行项与既有记录引用如实分列（AGENTS.md Rule 15）。

## 0. 环境与代码基线

- 代码基线：`bd6541d49c6ebe3fbdccd29c41bdcb516aa4a066`（分支 `feat/d09-01-regression`，2026-12-15），为 D00–D06-01 全部已合入 `feat/m2-core` 的集成基线（`2f9e4d467` 合并 D04 `f0495c8fe`、`df88ff8c1` 合并 D05-H3 `c859b83e6`、`bd6541d49` 合并 D06-01 commerce 之后）
- Rust：rustc 1.100.1 (20ddd0171 2026-11-25)，cargo 1.100.1 (3acc79c0c 2026-11-05)；cargo-nextest 0.9.152 (26ebeda79 2026-11-13)
- 操作系统：Linux 6.14.0-37-generic x86_64 GNU/Linux（无桌面、无显示器；headless 实测）
- CPU：16 核（`nproc`）；内存：31 GiB；构建约束一律 `CARGO_BUILD_JOBS=8`
- **机器负载披露**：测量期间本机并非独占——一个 QEMU 虚拟机（8 vCPU、12 GiB）持续运行，load average 约 8.4–9.9（16 核）。与 D01-07/D03-01 的"独占机器"口径不同，本记录的速率数字含该背景噪声；量级结论（SDK vs 旧入口、外部 vs 进程内）不受影响，但绝对毫秒值不应与历史独占数字直接相减比较
- 外部解码工具：`/home/ctyun/.local/bin/ffmpeg`、`/home/ctyun/.local/bin/ffprobe`（FFmpeg N-128909-g604ef3784d-20261114，与 D01-07 相同版本）
- 工作区 42 个 crate（41 个成员 + xtask）；`cargo xtask test-binaries` 报告 24 个集成测试二进制（每 crate 一个）

## 1. 验证门禁（全部在 `bd6541d49` 新鲜实测，顺序执行）

| 门禁 | 命令 | 实测结果 |
| --- | --- | --- |
| 格式 | `cargo fmt --all -- --check` | 通过（零差异，退出 0） |
| 分层 | `CARGO_BUILD_JOBS=8 cargo xtask layers` | `layers: ok`（L5 隔离规则全部满足） |
| 锁补丁 | `CARGO_BUILD_JOBS=8 cargo xtask lock-patches` | `Cargo.lock: every [patch] entry is used`（FilmCraft 锁版 `e7345f6…` 零漂移） |
| 测试二进制 | `CARGO_BUILD_JOBS=8 cargo xtask test-binaries` | `test-binaries: ok (24 integration-test binaries, one per crate)`（Rule 30） |
| 素材归属 | `CARGO_BUILD_JOBS=8 cargo xtask assets` | `assets: ok (49 assets attributed)`（与 D01-07 相同计数，无新增素材） |
| PDF 依赖 | `CARGO_BUILD_JOBS=8 cargo xtask pdf-deps` | `PDF backend: pinned parser only; no Hayro interpreter, rasterizer or bundled CMaps` |
| WASM | `CARGO_BUILD_JOBS=8 cargo xtask wasm` | `wasm: ok (33 crates)`（L0–L4 + web crate 全部通过 `wasm32-unknown-unknown` 检查） |

既有警告（非本基线引入，不影响任何门禁退出码）：根 `Cargo.toml` 的 `[workspace.dependencies]` 中 `effectcraft-commerce`、`effectcraft-filmcraft`、`effectcraft-harness` 三条触发 cargo `unused_workspace_dependencies` 警告——D05 记录已登记同类既有警告（当时为 harness/filmcraft 两条），本次 D06-01 合入后 commerce 加入同一名单；根 `Cargo.toml` 的 `[profile.dev.package.filmcraft-h264/dnx/av1]` 三段（`Cargo.toml:249–261`）引用锁定媒体栈中不存在的包名，触发 `profile package spec … did not match any packages` 警告（dev/release 构建均打印）；根 `Cargo.toml` 不在本任务可写范围，两处均未处理。

## 2. 依赖树与运行时隔离（`cargo tree --locked … -e normal`，新鲜实测）

轻量目标（本 fork 的无头运行时与对外表面）：

| crate | 树行数 | 唯一 crate@version | 工作区 crate | egui/eframe/winit/rfd/cpal/ui-egui | effectcraft-filmcraft | effectcraft-commerce | effectcraft-harness |
| --- | ---: | ---: | ---: | --- | ---: | ---: | ---: |
| `effectcraft-cli` | 1510 | 457 | 32 | 全部 0（`ecolor`/`emath` 各 1，见下） | 0 | 0 | 0 |
| `effectcraft-viewer` | 925 | 299 | 23 | 全部 0 | 0 | 0 | 0 |
| `effectcraft-sdk-client` | 920 | 299 | 23 | 全部 0 | 0 | 0 | 0 |
| `effectcraft-harness` | 926 | 299 | 23 | 全部 0 | 0 | 0 | 0（自身） |
| `effectcraft-filmcraft` | 1320 | 414 | 31 | 全部 0 | 0（自身） | 0 | 0 |
| `effectcraft-commerce` | 17 | 12 | 1 | 全部 0 | 0 | 0（自身） | 0 |
| `effectcraft-engine` | 915 | 298 | 22 | 全部 0 | 0 | 0 | 0 |

原版目标（对照，证明 UI 工具链只存在于原版）：

| crate | 目标 | 树行数 | 唯一 crate@version | egui/eframe/winit/rfd/cpal |
| --- | --- | ---: | ---: | --- |
| `effectcraft`（桌面原版） | native | 2297 | 631 | 18 / 2 / 5 / 1 / 1 |
| `effectcraft-ui-egui` | native | 1870 | 518 | 17 / 1 / 4 / 0 / 0 |
| `effectcraft-web`（原版 Web） | wasm32 | 1643 | 451 | 15 / 2 / 0 / 0 / 0（+`effectcraft-ui-egui` 1） |
| `effectcraft-viewer-web`（轻量 Web） | wasm32 | 694 | 241 | 全部 0 |

隔离结论（全部实测）：

- **默认 `effectcraft-cli` / `effectcraft-viewer` / `effectcraft-engine` 不依赖 `effectcraft-filmcraft`、`effectcraft-commerce`、`effectcraft-harness`**：三者在上述三棵 normal 树中的命中数均为 0（工作区 crate 名精确匹配）。剪辑联动（L5 `filmcraft → viewer` 同层单向边）与商业/框架 crate 都是可选组件，不进入无头默认装配。
- `effectcraft-cli` 树含 `effectcraft-automation`（MCP/CLI 适配，S09 兼容入口）与 `effectcraft-host`；`ecolor v0.37.0`/`emath v0.37.0` 各 1 处，经 `effectcraft-cli → effectcraft-automation → craft-automation → craft-theme`（craft-libs 固定 rev `842aedc3`）进入——与 D01-07 §1 记录的既有路径完全一致，非 UI 工具链、非本次引入（`cargo tree -i` 实测反转路径）。
- **外部锁定 FilmCraft 媒体栈说明**：`effectcraft-cli` 树中出现 13 个唯一外部 `filmcraft-*` crate（`filmcraft-media`、`filmcraft-codecs`、`filmcraft-interchange`、`filmcraft-project`、`filmcraft-color`、`filmcraft-frame`、`filmcraft-geom`、`filmcraft-time`、`filmcraft-bitstream`、`filmcraft-cfb`、`filmcraft-dng`、`filmcraft-isobmff`、`filmcraft-matroska`，全部 v0.20.1、storytold/filmcraft 锁版 `e7345f6e`，树中 33 行引用）经 `effectcraft-media` / `effectcraft-interchange` 进入（`cargo tree -i filmcraft-media` 实测：`effectcraft-interchange → effectcraft-engine`、`effectcraft-media → effectcraft-host`）。这是上游既有的真实媒体解码栈（D00-03/D04 记录所称"真实 FilmCraft 锁定媒体栈"），不是 D04 的剪辑工作进程 crate（`effectcraft-filmcraft` 命中 0）；`effectcraft-cli` 的唯一 crate@version 计数 457 与 D01-07 基线的 457 一致，证明基线以来零新增第三方 crate（含该媒体栈——基线计数已包含）。
- `effectcraft-commerce` 为纯数据 crate：树 17 行、12 个唯一 crate@version、1 个工作区 crate（仅 `serde`/`serde_json` 级传递），无引擎、无 UI、无网络（D06-01 OWNERSHIP.md §1–2 一致）。
- `effectcraft-filmcraft` 树 31 个工作区 crate，含 `effectcraft-viewer`（同层单向边）与 `effectcraft-host`/`effectcraft-export`（真实渲染队列与导出）；不含 commerce/harness/automation。

## 3. 发布包体与原版 CLI ↔ 无头 SDK 平价（D09-01 核心对照）

### 3.1 构建与包体（`--locked --release`，新鲜实测）

```sh
CARGO_BUILD_JOBS=8 cargo build --locked --release -p effectcraft-cli
CARGO_BUILD_JOBS=8 cargo build --locked --release --target wasm32-unknown-unknown -p effectcraft-viewer-web
```

- `target/release/effectcraft-cli`：98 710 184 字节（`ls -lh` 95M；94.1 MiB），构建 `Finished release profile in 5m47s`（本次会话内 release profile 全新构建，构建日志 307 条 `Compiling` 行 / 306 个唯一 crate@version；`CARGO_BUILD_JOBS=8`、含 QEMU 背景负载。注：§2 的树计数 457 为 `cargo tree` 依赖图口径，与 D01-07 基线同命令同口径对照）
- `target/wasm32-unknown-unknown/release/effectcraft_viewer_web.wasm`：**785 467 字节（767.06 KiB）**，构建 2m49s；对照 D02-ACCEPTANCE §5 在 `eba403d54` 实测的 785 467 字节（767.06 KiB）：**逐字节同尺寸，0 字节变化**（D02 之后的 D03/D04/D05/D06 交付未触及页面导出可达集）
- 原版桌面/Web 包体不在本任务构建范围（`effectcraft-web` 完整 WASM 构建未运行，单列未测）；原版与轻量版的依赖树对照见 §2（451 vs 241 唯一 crate，UI 工具链仅原版）。

### 3.2 原版 CLI 命令注册表与确定性渲染（D00-01 固定输入）

```sh
./target/release/effectcraft-cli commands --json
./target/release/effectcraft-cli render-frame --demo --frame 0 --out /tmp/d09_cli_baseline.png --json   # 冷（第 1 次）与热（第 2 次）
```

- `commands --json`：**769** 个注册命令（enabled **273** / disabled **496**；带 `params` 声明 **647**；另 `menu` 273、`shortcut` 148、`why` 496）——对照 D00-01 在 `74c67fe` 的 769（273/496、647 带参数）：**四项计数完全一致，命令面自基线以来零变化**
- `render-frame --demo --frame 0`（无头默认 demo 会话、确定性 CPU 路径）：冷（第 1 次）CLI 内部 **216.7 ms**（墙钟 242 ms 含进程启动）、热（第 2 次）**175.2 ms**（墙钟 205 ms）——对照 D00-01 独占机器的 194.7 ms（冷）/ 177.1 ms（热）：冷 +22.0 ms（QEMU 背景负载下可解释）、热 −1.9 ms（噪声内），量级一致
- PNG 有效性：magic + IHDR **1920×1080** + `ffprobe` 真实解码通过（`png,1920,1080`）
- **跨提交确定性**：sha256 `f62562901c68d4e51b9d4f525c98d12af02cea7040a6a1c878f5ab309bd1fc3d`、427 773 字节——与 D00-01 基线（同哈希、同字节数）**逐字节一致**：确定性 CPU 渲染路径经 D01–D06 全部合入后不变；临时 PNG 已删除
- 无头装配路径不变：`crates/host/src/lib.rs` 的 `headless_session_with(HeadlessConfig)`；CLI 的 `render-frame --demo` 与 D01–D05 全部无头测试走同一会话装配，测试二进制不链接 UI、MCP（`effectcraft-automation` 仅在 CLI 适配层）。

### 3.3 无头 SDK 与外部 SDK 规模测速（`--release`，整合基线复测）

按 [SDK §5 固定输入](../../native-sdk.zh-CN.md#sdk-benchmark)（`bench_720` 性能副本、N ∈ {1, 60, 600}、热测 3 预热 + 20 测量、冷测 20 个全新子进程、百分位取升序第 `ceil(p × 样本数)` 项），在整合基线上分别重跑两个基准示例（§5 详表）：

```sh
CARGO_BUILD_JOBS=8 cargo run --locked --release -p effectcraft-host --example d01_acceptance
CARGO_BUILD_JOBS=8 cargo run --locked --release -p effectcraft-sdk-client --example d03_external_bench
```

夹具确定性（与 D00-01/D01-07 §3 摘要逐字节对照）：**全部一致**——`halo_240_no_audio` `7f4435b1…06c2`/78 882 B、`halo_240_a01_audio` `c669c351…5403`/96 013 B、`bench_720` `4ade9d5f…0232`/94 551 B、`a01_markers.wav` `c70490a4…06c7d`/1 536 044 B（四个 sha256 与字节数均与 D01-07 §3 表相同）：A01 48 kHz WAV 与 720 帧性能副本经 D01–D06 合入后逐字节不变。

## 4. 整合测试套件（`bd6541d49`，11 crate 新鲜实测）

```sh
EFFECTCRAFT_FFPROBE=/home/ctyun/.local/bin/ffprobe EFFECTCRAFT_FFMPEG=/home/ctyun/.local/bin/ffmpeg \
CARGO_BUILD_JOBS=8 cargo nextest run -p effectcraft-contracts -p effectcraft-project -p effectcraft-engine \
  -p effectcraft-host -p effectcraft-viewer -p effectcraft-viewer-web -p effectcraft-sdk-client \
  -p effectcraft-automation -p effectcraft-cli -p effectcraft-harness -p effectcraft-commerce
```

实测结果（`cargo nextest run --no-fail-fast`，退出 0；`Summary [ 70.702s] 2086 tests run: 2086 passed, 0 skipped`——70.7 s 为测试执行墙钟，其前调试构建约 16 min 含 QEMU 背景负载；逐 crate 计数由日志逐条 PASS 行统计，三列之和与 Summary 精确一致）：

| crate | 通过 | 失败 | 跳过 |
| --- | ---: | ---: | ---: |
| `effectcraft-contracts` | 15 | 0 | 0 |
| `effectcraft-project` | 85 | 0 | 0 |
| `effectcraft-engine` | 1473 | 0 | 0 |
| `effectcraft-host` | 112 | 0 | 0 |
| `effectcraft-viewer` | 73 | 0 | 0 |
| `effectcraft-viewer-web` | 17 | 0 | 0 |
| `effectcraft-sdk-client` | 37 | 0 | 0 |
| `effectcraft-automation` | 100 | 0 | 0 |
| `effectcraft-cli` | 72 | 0 | 0 |
| `effectcraft-harness` | 86 | 0 | 0 |
| `effectcraft-commerce` | 16 | 0 | 0 |
| **合计** | **2086** | **0** | **0** |

与历史逐 crate 计数对照（同口径可比者）：`project` 85、`viewer` 73、`viewer-web` 17、`sdk-client` 37（D03 §3）、`automation` 100、`cli` 72（D03-01 §7）、`harness` 86（D05-05 §1）全部一致；`engine` 1473 较 D03 §3 的 1472 多 1——已核实：D03-02..04 提交（`985dff041`）之后引擎唯一变更是 `7f3effb5f`（D05-04 修复）在 `crates/engine/src/confine.rs` 新增的 1 个测试（+48 行、0 删改）；`commerce` 16 为 D06-01 新 crate 首测。慢项均为真实渲染/导出测试（如 `d01_07_s06_and_a01_export_lifecycle_decodes_to_the_exact_pcm` 37.3 s、`crypto_pick::picks_match_the_render_at_1080p_odd_sizes_and_on_proxies` 42.9 s、`d05_05::export_completeness…` 31.7 s）。

**`effectcraft-filmcraft` 未在本次重跑**（任务约束：其 511 s ProRes 全片回路刚在 `f0495c8fe` 新鲜证明 73/73 并随 `2f9e4d467` 合入本基线）。直接引用：[D04-ACCEPTANCE §1](../D04-filmcraft/D04-ACCEPTANCE.md)——`cargo nextest run -p effectcraft-filmcraft` **73/73 通过**（lib 40 + 集成 33；0 失败、0 跳过；最慢 `the_interval_edit_changes_exactly_the_mapped_frames` ≈ 511 s，真实 EC 渲染队列 + FC 锁定媒体栈 + ProRes 母版），该记录提交 `f0495c8fe`（2026-12-15 16:49 +0800）即本基线的直接祖先。本基线未对 filmcraft crate 做任何后续修改（`git diff f0495c8fe..bd6541d49 -- crates/filmcraft/` 为空；两提交间仅 `crates/commerce`（新增）与 `crates/harness`（D05-05）有 crate 级变更，filmcraft 对二者均无依赖——§2 树中 `effectcraft-harness`/`effectcraft-commerce` 命中为 0），故 73/73 结论对本基线有效。

A01 音轨（48 kHz PCM）与 720 帧平价：A01 导出生命周期由 `effectcraft-host` 的 `d01_07_s06_and_a01_export_lifecycle_decodes_to_the_exact_pcm` 等测试在本次套件中新鲜复跑——**A01 族 4 测试全部 PASS**：`a01_wav_generator_matches_the_contract_and_verifies_sample_exact`（0.210 s）、`a01_negative_controls_are_refused_by_the_verifier`（0.466 s，三负控制检出）、`d01_07_a01_no_audio_export_carries_no_track`（12.678 s）、`d01_07_s06_and_a01_export_lifecycle_decodes_to_the_exact_pcm`（37.323 s，真实 MOV 导出 + ffprobe/ffmpeg 解码腿，`EFFECTCRAFT_FFPROBE`/`EFFECTCRAFT_FFMPEG` 在场）；另有 `d00_01_dual_halo_fixture…`、`d00_01_bench_720_fixture…` 两夹具确定性测试与 harness `d05_03::audio_facts_measure_the_a01_fixture_pcm` 同场 PASS。720 帧平价由 §3.3 两个基准示例的正确性阶段新鲜输出——`d01_acceptance` **12/12 OK**（三入口写键 × N=1/60/600 逐键与 720 帧逐帧一致 + 区间乘法 3 组含 ±1-tick 边界），`d03_external_bench` **3/3 OK**（外部线路 == 进程内：键与 720 帧逐项一致、1 历史步骤、1 修订、两侧 0 条旧命令日志）。

## 5. 整合 `--release` 基准详表

### 5.1 `d01_acceptance`（进程内 SDK：`prop.addKey` / `engine.batch` / `sdk.write_keys` / `sdk.multiply`）

```sh
CARGO_BUILD_JOBS=8 cargo run --locked --release -p effectcraft-host --example d01_acceptance
```

采样规则与 D01-07 §6 相同：`bench_720` 固定输入（§3.3 哈希一致）、N ∈ {1, 60, 600}、热测 3 预热 + 20 测量、冷测 20 个全新子进程、0 失败 0 超时；机器含 QEMU 背景负载（§0）。

**正确性（先于测速，12/12 通过；三入口写键逐键一致、720 帧逐帧一致）：**

```
  write-keys    prop.addKey N=1   OK (1 keys, 720 frames, edits in 0.7 ms)
  write-keys   engine.batch N=1   OK (1 keys, 720 frames, edits in 0.1 ms)
  write-keys sdk.write_keys N=1   OK (1 keys, 720 frames, edits in 0.2 ms, 1 history step, 0 journal entries)
  interval multiply  N=1   OK (inside (120,120,100)%, outside (100,100,100)%, 0 keys, ±1-tick, 0.1 ms)
  write-keys    prop.addKey N=60  OK (60 keys, 720 frames, edits in 1.8 ms)
  write-keys   engine.batch N=60  OK (60 keys, 720 frames, edits in 1.3 ms)
  write-keys sdk.write_keys N=60  OK (60 keys, 720 frames, edits in 0.4 ms, 1 history step, 0 journal entries)
  interval multiply  N=60  OK (inside (120,120,100)%, outside (100,100,100)%, 0 keys, ±1-tick, 0.1 ms)
  write-keys    prop.addKey N=600 OK (600 keys, 720 frames, edits in 29.2 ms)
  write-keys   engine.batch N=600 OK (600 keys, 720 frames, edits in 29.8 ms)
  write-keys sdk.write_keys N=600 OK (600 keys, 720 frames, edits in 4.9 ms, 1 history step, 0 journal entries)
  interval multiply  N=600 OK (inside (120,120,100)%, outside (100,100,100)%, 0 keys, ±1-tick, 0.1 ms)
```

**热测（warm，ms，20 样本 + 3 预热，0 失败）：**

| 入口 | N | p50 | p95 | p99 |
| --- | ---: | ---: | ---: | ---: |
| `prop.addKey` | 1 | 0.016 | 0.019 | 0.047 |
| `prop.addKey` | 60 | 0.914 | 1.078 | 1.410 |
| `prop.addKey` | 600 | 19.576 | 24.531 | 27.306 |
| `engine.batch` | 1 | 0.043 | 0.104 | 0.147 |
| `engine.batch` | 60 | 1.150 | 1.710 | 1.852 |
| `engine.batch` | 600 | 21.840 | 25.266 | 28.214 |
| `sdk.write_keys` | 1 | 0.092 | 0.123 | 0.128 |
| `sdk.write_keys` | 60 | 0.550 | 0.811 | 1.442 |
| `sdk.write_keys` | 600 | 2.564 | 6.996 | 7.354 |
| `sdk.multiply` | 1 | 0.138 | 0.159 | 0.163 |
| `sdk.multiply` | 60 | 0.119 | 0.160 | 0.164 |
| `sdk.multiply` | 600 | 0.139 | 0.234 | 0.431 |

**冷测（cold，ms，20 个全新子进程，0 失败 0 超时）：**

| 入口 | N | startup p50/p95/p99 | commit p50/p95/p99 | first frame p50/p95/p99 |
| --- | ---: | --- | --- | --- |
| `prop.addKey` | 1 | 1.603/2.408/2.649 | 0.811/1.125/1.308 | 102.617/116.999/117.151 |
| `prop.addKey` | 60 | 1.761/2.246/2.415 | 3.242/4.894/5.060 | 98.451/112.909/119.558 |
| `prop.addKey` | 600 | 1.635/2.511/2.572 | 40.940/50.969/53.110 | 95.935/108.548/110.090 |
| `engine.batch` | 1 | 1.506/1.941/1.942 | 0.831/0.985/0.992 | 100.935/117.613/118.934 |
| `engine.batch` | 60 | 1.710/2.238/2.275 | 3.956/5.031/5.543 | 102.031/119.120/128.116 |
| `engine.batch` | 600 | 1.671/2.180/2.219 | 44.242/51.107/54.875 | 93.332/108.545/111.949 |
| `sdk.write_keys` | 1 | 1.584/2.230/2.262 | 0.393/0.564/0.589 | 97.343/107.927/108.527 |
| `sdk.write_keys` | 60 | 1.626/2.503/2.533 | 0.840/1.191/1.235 | 102.500/115.983/118.962 |
| `sdk.write_keys` | 600 | 1.906/2.534/2.969 | 5.299/7.704/12.841 | 103.397/109.432/109.631 |
| `sdk.multiply` | 1 | 1.616/2.316/2.523 | 0.296/0.431/0.459 | 103.432/115.660/117.188 |
| `sdk.multiply` | 60 | 1.689/2.082/2.212 | 0.315/0.410/0.420 | 105.894/116.685/117.541 |
| `sdk.multiply` | 600 | 1.726/2.327/2.454 | 0.306/0.418/0.479 | 102.253/112.066/116.418 |

要点（本次实测）：

- N=600 写键热测 p50：类型化 SDK **2.564 ms**、`prop.addKey` **19.576 ms**、`engine.batch` **21.840 ms**——SDK 为旧入口的 1/7.6–1/8.5，**与 D01-07 的 ≈1/8 结论一致**；冷测 commit p50：SDK **5.299 ms** vs 逐条 **40.940 ms** vs 批量 **44.242 ms**
- 区间乘法（仅类型化 SDK，旧入口不能原生执行区间修饰——同 D01-07 §6 说明）：热测 p50 0.138/0.119/0.139 ms（N=1/60/600），与 N 无关（一个持久化修饰符）；冷测 commit p50 0.296/0.315/0.306 ms
- SDK 写键提交：1 次历史步骤、**0 条旧命令日志**（正确性阶段逐组断言）；冷测 startup p50 1.51–1.91 ms、first frame p50 93.3–105.9 ms（编辑后第 60 帧 1920×1080 全分辨率 CPU 渲染）
- **first frame 比历史区间低约 20%**（本次 93–106 ms vs D01-07 的 114.7–130.6 / D03-01 的 125.2–139.0 ms）：渲染路径未变（帧 0 PNG 与基线逐字节一致，§3.2），差异归因于机器状态（本次非独占、QEMU 负载随时间波动）；只作量级参照，不与历史逐毫秒比较

### 5.2 `d03_external_bench`（外部线路 SDK：`external.write_keys` / `external.multiply` 对照进程内基线）

```sh
CARGO_BUILD_JOBS=8 cargo run --locked --release -p effectcraft-sdk-client --example d03_external_bench
```

协议与采样规则同 D03-01 §1–2（长度前缀 JSON、单条复用回环 TCP 连接、3 预热 + 20 测量、冷测 20 个全新子进程、300 s 看门狗）；`bench_720` 哈希 `4ade9d5f…0232`/94 551 B 与 D01-07/D03-01 一致。协议行实测原文：

```
protocol: length-prefixed JSON (u32 LE + UTF-8) over one reused loopback TCP connection (127.0.0.1); contract-native serde JSON with exact integers; base64 only for rendered pixels
```

**正确性（先于测速，3/3 通过；外部 == 进程内）：**

```
  N=1   write-keys + interval multiply OK (external == in-process keys and 720 frames; 1 history step, 1 revision, 0 journal entries on both)
  N=60  write-keys + interval multiply OK (external == in-process keys and 720 frames; 1 history step, 1 revision, 0 journal entries on both)
  N=600 write-keys + interval multiply OK (external == in-process keys and 720 frames; 1 history step, 1 revision, 0 journal entries on both)
```

**热测（warm，ms，20 样本 + 3 预热，0 失败；每提交恰 1 次往返）：**

| 入口 | N | p50 | p95 | p99 | 发送/接收 B | 峰值 RSS MB |
| --- | ---: | ---: | ---: | ---: | --- | ---: |
| `external.write_keys` | 1 | 0.524 | 0.662 | 0.737 | 321/538 | 135.5 |
| `external.write_keys` | 60 | 1.413 | 1.974 | 2.164 | 4276/540 | 135.5 |
| `external.write_keys` | 600 | 5.326 | 6.957 | 20.004 | 40997/542 | 136.0 |
| `external.multiply` | 1 | 0.409 | 2.662 | 2.988 | 298/542 | 136.0 |
| `external.multiply` | 60 | 0.266 | 0.498 | 3.705 | 300/545 | 136.0 |
| `external.multiply` | 600 | 1.169 | 5.041 | 6.003 | 301/546 | 136.0 |
| `sdk.write_keys`（进程内） | 1 | 0.162 | 0.248 | 0.290 | 0/0 | 136.0 |
| `sdk.write_keys`（进程内） | 60 | 0.425 | 3.577 | 3.601 | 0/0 | 136.0 |
| `sdk.write_keys`（进程内） | 600 | 3.239 | 6.340 | 6.494 | 0/0 | 136.0 |
| `sdk.multiply`（进程内） | 1 | 0.129 | 0.183 | 0.214 | 0/0 | 136.0 |
| `sdk.multiply`（进程内） | 60 | 0.156 | 0.211 | 3.208 | 0/0 | 136.0 |
| `sdk.multiply`（进程内） | 600 | 0.119 | 0.182 | 0.227 | 0/0 | 136.0 |

**冷测（cold，ms，20 个全新子进程，0 失败 0 超时）：**

| 入口 | N | startup p50/p95/p99 | commit p50/p95/p99 | first frame p50/p95/p99 |
| --- | ---: | --- | --- | --- |
| `external.write_keys` | 1 | 2.881/3.748/7.711 | 0.948/1.402/1.850 | 193.676/212.981/213.656 |
| `external.write_keys` | 60 | 2.577/9.445/9.616 | 2.028/3.757/3.871 | 259.962/622.479/805.349 |
| `external.write_keys` | 600 | 3.312/6.993/7.167 | 12.690/19.337/19.482 | 244.594/391.406/441.641 |
| `external.multiply` | 1 | 4.397/9.330/9.405 | 0.660/2.572/2.822 | 256.594/334.236/351.008 |
| `external.multiply` | 60 | 5.075/11.734/44.277 | 0.674/3.454/3.736 | 296.168/471.393/529.832 |
| `external.multiply` | 600 | 4.659/9.366/9.846 | 0.648/4.555/4.701 | 331.045/394.057/483.005 |
| `sdk.write_keys` | 1 | 1.308/4.782/4.980 | 0.339/3.351/5.187 | 177.800/232.737/253.310 |
| `sdk.write_keys` | 60 | 2.170/5.653/7.623 | 0.636/3.812/4.613 | 208.244/239.725/265.116 |
| `sdk.write_keys` | 600 | 1.687/6.804/8.287 | 5.422/10.217/11.683 | 149.268/168.515/169.793 |
| `sdk.multiply` | 1 | 1.599/4.528/7.060 | 0.272/0.329/4.389 | 140.446/235.345/250.306 |
| `sdk.multiply` | 60 | 2.040/5.041/5.074 | 0.282/0.408/3.235 | 163.217/200.189/224.073 |
| `sdk.multiply` | 600 | 1.950/4.732/5.204 | 0.294/1.101/2.281 | 160.818/182.457/185.386 |

要点（本次实测）：

- **外部开销集中于计划序列化与线路**：写键热测 p50 外部 0.524/1.413/5.326 ms 对进程内 0.162/0.425/3.239 ms（N=1/60/600）；发送字节随 N 增长（321→4276→40997 B，即计划 JSON），接收恒为回执（538–546 B）；每提交恰 1 次往返、1 份请求、1 份结果——与 D03-01 §6 结论一致
- **区间乘法与 N 无关**：外部热测 p50 0.409/0.266/1.169 ms、进程内 0.129/0.156/0.119 ms——外部耗时是线路往返本身，不随键数增长
- **冷测**：外部 startup p50 2.577–5.075 ms（会话 + 720 帧夹具 + 服务器 bind + 令牌握手）对进程内 1.308–2.170 ms；外部写键 N=600 commit p50 12.690 ms 对进程内 5.422 ms（40 KB 计划编解码 + 同一原生事务）；first frame 外部 193.7–331.0 ms 对进程内 140.4–208.2 ms——差额是 1920×1080 RGBA8 经 base64 跨进程传输的线路成本
- **事务完整性在全部 12 组成立**：每提交 1 工作副本、1 原生事务、**0 次旧命令分发、0 条日志**（正确性阶段逐组断言）；峰值 RSS 135.5–136.0 MB（`memory_stats`）
- **本次冷测 p95/p99 尾部显著宽于历史**（如 external N=60 first frame p99 805.349 ms 对 D03-01 的 335.489 ms；external.multiply N=60 startup p99 44.277 ms）——QEMU 背景负载下调度延迟的直接体现；p50 与量级结论不受影响，逐毫秒尾部比较不成立（§0 披露）

### 5.3 与历史独占机器记录的并排对照（同机族、不同提交、本次含 QEMU 背景负载）

历史引用（非本次测量）：D01-07 §6（`74c67fe`，独占机器）、D03-01 §4–5（`eba403d54`，独占机器）。本次列（`bd6541d49`，QEMU 背景负载）见 §5.1–5.2 原始输出。

**写键热测 p50（ms，N=1/60/600）：**

| 入口 | D01-07/D03-01 历史 | 本次 `bd6541d49` |
| --- | --- | --- |
| `prop.addKey` | 0.012 / 0.830 / 18.820 | 0.016 / 0.914 / 19.576 |
| `engine.batch` | 0.022 / 0.877 / 20.571 | 0.043 / 1.150 / 21.840 |
| `sdk.write_keys`（进程内） | 0.017 / 0.458 / 2.274（D01）· 0.042 / 0.290 / 2.396（D03） | 0.092 / 0.550 / 2.564 |
| `external.write_keys`（线路） | 0.457 / 1.128 / 10.530（D03） | 0.524 / 1.413 / 5.326 |
| `sdk.multiply`（进程内） | 0.038 / 0.021 / 0.031（D01）· 0.048 / 0.039 / 0.045（D03） | 0.138 / 0.119 / 0.139（d01 运行）· 0.129 / 0.156 / 0.119（d03 运行） |
| `external.multiply`（线路） | 0.579 / 0.290 / 0.348（D03） | 0.409 / 0.266 / 1.169 |

**冷测 commit p50（ms，N=1/60/600）：**

| 入口 | 历史 | 本次 |
| --- | --- | --- |
| `prop.addKey` | 0.897 / 3.228 / 46.376（D01） | 0.811 / 3.242 / 40.940 |
| `engine.batch` | 0.926 / 3.754 / 48.976（D01） | 0.831 / 3.956 / 44.242 |
| `sdk.write_keys` | 0.260 / 0.686 / 4.910（D01）· 0.258 / 0.622 / 5.319（D03） | 0.393 / 0.840 / 5.299 |
| `external.write_keys` | 0.712 / 2.052 / 16.394（D03） | 0.948 / 2.028 / 12.690 |

**冷测 startup / first frame（p50 范围）与内存：** 历史 startup p50 1.55–1.92 ms（进程内）/ 2.77–3.15 ms（外部线路）、first frame p50 114.7–139.0 ms（进程内）/ 250.7–284.0 ms（外部，含 base64 线路）；外部峰值 RSS 146.9→149.0 MB。本次：startup p50 1.31–2.17 ms（进程内）/ 2.58–5.08 ms（外部）；first frame p50 93.3–105.9 ms（d01 运行进程内）与 140.4–208.2 ms（d03 运行进程内，两次运行间的机器状态差异如实并列）/ 193.7–331.0 ms（外部，含 base64 线路）；峰值 RSS 135.5–136.0 MB（外部示例）。冷测 p95/p99 尾部本次显著宽于历史（§5.2 要点末条），只作量级参照。

**结论口径**：类型化 SDK 对旧入口的写键加速比（历史 N=600 热测 ≈ 1/8：2.274 vs 18.820 ms）、外部线路开销集中于计划序列化与像素 base64 传输（first frame 差额 ≈ 11 MB 文本跨进程）、区间乘法与 N 无关（一个持久化修饰符）——本次复测是否保持见上表；因本次含 QEMU 背景负载，绝对值比较只用于量级结论，不用于逐毫秒差异声明。

其余 D09-01 README 要求指标的来源（非本次重测，如实分列）：丢帧/播放速率（D02 §6：慢端实时速率计未实测，保持未测）、定位（A02 坐标往返 ≤0.5 px，D02 §4）、返修至可见（A04–A09 预演→提交→`dirty_spans`→呈现，D03 §4）、导出（A01/D04 记录 + 本次 host 导出测试新鲜复跑）、内存（本次外部基准 `peak_rss_mb` 列 + D03 §6 历史）。

## 6. 能力差异表（原版 ↔ 轻量版，逐项标记）

标记口径（D09-01 README）：**保留**（对照证明不变）、**差异**（有数据的行为变化）、**缺失**（本构建没有）、**原有限制**（上游/既有约束）、**未测**（本次未运行）。

| # | 能力项 | 原版参照 | 轻量版/整合基线现状 | 标记 | 证据 |
| --- | --- | --- | --- | --- | --- |
| 1 | 注册命令面 | D00-01：769 命令（273 enabled/496 disabled、647 带参数）@ `74c67fe` | **769** 命令（enabled **273**/disabled **496**、带 `params` **647**）——四项计数与基线完全一致；CLI 回归套件（`cli` 44 + `qa_template` 14 + D03-05 公共面 8）新鲜复跑通过；`legacy_commands_keep_working` 钉住 `sdk.edit`/`render-frame`/`set --time-base layer\|comp` | 保留（命令面零变化） | D03-01 §7；本次 §3.2 + §4 |
| 2 | 确定性 CPU 渲染逐帧平价 | D00-01 帧 0 PNG：427 773 B、sha256 `f6256290…fc3d`，冷/热两次逐字节一致 | sha256 `f6256290…fc3d`、427 773 B——**与基线逐字节一致**；A09 九例矩阵证明增量失效与清缓存全算逐帧逐字节一致 | 保留 | 本次 §3.2；D03 §4 |
| 3 | 属性与关键帧（值、插值、缓动、切线、静音、标签、±1 tick 边界、通道掩码） | 引擎既有语义（S03） | S02/S03 测试新鲜复跑；区间修饰保留原键与元数据、只生效一次 | 保留 | D01 §5；本次 §4 |
| 4 | 表达式 | 表达式宿主求值；缺失/失败如实报错 | S06 重开重放新鲜复跑；A09 case6（Reader 读 Driver 缩放）增量平价 | 保留（原有限制：表达式宿主缺失时快照如实报错，不冒充精确修改） | D01 §5、D03 §4 |
| 5 | 文件引用与目录约束 | confine/输出保护（上游） | D00-04 金丝雀零越权、D04 相对媒体路径、A08 403 拒绝新鲜复跑 | 保留 | D00-04、D02 §4、D04 §2 |
| 6 | 音频与输出设置 | A01 契约：48 kHz/16 bit/立体声/384 000 采样每声道、三标记 | `a01_markers.wav` sha256 `c70490a4…06c7d`/1 536 044 B 与 D01-07 §3 一致；host A01 导出生命周期 + 无音轨对照 + 三负控制新鲜复跑（4 测试全 PASS，含 37.3 s 真实解码腿）；D04 整片 `audio_mix.wav` 同基线校验（引用） | 保留 | D01 §4；本次 §4/§5.1 |
| 7 | 特效注册表与效果参数 | 上游引擎（ROADMAP：效果参数区间、占位映射等） | `effectcraft-engine` 全套件（含效果测试）新鲜复跑通过；轻量树不含 UI 特效面板（设计决策） | 保留（套件口径）；对原版 App 的逐帧保真语料对照＝未测（D00-01 只建双光环基线，保真语料归后续 G1/M6） | 本次 §4；ROADMAP |
| 8 | GPU 渲染 | 上游 GPU 路径（eframe/wgpu） | 本机无 GPU 平价运行；`CapabilityTable` 如实报告 `GpuRender` 状态；CPU 路径为全部测速与逐帧比对的基线 | 未测 | D01 §8；本次 §7 |
| 9 | FC 剪辑联动（可选组件） | FilmCraft 锁版 `e7345f6e` 工作进程 | 不在 cli/viewer/engine 默认树（本次 §2 命中 0）；73/73 @ `f0495c8fe`（引用，未重跑）；两种启动模式 D00-04 | 保留（可选、隔离） | D04、D00-04；本次 §2/§4 |
| 10 | 无头 SDK 类型化操作（区间修饰、成组写键、单次事务、回执幂等、类型化拒绝） | 不存在（新能力） | S02–S05 新鲜复跑；写键加速比与线路开销见 §5 | 新增（additive） | D01、D03-01；本次 §5 |
| 11 | MCP/CLI 适配（S09） | 旧命令兼容入口 | 适配新鲜复跑；关闭适配器后 SDK 独立可用；桥接无 SDK 通道时显式拒绝、绝不静默回退 | 保留 | D03-01 §7 |
| 12 | Viewer 回环服务 + wasm 页面 | 原版 `effectcraft-web`（451 唯一 crate、含 egui/eframe） | 轻量 `effectcraft-viewer-web`（241 唯一 crate、UI 工具链 0；785 467 B / 767.06 KiB，与 D02 逐字节同尺寸）；A02/A03/A08 服务端腿新鲜复跑 | 新增（additive）；真实浏览器驱动＝未测 | D02；本次 §2/§3.1 |
| 13 | 窗口化桌面原版 | `effectcraft`（631 唯一 crate、egui/eframe/winit/rfd/cpal 在树） | 本任务未构建、未运行桌面 App（Linux 无显示环境）；树结构已测 | 未测（树对照已给出） | 本次 §2 |
| 14 | Windows 原生 | D09-01 README 要求 Windows 腿 | 本机无 Windows；`windows-d00-baseline.ps1` 在 kinelume-web 库中待运行 | 未测 | 本次 §7 |
| 15 | Harness 技能框架 / commerce 权益数据（新 crate） | 不存在 | `effectcraft-harness` 86 测试、`effectcraft-commerce` 套件新鲜复跑（§4）；均不在默认树 | 新增（additive、隔离） | D05、D06-01；本次 §2/§4 |
| 16 | 原有限制（沿袭登记，非本次引入） | — | `resolve_layer` 序号回退在 SDK 类型化路径被禁止；`group_at` 单组形状按包围区域命中（D02 §6）；辉光扩散端到端未验；运动模糊为单层代表性覆盖；ffprobe 缺失机器上解码腿自动注明跳过；无导出编码器时如实 `InsufficientResources`；嵌套实例 `TimeRemap` 报 `UnsupportedMapping` | 原有限制 | D01 §8、D02 §6、D03 §5 |
| 17 | 轻量版缺失面（设计决策） | 原版含时间线编辑器、曲线面板、工作区、启动器、更新界面 | 轻量目标按 [Viewer §1 产品边界](../../agent-viewer.zh-CN.md) 移出上述面板，保留播放/审阅/选择/精确干预；原编辑器保留在工作区作对照 | 缺失（by design） | agent-viewer §1 |

## 7. 显式未测 / 阻断项（Rule 15，任何一项都不得当作已验证）

| 项目 | 状态 | 原因与归属 |
| --- | --- | --- |
| Windows 原生回归（D09-01 README 要求的 Windows 腿） | **未测** | 本机为无显示 Linux；`kinelume-web/scripts/windows-d00-baseline.ps1` 已备好待操作者运行 |
| 硬件 GPU 平价（CPU/GPU 逐帧对照、GPU 或有损路径容差表） | **未测** | 本机无可用 GPU 渲染验收路径；`CapabilityTable` 如实报告 `GpuRender` 状态；归 D09-02/操作者 |
| 真实浏览器交互驱动（A02 浏览器侧窗腿、wasm 页面 harness） | **未测** | 与 D02/D03 记录同口径：页面以可移植视图模型的原生测试覆盖 + `.wasm` 构建/体积度量，未经真实浏览器驱动 |
| Creem 生产结账 | **未测（阻断）** | 生产 `kinelume.dev` 503 关闭中；需生产密钥与真实结账测试（操作者，见 [RELEASE-READINESS](RELEASE-READINESS.md)） |
| 真实 Runpod GPU 满额成本（D09-02） | **阻断** | staging 目录 `runpod.configured=false`（`configured_pending_credentials`，待 `RUNPOD_API_KEY`）；D09-02 未运行 |
| 法域合规 / 运维切换（D09-04、D09-05） | **阻断** | 权属/legal/监控签认属操作者；`SITE_CLOSED=true` 保持；D09-05 发布裁决未做出 |
| `effectcraft-web` 原版完整 WASM 包体构建 | 未测 | 不在本任务构建范围；依赖树对照（§2）已给出结构差异 |
| B3 中继实机负载、D07 真实远程创作 | 未测 | `relay-staging.kinelume.dev` 存在（`/` 返回 404，路由级验证脚本 `verify-b3-relay.mjs` 未运行）；归操作者 |

## 8. 结论与局限（Rule 15）

**结论（仅就 Linux headless 腿）**：

1. 整合基线 `bd6541d49` 上七项构建/架构门禁全部新鲜通过；依赖树证明 UI 工具链与可选组件（filmcraft/commerce/harness）互不进入无头默认路径，`ecolor`/`emath` 为既有 craft-theme 路径。
2. 原版 CLI 对照：命令面 769（与基线 769 四项计数完全一致）、帧 0 确定性渲染与基线逐字节一致（sha256 `f6256290…fc3d`、427 773 B）、viewer-web WASM 767.06 KiB（与 D02 同尺寸）。
3. 整合测试套件 11 crate **2086/2086 通过、0 失败、0 跳过**（§4 逐 crate 表；A01 族 4 测试含真实解码腿新鲜复跑）；`effectcraft-filmcraft` 73/73 引用 `f0495c8fe`（crate 零变更，未重跑）。
4. `--release` 规模测速在含背景负载的机器上复现历史量级结论：类型化 SDK 写键对旧入口 ≈ 1/8 加速、外部线路开销集中于序列化与像素传输、区间乘法与 N 无关（§5.1–5.3）。
5. 能力差异表（§6）17 行逐项标记；D09-01 README 要求的 M6 发布前报告（能力差异表 + 性能表）在 Linux 腿交付。

**局限（任何一条都限制上述结论的适用范围）**：

- 本次测量机器**非独占**（QEMU 虚拟机占用约 8 vCPU/12 GiB，load ≈ 8.4–9.9）：速率数字含背景噪声，只用于量级结论；与历史独占数字不做逐毫秒比较。
- **Windows 原生、硬件 GPU 平价、真实浏览器交互驱动、Creem 生产结账、Runpod 满额计费（D09-02）、D09-04/05 法域与发布裁决全部未测/阻断**（§7 逐项列出）——本记录不构成四档商业首发的发布许可。
- `effectcraft-filmcraft` 测试按任务约束未重跑，73/73 结论依赖 `f0495c8fe` 的新鲜记录 + 本基线 crate 零变更 + 其依赖 crate 零变更（§4 论证）。
- 特效保真对原版 App 的逐帧语料对照不在本记录范围（§6 行 7）；丢帧/慢端播放速率保持未测（D02 §6 口径）。
- 冷测 `startup_ms` 含一次性系统内存读取与 720 帧工程装载；`first_frame_ms` 为编辑后第 60 帧 1920×1080 全分辨率 CPU 渲染（无 GPU）。

## 9. 复现

```sh
# 门禁
cargo fmt --all -- --check
CARGO_BUILD_JOBS=8 cargo xtask layers && CARGO_BUILD_JOBS=8 cargo xtask lock-patches \
  && CARGO_BUILD_JOBS=8 cargo xtask test-binaries && CARGO_BUILD_JOBS=8 cargo xtask assets \
  && CARGO_BUILD_JOBS=8 cargo xtask pdf-deps && CARGO_BUILD_JOBS=8 cargo xtask wasm
# 依赖树
cargo tree --locked -p effectcraft-cli -e normal        # 及其余 6 个轻量 crate；-i ecolor / -i filmcraft-media 反转路径
# 包体与 CLI 对照
CARGO_BUILD_JOBS=8 cargo build --locked --release -p effectcraft-cli
CARGO_BUILD_JOBS=8 cargo build --locked --release --target wasm32-unknown-unknown -p effectcraft-viewer-web
./target/release/effectcraft-cli commands --json
./target/release/effectcraft-cli render-frame --demo --frame 0 --out /tmp/d09_cli_baseline.png --json
# 测试与基准
EFFECTCRAFT_FFPROBE=/home/ctyun/.local/bin/ffprobe EFFECTCRAFT_FFMPEG=/home/ctyun/.local/bin/ffmpeg \
CARGO_BUILD_JOBS=8 cargo nextest run -p effectcraft-contracts -p effectcraft-project -p effectcraft-engine \
  -p effectcraft-host -p effectcraft-viewer -p effectcraft-viewer-web -p effectcraft-sdk-client \
  -p effectcraft-automation -p effectcraft-cli -p effectcraft-harness -p effectcraft-commerce
CARGO_BUILD_JOBS=8 cargo run --locked --release -p effectcraft-host --example d01_acceptance
CARGO_BUILD_JOBS=8 cargo run --locked --release -p effectcraft-sdk-client --example d03_external_bench
```