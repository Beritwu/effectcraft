# AI 生成视频的局部修复与素材复用

**EffectCraft 源码调查 · 2026-12-14 · 面向特效广告和创意短视频**

## 结论与优先顺序

一条广告可能有漂亮的摄影机运动、布光和表演，却因为包装上的几个字无法交付。只要还存在可靠的几何参照、可用的前后帧或经过批准的替换素材，就有机会保住原镜头。最值得先验证的是 **平面换标、短时局部坏帧、移动杂物清除**。这三类分别能用标准设计稿、邻近好帧、露出的背景判断结果好坏。

可交付性按镜头核算。直接采用、局部修复后采用、剪短后采用、仅回收素材和重新生成应分开统计。商品规格错误、身份变化或结构持续漂移，即使赏心悦目也不能计入合格镜头。

**调查边界**　核对 [Beritwu/effectcraft 主分支快照](https://github.com/Beritwu/effectcraft/tree/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a) 与 [上游差异](https://github.com/Beritwu/effectcraft/compare/416adf66d7a424137be2fdcc94058d1df90d65ff...c1994d8f15168af0c31225f78d85fdf2ae3b1e0a)。该版本的分叉改动限于文档和测试向量。上游同一代码基线的 [Linux 持续集成记录](https://github.com/storytold/effectcraft/actions/runs/49084249026) 显示六个测试分片成功。本文区分源码行为、仓库测试断言、上游自报基准、本次数值验证和拟开发方案。本次没有本地编译或运行 Rust，也未拿真实 AI 广告片做盲评。下文不估算救片成功率。

## 1　先判断可用的信息还剩多少

| 原片症状 | 还需什么可靠信息 | 首选操作 | 停止条件或改道 |
|---|---|---|---|
| 纸盒、屏幕、标牌上的字每帧变 | 同一平面的纹理与正确排版稿 | 追踪平面、覆盖整块错误区域，保护前景 | 包装变厚变薄、跨面折叠、设计区持续扭曲时分面、换主体或重生 |
| 手指短时经过商品 | 前后景分割和遮挡前后的可靠轨迹 | 独立提取手部，贴标后遮挡，修边 | 手本身结构错需另找正确手部资料 |
| 一帧突然多出斑点、边角跳动 | 前后好帧中对应位置清晰可见 | 先克隆或按时间与运动插值，再只回贴坏区 | 切镜、强遮挡、拓扑改变时不用两帧硬补 |
| 路人、乱码、背景穿帮 | 邻帧露底、可延展纹理或同构图干净底图 | 逐帧跟踪待清除区域，时序填充 | 精确文字和独特结构必须有正确来源 |
| 全局亮度闪、画面微抖 | 可靠采样点、稳定背景和裁切余量 | 独立试颜色稳定和防抖 | 刻意的闪光及推拉摇移要保留 |
| 脸换人、多指持续、产品结构和物理关系崩坏 | 正确素材、3D 资产或新生成的局部片段 | 保留正常区域，换主体或重做小段 | 连背景和摄影机运动都不连贯时重新生成整镜头 |

Adobe After Effects 可作为操作参照。[Mocha AE 四角定位](https://helpx.adobe.com/after-effects/desktop/animate-in-after-effects/track-motion/tracking-stabilizing-motion-cs5.html) 用于透视替换屏幕，[Object Matte](https://helpx.adobe.com/after-effects/desktop/roto-brush-and-refine-matte/roto-brush/object-matte.html) 允许选择、传播和冻结，[克隆图章](https://helpx.adobe.com/after-effects/desktop/drawing-painting-and-paths/paint-tools-and-paint-strokes/paint-tools-brush-clone-stamp.html) 可以借指定时间的画面，[内容识别填充](https://helpx.adobe.com/after-effects/desktop/remove-objects-from-your-videos/content-aware-fill.html) 可借干净参考帧。以下分别核实自己的实现，效果质量仍需对拍。

## 2　第一项商业验证，用标准设计稿替换整块错误标签

假设一条 5 秒、30 fps 的纸盒广告，包装在转动，手指在中段掠过。盒面几何可信，印刷内容持续变形。保留底片，新增可换稿的标签预合成和手部遮罩。如果新稿完整盖住旧字，省去擦除和填充。

1. **用稳定纹理带动标签。** 选原片为跟踪源，目标为设计稿图层。`track.new` 选 `perspective`，用 `track.setPoint` 依次指定左上、右上、左下、右下。特征点与标签四角可以分开，`attachOffset` 随四点计算出的透视变换移动。避开每帧变化的字、镜面反光和手指。见 [跟踪参数](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/track.rs#L24-L78)、[附着点变换](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/analysis/tracking.rs#L73-L99) 和 [原片取样](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/analysis/tracking.rs#L169-L199)。
2. **逐段跟踪，核实可靠性。** 默认置信度阈值为 80，低于阈值默认适应新纹理。首轮试验建议显式设为 `action=stop`，再从可靠帧重跟。`track.analyze` 返回的帧数是计划步数，中止前的数据仍可写入工程。`attach_track` 用第一个点的关键帧时刻读取其他点的求值。验收要核对四组原始键的时间集合、置信度、独立验证点和遮挡后恢复。见 [默认策略](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/project/src/tracking.rs#L165-L176)、[返回值](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/track.rs#L453-L462)、[部分回写](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/analysis/tracking.rs#L348-L371)、[读键行为](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/analysis/tracking.rs#L416-L430)。
3. **将正确内容映回画面。** `track.apply` 把点转换到目标特效空间，新增 Corner Pin，给各角写键。渲染器按投影矩阵采样。重试需替换由此次任务管理的效果，避免重复叠加。贴图应匹配原片透视、光照、反光、锐度和运动模糊。见 [写入四角](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/analysis/tracking.rs#L496-L528)、[实际变形](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/effects/src/distort.rs#L390-L415)。
4. **让手仍然盖在新包装上。** 将手部提取到独立遮罩层，用 `layer.setTrackMatte` 的 `alphaInverted` 作用于完成透视变形的标签层，保留底片。普通层内路径蒙版早于效果，直接给设计稿画屏幕空间手形会一起被变形。见 [渲染顺序](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/render/src/lib.rs#L1-L7)、[轨道遮罩](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/render/src/layers.rs#L739-L769)。半透明边缘还要检查旧色污染。
5. **把换标变成可复用的生产步骤。** 正确稿、字体及商品规格按版本保存。用 [实例媒体覆盖](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/essential.rs#L643-L661) 或 [图层源替换](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/layer/replace.rs#L50-L78) 保留动画。换另一条底片时重算跟踪与遮罩。[模板导出](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/essential.rs#L843-L866) 只打包能读取的媒体，交付前重开并核对清单。

### 两个已计算的反例

**四角误差为零，内部仍能错位。** 借用 [仓库合成测试](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/tests/track.rs#L264-L326) 的终点矩阵，取 320×180 平面，先做投影，再给投影后的横坐标加上 `8 sin(πx/320) sin(πy/180)` 像素，其中 x、y 是原平面坐标。用四角反求透视矩阵，另用中心和四个四分之一位置做验证。数值计算得到四角最大误差小于 10⁻⁹ 像素，中心误差 8 像素，另外四点各 4 像素，五点均方根误差 5.06 像素。去掉局部变形，五点误差均接近零。这是构造的几何反例。实际验收要另留盒面纹理、折线或印刷边界作为检查点，不能拿参与拟合的四点自证。

**手指半透明边缘会漏旧标签。** 设在线性空间中，手指覆盖率为 a，前景为 F，旧标签为 B，新标签为 N。原像素是 `P=aF+(1−a)B`。把新标签用反相遮罩合回去得到 `aP+(1−a)N`，与理想的 `aF+(1−a)N` 相差 `a(1−a)(B−F)`。以 a=0.5、F=0.6、B=1、N=0 为例，前者为 0.40，理想值为 0.30。完全遮挡和无遮挡时误差为零。实际处理要检查柔边，必要时从干净底图估计前景颜色、去污染或手工补边。以上只验证数学关系，没有渲染真实片段。

**可复用的增强路径。** [区域跟踪器](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/track/src/mask.rs#L147-L183) 最多提取 500 个特征，使用正反跟踪和 RANSAC 拟合，可从透视降到仿射、相似或平移。目前 [引擎](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/analysis/mask_track.rs#L229-L244) 主要用变换更新路径。可将逐步变换、内点数、实际模型和独立验证误差暴露给 SDK，累计到参考帧后再驱动贴标。出现降级或持续漂移时要求复核。

## 3　前景保护和背景清除之间有一个缺口

### 分割工具的选择

- **快速圈选**　[Object Matte](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/roto_cmds.rs#L66-L96) 接收图层像素坐标点和可选框，以图层帧为参考，默认前后各 30 帧，单向上限 600 帧。[状态](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/roto_cmds.rs#L687-L705) 可确认哪些帧算过、是否冻结。它没有在此处返回逐帧遮挡置信度。
- **遮挡和重入**　Roto Brush 可用前景、背景和边缘笔触。[传播分支](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/analysis/roto.rs#L609-L681) 只有在非 Object Matte 的传播任务且跟踪器可用时才走整段跟踪。原生版另装 SAM 2 权重，失败可能回到经典算法。[roto.status](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/roto_cmds.rs#L477-L517) 可拿二值蒙版和实际跟踪帧的置信度、遮挡信息。检查所用模型、帧来源和提示。
- **边界验收**　[二值 IoU](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/track/src/roto.rs#L1286-L1295) 比较的是交集占并集的比例，函数按较短输入配对，空并集给 1。先校验两张蒙版尺寸和目标是否该出现。[最终渲染](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/effects/src/roto.rs#L1214-L1265) 还会处理邻帧、精修边缘和颜色污染，必须在新背景上看合成结果。

上游的 [24 帧合成圆盘基准](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/docs/roto-brush-sam2.md#L180-L195) 中，遮挡组平均 IoU 为经典算法 0.491、MobileSAM 0.494、SAM 2.1 Tiny 0.989。另一次 [模型大小对照](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/docs/roto-brush-sam2.md#L74-L90) 中，Large 在目标出画重入后的 IoU 只有 0.110。基准支持先试 Tiny，真实手指、反光、发丝仍需单测。[权重依赖测试](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/tests/roto.rs#L772-L787) 缺环境变量时会直接返回，不能拿 CI 成功证明跑过权重。

### 为什么不能圈完就直接发填充命令

[contentFill.generate 的输入](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/content_fill.rs#L111-L136) 调用 `layer_input(ctx, layer, 0)`，把 alpha 小于 0.5 的像素视作缺失。[渲染器](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/render/src/pipeline.rs#L1686-L1721) 在这里读源与路径蒙版，跳过该层的全部效果。原本完全不透明的素材即使加了反相 Object Matte，同层填充也读不到该效果挖出的洞。

仓库里 [名称同时包含抠像和填充的测试](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/automation/tests/it/tracking.rs#L128-L151) 在验证抠像中心和面积后，移除效果，另加一个矩形减法蒙版，然后只检查第 0、6 帧各一个位置的亮度。它没有验证“分割输出直接驱动清除”。

| 选择 | 具体处理 | 注意事项 |
|---|---|---|
| 用现有命令验证 | 在副本上加减法路径蒙版，必要时 [track.mask](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/mask_interp.rs#L17-L30) 逐帧追踪，再运行填充 | 蒙版要包住瑕疵及相关阴影，不能把整段运动路径始终挖空，否则可借背景会减少 |
| 用已有抠像结果 | 在独立副本内反相抠像，预合成得到实际透明洞，外层先渲染一帧确认 alpha 再填 | [移入预合成](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/layer/timing.rs#L289-L325) 可能移除跨层父级或轨道遮罩。该组合需集成验证 |
| 推荐的原生 SDK | [FillInput](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/raster/src/inpaint.rs#L1063-L1072) 接收等尺寸帧、逐帧 HoleMask、多张带索引的完整参考图，[fill_sequence_with](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/raster/src/inpaint.rs#L1332-L1345) 可逐帧回调 | 需开发蒙版转换、色彩处理、临时输出和工程提交。保留浮点数据与独立柔边，仅发布批准区域 |

### 填充方法及潜在误改

[Object](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/raster/src/inpaint.rs#L14-L32) 先沿双向光流找在其他帧露出的像素，再用 PatchMatch 补剩余纹理。Surface 将一次合成的纹理随运动传播，适合刚性平面。Edge Blend 只从各帧边界向内平滑，适合纯色背景。需要精确商标、序列号和价格时，优先使用可信稿件覆盖。

1. [命令侧参考图](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/content_fill.rs#L434-L446) 接受单组参考图层及时间。图中仍有透明洞时不会加入，时间会映射到处理范围最近的帧。应记录参考是否真正生效。
2. 对 Object 与 Surface，[底层会把参考时刻整张图设为已知](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/raster/src/inpaint.rs#L1387-L1448)。把同一机位的原帧与已对齐补丁合成干净参考，避免用另一张相似但构图不同的生成图直接替换整帧。
3. 现有命令按完整图层尺寸输出 [8 位 PNG](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/content_fill.rs#L133-L137)，超出 0 到 1 的通道值会被截断。[新填充层](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/content_fill.rs#L676-L699) 复制父级、3D 开关和变换，不能假定自动继承完整效果栈。保留原片，把修复结果限制在修复带，再统一调色。
4. **要读的帧可以多于要改的帧。** 分析范围带上同一镜头内可靠的前后好帧，输出只覆盖批准的坏帧与区域。分离供算法找素材的二值洞、实际混合用的柔边和绝不能动的保护区。仅处理第 41 帧且不传参考，就借不到第 40 和 42 帧。

### 轻量运行的实际代价

依据 [原生填充的预检公式](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/content_fill.rs#L221-L272) 代入计算。Object、Surface 的临时盘估算约为宽 × 高 × 帧数 × 32 × 1.1 字节。下表按 8 个工作线程、开光照修正、磁盘暂存、十进制 GB 计算，不含宿主和解码器常驻开销。预检估计与实测峰值需要分开记录。

| 图层尺寸与分析时长 | 临时盘预检 | 内存预检 |
|---|---:|---:|
| 1920×1080，60 帧 | 4.38 GB | 2.65 GB |
| 1920×1080，12 帧 | 0.88 GB | 2.60 GB |
| 3840×2160，60 帧 | 17.52 GB | 10.60 GB |
| 640×360，60 帧 | 0.49 GB | 0.29 GB |

[现有命令](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/content_fill.rs#L544-L562) 根据源图层大小和工作区建计划。只画一个小蒙版不会给整条处理链自动降分辨率。缩短范围主要减磁盘，控制并发和实际处理宽高才能明显压低工作内存。建议 SDK 做包含运动范围与纹理余量的裁切，保留原坐标映射，和完整画幅的结果对照。640×360 一行只展示缩小实际处理区域的量级。

## 4　借好帧修坏帧，以及防抖、闪烁的适用条件

**例子**　原速同帧率镜头，第 41 帧出现局部突变，40 和 42 正常。先确认没有切镜、明显遮挡、嘴形关键动作和突然出现的新物体。优先保留原视频节拍、配音和音效。

- 画面近乎静止，可用 [paint.stroke](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/paint.rs#L320-L385) 的 `kind=clone`、`durationMode=singleFrame`，以锁定源时间或时间偏移借好帧。运动需要先对齐。同层异时取样失败时有 [回落当前帧](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/effects/src/paint.rs#L706-L727) 的分支。对于变速图层，要先换算图层时间并检查实际持续范围。
- 画面有可匹配运动，可将 40、42 两帧单独排成相邻的两帧，在外层取中间时刻。[合成开关](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/comp.rs#L236-L247) 开启帧混合，[图层模式](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/layer_menu.rs#L95-L108) 设 `pixelMotion`，内层关闭 [保留帧率](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/render/src/eval.rs#L159-L169) 以免时间向下取整。此组合需要工程实测。普通 [源帧混合](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/render/src/pipeline.rs#L1367-L1398) 在整数时刻照读第 41 帧，40.5 和 41.5 都可能掺入坏帧。[Timewarp](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/effects/src/time_fx.rs#L832-L860) 也按相邻帧取样。
- SDK 可以直接将 40、42 两张同尺寸好帧交给 [flow::interpolate](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/raster/src/flow.rs#L290-L312)，取 0.5，再仅对 41 的坏区混合。这个函数做块匹配和双侧采样，尺寸不一致会退成混合。对交叉运动和新露出的背景要检查虚影。实际变帧率素材用源时间戳确定比例。原声独立保留，[音频重采样](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/render/src/audio.rs#L198-L218) 与 [视频时间重映射](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/render/src/eval.rs#L142-L157) 要分开校验。

| 问题 | 相关实现 | 可验证的结果和局限 |
|---|---|---|
| 意外的机位微抖 | [warp.status](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/warp_cmds.rs#L79-L115) | 查特征数、内点、裁切和放大，再量残余抖动和商品是否出框。缺分析、尺寸不符可 [原样返回](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/effects/src/warp_stab.rs#L362-L369) |
| 全局曝光或色调跳变 | [Color Stabilizer](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/effects/src/ocio/effects.rs#L421-L470) | 用同一材质的动态采样点对齐参考帧。经过高光和遮挡时暂停采样，保留有意灯光 |
| 静态背景颗粒闪动 | [Remove Grain](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/effects/src/noise.rs#L592-L621) | 根据邻帧同位置颜色差加权。[Reduce Interlace Flicker](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/effects/src/blur2.rs#L634-L643) 是纵向模糊，不能借此消除 AI 改画五官或材质 |
| 衣角、局部轮廓轻微形变 | [Puppet 变形测试](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/render/src/tests/paint.rs#L86-L113)、[控制点与空对象绑定](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/tests/paint.rs#L476-L505) | 可隔离局部再调控制点。大面积缺失的解剖结构和正确身份需要外部参考。[Face Track Points](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/effects/src/face_track.rs#L1-L10) 只给测量数据 |
| 主体已坏但布景和运镜可用 | [相机求解状态](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/camera_cmds.rs#L193-L234) | 查看 solvedFrames、partial 和平均误差。相机缓慢移动且背景刚性时可尝试放入正确产品。相机解算不提供产品自身的运动、光影与接触关系 |

### 现有测试能支持什么结论

| 测试 | 源码中的断言 | 仍缺的真实验证 |
|---|---|---|
| [四点透视](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/tests/track.rs#L264-L326) | 各角写 13 帧的键，第 6、12 帧角点误差 < 0.35 像素 | 快速运动、反光、手指经过及内部非刚性形变 |
| [时序填充](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/raster/src/inpaint.rs#L1714-L1774) | 96×64 合成背景，8 帧，18×18 缺口，洞内逐帧峰值信噪比 > 26 dB | 高清纹理、字幕残留、正常区域不变和时间接缝 |
| [光流插值](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/render/src/tests/frame_blend.rs#L133-L143) | 128×96 平移图案，光流平均绝对误差小于直接混合的 30% | 受损区定位、跳过坏帧、遮挡与运动模糊 |
| [稳定](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/tests/mask_warp.rs#L358-L378) | 25 帧合成抖动样本，处理后指标小于原值 20% | 跟拍中的刻意运动、商品轮廓与构图保持 |

## 5　怎样接入现有开发路线

### 把定位、修复和交付拆开验收

1. **定位缺陷。** 先让用户在轻量 Viewer 点或框出错误，标记不能改的对象与时间。[场景分析](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/engine/src/cmd/scene_detect.rs#L54-L77) 已经计算相邻帧差异，可辅助划分镜头。[多帧联络表](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/automation/src/sheet.rs#L1-L4) 可用于粗看，单帧异常还要逐帧扫。未发现能自动核对商品、文案、身份和手部结构的完整流程。拟加入标准稿比对、OCR、运动补偿后的局部残差，配合视觉模型筛疑点。把有意的闪光、遮挡、转场列为负样本。
2. **提交局部候选。** 沿用 [原生 SDK 方案](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/docs/native-sdk.zh-CN.md#L1-L17)。一次计划明确原素材哈希、工程版本、图层 ID、源与合成时间映射、分析范围、发布范围、待修区、保护区、可信参考与预算。原生后台在隔离副本生成候选和浮点补丁，确认版本与输入未变后，以一次可撤销的工程变更接入。任务失败不发布半成品。长时间分析不持有编辑事务。
3. **验收合成。** 在同样色彩管线和相同设置下，比对未编码的整段原始对照与修复输出。局部操作检查保护区、区间外和遮挡边界。防抖或全局调色改用构图、稳定性和色彩指标。播放检查修复前后的接缝，重开工程、撤销重做及导出后再查一次。[现有像素测试工具](https://github.com/Beritwu/effectcraft/blob/c1994d8f15168af0c31225f78d85fdf2ae3b1e0a/crates/automation/tests/it/harness.rs#L96-L126) 可辅助计算覆盖、差值和中心。最终以品牌内容正确且整段通过审片为准。
4. **判断是否需要外部生成。** 有可信像素时先借用，有标准稿时优先替换。缺失内容可限于已标注的局部片段生成，再由原生合成接回。若主体结构持续错误，保留可用背景和运动，换商品素材或重做主体。只有镜头整体不成立或返修代价过高时再整镜头重生。对同一创意多次生成的片段，先检验几何、光照、动作相位和遮挡，合格后可互借局部。
5. **留下可复用成果。** 保存原片和好段、审核过的设计稿、轨迹、蒙版、干净底图、适用时段、色彩空间、版本与来源。换语言或新价格只改设计稿实例。新镜头复用工序，逐镜头验证轨迹。回收资产和最终采用镜头分别记账。

### 我建议的第一轮实片试验

按预先定义的缺陷连续收集 30 条原始弃片，平面错字、瞬时坏帧、移动杂物各 8 条，另取 6 条主体结构持续变化的困难片。再留 6 条正常片作误报对照，覆盖刻意的闪光、遮挡和运镜。多次采样的同一创意单列，避免把近似片段当独立样本。这是建议的试验规模，尚未采集。

- **对照**　同一条创意分别走整镜头重生、只靠剪辑避错、局部后期修复。需要外部局部生成的单列。固定每条的时间与费用上限，记录失败、重试、放弃和全部人工分钟。打乱版本顺序，由未参与修复的人正常速度看完整镜头，再作逐帧复核。
- **换标**　对照批准稿检查每个可见字符、规格和图形。记录验证点误差中位数、P95、最大误差、漂移帧和重跟次数。加入一次换语言版本，检查旧字、手指边缘及对其他版本的影响。
- **坏帧**　用原本正常的片段人为隐藏一个区域或一帧，保留真值。对照克隆、光流和原画面，检查是否误读坏帧、是否损坏正常区域、是否产生重影。再用真实生成错误作盲评。
- **清除**　准备同机位有物体和无物体的对照，再试真实生成素材。报告缺陷区域、边界带和保护区的误差。无干净真值时不能用人为虚构的分数替代审片。
- **产品决策**　分别报告每类尝试数、整镜头合格数、可采用秒数、受保护区域误改次数、正常片误报、人工分钟、磁盘和内存峰值。用全部尝试的模型费用、算力和人工成本之和除以审核通过的有效秒数，零通过单列。局部修复失败后重生的成本也应计入该路线。已经花掉的原始生成成本在各路线保持同一口径。

Adobe 官方的 [AI Assistant](https://helpx.adobe.com/after-effects/desktop/work-with-after-effects-ai-assistant/after-effects-ai-assistant-overview.html) 已介绍生成素材与工程编辑，[自定义 Skills](https://helpx.adobe.com/after-effects/desktop/work-with-after-effects-ai-assistant/create-a-custom-skill.html) 也有对应说明。建议用“同一预算下多交付多少合格镜头、改一个版本要多久、能否保住已通过的内容”来判断这套工具的商业价值。
