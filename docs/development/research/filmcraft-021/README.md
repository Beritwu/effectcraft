# EffectCraft 继续吸收 FilmCraft 0.21.1 的源码研究

研究日期：2026-12-14  
状态：源码核查完成，接入建议待开发与运行验证。  
目标：沿用现有剪辑与合成分工，用尽量少的改动获得确定的功能、交互与导出收益。

## 结论

优先把 FilmCraft 0.21.1 用作 D00/D04 已规划的可选原生工作进程，复用它的剪辑、整片导出、响度缓存和工程路径处理。EffectCraft 保留当前合成器、渲染队列、媒体路径和软件编码能力，重点补齐示波器后台计算、ProRes 4444 交换母版的高位深输入，以及 HEVC/AV1 输入适配。

当前最有价值的工作分为四项：

1. **接通 FC 原生工作进程。** 显式配置 GPU 后端、注册平台编码器与渲染器，调用现有强类型导出入口，并记录实际采用的渲染器、编码器及回退原因。
2. **将 EC 示波器移出 UI 绘制路径。** 原有同步计算确实存在，FilmCraft 的“每槽只保留最新请求”方案可以局部适配。
3. **补通 EC 的高位深编码输入。** 当前 ProRes 4444 母版、HEVC/AV1 Main10 路线都先经过 RGBA8，颜色和透明渐变会提前量化。先保障 D04 交换母版，再覆盖最终编码。底层共享编码器已接受 u16 平面，无需先更换编码器。
4. **扩大 EC 已有 GPU YUV 输出的覆盖范围。** H.264 已经具备，先验证 HEVC/AV1 的 8bit 输入能够复用，再考虑缓冲复用等更细优化。

这一安排延续 [D04 的产品分工][ec-d04]。D00/D04、Typed SDK 和联合会话目前在远端文档中仍标为待实现或待验证，不能将规划当作已经接通的产品能力。

## 1. 核查基线与实际变更

| 对象 | 固定基线 |
| --- | --- |
| 用户仓库 | Beritwu/effectcraft，09ee0a8af0fc3c9a8d3b0a41b3744dd3a5293139 |
| EC workspace 版本 | 0.26.0 |
| EC 当前 FilmCraft pin | e7345f6e04a9bb921c2613a6aa92d162edf39b3b |
| 该 pin 的 workspace 版本 | 0.20.1，具体提交晚于 v0.20.1 标签 |
| 本次 FC 稳定版目标 | v0.21.1，b2853f13f27f3bafdaf96666f9c5f121bf98f7df |
| EC 媒体共享库组 | craft-libs 33be35625e252cc4f06aa375b3b428521faea37d |
| EC UI 及部分格式库组 | craft-libs 842aedc3b7fdd1500d095ba4fd62a7b60e8b04da |
| FC 0.21.1 核心共享库 | craft-libs a4db799563c9ccd7217e1731ec34c58f6ba57248 |
| FC 0.21.1 工程 schema 库 | craft-libs 33fb95c7189686cab2fc0a6dbc1882ce7237e2c2 |

来源为两边 [Cargo.toml][ec-cargo]、[FC 稳定版 Cargo.toml][fc-cargo] 及固定提交的完整 Git tree。

旧 pin 到稳定版有 **156 个新增提交、411 个不同 blob 路径**。411 来自两份完整 tree 的逐路径 SHA 比较，包含新增、删除、修改和移动产生的路径变化，不等于 411 个功能或 411 项运行时代码变化。GitHub compare 返回的文件数组只有 300 项，因此没有用它推算完整文件数。

EC 实际引用的八个 FilmCraft crate，仅有以下十个路径在两个提交间变化：

| crate | 两个固定提交间的目录变化 |
| --- | --- |
| filmcraft-media | 无文件变化 |
| filmcraft-frame | 无文件变化 |
| filmcraft-color | 无文件变化 |
| filmcraft-geom | 无文件变化 |
| filmcraft-codecs | 仅 Cargo.toml 中共享 JPEG 库的 revision |
| filmcraft-time | Cargo.toml、src/lib.rs，共两处 |
| filmcraft-interchange | src/lib.rs、src/timeline_model.rs，共两处 |
| filmcraft-project | graphic_design.rs、item.rs、lib.rs、source.rs，以及新增 script.rs，共五处 |

**传递依赖仍有变化。** 例如 craft-video、craft-audio、craft-timeline 的共享库代码与测试发生了移动或修改。上表只说明八个应用 crate 的直接目录变化，不能据此断言升级对解码器完全无影响。

EC 的 [export 依赖][ec-export-cargo] 没有 filmcraft-export、filmcraft-gpu 或 filmcraft-ui-egui。因此仅改根 Cargo.toml 的 FilmCraft pin，无法将 FC 的导出流水线、示波器线程或播放调度接入 EC。

另外，[#4741 导出渲染器复用][pr-4741] 已经是旧 pin 的祖先，不能再算成本轮从 e7345f6 升级获得的新功能。EC 自己也有批次渲染缓存复用，见后文。

### 本轮确认的兼容性工作

稳定版新增了 ItemKind::Script。[EC import.rs 的 source_of][ec-import] 当前穷举旧 ItemKind，没有该分支。[FC 新枚举][fc-item] 要求升级时补齐处理，剧本文档可以明确作为非画面项目处理，并保留报告语义。这是静态可确认的适配点，本轮没有编译验证。

当前 Cargo.lock 已有 craft-exr、craft-xml 各来自两个 revision。主媒体组、UI 组和部分格式库的版本并不统一。因此 EC 八库升级应单独处理相关类型依赖的闭包，不应把所有共享库机械改成 FC 稳定版使用的 revision，也不能把现有更晚的 UI/格式库一起回退。

初次 FC 工作进程接入可以放在独立 Rust workspace 中，自行锁定稳定版依赖，进程边界只交换现有方案定义的计划、回执和媒体引用。这样不会迫使 EC 核心同时迁移整组类型。仍需测量两个工作进程的实际体积和启动成本。

## 2. 最省改动的主路线：FC 原生工作进程

### 2.1 沿用已定义的产品分工

| 组件 | 负责内容 |
| --- | --- |
| EC | 图层、动画、遮罩、镜头合成、.ecproj |
| FC 工作进程 | 剪点、音轨、字幕、.fcproj、整片导出 |
| 协调器 | 类型化子计划、双工程版本、镜头绑定、联合提交与撤销 |
| 单一 Viewer | 整片/合成切换、目标定位、预览反馈 |

[D04][ec-d04] 要求 EC 返回直通 Alpha、无音频的 ProRes 4444 母版，FC 完成整片混音和导出。这使最终声音处理只发生在一个地方，也保留了镜头返修的可编辑工程。

实施上可以先利用现成 CLI 核查导出基线，再让正式工作进程调用原生接口。正式 SDK 仍按已有设计一次提交类型化计划，避免把导入、分配 ID、剪辑、保存、导出拆成许多外部字符串命令往返。

### 2.2 已有强类型导出入口可以直接包装

[filmcraft-engine::export_tools::spawn_export][fc-export-tools] 接受：

- 可变 Session
- Arc<Project> 项目快照
- 序列 ItemId
- ExportSettings
- 任务标签与是否等待

内部已经调用 full_res_provider(...).own_sources().recording()，使用正式分辨率素材和独立源实例，创建导出任务，并记录进度、离线素材和结果。

最小工作进程需要接好：

1. Session、工程加载和类型化计划执行。
2. 平台编解码器注册。
3. GPU FrameRenderer 注册。
4. ExportSettings 映射。
5. 工作循环、任务终态和结果采集。
6. 现有协调器规定的路径预检、输出归属与版本提交。

公开函数可以被调用，不代表工作进程的路径约束、联合事务、幂等回执已经实现。保留已有 D00/D04 契约，在入口包装这一层即可。

### 2.3 独立 CLI 的 GPU 后端必须显式启用

这是本轮发现的具体接入陷阱。

[filmcraft-gpu Cargo.toml][fc-gpu-cargo] 对 wgpu 使用 default-features=false，只启用 wgsl。稳定版 [ExportRenderer::new][fc-export-renderer] 直接说明：单独 cargo build -p filmcraft-cli 时，本 crate 不要求任何 GPU 后端；enabled_backend_features 为空就返回 None。

因此只把 CLI 编译成功，不能证明 GPU 合成已经可用。独立工作进程构建必须显式提供目标后端：

- Windows 首先验证 DX12。
- 有 GPU 的 Linux 验证 Vulkan。
- 无可用适配器时使用 CPU，并如实返回状态。

无需为此把整套桌面 UI 加入 worker。验证需要读取实际 adapter、backend 与 GPU 渲染帧数。

另外，所有 FC 导出渲染器共享一个 OnceLock 中的 device/queue。设备失效后该进程持续回退 CPU，恢复 GPU 需要在任务边界重新建立工作进程，不能靠重建一个 ExportRenderer 假定设备已恢复。

### 2.4 运行开关和转发不能漏

[ExportSettings][fc-settings] 中 GpuRendering 与 HardwareEncoding 都默认 Off。

- 为 GPU 合成明确设置 GpuRendering::Auto。
- H.264 需要 HardwareEncoding::Auto 才尝试硬件编码。
- 自定义 FrameRenderer 适配器必须转发 render_rgba8，默认 trait 实现仍可能走浮点读回与 CPU 转换。
- 后台任务必须运行到终态，不能提交后退出进程。
- 读取实际 Report.encoder、warnings 和渲染统计，不能把请求参数 Auto 当成硬件已使用。

GPU、硬编会话与部分分阶段计数器是进程累计值。初期串行 worker 可以使用任务前后差值；同进程并发任务不能直接套用累计值归因，后续需要每任务统计。

### 2.5 硬件编码存在平台与格式边界

[FC NVENC factory][fc-nvenc] 的稳定版行为如下：

| 场景 | 已确认的路径 |
| --- | --- |
| Windows/64 位 Linux 的 H.264 | NVENC 在支持配置下使用，未满足条件可由软件 H.264 承担 |
| Windows 的 HEVC Main/Main10 | NVENC 路径，仍需 GPU 和配置支持 |
| Linux 的 NVENC HEVC | factory 明确返回 None，稳定版未开放此路径 |
| FC HEVC 无可用硬件编码器 | 没有该应用自身的软件 HEVC 回退 |
| EC 原有 HEVC/AV1 | 已有共享库的软件编码器，应保留 |

FC 的 HEVC 选择本身是硬编 opt-in，HardwareEncoding 开关不适用于该分支。不能把“H.264 Auto 不支持就回退软件”推广到所有格式。

硬编工厂还会拒绝某些两遍、CRF、特殊 profile、尺寸或信号组合。开始编码前应明确选择实现；中途失败应结束该输出或重新开始整个导出任务，不能向同一码流中拼接另一编码器的结果。

[#2119][pr-2119] 仍然把最终 RGBA8 回读到主机内存，再交给编码器。它减少读回字节数与 CPU 转换开销，尚非 GPU 纹理直接送到编码器的端到端零拷贝。

## 3. EC 已经具备的优化

| 能力 | EC 源码位置 | 本轮决定 |
| --- | --- | --- |
| H.264 在 GPU 上输出 YUV420 | gpu/yuv.rs；Accelerator::comp_frame_yuv420；Cx::h264_frames | 沿用并扩大覆盖 |
| GPU 预览直接使用显示纹理 | gpu/lib.rs 的 render_display | 沿用 |
| 按本帧提交等待读回 | GpuContext::read_buffer_after/read_mapped | 沿用 |
| 有预算的 staging pool | gpu/context.rs 的 read_texture_with | 沿用 |
| 一轮队列多输出共享缓存 | engine/render_queue.rs 的 RunCaches、run_work | 沿用 |
| 编码与下一批渲染重叠 | export/encode.rs 的 movie、Beside | 沿用 |
| 当前帧优先、取消旧解码请求 | ui-egui/frames.rs | 沿用 |
| 根据 UI 卡顿调整 GPU lane | Queue::ui_frame | 沿用 |
| 有声/无声预览采用不同调度 | app/prefetch.rs | 保持既有语义 |

来源为 [GPU 实现][ec-gpu]、[读回实现][ec-context]、[渲染队列][ec-queue]、[导出实现][ec-encode]、[预览调度][ec-prefetch]。

### 3.1 已有 H.264 快速路径能减少多少传输

按 3840×2160、整帧且不含对齐填充计算：

| 像素布局 | 每帧字节 | 约 MiB |
| --- | ---: | ---: |
| RGBA f32 | 132,710,400 | 126.56 |
| RGBA8 | 33,177,600 | 31.64 |
| YUV420p8 | 12,441,600 | 11.87 |

这是数据布局的算术结果，不是性能跑分。EC 已有 YUV420 路线，无需先改成 FC 的 RGBA8 路线。

其条件包括 Bpc8、不透明 RGB、逐行、无输出裁剪或 resize、渲染与编码尺寸一致、宽为 8 的倍数、高为偶数、设备 buffer limit 合格，以及非 deferred 浏览器读回路径。大于 8 bpc 时主动回退以保留 dithering 语义。优化不得删除这些条件而不验证输出。

## 4. EC 最值得补的局部能力

### 4.1 示波器后台计算

[EC scopes_panel.rs][ec-scopes] 在绘制面板时，revision/time/options 变化后直接调用 scope_frame(..., 480)，随后 scopes::compute。scope_frame 会额外执行一次合成渲染。长边 480 限制了像素数量，复杂源解码和合成仍可能阻塞 UI。

适配 [FC ScopeWorker][fc-scope-worker] 的最小方案：

- 每个 scope slot 最多一个正在运行任务和一个最新待处理请求。
- 新请求替换尚未开始的旧请求。
- 输入绑定 project revision、comp、time、信号模式和显示选项。
- 后台执行取帧与计算，完成后触发重绘。
- UI 使用最后完成的结果，并能够区分它对应的时刻。
- 精确分析命令仍按指定快照计算，不能返回旧 UI 缓存充数。

保留 EC 自己的 scopes 算法和 UI。后续再评估复用 Viewer 原始帧，不能直接拿经过显示变换的 8bit 预览图替代浮点/HDR 信号。

FC 的 WASM 无线程实现仍同步运行。浏览器版需要自己的 worker 或由本地原生后端提供分析结果，不能把桌面后台线程收益直接算到浏览器。

这是小范围、收益明确的首个 EC 补丁。

### 4.2 高位深输入优先保障 ProRes 4444 交换母版

当前 [EC VideoEncoder][ec-encode] 主要接收 RGBA8 或 YUV420p8。ProRes::encode 从 RGBA8 创建 bit_depth=10 的 Frame，Alpha 也由 8bit 值映射而来。[hevc_av1.rs][ec-hevc] 即使选择 Main10，同样先读取 RGBA8，再通过 rgba_to_yuv420_bits 生成 u16 planes。

D04 主路线的交换母版就是 ProRes 4444。因此只修改 HEVC/AV1，无法改善 EC→FC 交接时的镜头精度。该专项应先修透明母版的颜色与 Alpha，再扩展最终输出。

现有路线为：

    输出浮点图像 → RGBA8 → 提升位数后的 YUV/Alpha planes → 编码器

ProRes 4444 或 Main10 的格式名称无法恢复 RGBA8 阶段丢失的精度。修复入口应在适配层：

1. 编码器输入明确区分 RGBA8、YUV420p8 与高位深输入。
2. 8bit 输出继续沿用当前量化与 dithering。
3. 高位深输出从已完成输出色彩变换的浮点值直接生成目标精度的 planes，透明母版的 Alpha 同样保持高精度。
4. 贯穿 primaries、transfer、matrix、range，校验码流与容器标签一致。
5. 软件编码器先验证，随后使用相同契约接硬件编码器。

当前 craft-video 的 [HEVC Frame][cl-hevc]、[AV1 Frame][cl-av1] 已接受 u16 Y/U/V 平面。[ProRes 编码器][cl-prores] 接受 8..=16 位输入，并有 16 位 Alpha 编码。可先验证高精度 ProRes 4444 输入，随后覆盖 HEVC/AV1 的 10bit 输入。这项不以升级全部 FilmCraft 或更换编码器为前提。输入精度、码流实际精度与有损编码误差应分别验证，不能承诺保留全部 32bit 浮点信息。

可参考 FC 的 EncoderFrame.hdr 与 OutputTransform，但 EC 已有自己的输出色彩转换。不要额外套上 FC 的 sRGB LUT，造成重复转换。

建议先用颜色渐变和透明渐变跑 EC ProRes 4444 导出→FC 读取→整片导出，检查编码前 planes、解码后的颜色与 Alpha。再用可区分 8bit 与 10bit 输入的程序渐变、亮部渐变和不同色彩信号覆盖 HEVC/AV1。只看文件声明的 bit_depth 不足以验证。

### 4.3 让 HEVC/AV1 复用既有 YUV420p8

[encode::movie][ec-encode] 已围绕 takes_yuv420、encode_yuv420 分派像素，当前仅 H.264 实现该快速入口。

可以先给 HEVC/AV1 的 **8bit 配置**增加适配：

- 接收现有 GPU 或 CPU 产生的 YUV420p8。
- 如底层以 u16 存储 8bit 码值，只扩容存储，不额外放大码值。
- 复用已分配的 planes。
- 比对黑白边界、量化、矩阵与色彩范围。
- Main10 路径按上一节独立处理，不能用放大 8bit 码值冒充高位深输入。

目前已有 RGBA 路径需要保留，处理裁剪、缩放、隔行、非匹配尺寸和不支持的设备条件。

另外，[YUV record][ec-yuv] 每帧新建 output、staging、uniform 三个 buffer，通用纹理读回的池没有覆盖这里。可在确认分配成本后，补有界复用。先记录它占导出耗时的比例，再决定是否优先。

### 4.4 独立 EC 的硬件编码

[describe_encoder][ec-pipeline] 明确记录当前内置编码器全部在 CPU 执行。对独立合成导出来说，硬编值得专门验证。

最小结构是在现有 VideoEncoder 前增加可选 native encoder factory，继续使用 EC 的 renderer、队列和 muxer。硬件后端返回实际实现、格式、位深及拒绝原因。

FC 的 NVENC 是参考实现，但 filmcraft-platform 还依赖其 export/frame/codecs 等应用 crate。独立 EC 长期宜提取或共享后端，通过窄接口接入，避免整套应用类型进入核心。现有软件 HEVC/AV1 能力应保留。

这一项可在 FC worker 的硬编验证后推进，先复用已验证的平台行为与设备样例。不要为了让纯 EC 导出走硬编，先强制输出中间视频、再交 FC 重编码；那会增加磁盘传输与编码阶段。

## 5. 音频与工程重开

### 5.1 整片响度直接使用 FC 缓存

[#4669][pr-4669] 的缓存位于 filmcraft-export 的 [AudioOut][fc-audio] 和 [MixStore][fc-mix]，不属于单独升级 craft-audio 自动获得的能力。

第一遍测量时完成混音、声道折叠并写入交错 f32。后续增益修正、真峰值限制和交付读取缓存，减少重复解码与效果计算。缓存失败时回到现场混音。此缓存用于原生工作进程，wasm32 的 MixStore::create 直接返回 None，纯浏览器导出不自动获得该收益。

适用收益来自开启响度标准化时避免重复工作。当前 EC 回片按 D04 为无声透明母版，整片混音交给 FC 即可。

48 kHz 双声道 f32 的缓存内容：

- 每分钟 23.04 MB。
- 两分钟 46.08 MB。
- 十分钟 230.4 MB。
- 六声道为双声道的三倍。

这是容量计算，不含额外开销。性能记录应同时包含临时盘峰值与取消后的清理。

上游明确区分了块无关混音与重采样、变速、有损 seek priming 等情况，不能承诺每个项目与旧路径逐字节一致。按 D04/T06 对采样数、同步、目标 LUFS、真峰值及听感/误差容限进行验收。

### 5.2 独立 EC 可以轻量增加音频质量报告

EC 已有 mix_comp 与 13 类音频效果，不需要再替换整套音效。

EC 部分共享依赖已使用的 revision 842aedc 中，[craft-audio-dsp][cl-dsp] 无生产依赖。LoudnessMeter::process_interleaved 能直接读取 EC mix_comp 的交错立体声 f32，按块处理后 end_program，再读取 integrated、true_peak_dbtp、summary。

这适合给 SDK 增加只读音频质量报告。完整响度归一化仍优先交给整片导出的 FC，避免两边分别混音和限幅。

版本必须区分：FC 0.21.1 默认仍使用 filmcraft-audio-dsp，较新的共享 craft-audio-dsp 不应被描述为 0.21.1 已自动接入。

### 5.3 FC 的路径热修复直接复用，EC 便携保存单独适配

[#5570][pr-5570] 让 FC 保存相对路径时，同时在 saved_media_paths 中保留原片和 proxy 的绝对回退位置。[doc_path.rs][fc-path] 默认先使用工程目录附近的素材，找不到再使用保存位置。

这对两类情况有用：

- 复制整个模板目录时优先使用新目录的素材。
- 只复制 .fcproj 时仍可定位原位置中未移动的素材。

已经由旧 0.21.0 写出的文件不会凭空补回丢失位置。若仅相对路径的旧工程已失联，仍需先重链一次，再保存才能记录双路径。

现有 EC 普通保存直接序列化内存项目，打开时解析素材位置，不能把它描述为同一个“仅相对路径”的回归。EC [collect_files][ec-collect] 的拷贝循环处理 Footage 与 image sequence，没有覆盖 Item.proxy，便携工程需要按 EC 模型补齐。

先通过 D04 已有双工程重开验收。若补 EC 便携保存，集中处理 Footage、逐帧序列、proxy 与重链后保存，结合现有清单哈希核对同名异内容。无需同时重写全部持久化系统。

## 6. 播放调度与其他功能的取舍

[#3218][pr-3218] 能提供有用的“来源解码受限”识别。EC 已经有当前帧优先、取消、缓存、GPU lane 调整和有声/无声不同策略，因此只值得吸收增量：

- 分别记录源解码与合成耗时。
- 在源解码受限时缩短预取，减少串行解码器争抢。
- 合成受限时保留足够并行度。
- 保留 EC 无声动画预览按缓存推进的语义。
- 用慢素材和重特效两组用例分别验证。

不直接照搬 FC 的固定前瞻常量，也不把这一优化和硬件解码、代理素材混为一谈。

ScriptDocument 管理剧本文本、台词与素材 take 的关联。它适合未来“按剧本选素材”工作流，目前不构成 Typed SDK、精准属性修改或基础剪辑的前置任务。

filmcraft-color 在这两个固定版本间没有目录变化。当前不应因为 0.21 的版本号，再起一个替换 EC 全部颜色效果的项目。

## 7. 建议实施顺序与现有节点的关系

以下是研究建议，不新建发布门槛，也不把现有 55 个节点写成已经完成。

| 顺序 | 交付内容 | 对应现有工作 | 最小验证 |
| --- | --- | --- | --- |
| 1 | FC 0.21.1 无 UI 工作进程，明确 GPU backend/编码器注册/实际状态 | D00-03，随后 D04-01/05 | 真实导入、保存、重开、整片导出与解码 |
| 2 | EC scopes 后台计算，最新请求覆盖旧待处理请求 | 原生交互优化，可独立进行 | UI P50/P95、队列有界、跨 revision 正确 |
| 3 | EC 高位深编码输入，先 ProRes 4444 交换母版，再 HEVC/AV1 | 输出质量专项，关系到 D04 | 颜色/透明渐变母版往返，再测 10bit 最终输出 |
| 4 | EC HEVC/AV1 8bit YUV 快速入口 | 输出性能专项 | 符合条件走快路径，其他保持参考结果 |
| 5 | 独立 EC 硬件编码适配 | 复用 worker 设备验证经验 | 实际后端、质量、失败与回退行为 |
| 6 | 根据实测补源解码计时、YUV buffer 复用、音频质检 | 按实际瓶颈安排 | 只针对已测到的问题增加实现 |

EC 八个 FilmCraft 依赖的整体升级作为单独兼容性变更处理，补 Script 枚举、检查共享类型与 features、更新锁文件并跑相关检查。它无需阻塞独立 FC worker，也不应与高位深、NVENC、UI 工作线程混在一个大改动中。

## 8. 验证方法与本轮证据边界

优先复用 docs/filmcraft-cases.v1.json 和已有 T02–T06 场景，包括三镜头、同素材多实例、透明母版、重开和音频对照。额外只需增加能区分本轮改动的输入：

| 输入 | 要回答的问题 |
| --- | --- |
| 4K 重合成，示波器开/关 | UI 是否减少同步等待 |
| 同一 SDR 合成导出 H.264/HEVC/AV1 | 转换、读回、编码各占多少 |
| 颜色与透明渐变经过 ProRes 4444 母版、FC 读取和整片导出 | 交接是否在颜色与 Alpha 上提前退化到 8bit |
| 程序 10bit 渐变与 HDR/SDR 信号 | HEVC/AV1 是否在编码前保住高位深 |
| 多音轨与响度开/关 | 缓存是否减少重复混音，临时盘是否可控 |
| 项目文件/整目录迁移，含 proxy 和序列 | 重开是否引用正确素材 |
| GPU 可用与不可用配置 | 实际能力报告是否对应输出行为 |

记录壁钟、首帧、render/convert/readback/encode/audio/write、CPU/GPU、内存/显存、临时盘及实际输出身份。EC RenderTiming 的多个阶段会重叠，不能直接相加作为总耗时。现有 transfer_stats 不覆盖所有 YUV 专用读回，补计数前不能将它当作全部读回总字节。

本轮完成：

- 固定提交的源码与接口核查。
- FilmCraft 提交 ancestry 与完整 tree 比较。
- 八个直接依赖的变化范围确认。
- 当前锁文件共享库重复来源检查。
- 当前使用的 craft-video features 与目标版本名称核对，未发现所用 feature 缺失。
- 相应输出链、平台开关与路径逻辑的逐处检查。

本轮未运行原生构建、GPU benchmark、Windows 执行或双引擎联调。当前研究环境没有 cargo/rustc。代码可用性与性能结论分别标记，所有加速比例需在目标机器复测。上游 PR 中的性能数字只适用于作者的指定场景，本报告没有将其计入 EffectCraft 的实测收益。

## 9. 许可证与维护方式

本次候选均来自 FilmCraft 与 craft-libs 的 MIT OR Apache-2.0 源码，符合此前不采用 GPL-3.0 的选择。新增依赖仍按实际 feature 与锁文件核对，保留上游版权和 NOTICE。本轮没有复制或打包第三方运行时。

建议保留一个小的版本记录，列出 EC pin、FC worker pin、共享库 pin、已适配的函数及真实验收结果。未来版本升级继续按“调用到哪些路径、哪些改动实际生效”筛选，避免依据整份 release notes 重复开发现有能力。

附带 [evidence.json](evidence.json) 记录版本、变化清单与验证状态，便于后续复核。

[ec-cargo]: https://github.com/Beritwu/effectcraft/blob/09ee0a8af0fc3c9a8d3b0a41b3744dd3a5293139/Cargo.toml
[ec-d04]: https://github.com/Beritwu/effectcraft/blob/09ee0a8af0fc3c9a8d3b0a41b3744dd3a5293139/docs/development/D04-filmcraft/README.md
[ec-export-cargo]: https://github.com/Beritwu/effectcraft/blob/09ee0a8af0fc3c9a8d3b0a41b3744dd3a5293139/crates/export/Cargo.toml
[ec-import]: https://github.com/Beritwu/effectcraft/blob/09ee0a8af0fc3c9a8d3b0a41b3744dd3a5293139/crates/interchange/src/import.rs
[ec-gpu]: https://github.com/Beritwu/effectcraft/blob/09ee0a8af0fc3c9a8d3b0a41b3744dd3a5293139/crates/gpu/src/lib.rs
[ec-context]: https://github.com/Beritwu/effectcraft/blob/09ee0a8af0fc3c9a8d3b0a41b3744dd3a5293139/crates/gpu/src/context.rs
[ec-yuv]: https://github.com/Beritwu/effectcraft/blob/09ee0a8af0fc3c9a8d3b0a41b3744dd3a5293139/crates/gpu/src/yuv.rs
[ec-queue]: https://github.com/Beritwu/effectcraft/blob/09ee0a8af0fc3c9a8d3b0a41b3744dd3a5293139/crates/engine/src/render_queue.rs
[ec-encode]: https://github.com/Beritwu/effectcraft/blob/09ee0a8af0fc3c9a8d3b0a41b3744dd3a5293139/crates/export/src/encode.rs
[ec-hevc]: https://github.com/Beritwu/effectcraft/blob/09ee0a8af0fc3c9a8d3b0a41b3744dd3a5293139/crates/export/src/hevc_av1.rs
[ec-pipeline]: https://github.com/Beritwu/effectcraft/blob/09ee0a8af0fc3c9a8d3b0a41b3744dd3a5293139/crates/export/src/pipeline.rs
[ec-prefetch]: https://github.com/Beritwu/effectcraft/blob/09ee0a8af0fc3c9a8d3b0a41b3744dd3a5293139/crates/ui-egui/src/app/prefetch.rs
[ec-scopes]: https://github.com/Beritwu/effectcraft/blob/09ee0a8af0fc3c9a8d3b0a41b3744dd3a5293139/crates/ui-egui/src/panels/scopes_panel.rs
[ec-collect]: https://github.com/Beritwu/effectcraft/blob/09ee0a8af0fc3c9a8d3b0a41b3744dd3a5293139/crates/engine/src/cmd/file_more.rs
[fc-cargo]: https://github.com/storytold/filmcraft/blob/b2853f13f27f3bafdaf96666f9c5f121bf98f7df/Cargo.toml
[fc-item]: https://github.com/storytold/filmcraft/blob/b2853f13f27f3bafdaf96666f9c5f121bf98f7df/crates/project/src/item.rs
[fc-export-tools]: https://github.com/storytold/filmcraft/blob/b2853f13f27f3bafdaf96666f9c5f121bf98f7df/crates/engine/src/export_tools.rs
[fc-gpu-cargo]: https://github.com/storytold/filmcraft/blob/b2853f13f27f3bafdaf96666f9c5f121bf98f7df/crates/gpu/Cargo.toml
[fc-export-renderer]: https://github.com/storytold/filmcraft/blob/b2853f13f27f3bafdaf96666f9c5f121bf98f7df/crates/gpu/src/export_renderer.rs
[fc-settings]: https://github.com/storytold/filmcraft/blob/b2853f13f27f3bafdaf96666f9c5f121bf98f7df/crates/export/src/settings.rs
[fc-nvenc]: https://github.com/storytold/filmcraft/blob/b2853f13f27f3bafdaf96666f9c5f121bf98f7df/crates/platform/src/nvenc/export.rs
[fc-scope-worker]: https://github.com/storytold/filmcraft/blob/b2853f13f27f3bafdaf96666f9c5f121bf98f7df/crates/ui-egui/src/scope_worker.rs
[fc-audio]: https://github.com/storytold/filmcraft/blob/b2853f13f27f3bafdaf96666f9c5f121bf98f7df/crates/export/src/audio_out.rs
[fc-mix]: https://github.com/storytold/filmcraft/blob/b2853f13f27f3bafdaf96666f9c5f121bf98f7df/crates/export/src/mix_store.rs
[fc-path]: https://github.com/storytold/filmcraft/blob/b2853f13f27f3bafdaf96666f9c5f121bf98f7df/crates/engine/src/doc_path.rs
[cl-hevc]: https://github.com/storytold/craft-libs/blob/33be35625e252cc4f06aa375b3b428521faea37d/crates/video/src/hevc/encode/mod.rs
[cl-av1]: https://github.com/storytold/craft-libs/blob/33be35625e252cc4f06aa375b3b428521faea37d/crates/video/src/av1/encode/mod.rs
[cl-dsp]: https://github.com/storytold/craft-libs/blob/842aedc3b7fdd1500d095ba4fd62a7b60e8b04da/crates/audio-dsp/Cargo.toml
[pr-2119]: https://github.com/storytold/filmcraft/pull/2119
[pr-4741]: https://github.com/storytold/filmcraft/pull/4741
[pr-4669]: https://github.com/storytold/filmcraft/pull/4669
[pr-3218]: https://github.com/storytold/filmcraft/pull/3218
[pr-5570]: https://github.com/storytold/filmcraft/pull/5570

[cl-prores]: https://github.com/storytold/craft-libs/blob/33be35625e252cc4f06aa375b3b428521faea37d/crates/video/src/prores/encode.rs
