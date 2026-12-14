# D00-01 基线与 D01-07 原生验收记录

[开发总索引](README.md) · [D01 任务包](D01-native-sdk/README.md#d01-07) · [验收索引](../ACCEPTANCE.md)

本记录留存 D00-01（可复现基线夹具）与 D01-07（S01–S06、A01 原生验收与 SDK 规模对照）在本机的实际观测输出。所有数字均为实测，未运行项如实注明（AGENTS.md Rule 15）。

## 0. 环境与代码基线

- 代码基线（本文档提交前 HEAD）：`74c67fe4f31363b427197a301fd1876632f7689a`，分支 `feat/d01-native-sdk`；Wave 2E 代码与本记录随同一提交进入仓库（提交号见 `git log`）
- Rust：rustc 1.100.1 (20ddd0171 2026-11-25)，cargo 1.100.1 (3acc79c0c 2026-11-05)
- 操作系统：Linux 6.14.0-37-generic x86_64 GNU/Linux
- CPU：Intel Xeon Processor (Skylake, IBRS)，16 核（`nproc`）；内存：31 GiB
- 外部解码工具：`/home/ctyun/.local/bin/ffmpeg`、`/home/ctyun/.local/bin/ffprobe`（FFmpeg N-128909-g604ef3784d-20261114）
- cargo-nextest 0.9.152 (26ebeda79 2026-11-13)

## 1. D00-01 生产依赖树与 UI 依赖检查

`cargo tree --locked -p effectcraft-cli -e normal`（实测 1507 行）：

- 唯一 crate@version 条目：**457**；其中 `effectcraft-*` 工作区 crate：**32**
- UI 工具链检查：`egui`、`eframe`、`winit`、`rfd`、`cpal`、`effectcraft-ui-egui` 全部 **absent**（0 行命中）
- `ecolor v0.37.0` / `emath v0.37.0` 仅经 `effectcraft-automation → craft-automation → craft-theme`（craft-libs 固定 rev，既有路径，D01-01 已记录）出现，非 UI 工具链、非本次引入
- 完整树输出（1507 行）为运行日志，不随仓库提交；上列计数可由该命令复现

## 2. D00-01 原版 CLI 基线

```sh
CARGO_BUILD_JOBS=8 cargo build --locked --release -p effectcraft-cli   # 实测 Finished `release` profile in 4m09s
./target/release/effectcraft-cli commands --json
./target/release/effectcraft-cli render-frame --demo --frame 0 --out /tmp/d01-baseline/baseline.png --json
```

- `commands --json`：**769** 个注册命令（无头默认 demo 会话中 273 个 enabled、496 个 disabled——多数命令需要图层/合成/选区上下文；647 个带参数声明）
- `render-frame --demo --frame 0` 第 1 次（冷）：**194.7 ms** → `{"comp":517,"height":1080,"ms":194.7,"path":"…","time":0.0,"width":1920}`
- 第 2 次（热）：**177.1 ms**，同尺寸
- 两次 PNG **字节一致**（427,773 字节，sha256 `f62562901c68d4e51b9d4f525c98d12af02cea7040a6a1c878f5ab309bd1fc3d`），核对后临时 PNG 已删除
- 无头装配路径（D01-01）：`crates/host/src/lib.rs` 的 `headless_session_with(HeadlessConfig)`；§5 全部经该路径，测试二进制不链接 UI、CLI 或 MCP

## 3. D00-01 确定性夹具（可复现生成）

生成代码：`crates/host/src/fixtures.rs`（公开模块）。`tests/it/d01_acceptance.rs` 与 `examples/d01_acceptance.rs` 调用同一组生成器——两处运行打印的哈希逐字节一致（本记录两处来源的哈希相同，见 §3 表与 §6）。

| 夹具 | sha256（`.ecproj` JSON / WAV 字节） | 字节数 |
| --- | --- | ---: |
| `halo_240_no_audio` | `7f4435b1670d585038501fdc4b03c73b0c7e3e01bbeca90d9114180c6bf806c2` | 78,882 |
| `halo_240_a01_audio` | `c669c351ca8e8113b1b27bd3ed321cab494db20cc25f89f85ec4f0106b785403` | 96,013 |
| `bench_720` | `4ade9d5f8668937d3d698d63359867a3dc394cf9649629c7ede3866745d50232` | 94,551 |
| `a01_markers.wav` | `c70490a4808d82ed82c7266c5ee890ceaf0889369295ce8dece6039260706c7d` | 1,536,044 |

结构（均为测试断言的实测属性）：1920×1080、30 fps、240 帧（`FrameRate::FPS_30.tick_of(240)`）：

- 背景实底层覆盖全帧 `[0,240)`；前景遮挡条 1920×400 位于栈顶，第 126 帧遮住两环底部而顶部 630 px 不被遮
- 两个同名 `"Halo"` 图层（LayerId **53** 与 **76**，distinct）：Halo A 带非零图层偏移（`start_time = tick_of(30)`）、4 键缩放曲线（Z 分量变化，验证通道掩码）与 6 键跟手位置轨迹；Halo B 带 2 键缩放曲线（帧 30/200）与静态位置
- 第 126 帧两环局部重叠（实测矩形 A `(771.8, 186.8, 1275.8, 700.4)`、B `(906.9, 236.9, 1393.1, 723.1)`，重叠 368.9×463.5 px，互不包含）
- 固定 sRGB（`working_space = output_space = Some(Srgb)`）；固定颜色常量；**无随机源**（全部值为字面量，即最强形式的固定种子）；无素材/字体依赖（仅实底层与 WAV）
- 音频变体：`a01_markers.wav` 以相对路径存储（随 `.ecproj` 同目录解析，`file.open` 实测解析为绝对路径且 `missing=false`），作为仅音频素材层（`switches.video=false`）——第 126 帧像素与无音轨变体逐位一致（测试断言）
- `bench_720`：由无音轨 240 帧副本派生，全部图层 `out_point` 延长至 720 帧（键控尾部保持末值），另加 640×360 "Bench Test" 层：全长可见、无父级、无表达式、无偏移、`stretch=100`、Scale `(100,100,100)`、0 键

复现命令（打印上表全部哈希并断言结构）：

```sh
EFFECTCRAFT_FFPROBE=/home/ctyun/.local/bin/ffprobe EFFECTCRAFT_FFMPEG=/home/ctyun/.local/bin/ffmpeg \
  cargo nextest run -p effectcraft-host -E 'test(d01_acceptance)' --nocapture
cargo run --release --locked -p effectcraft-host --example d01_acceptance
```

## 4. A01 音画基线：生成、导出与解码

WAV 契约（`effectcraft_contracts::samples::AUDIO_BASELINE`，`fixtures.rs` 直接引用同一常量）：48 kHz、16 位有符号整数、立体声、每声道 384,000 采样（每 30 fps 视频帧 1,600 采样、8.0 s）；三个标记——帧 30 左 `[48000,48480)`、帧 126 右 `[201600,202080)`、帧 210 左 `[336000,336480)`——各 480 采样：前 240 个 +8192、后 240 个 −8192，仅写指定声道，其余全零；无淡变、无增益、无重采样。

严格校验器 `verify_a01_wav` / `verify_a01_pcm`：精确采样数（768,000 交织采样 = 384,000×2）、标记外全零、+8192/−8192 精确值与左右声道极性、RIFF/fmt/data 结构。

**反例（三个负控制全部被检出，实际错误消息为运行输出）：**

| 反例 | 校验器实测拒绝消息 |
| --- | --- |
| 缺标记（帧 126 右标记置零） | `sample 403201 (channel right, per-channel sample 201600 = comp frame 126): expected 8192, found 0` |
| 左右互换（全track声道交换） | `sample 96000 (channel left, per-channel sample 48000 = comp frame 30): expected 8192, found 0` |
| 整体漂移一帧（1600 采样/声道，前补静音、去尾） | `sample 96000 (channel left, per-channel sample 48000 = comp frame 30): expected 8192, found 0` |

附加文件级反例（WAV 缺标记、采样数截短）同样被拒。

**导出**（`effectcraft-export`，`OutputFormat::Uncompressed` MOV，48 kHz 16-bit 立体声 PCM；无音轨变体 `AudioOutput::Off`）生命周期（测试 `d01_07_s06_and_a01_export_lifecycle_decodes_to_the_exact_pcm`，实测通过，22.2 s）：

修改前导出 → SDK 编辑（`[120,180)` XY × 1.2 于首个 Halo 缩放，一次事务、零旧命令分发）→ 修改后导出 → `.ecproj` 保存+重开 → 重开后导出。实测（记录运行）：

- 音频影片：`EXPORT record_audio.mov: frames=240 1920x1080 audio=true bytes=1494529178 seconds=3.50 in 3.50s`
- `ffprobe -count_packets`（音频影片，关键实测字段）：
  - 视频流：`codec_name=rawvideo`、`pix_fmt=rgb24`、`width=1920`、`height=1080`、`avg_frame_rate=30/1`、`duration_ts=240`、`duration=8.000000`、`nb_frames=240`、`nb_read_packets=240`
  - 音频流：`codec_name=pcm_s16le`、`sample_fmt=s16`、`sample_rate=48000`、`channels=2`、`bits_per_sample=16`、`initial_padding=0`、`time_base=1/48000`、`duration_ts=384000`、`duration=8.000000`、`bit_rate=1536000`
  - 格式：`format_name=mov,mp4,…`（QuickTime/MOV，`major_brand=qt`）、`duration=8.000000`、`size=1494529178`、`nb_streams=2`
- `ffmpeg -map 0:a:0 -f s16le -acodec copy` 解码：**1,536,000 字节**（= 384,000×2×2），逐采样等于 A01 轨道（768,000 采样全验）；标记实测解码值 `[8192, 8192, -8192, -8192]`（首/第239/第240/末采样），另一声道起点为 0
- Rust reader 双通道验证：`effectcraft_media::probe`（1920×1080、8.0 s、30 fps、has_audio）+ `MediaPool::audio_samples` 解码后逐采样等于 A01（±8192 精确）
- **无音轨对照**：`EXPORT record_no_audio.mov: frames=240 1920x1080 audio=false bytes=1492992636`；`ffprobe` 实测 `audio streams: 0`、视频 `240 packets avg_frame_rate=30/1`——未凭空增加音轨
- 三部音频影片（修改前/后/重开后）解码 PCM 均逐采样等于 A01（缩放编辑不触碰音频）
- S06：重开后第 126/30 帧渲染**逐位一致**；修饰符只生效一次（effective = keyed × 1.2，非 ×1.44）；4 键缩放曲线与修饰符（XY、1.2、comp tick 边界 `[tick_of(120), tick_of(180))`）经 `.ecproj` 往返完整保留

## 5. S01–S06 验收（`crates/host/tests/it/d01_acceptance.rs`，9 测试全部通过）

全部经 `effectcraft_host::headless_session_with`（无 UI、无 CLI、无 MCP——测试二进制不链接任何之一）。下表的耗时为 §7 全量 nextest 运行中的实测值：

| 测试 | 覆盖 | 结果（全量运行） |
| --- | --- | --- |
| `d00_01_dual_halo_fixture_is_deterministic_and_complete` | D00-01 夹具确定性+结构+第126帧重叠+音频变体 | PASS 0.112s |
| `a01_wav_generator_matches_the_contract_and_verifies_sample_exact` | A01 WAV 生成=契约、校验器接受、逐采样 | PASS 0.311s |
| `a01_negative_controls_are_refused_by_the_verifier` | 缺标记/左右互换/一帧漂移 反例 | PASS 0.406s |
| `d01_07_s01_headless_capabilities_are_reported_truthfully` | S01 `CapabilityTable`+`CapabilityStatus` | PASS 1.143s |
| `d01_07_s02_undo_depth_eight_interval_multiply_round_trip` | S02-A/S03：撤销深度 8、`[120,180)` XY×1.2 | PASS 0.188s |
| `d01_07_s02_undo_depth_eight_grouped_write_keys_round_trip` | S02-B/S03：60 键成组写入 | PASS 0.044s |
| `d01_07_s06_and_a01_export_lifecycle_decodes_to_the_exact_pcm` | S06+A01 导出生命周期+双通道解码 | PASS 22.216s |
| `d01_07_a01_no_audio_export_carries_no_track` | A01 无音轨对照 | PASS 12.295s |
| `d00_01_bench_720_fixture_is_deterministic_and_well_formed` | 720 帧性能副本结构 | PASS 0.093s |

S01（能力报告）：最小装配 6 项能力全部 `Disabled` 且各带原因，无头会话仍可渲染；完整装配下编译期能力（media/expr/script/export）`Enabled`，机器相关能力（wasm_plugins/external_helpers）`Enabled` 或 `Missing` 带原因；SDK `CapabilityTable`：BatchRead/Preview/Apply/Undo/IntervalModifier/GroupedKeys 可用，Expressions/FinalExport/GpuRender 如实反映会话装配，其余（TimeRemap/FrameDelivery/Picking/SelectionRefs/CodeMode/McpAdapter/CliAdapter/FcWorker/Commercial）不可用且各带原因。

S02 两种 60 帧操作各自证明（撤销深度 `prefs.general.undo_levels = 8`）：

- 一次计划提交（带 request id 的回执 `Applied`、`before/after` 版本）、一次原生写事务（版本 +1、历史 +1 标签 "SDK Edit"、`ProjectChanged` 恰 1 个）、`session.journal.is_empty()`（零旧命令分发——夹具经 `replace_project` 装载，全程无命令字符串）
- 240 帧逐帧探针（经 SDK `snapshot_property` 公共面）：乘法——区间内 effective = keyed × 1.2（XY），区间外 = keyed，Z 全程不变；写键——62 键分段线性曲线（含首键前/末键后保持）
- ±1 tick 边界：`tick_of(120)−1` 保持原值、`tick_of(120)` 与 `tick_of(180)−1` 带系数、`tick_of(180)` 保持原值（写键操作同理验证 60/119/120 边界及 `tick_of(60)−1`）
- 选中段外键保留：播放头置于 120、选中段外键后执行乘法，原始键的时间/值/插值/静音/标签/游走逐项不变；写键操作保留帧 30/200 两个既有键的值与元数据（62 键回读）
- 撤销一次完整复原修改前状态（修饰符移除/键数复原/240 帧回到 keyed），重做一次完整恢复修改后状态

S03（静态/负缩放/零/隐藏 Z/缓动/保持/静音键的引擎级语义）由引擎既有测试覆盖；本记录的夹具以变化 Z 分量的缩放曲线与线性键验证了区间修饰的通道掩码与键元数据保留。S04/S05（错误目标、重复时间、末项失败、空操作、争写、丢响应重试、同号异参、越权读写）由引擎既有测试证明并随 §7 全量 nextest 通过：`crates/engine/src/tests/sdk.rs`（S02–S05 形态、`WrongEpoch`/`StalePlan`/`RequestConflict`/no-op 保留重做分支）、`crates/engine/src/cmd/sdk.rs` 测试（同号重试/异号拒绝/基线拒绝/撤销后重试不重做）、`crates/engine/src/tests/confine.rs`（S05 权限与目录限制）。

## 6. SDK 规模对照（docs/native-sdk.zh-CN.md#sdk-benchmark，--release 实测）

运行（独占机器，无并发负载）：

```sh
CARGO_BUILD_JOBS=8 cargo run --release --locked -p effectcraft-host --example d01_acceptance
```

固定输入：`bench_720` 夹具（§3）；N ∈ {1, 60, 600}；写键组为共享契约样例 `benchmark_keys`（图层 tick `(60+i) × 8 467 200 000`、值 `(101+i%7, 102+i%5, 100)`）；区间组自同一无键快照起 `[60, 60+N)` XY × 1.2。每组：热测 3 次预热 + 20 次测量（每次重置快照 + 新 request id）；冷测 20 次全新子进程（分别测 startup/commit/first_frame）；百分位取升序第 `ceil(p × 样本数)` 项（从 1 起）。

**正确性（先于测速，全部通过；三个入口写键逐键一致、720 帧逐帧一致）：**

```
  write-keys    prop.addKey N=1   OK (1 keys, 720 frames, edits in 0.7 ms)
  write-keys   engine.batch N=1   OK (1 keys, 720 frames, edits in 0.1 ms)
  write-keys sdk.write_keys N=1   OK (1 keys, 720 frames, edits in 0.1 ms, 1 history step, 0 journal entries)
  interval multiply  N=1   OK (inside (120,120,100)%, outside (100,100,100)%, 0 keys, ±1-tick, 0.0 ms)
  write-keys    prop.addKey N=60  OK (60 keys, 720 frames, edits in 1.9 ms)
  write-keys   engine.batch N=60  OK (60 keys, 720 frames, edits in 1.4 ms)
  write-keys sdk.write_keys N=60  OK (60 keys, 720 frames, edits in 0.4 ms, 1 history step, 0 journal entries)
  interval multiply  N=60  OK (inside (120,120,100)%, outside (100,100,100)%, 0 keys, ±1-tick, 0.0 ms)
  write-keys    prop.addKey N=600 OK (600 keys, 720 frames, edits in 22.6 ms)
  write-keys   engine.batch N=600 OK (600 keys, 720 frames, edits in 23.8 ms)
  write-keys sdk.write_keys N=600 OK (600 keys, 720 frames, edits in 2.3 ms, 1 history step, 0 journal entries)
  interval multiply  N=600 OK (inside (120,120,100)%, outside (100,100,100)%, 0 keys, ±1-tick, 0.0 ms)
```

**热测（warm，ms，20 样本 + 3 预热，0 失败）：**

```
warm     prop.addKey N=1   p50=    0.012 ms  p95=    0.013 ms  p99=    0.027 ms  (20 samples, 3 warmups, 0 failures)
warm     prop.addKey N=60  p50=    0.830 ms  p95=    2.229 ms  p99=    2.310 ms  (20 samples, 3 warmups, 0 failures)
warm     prop.addKey N=600 p50=   18.820 ms  p95=   24.617 ms  p99=   26.218 ms  (20 samples, 3 warmups, 0 failures)
warm    engine.batch N=1   p50=    0.022 ms  p95=    0.063 ms  p99=    1.271 ms  (20 samples, 3 warmups, 0 failures)
warm    engine.batch N=60  p50=    0.877 ms  p95=    1.411 ms  p99=    4.199 ms  (20 samples, 3 warmups, 0 failures)
warm    engine.batch N=600 p50=   20.571 ms  p95=   24.294 ms  p99=   24.501 ms  (20 samples, 3 warmups, 0 failures)
warm  sdk.write_keys N=1   p50=    0.017 ms  p95=    0.027 ms  p99=    0.034 ms  (20 samples, 3 warmups, 0 failures)
warm  sdk.write_keys N=60  p50=    0.458 ms  p95=    0.554 ms  p99=    0.657 ms  (20 samples, 3 warmups, 0 failures)
warm  sdk.write_keys N=600 p50=    2.274 ms  p95=    2.887 ms  p99=    3.256 ms  (20 samples, 3 warmups, 0 failures)
warm    sdk.multiply N=1   p50=    0.038 ms  p95=    0.068 ms  p99=    0.072 ms  (20 samples, 3 warmups, 0 failures)
warm    sdk.multiply N=60  p50=    0.021 ms  p95=    0.039 ms  p99=    0.040 ms  (20 samples, 3 warmups, 0 failures)
warm    sdk.multiply N=600 p50=    0.031 ms  p95=    0.046 ms  p99=    0.061 ms  (20 samples, 3 warmups, 0 failures)
```

**冷测（cold，ms，20 个全新子进程，0 失败 0 超时）：**

```
cold     prop.addKey N=1   startup p50/p95/p99 = 1.805/2.639/2.829 ms | commit = 0.897/1.292/1.505 ms | first frame = 117.046/134.109/135.116 ms | (20 samples, 0 failures, 0 timeouts)
cold     prop.addKey N=60  startup p50/p95/p99 = 1.700/2.310/2.491 ms | commit = 3.228/4.371/4.447 ms | first frame = 116.532/139.784/140.632 ms | (20 samples, 0 failures, 0 timeouts)
cold     prop.addKey N=600 startup p50/p95/p99 = 1.701/2.575/2.589 ms | commit = 46.376/59.418/64.468 ms | first frame = 122.168/134.828/135.797 ms | (20 samples, 0 failures, 0 timeouts)
cold    engine.batch N=1   startup p50/p95/p99 = 1.550/2.295/2.941 ms | commit = 0.926/1.162/1.323 ms | first frame = 128.690/143.538/160.022 ms | (20 samples, 0 failures, 0 timeouts)
cold    engine.batch N=60  startup p50/p95/p99 = 1.809/2.725/4.189 ms | commit = 3.754/5.020/10.805 ms | first frame = 127.759/144.880/148.161 ms | (20 samples, 0 failures, 0 timeouts)
cold    engine.batch N=600 startup p50/p95/p99 = 1.659/2.111/2.213 ms | commit = 48.976/57.274/63.308 ms | first frame = 122.148/138.728/142.530 ms | (20 samples, 0 failures, 0 timeouts)
cold  sdk.write_keys N=1   startup p50/p95/p99 = 1.818/3.452/7.442 ms | commit = 0.260/0.327/0.414 ms | first frame = 130.555/137.300/147.366 ms | (20 samples, 0 failures, 0 timeouts)
cold  sdk.write_keys N=60  startup p50/p95/p99 = 1.598/2.307/2.386 ms | commit = 0.686/1.029/1.291 ms | first frame = 116.687/139.239/141.767 ms | (20 samples, 0 failures, 0 timeouts)
cold  sdk.write_keys N=600 startup p50/p95/p99 = 1.715/2.452/2.536 ms | commit = 4.910/6.160/6.836 ms | first frame = 114.700/130.180/138.117 ms | (20 samples, 0 failures, 0 timeouts)
cold    sdk.multiply N=1   startup p50/p95/p99 = 1.689/2.571/3.331 ms | commit = 0.164/0.222/0.232 ms | first frame = 118.702/132.532/132.922 ms | (20 samples, 0 failures, 0 timeouts)
cold    sdk.multiply N=60  startup p50/p95/p99 = 1.678/2.610/2.705 ms | commit = 0.180/0.209/0.210 ms | first frame = 117.517/129.333/134.375 ms | (20 samples, 0 failures, 0 timeouts)
cold    sdk.multiply N=600 startup p50/p95/p99 = 1.818/2.470/2.905 ms | commit = 0.190/0.264/1.499 ms | first frame = 116.556/129.093/131.719 ms | (20 samples, 0 failures, 0 timeouts)
```

要点（实测）：

- N=600 写键热测 p50：类型化 SDK **2.274 ms**，`prop.addKey` 逐条 **18.820 ms**，`engine.batch` **20.571 ms**——SDK 约为旧入口的 1/8；冷测 commit p50：SDK **4.910 ms**，逐条 **46.376 ms**，批量 **48.976 ms**（旧入口每键一次工程克隆+历史步骤，SDK 一次原生事务）
- 区间乘法（仅类型化 SDK，单独报告）：commit p50 0.164/0.180/0.190 ms（N=1/60/600），与 N 无关（一个持久化修饰符）
- 冷测 startup p50 约 1.55–1.82 ms（进程启动→`headless_session()`+720 帧工程装载）；first_frame（编辑后第 60 帧、1920×1080 全分辨率 CPU 渲染）p50 约 114.7–130.6 ms
- SDK 写键提交：1 次历史步骤、0 条旧命令日志（正确性阶段断言）；`engine.batch`/`prop.addKey` 逐键分发并各自记日志（兼容对照，非等价实现）
- **区间乘法的旧入口说明**：`prop.addKey`/`engine.batch` 无法原生执行区间修饰——逐帧 `prop.set`/批量改写会把区间烘焙进键曲线、破坏原键与插值，S03 与 docs/native-sdk.zh-CN.md §3 A 明确禁止，故不计入等价测速，仅按类型化 SDK 单独报告

**原始样本（JSON，240 个热测 + 720 个冷测样本，0 失败 0 超时）：**

```json
{"cold":[{"commit_ms":[0.697,0.715,0.77,0.804,0.809,0.829,0.836,0.884,0.892,0.897,0.952,0.953,0.957,0.966,1.046,1.066,1.083,1.112,1.292,1.505],"commit_p50_ms":0.897,"commit_p95_ms":1.292,"commit_p99_ms":1.505,"entry":"prop.addKey","failures":0,"first_frame_ms":[107.922,108.219,110.782,111.371,111.711,112.365,112.968,114.519,116.068,117.046,118.119,119.154,119.308,121.417,122.407,122.996,123.881,124.739,134.109,135.116],"first_frame_p50_ms":117.046,"first_frame_p95_ms":134.109,"first_frame_p99_ms":135.116,"n":1,"samples":20,"startup_ms":[1.216,1.477,1.523,1.692,1.694,1.714,1.735,1.751,1.781,1.805,1.852,1.852,1.864,1.904,2.004,2.152,2.166,2.191,2.639,2.829],"startup_p50_ms":1.805,"startup_p95_ms":2.639,"startup_p99_ms":2.829,"timeouts":0},{"commit_ms":[2.608,2.611,2.763,2.828,2.916,2.932,3.054,3.061,3.181,3.228,3.255,3.399,3.482,3.507,3.573,3.589,3.659,3.78,4.371,4.447],"commit_p50_ms":3.228,"commit_p95_ms":4.371,"commit_p99_ms":4.447,"entry":"prop.addKey","failures":0,"first_frame_ms":[96.949,97.02,104.833,109.062,109.75,112.098,112.61,112.665,113.909,116.532,121.231,122.019,124.295,124.604,125.185,127.663,130.135,132.583,139.784,140.632],"first_frame_p50_ms":116.532,"first_frame_p95_ms":139.784,"first_frame_p99_ms":140.632,"n":60,"samples":20,"startup_ms":[1.112,1.228,1.311,1.345,1.362,1.464,1.505,1.505,1.581,1.7,1.752,1.861,1.903,1.981,1.989,2.047,2.052,2.072,2.31,2.491],"startup_p50_ms":1.7,"startup_p95_ms":2.31,"startup_p99_ms":2.491,"timeouts":0},{"commit_ms":[36.432,36.802,39.594,40.349,42.412,42.778,44.072,44.835,46.084,46.376,47.004,49.259,49.357,49.525,50.022,52.228,54.282,57.798,59.418,64.468],"commit_p50_ms":46.376,"commit_p95_ms":59.418,"commit_p99_ms":64.468,"entry":"prop.addKey","failures":0,"first_frame_ms":[101.725,108.491,112.736,113.551,114.694,119.889,120.716,121.361,121.387,122.168,123.341,123.673,125.072,125.15,126.367,127.404,131.503,134.798,134.828,135.797],"first_frame_p50_ms":122.168,"first_frame_p95_ms":134.828,"first_frame_p99_ms":135.797,"n":600,"samples":20,"startup_ms":[1.144,1.368,1.373,1.402,1.528,1.609,1.624,1.636,1.669,1.701,1.715,1.77,1.859,1.917,1.97,2.052,2.307,2.312,2.575,2.589],"startup_p50_ms":1.701,"startup_p95_ms":2.575,"startup_p99_ms":2.589,"timeouts":0},{"commit_ms":[0.654,0.669,0.731,0.745,0.774,0.805,0.815,0.817,0.875,0.926,0.926,0.938,0.947,0.951,1.013,1.032,1.073,1.153,1.162,1.323],"commit_p50_ms":0.926,"commit_p95_ms":1.162,"commit_p99_ms":1.323,"entry":"engine.batch","failures":0,"first_frame_ms":[105.695,117.294,117.89,118.667,119.487,123.803,125.512,125.789,126.384,128.69,128.845,130.475,130.759,131.513,132.273,134.622,138.514,143.39,143.538,160.022],"first_frame_p50_ms":128.69,"first_frame_p95_ms":143.538,"first_frame_p99_ms":160.022,"n":1,"samples":20,"startup_ms":[1.066,1.355,1.368,1.397,1.479,1.519,1.521,1.546,1.549,1.55,1.693,1.725,1.737,1.9,1.952,2.006,2.051,2.144,2.295,2.941],"startup_p50_ms":1.55,"startup_p95_ms":2.295,"startup_p99_ms":2.941,"timeouts":0},{"commit_ms":[2.554,2.956,3.011,3.015,3.026,3.098,3.102,3.235,3.309,3.754,3.903,3.997,4.08,4.211,4.376,4.917,4.998,5.005,5.02,10.805],"commit_p50_ms":3.754,"commit_p95_ms":5.02,"commit_p99_ms":10.805,"entry":"engine.batch","failures":0,"first_frame_ms":[110.42,110.898,112.275,116.287,116.774,119.637,120.583,121.983,124.686,127.759,129.743,129.821,132.029,132.408,132.412,133.783,135.483,135.484,144.88,148.161],"first_frame_p50_ms":127.759,"first_frame_p95_ms":144.88,"first_frame_p99_ms":148.161,"n":60,"samples":20,"startup_ms":[1.181,1.251,1.467,1.49,1.582,1.588,1.593,1.611,1.627,1.809,1.84,1.844,2.048,2.066,2.107,2.137,2.212,2.466,2.725,4.189],"startup_p50_ms":1.809,"startup_p95_ms":2.725,"startup_p99_ms":4.189,"timeouts":0},{"commit_ms":[39.561,41.133,41.137,41.955,43.739,43.766,44.954,47.169,48.772,48.976,49.81,50.0,50.28,54.48,55.546,55.862,56.677,57.228,57.274,63.308],"commit_p50_ms":48.976,"commit_p95_ms":57.274,"commit_p99_ms":63.308,"entry":"engine.batch","failures":0,"first_frame_ms":[106.842,108.564,111.866,113.126,113.607,113.679,115.543,116.94,120.915,122.148,122.271,122.601,122.92,125.858,127.757,133.214,133.628,137.21,138.728,142.53],"first_frame_p50_ms":122.148,"first_frame_p95_ms":138.728,"first_frame_p99_ms":142.53,"n":600,"samples":20,"startup_ms":[0.972,1.321,1.337,1.407,1.44,1.505,1.51,1.607,1.647,1.659,1.673,1.679,1.694,1.711,1.808,1.927,2.062,2.087,2.111,2.213],"startup_p50_ms":1.659,"startup_p95_ms":2.111,"startup_p99_ms":2.213,"timeouts":0},{"commit_ms":[0.155,0.182,0.209,0.214,0.216,0.218,0.222,0.239,0.252,0.26,0.261,0.261,0.266,0.267,0.272,0.277,0.301,0.303,0.327,0.414],"commit_p50_ms":0.26,"commit_p95_ms":0.327,"commit_p99_ms":0.414,"entry":"sdk.write_keys","failures":0,"first_frame_ms":[113.998,115.821,117.535,117.665,118.528,119.086,123.759,124.127,129.522,130.555,132.728,133.8,133.811,133.923,134.072,134.386,136.868,137.244,137.3,147.366],"first_frame_p50_ms":130.555,"first_frame_p95_ms":137.3,"first_frame_p99_ms":147.366,"n":1,"samples":20,"startup_ms":[1.351,1.39,1.395,1.535,1.542,1.566,1.648,1.661,1.669,1.818,1.842,1.858,2.006,2.086,2.124,2.124,2.235,2.404,3.452,7.442],"startup_p50_ms":1.818,"startup_p95_ms":3.452,"startup_p99_ms":7.442,"timeouts":0},{"commit_ms":[0.374,0.404,0.553,0.557,0.57,0.576,0.602,0.634,0.672,0.686,0.691,0.731,0.758,0.765,0.789,0.832,0.877,0.949,1.029,1.291],"commit_p50_ms":0.686,"commit_p95_ms":1.029,"commit_p99_ms":1.291,"entry":"sdk.write_keys","failures":0,"first_frame_ms":[104.995,107.206,107.474,107.847,110.086,112.031,114.426,115.847,115.876,116.687,116.772,120.415,120.949,122.829,125.577,129.032,136.716,136.833,139.239,141.767],"first_frame_p50_ms":116.687,"first_frame_p95_ms":139.239,"first_frame_p99_ms":141.767,"n":60,"samples":20,"startup_ms":[0.959,0.99,1.299,1.315,1.356,1.419,1.421,1.566,1.587,1.598,1.653,1.66,1.972,2.045,2.049,2.058,2.075,2.135,2.307,2.386],"startup_p50_ms":1.598,"startup_p95_ms":2.307,"startup_p99_ms":2.386,"timeouts":0},{"commit_ms":[2.834,3.812,3.82,3.993,4.049,4.352,4.446,4.449,4.533,4.91,4.913,5.303,5.326,5.362,5.414,5.645,6.032,6.095,6.16,6.836],"commit_p50_ms":4.91,"commit_p95_ms":6.16,"commit_p99_ms":6.836,"entry":"sdk.write_keys","failures":0,"first_frame_ms":[94.239,100.378,103.347,104.303,107.798,108.194,111.142,113.051,114.329,114.7,115.079,115.321,117.017,117.792,122.014,126.426,127.258,128.098,130.18,138.117],"first_frame_p50_ms":114.7,"first_frame_p95_ms":130.18,"first_frame_p99_ms":138.117,"n":600,"samples":20,"startup_ms":[1.059,1.376,1.498,1.525,1.574,1.581,1.598,1.603,1.619,1.715,1.778,1.78,1.859,1.9,1.91,1.987,2.013,2.14,2.452,2.536],"startup_p50_ms":1.715,"startup_p95_ms":2.452,"startup_p99_ms":2.536,"timeouts":0},{"commit_ms":[0.107,0.125,0.128,0.135,0.145,0.146,0.154,0.159,0.162,0.164,0.169,0.17,0.178,0.18,0.19,0.214,0.214,0.217,0.222,0.232],"commit_p50_ms":0.164,"commit_p95_ms":0.222,"commit_p99_ms":0.232,"entry":"sdk.multiply","failures":0,"first_frame_ms":[109.112,109.292,109.381,112.864,113.718,115.028,116.981,117.611,118.538,118.702,119.354,121.559,122.537,126.087,126.597,129.611,129.909,130.175,132.532,132.922],"first_frame_p50_ms":118.702,"first_frame_p95_ms":132.532,"first_frame_p99_ms":132.922,"n":1,"samples":20,"startup_ms":[1.165,1.202,1.36,1.372,1.462,1.481,1.56,1.588,1.64,1.689,1.782,1.788,1.9,1.904,1.92,1.968,1.974,2.025,2.571,3.331],"startup_p50_ms":1.689,"startup_p95_ms":2.571,"startup_p99_ms":3.331,"timeouts":0},{"commit_ms":[0.101,0.107,0.109,0.128,0.134,0.153,0.155,0.161,0.162,0.18,0.182,0.182,0.184,0.196,0.199,0.202,0.204,0.206,0.209,0.21],"commit_p50_ms":0.18,"commit_p95_ms":0.209,"commit_p99_ms":0.21,"entry":"sdk.multiply","failures":0,"first_frame_ms":[101.305,102.408,106.052,108.361,109.105,111.794,113.586,114.852,115.344,117.517,117.899,118.454,118.811,119.787,121.806,121.843,125.925,126.809,129.333,134.375],"first_frame_p50_ms":117.517,"first_frame_p95_ms":129.333,"first_frame_p99_ms":134.375,"n":60,"samples":20,"startup_ms":[1.009,1.306,1.311,1.315,1.383,1.448,1.45,1.462,1.617,1.678,1.736,1.776,1.835,2.022,2.07,2.151,2.211,2.337,2.61,2.705],"startup_p50_ms":1.678,"startup_p95_ms":2.61,"startup_p99_ms":2.705,"timeouts":0},{"commit_ms":[0.129,0.13,0.131,0.135,0.137,0.146,0.151,0.159,0.161,0.19,0.191,0.197,0.197,0.204,0.206,0.218,0.221,0.23,0.264,1.499],"commit_p50_ms":0.19,"commit_p95_ms":0.264,"commit_p99_ms":1.499,"entry":"sdk.multiply","failures":0,"first_frame_ms":[104.923,108.498,108.842,109.16,110.843,111.772,113.042,114.712,116.124,116.556,117.702,119.439,121.093,121.312,121.517,123.641,124.575,125.337,129.093,131.719],"first_frame_p50_ms":116.556,"first_frame_p95_ms":129.093,"first_frame_p99_ms":131.719,"n":600,"samples":20,"startup_ms":[1.077,1.217,1.316,1.42,1.561,1.616,1.66,1.735,1.769,1.818,1.85,1.88,1.968,2.044,2.067,2.198,2.305,2.338,2.47,2.905],"startup_p50_ms":1.818,"startup_p95_ms":2.47,"startup_p99_ms":2.905,"timeouts":0}],"fixtures":{"a01_markers_wav":{"bytes":1536044,"sha256":"c70490a4808d82ed82c7266c5ee890ceaf0889369295ce8dece6039260706c7d"},"bench_720":{"ecproj_bytes":94551,"sha256":"4ade9d5f8668937d3d698d63359867a3dc394cf9649629c7ede3866745d50232"},"halo_240_a01_audio":{"ecproj_bytes":96013,"sha256":"c669c351ca8e8113b1b27bd3ed321cab494db20cc25f89f85ec4f0106b785403"},"halo_240_no_audio":{"ecproj_bytes":78882,"sha256":"7f4435b1670d585038501fdc4b03c73b0c7e3e01bbeca90d9114180c6bf806c2"}},"warm":[{"entry":"prop.addKey","failures":0,"n":1,"p50_ms":0.012,"p95_ms":0.013,"p99_ms":0.027,"raw_ms":[0.013,0.013,0.013,0.013,0.013,0.012,0.027,0.012,0.012,0.012,0.012,0.012,0.012,0.012,0.012,0.012,0.012,0.012,0.012,0.012],"samples":20,"warmups":3},{"entry":"prop.addKey","failures":0,"n":60,"p50_ms":0.83,"p95_ms":2.229,"p99_ms":2.31,"raw_ms":[1.897,2.229,0.665,0.685,0.812,0.655,0.876,0.778,0.696,0.795,1.22,1.312,1.315,0.83,1.084,2.31,0.7,1.036,0.849,0.806],"samples":20,"warmups":3},{"entry":"prop.addKey","failures":0,"n":600,"p50_ms":18.82,"p95_ms":24.617,"p99_ms":26.218,"raw_ms":[19.724,24.617,17.478,17.781,17.736,18.395,24.317,16.361,16.799,15.397,17.813,17.507,19.05,19.274,19.724,18.82,19.317,26.218,19.561,19.502],"samples":20,"warmups":3},{"entry":"engine.batch","failures":0,"n":1,"p50_ms":0.022,"p95_ms":0.063,"p99_ms":1.271,"raw_ms":[0.043,0.063,0.036,0.031,0.026,0.023,0.022,0.022,0.023,0.021,0.021,0.02,0.021,0.021,0.021,0.02,0.021,1.271,0.045,0.025],"samples":20,"warmups":3},{"entry":"engine.batch","failures":0,"n":60,"p50_ms":0.877,"p95_ms":1.411,"p99_ms":4.199,"raw_ms":[4.199,1.411,0.968,0.985,0.852,0.914,0.806,0.934,0.806,0.804,0.79,0.902,0.803,0.785,0.802,0.795,0.881,0.877,1.069,0.896],"samples":20,"warmups":3},{"entry":"engine.batch","failures":0,"n":600,"p50_ms":20.571,"p95_ms":24.294,"p99_ms":24.501,"raw_ms":[23.276,24.294,20.0,23.764,24.501,22.313,21.486,19.956,20.89,20.571,20.556,19.799,20.463,19.19,19.136,18.464,20.08,23.442,22.516,20.756],"samples":20,"warmups":3},{"entry":"sdk.write_keys","failures":0,"n":1,"p50_ms":0.017,"p95_ms":0.027,"p99_ms":0.034,"raw_ms":[0.027,0.021,0.018,0.017,0.027,0.018,0.017,0.017,0.017,0.017,0.034,0.017,0.019,0.022,0.017,0.016,0.016,0.017,0.017,0.017],"samples":20,"warmups":3},{"entry":"sdk.write_keys","failures":0,"n":60,"p50_ms":0.458,"p95_ms":0.554,"p99_ms":0.657,"raw_ms":[0.488,0.458,0.498,0.468,0.476,0.484,0.52,0.442,0.394,0.422,0.392,0.423,0.657,0.484,0.422,0.554,0.415,0.418,0.415,0.462],"samples":20,"warmups":3},{"entry":"sdk.write_keys","failures":0,"n":600,"p50_ms":2.274,"p95_ms":2.887,"p99_ms":3.256,"raw_ms":[3.256,2.887,2.319,2.352,2.12,2.267,2.171,2.119,2.227,2.284,2.237,2.296,2.487,2.283,2.274,2.286,2.438,2.155,2.23,2.214],"samples":20,"warmups":3},{"entry":"sdk.multiply","failures":0,"n":1,"p50_ms":0.038,"p95_ms":0.068,"p99_ms":0.072,"raw_ms":[0.072,0.041,0.068,0.035,0.034,0.034,0.047,0.05,0.038,0.034,0.038,0.035,0.06,0.034,0.045,0.052,0.052,0.035,0.034,0.033],"samples":20,"warmups":3},{"entry":"sdk.multiply","failures":0,"n":60,"p50_ms":0.021,"p95_ms":0.039,"p99_ms":0.04,"raw_ms":[0.04,0.038,0.038,0.025,0.039,0.022,0.022,0.021,0.023,0.021,0.021,0.021,0.021,0.02,0.021,0.02,0.02,0.02,0.02,0.02],"samples":20,"warmups":3},{"entry":"sdk.multiply","failures":0,"n":600,"p50_ms":0.031,"p95_ms":0.046,"p99_ms":0.061,"raw_ms":[0.032,0.031,0.031,0.031,0.031,0.03,0.061,0.039,0.031,0.029,0.03,0.028,0.029,0.028,0.029,0.028,0.046,0.039,0.034,0.03],"samples":20,"warmups":3}]}
```

## 7. 验证门禁（顺序执行，全部通过）

| 门禁 | 实测输出 |
| --- | --- |
| `cargo fmt --check` | 通过（无输出） |
| `cargo xtask layers` | `layers: ok`（host L4 → contracts L1 向下合法） |
| `cargo xtask lock-patches` | `Cargo.lock: every [patch] entry is used` |
| `cargo xtask assets` | `assets: ok (49 assets attributed)`（未新增二进制素材；WAV/MOV 仅在临时目录生成） |
| `cargo xtask test-binaries` | `test-binaries: ok (18 integration-test binaries, one per crate)`（新测试为 `tests/it/d01_acceptance.rs` 模块，Rule 30） |
| `cargo clippy -p effectcraft-contracts -p effectcraft-engine -p effectcraft-host -p effectcraft-cli --all-targets -- -D warnings` | 通过（无告警） |
| `cargo nextest run -p effectcraft-contracts -p effectcraft-engine -p effectcraft-host -p effectcraft-cli --no-fail-fast` | `Summary [54.341s] 1657 tests run: 1657 passed, 0 skipped`（0 失败；含 §5 的 9 个新测试） |
| `cargo check --target wasm32-unknown-unknown -p effectcraft-contracts -p effectcraft-engine -p effectcraft-host` | 通过（`fixtures.rs` 为纯数据模块，全目标可编译） |

## 8. 局限与说明（Rule 15）

- 区间乘法仅在类型化 SDK 上测量（原因见 §6 要点最后一条）；未对旧入口伪造等价实现
- 冷测 `startup_ms` 含 `headless_session()` 的一次性系统内存读取（Linux 上为毫秒级）与 720 帧工程装载；`first_frame_ms` 为编辑后第 60 帧的全分辨率 CPU 渲染（无 GPU 加速；`CapabilityTable` 如实报告 `GpuRender` 不可用及原因）
- 热测每组重置经 `replace_project`（推进工程代次、清空回执/计划存储），属会话公共面；测量的是提交路径本身
- `ecolor`/`emath` 依赖路径见 §1（既有 craft-libs 路径，非本次引入）；CLI 依赖树无 UI 工具链
- A01 解码验证依赖外部 ffmpeg/ffprobe（测试经 `EFFECTCRAFT_FFPROBE`/`EFFECTCRAFT_FFMPEG` 定位；两者都缺失时该节如实报告未运行，`EFFECTCRAFT_FFMPEG_REQUIRED` 会将其变为失败）；Rust reader（`effectcraft_media`）验证始终执行
- 外部 SDK 补测归 D03-01，A01 旧入口回归归 D03-05（不在本记录范围）
