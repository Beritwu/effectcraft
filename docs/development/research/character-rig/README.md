# EffectCraft 分层角色动画接入研究

[开发需求总索引](../../README.md) · [后续调查](../../FOLLOW-UP.md) · [复跑说明](probe/README.md) · [两轮记录](probe/evidence/)

2026 年 12 月 14 日　｜　独立原型已验证，产品接入待评估。本文记录技术选型和实验结果，不改变 D00–D09 的交付范围。

**推荐让用户在已导入的 PSD 上执行一次「生成可动画角色」。** 生成器只在首次绑定和美术结构变更时运行。主时间轴保留一个角色实例，转头、眼神、嘴形、动作都能继续改。原始图层仍在工程里。生成、播放分别接入 image2live2d 和 PSD2Live 的独立 Rust runtime，角色以一个 .p2lrt 文件交付给播放器。

实验已验证样例可由 Python 直接写入 .p2lrt v2，并由上游 WebAssembly 播放、渲染和重放。EffectCraft 侧已核对 [7fad0690](https://github.com/Beritwu/effectcraft/tree/7fad0690b32521b4071d3fb0ca5f0d4bc73e3c92) 的源码，尚未接入产品、编译原生插件或完成 GPU 联调。以下产品行为均是建议。

## 一　让用户只做一次绑定

1. **输入已分层。** 导入或选择 PSD 图层组。先用图层路径、组名、角色左右、位置和透明区域判断部件。界面默认展示眼睛、嘴、脸、头发和四肢的疑点。只在有歧义时让用户点选修正。记录映射，换衣服或调整图层时沿用。
2. **输入单图。** 复用已有的模型接入规划，用户主动选拆层服务并核对成本。输出透明图层和位置后走同一条绑定流程。单图补全被遮挡的内容、自动给部件绑定形变属于两项工作，本实验只测了后者。已分层文件可离线处理。避免一次导入先后执行两套拆层或两次补图。
3. **生成后直接试播。** 默认给出待机、转头、眨眼、说话和身体动作。高级参数折叠。保留口型幅度、眼神、头部角度、发梢跟随等少量高频控件。动作名称允许重复，内部使用稳定 ID。普通剪辑、字幕、前后景遮挡、调色和特效继续走 EffectCraft。
4. **配音。** 从选中的人声轨取幅度，做噪声门、平滑、归一化，写入 ParamMouthOpenY。已有音素或口型数据时再驱动 ParamMouthForm。幅度能做张合，无法区分具体发音。换配音只重算口型及受影响的动力学缓存。
5. **Agent 使用。** 让 Agent 一次提交角色、音频、时段、动作和少量修正。执行端用已有的批处理和属性接口落地。不要让模型逐帧发送请求。局部返修只改对应曲线。

建议的 Agent 操作包括 `character.create`、`character.inspect`、`character.motion`、`character.expression`、`character.lipsync` 和 `character.bake`。这些名称仅用于讨论，尚未注册。普通参数与关键帧继续复用现有接口。

## 二　取舍与源码

| 项目 | 本次核对或实测 | 取舍 |
| --- | --- | --- |
| [image2live2d](https://github.com/Wzhang3912/image2live2d/blob/714e7cc9191f1ef6c9a1732c80e8b566ec127d6b/src/image2live2d/pipeline.py#L31-L79) | 接收 LayerStack，生成网格、语义部件、参数形变、物理和动作。全身样例通过实际播放 | 用作唯一的自动绑定器。按需安装或打包为独立离线工具，播放不启动 Python |
| [PSD2Live runtime](https://github.com/tsunehimatoi/psd2live/blob/778cd0fe8a74cc7221cecfd83a46a4f5a469f680/runtime/src/lib.rs) | [Rig::read](https://github.com/tsunehimatoi/psd2live/blob/778cd0fe8a74cc7221cecfd83a46a4f5a469f680/runtime/src/rig.rs#L594-L653) 可载入格式。[evaluate 和 update](https://github.com/tsunehimatoi/psd2live/blob/778cd0fe8a74cc7221cecfd83a46a4f5a469f680/runtime/src/ffi.rs#L853-L876) 分别支持指定姿态与动态更新 | 桌面端采用 Rust 库。只用独立许可的目录。测试使用同仓库的 WebAssembly 版本 |
| [live2d-forge](https://github.com/pengx17/live2d-forge/blob/128f2404232a14c9cb901979efe948e79a09f51a/README.md#L90-L118) | 已有 PSD 直接 build 到 .k2d。[视觉辅助绑定](https://github.com/pengx17/live2d-forge/blob/128f2404232a14c9cb901979efe948e79a09f51a/packages/k2d/src/vlm_rig.pion) 和 [WebGPU 绘制](https://github.com/pengx17/live2d-forge/blob/128f2404232a14c9cb901979efe948e79a09f51a/stage/k2d/webgpu_renderer.js) 属于它自己的工具链 | 将拆层检查、发丝流向和异常诊断列为参考。若用户已有它生成的 PSD，复用图层即可 |
| [Rigby2D](https://github.com/jaisurya-dev-art/rigby2d/blob/20b1f6e132a21c352403b4cb1f9e87f5c8960fd6/src/core/autorig.js#L188-L215) | 上游自动绑定与重定向测试 10/10。相同 20 张全身图层跑出 24 根新增骨骼和 4 个 IK 控制器。未指定角色时把 clothing 判成右腿且无警告。手工指定后恢复双腿权重。单独 autoRig 产生 0 条预设动作 | 仅在明确需要手脚定位、持物或动作重定向时评估。无需引入完整编辑器和第二个播放器 |
| [Aether Canvas](https://github.com/syuumaimikan/Aether-Canvas/blob/11f36260e6abca32a422798016dcda18ce1f93c5/crates/aether-rig/src/autorig.rs#L36-L75) | Rust 自动绑定有脸、头发、身体及手臂分类，当前该枚举没有腿部分类。[GpuPlayer](https://github.com/syuumaimikan/Aether-Canvas/blob/11f36260e6abca32a422798016dcda18ce1f93c5/crates/aether-player-wgpu/src/lib.rs#L457-L471) 依赖自身 Player，[wgpu 29](https://github.com/syuumaimikan/Aether-Canvas/blob/11f36260e6abca32a422798016dcda18ce1f93c5/Cargo.toml#L48) 与 [EffectCraft 的 wgpu 30.0.1](https://github.com/Beritwu/EffectCraft/blob/7fad0690b32521b4071d3fb0ca5f0d4bc73e3c92/Cargo.toml#L127) 类型版本不同 | 严格禁止 Python 且用半身角色时值得重评。当前参考它的 GPU 缓冲组织 |
| [Iki](https://github.com/zeikar/iki/blob/dc8208a0c1109aaac87a642604fd8993348b1344/packages/editor/src/auto-rig/generate.ts#L1-L26) | Web 自动绑定与替换姿势。实际复用它的 [PSD 测试样本](https://github.com/zeikar/iki/blob/dc8208a0c1109aaac87a642604fd8993348b1344/examples/editor/fixtures/sample-psd/generate.mjs) 验证跨项目输入 | 保留作回归样例。未运行 Iki 引擎 |
| [Inkinesis](https://github.com/codewayco/Inkinesis/blob/94796f81480b9da01bec739e2bb843aa1e9840bc/docs/instructions/image_to_rig.md#L43) | 默认流程第六步使用 Gradle 任务调用 DirectBust.kt，该适配器标注 GPL-3.0-only | 排除整条默认生成链。可参考关节缺口和服装归属的检查方法 |

排序依据是 EffectCraft 需要的分层角色、预设动作、可编辑时间轴、无 GPL-3.0 模块和重复播放成本。只有上表注明实测的步骤跑过代码，其他项目依据源码分析，没有将它们的性能排成名次。

## 三　最少新增代码放在哪里

### 1　导入端复用现有 PSD 解码

[PSD 导入](https://github.com/Beritwu/EffectCraft/blob/7fad0690b32521b4071d3fb0ca5f0d4bc73e3c92/crates/engine/src/interchange/psd_import.rs#L112-L124) 已有合成和保留图层路径。[layer_pixels(index, canvas)](https://github.com/Beritwu/EffectCraft/blob/7fad0690b32521b4071d3fb0ca5f0d4bc73e3c92/crates/psd/src/pixels.rs#L274-L282) 能给整画布像素或局部像素，其中包括图层蒙版。[Layer](https://github.com/Beritwu/EffectCraft/blob/7fad0690b32521b4071d3fb0ca5f0d4bc73e3c92/crates/psd/src/model.rs#L175-L197) 提供位置、名称、可选图层 ID、混合模式、剪贴和透明度。用原图层 ID 与分组路径保存绑定关系，缺少 ID 时补一个工程内稳定 ID。

初版逐层解码，保留局部 RGBA 和偏移。生成器当前部分处理阶段依赖整画布，因此在隔离的临时目录按需将单层复位。切勿将原始素材目录用作工作目录，[raws_to_stack](https://github.com/Wzhang3912/image2live2d/blob/714e7cc9191f1ef6c9a1732c80e8b566ec127d6b/src/image2live2d/core/decompose/sources.py#L204-L249) 会清理目标目录的 PNG 并做去噪。人工画好的精细分层宜直接构造 LayerStack，禁掉会改变原画的修复，或让用户明确选用。复杂剪贴组、混合模式、智能对象和局部样式需核对静帧，必要时只烘焙相关组。

名称是主要失效点。实测「右眼、左眉毛、前发、后发、嘴巴、脸、上身、裙子、右手、左腿」十个图层名全被默认分类器归为 other。先做中英日别名、分组、左右方向约定和用户映射，低置信度再走可选视觉模型。角色左侧和屏幕左侧必须分清。

### 2　生成器增加一个输出函数

直接将 rig_from_stack 返回的对象写成 [.p2lrt v2](https://github.com/tsunehimatoi/psd2live/blob/778cd0fe8a74cc7221cecfd83a46a4f5a469f680/docs/en/spec/P2LRT_V2.md#L116-L210)。测试脚本为了分步复核才在磁盘保存 JSON。生产路径可以直接传对象。省掉了 Kotlin RigIR、JVM、Gradle、Cubism Core 和第二种播放文件。若只需剪辑成片，无须生成 .moc3 或 .inp。

| 容易出错的字段 | 本次处理 |
| --- | --- |
| 画布、坐标与 UV | 宽高来自原始 LayerStack，单独传入。模型 Y 朝上，纹理 V 朝下，只转几何的 Y。根变形器用画布像素，子网格改用变形器局部坐标 |
| Warp 网格 | 生成端记录控制点数，播放器记录格子数。4 × 4 点写成 3 × 3 格。规则单层 Warp 已验证 |
| 默认姿态 | 合入默认键偏移和透明度，再把其他键写成相对差值。否则闭眼线、腮红和口腔可能在静止时露出 |
| 动作与物理 | 复用 [motion3](https://github.com/Wzhang3912/image2live2d/blob/714e7cc9191f1ef6c9a1732c80e8b566ec127d6b/src/image2live2d/backends/live2d/motion3.py) 与 [physics3](https://github.com/Wzhang3912/image2live2d/blob/714e7cc9191f1ef6c9a1732c80e8b566ec127d6b/src/image2live2d/backends/live2d/physics3.py) 的数据计算，直接写 CLIP 和 PHYS。两个 smile 用不同 ID 保存。生产端应将 ID 与来源类别绑定，跨版本映射不能只用列表位置 |
| 口部 | 预览极限口型，单脸样例用脸部 Alpha 裁剪嘴与口腔。对真实角色先校准张嘴上限和嘴角位置，遮罩只能消除越界，不能保证解剖自然 |
| 后端差异 | image2live2d 的 [专用导出器](https://github.com/Wzhang3912/image2live2d/blob/714e7cc9191f1ef6c9a1732c80e8b566ec127d6b/src/image2live2d/backends/live2d/moc3_emit.py#L596-L610) 另做头部变形和颈部处理。这里测的是原始 Rig 播放，不能据此断言与 Cubism 输出逐像素相同 |

### 3　编辑端接一个带参数的角色源

[FootageSource](https://github.com/Beritwu/EffectCraft/blob/7fad0690b32521b4071d3fb0ca5f0d4bc73e3c92/crates/render/src/footage.rs#L20-L44) 能按素材、时间和目标尺寸取帧，缺少图层实例和当前属性。若同一角色在两个图层同时说不同的台词，简单按素材和时间缓存会串帧。建议在 [已拿到 EvalCtx 和 Layer 的源取帧路径](https://github.com/Beritwu/EffectCraft/blob/7fad0690b32521b4071d3fb0ca5f0d4bc73e3c92/crates/render/src/pipeline.rs#L1196-L1228) 解析实例参数，确保 CPU 与 GPU 快速路径都能取到同一份姿态。复用 [source_time](https://github.com/Beritwu/EffectCraft/blob/7fad0690b32521b4071d3fb0ca5f0d4bc73e3c92/crates/render/src/eval.rs#L142-L158) 处理时间重映射和伸缩。缓存键增加模型内容哈希、实例、曲线版本、源时间、分辨率和色彩设置。

可共享只读模型、纹理和索引。每个实例、并行渲染任务持有独立可变状态。[model_load 与 rig_create](https://github.com/tsunehimatoi/psd2live/blob/778cd0fe8a74cc7221cecfd83a46a4f5a469f680/runtime/src/ffi.rs#L447-L509) 已提供共享模型和创建实例的接口。同进程 Rust 优先复用公开类型，若通过 C ABI 接入则封装生命周期。接入 Rust 库时核对 [默认分配器 feature](https://github.com/tsunehimatoi/psd2live/blob/778cd0fe8a74cc7221cecfd83a46a4f5a469f680/runtime/Cargo.toml)，避免与宿主冲突。

[engine.batch](https://github.com/Beritwu/EffectCraft/blob/7fad0690b32521b4071d3fb0ca5f0d4bc73e3c92/crates/engine/src/cmd/batch.rs#L60-L72) 支持一次撤销和原子回滚。[prop.addKey](https://github.com/Beritwu/EffectCraft/blob/7fad0690b32521b4071d3fb0ca5f0d4bc73e3c92/crates/engine/src/cmd/prop.rs#L1592-L1594) 可写普通关键帧。[keys.audioToKeyframes](https://github.com/Beritwu/EffectCraft/blob/7fad0690b32521b4071d3fb0ca5f0d4bc73e3c92/crates/engine/src/cmd/keys_more.rs#L71-L116) 会混合整个合成中可听见的音轨，背景音乐会带动嘴巴。需要复用其采样和批量写键逻辑，输入改为选中的人声轨或隔离的配音子合成。保留现有 Puppet 做局部细修，避免对已变形的每个部件再次求解。

## 四　实验结果

两轮在同一 Linux 容器完成，Intel Xeon Platinum 8573C，Python 3.12.16，Node.js 24.24.0。使用上游固定版本的 WebAssembly 播放器和软件光栅化。测试不包括 EffectCraft UI、GPU 合成、编码器、付费拆层或网络。两组造型均是程序绘制的几何样例，第三组是有真实 PSD 文件结构的四色矩形测试件。

| 样例 | 输入层 | 输出网格 | 顶点 | 参数 | 动作条目 | 摆动物理 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 头像 512 × 512 | 12 | 17 | 2,911 | 19 | 19 | 2 |
| 全身 512 × 512 | 20 | 30 | 4,861 | 40 | 25 | 12 |
| Iki PSD 320 × 320 | 4 | 9 | 未统计 | 11 | 16 | 未测 |

第一、二个样例的所有参数在端点扫描中都能改变顶点或透明度。所有动作在 30 个采样时刻中至少有一次改变参数。所有物理输出均对组合驱动有响应。默认姿态的最大顶点坐标误差低于 0.00003 像素。两轮四份模型文件的 SHA-256 分别一致。第三个样例由 Pillow 提取四个图层后再绑定，程序检查了三种姿态的画面哈希不同。

### 生成优化

cProfile 显示全身样例有 47 次透明区域边界计算。将 [逐像素的透明度质量统计](https://github.com/Wzhang3912/image2live2d/blob/714e7cc9191f1ef6c9a1732c80e8b566ec127d6b/src/image2live2d/core/mesh/build.py#L133-L189) 改为 NumPy 按行、列求和，保留 64 的实心阈值、峰值 2% 裁边规则和全弱透明情形。对照组和改动组在每种样例的 Rig JSON 与全部纹理拼接哈希都一致。

| 输入 | 每轮每组次数 | 第一轮中位耗时 | 复跑中位耗时 | 实测提速范围 |
| --- | ---: | ---: | ---: | ---: |
| 头像 512 | 5 | 1.035 → 0.316 秒 | 0.955 → 0.391 秒 | 2.44–3.28 倍 |
| 全身 512 | 5 | 1.500 → 0.426 秒 | 1.417 → 0.499 秒 | 2.84–3.52 倍 |
| 全身 1024 | 3 | 5.887 → 1.607 秒 | 6.255 → 1.880 秒 | 3.33–3.66 倍 |

统计从读取已生成的 PNG 层到构建 Rig 返回。排除了 Python 冷启动、制作样例、PSD 解码、文件编码和绘制。基准先测原版再测优化版，可能受缓存和共享机器负载影响。复跑一次全身 512 编码耗时约 39 毫秒，带裁边约 99 毫秒，此项仅为单次观察。

### 绘制与内存

全身 512 输入，顺播待机动作及摆动。每组更新预热 200 次再测 1,200 次，软件绘制各分辨率预热 12 次再测 100 次。下表是未裁边、未另加嘴部遮罩的结果。

| 操作 | 第一轮中位 / P95 | 复跑中位 / P95 |
| --- | ---: | ---: |
| 只更新姿态和物理 | 0.086 / 0.173 ms | 0.087 / 0.163 ms |
| 更新并绘制 512 × 512 | 13.33 / 16.04 ms | 13.44 / 15.96 ms |
| 更新并绘制 1024 × 1024 | 50.91 / 56.44 ms | 52.29 / 61.77 ms |

512 预览在此环境已经接近 60 fps 的 16.67 毫秒整帧预算，尚未叠加视频、字幕和其他特效。可先以软件渲染做正确性对照。生产时按角色屏幕覆盖面积选择绘制尺寸，固定拓扑、索引、纹理和 UV 留在 GPU，只按变化传顶点和透明度。全身样例全部位置按两维 float32 算，单帧为 38,888 字节。[mesh_changes 和 render_commands](https://github.com/tsunehimatoi/psd2live/blob/778cd0fe8a74cc7221cecfd83a46a4f5a469f680/runtime/src/ffi.rs#L1312-L1329) 可用于判断变化与保留隔离组顺序。

[EffectCraft 工作纹理](https://github.com/Beritwu/EffectCraft/blob/7fad0690b32521b4071d3fb0ca5f0d4bc73e3c92/crates/gpu/src/context.rs#L1636-L1647) 采用 RGBA32Float，创建时没有 RENDER_ATTACHMENT。建议另建支持渲染与采样的透明中间纹理，按设备能力选择可混合格式，将结果通过原有计算管线合成。要核对预乘透明度、色彩转换、遮罩、纹理边缘和项目位深。这里没有测量原生 GPU 帧率。

按解码 RGBA8 每像素 4 字节计算，裁掉全透明边并留两像素后，全身贴图总量由 30 MiB 降到 1.10 MiB，头像从 17 MiB 降到 0.66 MiB。这是贴图像素量，未计对齐、缓存、临时副本。全身 .p2lrt 文件由 578,415 字节降到 545,263 字节。裁边没有显著加快整帧软件绘制。每个样例对照四帧，预乘 RGBA8 的单通道最大差为 1。直通 Alpha 下低透明边缘的 RGB 可有更大差异，不宜宣称逐位无损。

### 画面与时间轴

- 全身样例在张嘴参数 0.6 开始越出脸部。阈值按 Alpha 至少 128 计算。张嘴至 1 时有 170 个像素越界，转头叠加张嘴时为 135。使用同一姿态的脸部纹理遮罩后两项均为 0。常规张嘴幅度应按每张脸校准，避免把口型切平。
- 头像和全身各顺播 head_shake 120 帧，固定每秒 60 步。取第 116、89、72、55、37、13 帧逆序检查。只跳动作时间、跳过物理的 12 帧均与基准有差异。缓存每帧求值后的参数，再调用 evaluate，12 帧预乘 RGBA8 全部逐字节相同。该结论覆盖当前参数驱动的摆动物理，不涵盖直接改顶点的 XPBD。
- 全身 40 个 float32 参数、60 Hz、连续两分钟只占约 1.10 MiB。建议保留可编辑曲线，另存可丢弃的参数缓存。若台词或动作变化，从受影响位置前的有效状态重算后续，找不到有效状态时从片段开头重算。变速、反向、分数帧率、运动模糊子采样仍需单独验证。

## 五　实施顺序与边界

| 顺序 | 需要补的功能 | 验收方式 |
| --- | --- | --- |
| 1 | PSD 图层到角色映射、生成器输出、Rust 加载、透明预览 | 用真实授权的中文分层 PSD 验证默认姿态叠图、双眼开合、嘴部极值、头发和衣摆。不接受丢图层、左右颠倒或静态占位图 |
| 2 | 人声轨、角色参数关键帧、动作预设、缓存 | 两个实例共用模型但动作独立。换配音后可撤销，背景音乐不驱动嘴形。乱序取帧与顺序导出对照 |
| 3 | GPU 绘制与透明合成 | 同一时间同一姿态，CPU 与 GPU 比较预乘颜色、边缘与遮罩。记录目标 Windows 机器单角色和多角色的 P50、P95、显存与导出时间 |
| 后续 | 手脚 IK、持物、布料碰撞、特定模型导出 | 有明确镜头或交付格式需要时再补。当前的四肢参数支持摆动，不能承诺手掌精确贴合目标 |

**许可范围。** [image2live2d 许可](https://github.com/Wzhang3912/image2live2d/blob/714e7cc9191f1ef6c9a1732c80e8b566ec127d6b/LICENSE) 为 Apache-2.0。PSD2Live 的 [模块许可表](https://github.com/tsunehimatoi/psd2live/blob/778cd0fe8a74cc7221cecfd83a46a4f5a469f680/README.en.md#L275-L282)、[Rust 模块许可](https://github.com/tsunehimatoi/psd2live/blob/778cd0fe8a74cc7221cecfd83a46a4f5a469f680/runtime/LICENSE) 和 [Web 模块许可](https://github.com/tsunehimatoi/psd2live/blob/778cd0fe8a74cc7221cecfd83a46a4f5a469f680/targets/web/LICENSE) 明列可独立使用的 MIT 范围。该仓库的主应用、Umamo、算法模块、桥接器及指定导出目标有 GPL-3.0 代码，不纳入方案。[第三方声明](https://github.com/tsunehimatoi/psd2live/blob/778cd0fe8a74cc7221cecfd83a46a4f5a469f680/THIRD_PARTY_NOTICES.md#L5-L24) 另列 Umamo 与解压库。分发前应针对实际构建树核对依赖和声明，保留版权、许可、适用的 NOTICE 和修改说明。没有验证其他仓库整包、第三方拆层模型、素材包或官方 Cubism 的商业发行授权。

**可核查版本。** 所有上文源码链接都固定在本次检查的提交。[实验清单](probe/sources.json) 列出实际使用的第三方文件路径、Git blob 和 SHA-256。[实验记录](probe/evidence/) 保存首次原始记录与复跑摘要。

