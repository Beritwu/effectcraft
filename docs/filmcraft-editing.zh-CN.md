# FilmCraft 剪辑与 EffectCraft 合成联动需求

**Beritwu/effectcraft · 2026-12-14 · v0.2 · 设计待实现**

关联 [轻量预览器主需求](agent-viewer.zh-CN.md) 和 [逐帧验收数据](filmcraft-cases.v1.json)。本次核查基于 [EffectCraft 0.26.0](https://github.com/Beritwu/effectcraft/tree/30b735c0f3862a756d910fad82c5e784ee2aa25e)（下称 EC）及其 [Cargo.toml](../Cargo.toml) 锁定的 [FilmCraft 0.20.1](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/Cargo.toml)（下称 FC）。下文路径和原生命令针对该版本。联合会话、绑定、撤销、错误码和验收结果均为开发目标，尚未做双引擎联调。

**调用架构**遵循 [原生 Rust 运行时与强类型 SDK](native-sdk.zh-CN.md)。EC 与 FC 共享计划和回执语义。协调器一次提交一个联动意图，FC 工作进程在本地执行类型化子计划。以下原生命令名和 JSON 样例用于定位原实现、说明参数含义和建立行为对照。正式路径不依赖 MCP、CLI 或通用命令批处理。

## 1. 先交付一条能剪、能改、能出片的流程

用户在浏览器或可打开同一页面的 Agent 侧窗粗剪三个镜头，点中第二个镜头里的光环，要求「只把第 4 到第 6 秒右手光环放大 20%，跟手轨迹、亮度和声音不动」。再把这个镜头往前剪短几帧，特效仍对准同一动作。可以逐帧比对、撤销、重开、继续修改并导出整片。

- **默认仍是独立合成。** 保留主需求 M0–M4 的交付范围。可选剪辑模式才启动本地 FC 工作进程。关闭时不用安装 FC 桌面端、加载语音模型或启动额外服务。现有 EC 依赖仍需按构建实测计入体积。
- **只保留一个预览器。** 在已有播放条上增加镜头分界、入出点、轨道候选和“整片 / 当前合成”切换。选中后按需显示剪开、修剪、移动、保留空隙删除、波纹删除、送合成、返回整片。键盘和 Agent 可做同样的事。无需第二套桌面时间线、聊天或素材管理界面。
- **各自保存可编辑工程。** FC 的 `.fcproj` 管序列、剪点、转场、字幕、音轨和整片导出。EC 的 `.ecproj` 管镜头里的图层、遮罩、动画及效果。联动清单记录二者的版本和对应关系。素材、镜头工程、正式渲染文件和预览代理分别管理。整片导出后仍能从镜头返回对应属性。
- **优先做透明叠加。** 可独立绘制的光环、文字、标注等以带透明度的无声视频放入专用轨。依赖底图的变形、擦除、替换等由整镜头模式处理。无法用普通透明叠加精确表示的画面，预演必须说明原因和可选模式。禁止把含底图的合成再次叠在原画面上冒充透明效果。

## 2. 代码能直接支持什么

| 源码证据 | 开发结论 |
| --- | --- |
| EC [时间线转换](../crates/interchange/src/lib.rs)、[导入映射](../crates/interchange/src/import.rs)、[导出映射](../crates/interchange/src/export.rs) | EC 已锁定 FC 的 `codecs/media/frame/color/time/interchange/project/geom` 八个库，尚未引入 `filmcraft-edit/engine/render`。`file.importTimeline` 可把序列转合成。导入不保留效果蒙版，某些变速关键帧退化为平均速度。导出通常每层一轨，不能据此恢复原剪点和绑定。XML、OTIO 只用于交换、排查或迁移，保留丢失报告。 |
| EC [时间线命令](../crates/engine/src/cmd/timeline.rs) 和 [现有像素测试](../crates/host/tests/it/timeline_interop.rs) | `file.exportTimeline` 可隔离图层预渲染，失败项可能仅出现在 `warnings` 中。现有 XML 回读测试两端都是 EC。新增测试必须让 FC 真正导入、保存、重开和导出。 |
| FC [剪辑库](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/edit/src/lib.rs)、[依赖](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/edit/Cargo.toml)、[命令](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/engine/src/commands.rs)、[会话](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/engine/src/lib.rs) | `filmcraft-edit` 直接依赖少，仍需调用方提供序列、媒体边界、最短时长和 ID 分配。从 FC 命令实现中提取共享的类型化剪辑函数，由 FC 原生会话执行。保留联动轨、历史及媒体语义。不要在 EC 里再写一份剪辑算法。 |
| FC [CLI](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/apps/filmcraft-cli/src/main.rs)、[构建特性](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/apps/filmcraft-cli/Cargo.toml)、[MCP](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/automation/src/server.rs) | 锁版 CLI 默认特性列表为空，Whisper 可选，仍依赖 GPU、媒体、渲染、导出等库。先验证本地进程按需启动的成本。`run -` 整批读取 JSONL，不能引用上一条新分配的 ID。正式计划用类型化结果引用，在 FC 进程内解析导入项和新片段 ID。 |
| FC [工程格式](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/format/src/lib.rs)、[序列校验](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/project/src/sequence.rs)、[路径解析](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/engine/src/doc_path.rs) | `sequence.inspect` 只含摘要，缺定格、插帧、完整曲线及字幕轨等信息。读取同一快照的完整强类型数据，再做 `Sequence::check()` 和业务比对。`decode` 只做边界等检查。不能拼摘要重写原生文件。相对素材路径以工程所在目录为基准，副本迁移后逐项校验解析结果。 |

### 正式接入与基线对照

1. **正式执行。** 由本机 SDK 提交类型化剪辑计划。用户选中对象后，协调器冻结版本并通过受限本地 IPC 发送 FC 子计划。FC 工作进程持有自己的 Rust `Session`，在同一受控快照读取完整序列、字幕、锁轨及绑定，使用 `filmcraft-edit` 和原生会话编辑逻辑执行。导入结果引用、剪点计算、校验和媒体 ID 回读均在工作进程内完成。一次有依赖关系的剪辑计划无需 Agent 逐条往返。
2. **访问边界。** 只有已限制文件访问的进程可接工作工程。沿用 EC [目录限制](../crates/automation/src/confine.rs) 和 [输出保护](../crates/engine/src/output_guard.rs)，校验工程内间接引用、代理、临时文件、软链接和导出路径。工作进程也执行同一策略，缺授权根拒绝启动联动。网页和外部 Agent 只访问会话白名单，不转发任意 FC 指令、路径或脚本。
3. **版本与兼容。** 采用锁版 `filmcraft-format` 和原生结构校验。需要复用命令中的私有逻辑时先提取类型化函数，让原注册命令和工作进程共享实现。EC 默认构建不新增 FC 应用依赖。跨工程流程允许分阶段准备、校验和发布，统一返回一份联合回执。后续进程内共享与版本升级各自验证。

4. **仅作基线。** 在 FC 锁版运行 `cargo build --locked --release -p filmcraft-cli --no-default-features` 和 `cargo tree --locked -e normal -p filmcraft-cli`，与 EC 原版比较。旧 `sequence.open`、`project.inspect`、`sequence.inspect`、`captions.list` 可核对结果。锁版 `cli_mcp` 没有 EC 的读写根参数，`doc_inspect` 分次加锁，均不能承担正式执行和一致快照。

## 3. 从画面选中到准确的时间和对象

### 身份与接口

沿用主需求 `viewer.frame`、`viewer.pick`、`selection.get`、`edit.preview`、`edit.apply`。以下字段是联动模式新增契约，名称待实现确认。显示名称、轨道序号和文件路径只帮助人识别。

| 对象 | 必须携带或由会话可追溯的数据 |
| --- | --- |
| 实际显示帧 | `frameRef`、联合会话、清单版本、FC 和 EC 各自的工程代次与版本、序列 ID、实际序列 Tick、帧率分数、视图矩阵、渲染选项、所见母版或代理的哈希。区分当前成片与未应用草稿 |
| 片段引用 | `sequenceId → trackId → clipId → itemId`、嵌套实例路径、媒体内容指纹、源入点、序列范围、变速与定格、源和序列帧率、像素宽高比、链接组及锁状态。`ClipId` 是一次放置，`ItemId` 是可被多次放置的素材 |
| 联动清单 | `bindingId`、工作模式、原片段引用、对应 `.ecproj` 和 `compId`、原素材与合成的时间原点、前后余量、空间映射、负责每项效果的一端、正式文件和可选代理的哈希、回片的独立 `itemId/trackId/clipId`。所有引用均指明工程和版本 |
| 用户选区 | 已确认的原片段、绑定、合成实例路径、`layerId/propertyUid`、选区时间域和半开范围。按 [属性查询](../crates/engine/src/cmd/query.rs) 回读旧值。严格验证 [图层 ID](../crates/engine/src/cmd/params.rs)，不回退到同名对象、当前选择或序号 |
| 预演与提交 | `operation`、`requestId`、`planRef`、预期版本、实际差异、受影响轨道及帧、剪点与绑定变化、警告及对照帧。提交返回新版本、撤销引用和刷新状态。用户授权范围外有变化则停止，重新给出计划 |

联动动作分为 `timeline`（剪辑）、`attach`（送合成并回片）、`revise`（修改既有绑定）、`detach`（恢复原片并保留可编辑工程）与 `rebind`（显式重新定位）。它们复用 `edit.preview` 和 `edit.apply`，不开放任意命令入口。预演至少列出原片、音频、字幕、特效轨各自的增删位移，提交后用实际差异对照计划。若只选中 B，默认作用域为 B 这一次放置。

跨 Web 传输的 ID、版本与 Tick 用十进制字符串，Rust 校验类型、符号、范围和溢出后再按相应引擎要求传数值。工程重开或进程重启要更新代次。持久绑定经内容和实例路径复核后可恢复，旧帧、选区和预演令牌不可复用。

### 时间与空间

- 两端同为每秒 `254016000000` Tick，见 EC [编译期断言](../crates/interchange/src/lib.rs)。采用从零开始的帧号、分数帧率和 `[start,end)`。时间码只用于显示。分别保留序列时间、实际源画面采样、FC 效果时间、EC 合成时间与各层时间。原生计划传类型化 Tick。兼容路径调用 EC [属性写入](../crates/engine/src/cmd/prop.rs) 时明确 `timeBase: "comp"`，秒数只在原生命令边界换算，回读确认命中。
- FC [TrackItem](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/project/src/track.rs#L193-L222) 的 `source_time_at` 与 `effect_time_at` 在定格时可不同。反向取样减一个 Tick，[渲染器](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/render/src/lib.rs#L663-L705) 还会按媒体帧率向下对齐。插帧可能读取邻帧。变速曲线、光流、定格等必须跟随实际求值，不能仅换算区间首尾。多个序列帧共用同一源帧时，先确认按序列独立修改还是共享修改。
- 按 FC [序列合成顺序](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/render/src/lib.rs#L232-L301) 查轨道、转场的两端、调整层与可见片段。转场可能采样剪点外的素材。点在混合区域时列出来源并允许切换。普通二维片段按显示区域、设备像素比、预览缩放、[motion_matrix](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/render/src/lib.rs#L464-L513) 的逆矩阵、绑定空间、EC [EvalCtx](../crates/render/src/eval.rs) 依次定位。矩阵按效果时间求值，包含锚点、旋转、非均匀缩放及两端像素宽高比。序列空间叠加层只反算自身映射，不再套一次原片运动。
- 从渲染好的视频点回 EC 时，先用回片 `ClipId` 找绑定，再请求对应版本 EC 的图层候选与覆盖信息。点击透明洞应能选到底层。代理过旧、效果不可逆、多个来源或版本不同，允许切换到原合成隔离查看，不能猜测目标写入。未建立图层或轨迹的实拍物体只能作为跟踪或遮罩起点。

<a name="fc-effect-time"></a>

#### 五种时间的联动样例

D00-02 保留 [SDK 四种时间域](native-sdk.zh-CN.md)，联动记录另带 FC 效果求值 Tick。D00-03 在同一片段实例和版本上分别读取画面采样与效果求值时间。下表按 [测试向量](filmcraft-cases.v1.json) 的 30 fps 整帧表示，每帧 8467200000 Tick。T04 的附加探针使用时间原点在合成第 6 帧、无拉伸且无重映射的测试层。序列 `[120,180)` 映射到合成 `[42,102)`，该层对应 `[36,96)`。只在求图层键时间时做这一步转换，区间修饰仍按合成时间判定。

| 样例 | 序列帧 | 源画面帧 | FC 效果帧 | EC 合成帧 | 图层帧 |
| --- | ---: | ---: | ---: | ---: | ---: |
| T04 原片 B，附加探针 | 126 | 66 | 66 | 48 | 42 |
| T10 定格，holdFilters=false | 130 | 45 | 50 | — | — |
| T10 定格，holdFilters=true | 130 | 45 | 45 | — | — |

定格样例未绑定 EC，缺项保持空值，禁止填 0 或沿用上一片段的时间。关闭效果定格时，画面取 `381024000000` Tick，效果取 `423360000000` Tick。打开后两者均取前者。核对 IPC、Web 十进制字符串往返及重开后的值，保留原始 Tick 与解码帧。缺少必要时间或错用源采样代替效果时间时拒绝精确写入，不改原片、版本和历史。C3 只验未支持路径的安全拒绝，C4 才验定格实际求值与画面。

## 4. 先跑通剪辑与透明回片

### 4.1 剪辑操作和绑定变化

在隔离副本中执行类型化操作，按 [FC 注册命令](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/engine/src/commands.rs) 的行为核对结果。显式指定序列、目标、位置、轨道、联动选项及时间单位。遇到依赖活动状态的命令，先固定并核对状态。对比前后的完整序列，报告实际剪点、轨道、增删移动、链接、字幕、标记与所有绑定变化。

| 操作 | 调用与约束 | 对已绑定镜头的处理 |
| --- | --- | --- |
| 导入与排片 | `file.import` 固定 `replace:false`，否则可能新建工程。核对 `errors`、类型、返回数量和媒体元数据。`timeline.place` 明确插入或覆盖、音视频轨和流开关。`sourceIn` 的帧按源帧率解读，`duration` 按序列帧率。起止各自吸附后回读 | 新放置有新身份。同一素材的第二次使用默认独立，插入和覆盖引发的隐式切分也要处理 |
| 切开和复制 | [timeline.razor](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/engine/src/commands.rs#L3623-L3635) 必须给目标 `clip` 和时间，明确 `sequence.linkedSelection`。省略片段和轨道可能切全部未锁轨，仅返回 `cuts` 数量。[剪辑实现](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/edit/src/lib.rs#L92-L132) 会为右半段分配新 ID | 按前后结构及来源建立左右映射，原选区失效。同步切开绑定的叠加片，保留源时间偏移。首次独立修改时分离两侧可写合成。无法确定对应关系时标为待重绑 |
| 修剪和移动 | `timeline.trim` 显式给边和模式，记录实际 `delta`。`timeline.move` 核对被挤走、覆盖或跟随的片段。先显示锁轨、同步锁、链接音频及组成员的真实变化 | 移动时同步平移回片。内缩时裁可见窗口，保持同一动作的源帧对应。外延超余量时重新取材和渲染，素材不足明确指出缺几帧，不能拉长末帧 |
| 删除和抽取 | `timeline.delete` 明确 `clips` 和 `ripple`。`sequence.lift` 和 `sequence.extract` 依赖目标轨和入出点，[in_out_range](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/engine/src/commands.rs#L4386-L4394) 会给 `mark_out` 加一帧。外部 `[120,180)` 传入点 120、出点 179 对应的 Tick，实际应处理 60 帧。区分留空和后段前移 | 删除时解除当前实例，保留历史版本。波纹编辑核对音频、字幕、标记和后续绑定的位移，避免 FC 已移动后协调器再移动一次 |
| 精剪和变速 | `timeline.roll`、`timeline.slip`、`timeline.slide` 分别核对相邻剪点、源入点、前后片段。`clip.speedDuration` 用百分比，2 倍传 `200`，显式给 `reverse`、`ripple` 和 `interpolation` | 滑移源内容、倒放、变速或换源均需重算映射与跟踪有效性。不能证明同步时，阻止沿用旧特效导出。允许取消、重绑或明确解除联动 |

### 4.2 首个可复现样例

用程序生成带帧号、定位点、两路可辨认音频的 1920 × 1080、30 fps、240 帧工程。时间线 V1 依次为 A `[0,90)`、B `[90,210)`、C `[210,240)`。A 与 B 使用同一素材且都从源第 30 帧开始。A1 为关联声音，A2 为独立配乐。第一轮用恒速正放、同尺寸方形像素、无额外变换或转场的 SDR 镜头。B 绑定两个同名光环，缩放随时间变化。基线关闭跨帧采样和运动模糊，后续单独验证时域效果。先保存未放大的对照版本。

1. **从 B 送合成。** B 使用源 `[30,150)`。前后各留 12 帧，EC 合成含源 `[18,162)` 共 144 帧。用 [comp.new](../crates/engine/src/cmd/comp.rs)、[file.import](../crates/engine/src/cmd/file.rs)、[layer.addItem](../crates/engine/src/cmd/layer/create.rs) 建底图参照。整段源作参照时图层起点为 −18 帧，合成入出点为 0 与 144 帧。用 [layer.setSwitch](../crates/engine/src/cmd/layer/switches.rs) 显式设 `guide=true`、`audio=false`。回读参照帧并验证渲染时排除它。
2. **定位和修改。** 在 B 内，源帧为 `序列帧 − 90 + 30`，合成帧为 `序列帧 − 90 + 12`。序列 126 对应源 66、合成 48。序列 36 也显示源 66，但属于 A。只把 B 的 `[120,180)` 映射到合成 `[42,102)`，在原曲线上将目标 XY 缩放乘 1.2。沿用主需求 A04 的区间保护与撤销语义。
3. **渲染正式媒体。** 在 EC 丢弃式渲染副本中清空无关排队项，隔离自动保存和模板。参考 [队列命令](../crates/engine/src/cmd/render_queue.rs) 与 [队列执行](../crates/engine/src/render_queue.rs)。以下是 `renderQueue.add` 的参数样例，`comp` 取运行时 ID，`output` 由协调器分配到授权的唯一新路径。

```json
{
  "comp": 7, "output": "stage/b-001.mov",
  "timeSpan": "comp", "frameRate": null, "resolution": "full",
  "proxyUse": "none", "guideLayers": "allOff", "skipExisting": false,
  "format": "prores", "proresProfile": "4444", "channels": "rgba",
  "color": "straight", "audio": "off", "crop": false, "resize": false
}
```

4. **核验输出。** 用返回的 `item` 核验唯一排队项及输出设置，必要时用 `renderQueue.setOutputModule` 设置 `postRenderAction: "none"`。禁用会导入并替换合成引用的 `render.preRender`。调用 `renderQueue.render` 显式传 `wait:true, allowMissing:false`，它处理全部排队项且默认允许缺素材。检查目标终态、实际路径、144 帧、无音轨、帧率、透明度及散列。不能以命令返回成功作为完成依据。
5. **只回一条视频。** 在 FC 副本导入经验证的正式母版，令本次返回的媒体 ID 为示例中的 501。首次调用 [timeline.place](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/engine/src/commands.rs#L1248-L1344) 和 [新轨逻辑](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/engine/src/sequence_tools.rs#L898-L923)。下列原生命令参数使用整数 Tick，分别对应序列起点 90 帧、母版入点 12 帧、时长 120 帧。校验新轨层级、可见性、混合及默认媒体缩放。若原片上方已有会改变遮挡关系的轨道，先给出准确插入位置，不能直接置顶。

```json
{
  "item": 501, "track": "new",
  "time": 762048000000, "sourceIn": 101606400000, "duration": 1016064000000,
  "video": true, "audio": false, "insert": false, "matchSequence": false
}
```

6. **反复返修。** 回读 `clips`，定位实际轨道和回片 ID，记录与原 B 的绑定。再次修改时只更新这个已验证的叠加实例，按新母版原点重算入点，保留实际时长和层级。若用删除再放置，必须在隔离副本完成，更新新 ID 并确认没有覆盖邻片。一个绑定始终只有一个生效的回片。既不重新添加音频，也不把旧回片当作 EC 新底图。
7. **重开并导出。** 按第 5 节保存，关闭两个工作进程后重新加载。FC [file.exportMedia](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/engine/src/export_tools.rs#L612-L647) 显式指定 `sequence`、新路径、`range:"entire"` 和 `wait:true`，异步时按 `job` 查询 `jobs.list` 到终态。检查错误、警告、`offlineMedia` 为空并解码实际成片。保留编码前对照帧及混音 PCM。导出失败不覆盖旧成片。

### 4.3 整镜头回片与画质

- 对变形、擦除等无法独立叠加的镜头保留原片引用，在 EC 渲染带底图的完整画面。FC 只更换目标视频实例的读取来源。逐项记录裁切、变速、运动、调色、蒙版和转场由谁求值。默认保留 FC 的剪辑与混音，已经烘焙到画面的处理不能再算第二遍。媒体时间原点变化时同步换算 FC 的效果关键帧，未验证的映射停止提交。
- [clip.replaceFromBin](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/engine/src/clip_ops/replace.rs) 会按链接扩展、改名和标签、清定格与多机位。`keepSourceIn` 也不能保证新旧原点相同。短素材可能已替换且仅返回 `short`。优先在 FC 端用单次 `Session::edit` 严格定位并绑定独立派生媒体。命令试验只能在副本中执行，`clips` 不等于目标集、`short` 或 `sourceInClamped` 非空、链接音频或未授权字段有变化都不得发布。禁止全局重链原素材。
- FC [代理检查](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/engine/src/proxies.rs#L414-L462) 允许时长相差一帧，且 [导出](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/engine/src/export_tools.rs#L512-L542) 使用 `full_res_provider`。必须先绑定正式母版，预览代理只能从同版母版派生。逐项核对帧数、帧率、画幅、色彩及透明度。代理缺失可回退母版，母版离线禁止交付旧图或离线提示帧。
- EC [像素输出](../crates/export/src/pipeline.rs) 和 [编码](../crates/export/src/encode.rs) 的此条 ProRes 路径从 RGBA8 转 10 位。FC [解码](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/codecs/src/video.rs#L737-L775) 后在线性化时[乘透明度](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/frame/src/lib.rs#L609-L614)。先检验 SDR 直通 Alpha 在黑底、白底及彩色背景的边缘。禁止以编码格式推断 HDR 或高位深无损。色彩元数据和误差另存报告。

## 5. 保存、失败恢复与撤销

1. **预演。** 单一协调器持有写权限。冻结联合版本、两份工程的会话代次与版本、媒体指纹、操作参数及授权范围，按 `requestId` 和请求内容去重。对副本执行操作，产生结构差异和候选帧。播放、选中、取消、拒绝均不改变已接受工程或撤销栈。重复提交同一请求返回原结果，同号不同内容报冲突。
2. **暂存。** 每一代使用新的媒体路径和工程文件名。分别用 EC [file.saveCopy](../crates/engine/src/cmd/file_more.rs) 和 FC [file.saveCopy](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/engine/src/commands.rs#L5346-L5377) 或等效受限操作落盘。保证相对引用基准不变，必要时显式重定位。保存可编辑 EC 版本时排除临时队列。保留原始工程、原素材与旧成片。
3. **核验。** 在新进程重开并对比结构、实际引用及内容哈希，核验目标区间、音视频和边界帧。FC 的 [edit_group](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/engine/src/lib.rs#L1077-L1116) 只合并自身可撤销编辑，失败后内部版本可能递增。EC 的单次原生事务只发布本工程的改动。旧 [engine.batch](../crates/engine/src/cmd/batch.rs) 与 MCP 仅作行为对照。不可依赖批命令、两次撤销或多文件逐个改名实现跨工程回滚。
4. **提交。** 重新取得写锁，校验基线版本、会话、文件哈希、全部目标和锁状态。先持久化不可变文件、清单、父版本和请求回执，再在同一文件系统原子切换唯一当前版本指针。外部改盘、超时或失败时保留上一个完整版本。指针已切换但响应丢失时，重试按回执恢复。晚到的渲染不能发布到新版本。
5. **撤销与重做。** 一次联合编辑只对应一个历史项。一次撤销或重做切换到完整的旧内容或新内容，递增会话版本并使旧引用失效。崩溃后按已提交指针恢复，暂存垃圾只在确认未被当前、历史或活动任务引用后清理。单独报告工程已提交、预览失败、成片导出失败三种状态，重试导出不重复编辑。
6. **刷新。** FC [媒体池](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/engine/src/media_pool.rs) 和 [预览缓存](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/render/src/preview.rs) 不能单靠同名覆盖保证刷新。缓存键纳入清单和绑定版本、素材与合成哈希、渲染设定、母版或代理身份、时间映射。把 EC 失效范围反投影到所有实例，考虑转场余量及跨帧采样。不能证明范围时扩大到整镜头或整段序列，并与清空缓存重算比对。

建议返回可区分的错误，如 `STALE_SELECTION`、`IMPACT_OUT_OF_SCOPE`、`INSUFFICIENT_HANDLES`、`UNSUPPORTED_MAPPING`、`MASTER_OFFLINE` 和 `VERSION_CONFLICT`。每项给出目标、预期和实际范围、是否已提交、当前可恢复版本及下一步操作。

## 6. 镜头检测与文稿剪辑

- [clip.sceneEditDetection](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/engine/src/scene_detect.rs) 默认 `applyCuts:true`，三个写入选项全关会报错。只分析时使用 [SceneDetector](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/render/src/scene.rs)，或只对可丢弃副本执行并显式 `wait:true`。读取 `clips[].cuts`、`mediaCuts` 和警告，显示切点两边的帧。应用确认过的切点前重验版本，重查新片段、同步音频及绑定。不能把探测调用直接发给主工程。
- [transcript.set](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/engine/src/transcript.rs) 支持外部逐词时间戳，按源媒体 Tick 写入。可选本地转写单独安装。按 [sequence_words 和 word_range](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/edit/src/transcript.rs) 从音轨映射，禁用、倒放或定格片段可能没有词。`transcript.inspect` 的词序号 `from..=to` 含末词，映射帧区间向外吸附并右开。每次改剪后重新定位，不能沿用旧词序号。
- `transcript.lift` 留空，`transcript.extract` 抽取并移动后段。`transcript.removePauses` 和 `transcript.removeFillers` 的[范围删除实现](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/edit/src/transcript.rs#L304-L316) 可波及所有未锁轨和同步字幕。中文单独检查分词、标点、停顿及自定义口头语。保护未授权的配乐和特效轨。`transcript.createCaptions` 每次会增加字幕轨，需按请求和已生成轨道去重，保留手改字幕。

## 7. 排期与验收

C0 可与主需求 M0 并行。C1 依赖 P0 的类型化计划与原生工作进程，复用 M2 的真实帧预览，C2 和 C3 复用 M3、M4 的选择与版本控制。**C0–C3 是首版剪辑联动的交付范围**。C4–C6 单独验收，首版遇到暂不支持的行为应能明确拒绝并保留原片。

| 节点 | 开发产物 | 完成依据 |
| --- | --- | --- |
| C0 版本与能力 | 锁版 Rust 工作进程、类型化计划、可重复构建记录、能力与权限探针、基线工程生成器 | T01。对照仅 EC 和开启剪辑后的依赖与资源用量 |
| C1 粗剪与定位 | 导入、排片、分割、修剪、移动、两种删除、完整快照与单一预览 | T02、T07 的基础剪辑部分。分别用人机入口重放同一组操作 |
| C2 透明联动 | 送合成、反查、区间修改、正式母版回片、重复返修、整片导出 | T03–T06。保留真实 FC 导出及关联 EC 工程 |
| C3 变更与恢复 | 绑定跟随剪点、一次撤销、重开、去重、冲突和故障恢复 | T07–T09。另验证 T10–T12 中尚不支持的输入能安全拒绝 |
| C4 高级镜头 | 整镜头替换、复杂时域、空间反解、转场、精剪和实例独立 | T10–T12 正向和反向用例全部成立 |
| C5 辅助剪辑 | 检测切点、中文文稿剪辑、字幕生成和音轨保护 | T13–T14。缺语音模型时外部词表仍可用 |
| C6 性能验证 | 代理、局部刷新及可选直连实验 | T15。按数据决定是否引入直连，保留正式母版回退路径 |

### 可执行的验收条件

[filmcraft-cases.v1.json](filmcraft-cases.v1.json) 记录四组输入和预期值，供测试生成器读取。文件中的角色是测试标识，运行时必须解析成实际 ID。`null` 表示该实例不命中。下表是预期行为，尚无运行结果。

| 编号 | 操作 | 通过条件 |
| --- | --- | --- |
| T01 | Windows 和无桌面 Linux 关闭 CLI 和 MCP 后，用 SDK 分别运行独立 EC 与联动模式。缺 FC、缺模型、缺读写根、工程内含越界路径各试一次 | 独立 EC 可用，安装 FC 工作进程即可完成联动操作。联动明确报告缺失能力，未授权路径无读写。无桌面窗口，关闭页面后任务可继续 |
| T02 | 由空序列排出 A/B/C，预览首尾和 36、126 帧。变换缩放、代理比例、设备像素比，重开后再选 | A、B 同素材同源帧返回不同片段。序列长度 240 帧。重开后的旧引用不可提交。手动与 Agent 得到相同剪点 |
| T03 | 在 B 建立透明绑定，导入后连续返修两次，核对第 89、90、209、210 帧 | 144 帧母版仅使用 `[12,132)`。B 只有一条有效叠加，A、C 无叠加。无参照底图，无重复音频，无多余轨。再次点中仍可回到 EC 目标 |
| T04 | 对照两个同名光环，在整片第 126 帧选右手目标，提交 `[120,180)` 的放大 | 合成 48 帧选中正确对象。合成 42 至 101 共 60 帧的 XY 各为原曲线的 1.2 倍。119、180 及其余区间外序列帧属性不变。另一个光环、亮度和轨迹不变 |
| T05 | 在透明、50% 透明和不透明区域分别测试黑白及彩底。开关代理、清缓存、重开 FC，导出完整序列 | 无黑边、重复预乘或重复调色。解码成片仍有新特效。逐帧误差符合测试前声明的容差。相同混音配置下导出前 PCM 与基线相同，48 kHz 每声道 384000 个采样 |
| T06 | 使用少一帧、无透明通道、相同文件名不同内容的代理。移走正式母版，保留代理。给 EC 副本预置其他队列项 | 错误代理被识别，旧帧不覆盖新帧。母版丢失阻止发布，原队列和原成片不变。缺素材或仅部分成功明确失败 |
| T07 | 从干净基线分别测试 B 入点常规内缩 6 帧、移入空位、第 150 帧切分、复制、覆盖和两种删除。另试锁定关联轨 | 内缩后 B 从序列 96、源 36、母版 18 开始，序列 126 仍对准源 66。切分后右段从源 90、母版 72 开始。只改右段不污染左段。波纹只位移一次，留空不移动后段，关联轨无法一并完成时整次拒绝。解除绑定后原片可播放，EC 工程仍可打开 |
| T08 | 同一计划双客户端竞争、相同请求断线重试、同号不同内容、执行后撤销和重做、关闭双进程重开 | 竞争只成功一次，重试不再次放大或新增轨。一次撤销同时恢复 FC、EC、绑定和母版，一次重做完整恢复。旧请求无法命中新对象 |
| T09 | 在输出半成品、两份工程仅写其一、校验失败、切换指针前后、外部改盘和取消时注入故障 | 重启只见完整旧版或完整新版。回执可判别提交状态，源工程和原素材不被覆盖。迟到任务不会替换新版 |
| T10 | 按数据文件跑 2 倍反播、定格、24 与 30000/1001 混合帧率及大 Tick，再测插帧 | 反播序列 120、179 分别解码源 149、31，180 不命中。定格画面 45，`hold_filters=false` 时效果按 50、`true` 时按 45 求值。无一帧偏差，大 Tick 往返不丢精度。插帧报告所有实际采样来源 |
| T11 | 1440 × 1080、像素宽高比 4∶3 的源送入方形像素序列，叠加旋转、非均匀缩放、透明孔洞、转场及嵌套实例 | 可逆二维目标往返误差不超过 0.5 原图像素。转场显示两侧来源和所需余量。不可逆或来源不明时禁止精准写入 |
| T12 | 对共享素材做整镜头变形，加入调色、源时间关键帧和关联音频，试滚动剪辑、滑移、外延超过余量、短素材和多机位 | 只处理授权视频实例，运动、变速和颜色各应用一次，音频不重复。精剪后重算绑定。短缺、无法保留的多机位或定格状态须阻止发布并报告原因 |
| T13 | 用带已知硬切和渐变的自制素材探测切点，取消，确认其中一个，另试探测后改剪 | 探测和取消不改变主工程。记录命中、误报和漏报。只应用选定剪点，确认新片段和声音同步。旧结果被拒绝 |
| T14 | 用中文逐词时间戳、A1 口播、未选中且未锁的 A2 配乐、同步字幕和已绑定特效做去停顿。重复生成字幕 | 词末边界正确，明确列出实际受影响轨。未授权音乐保持原样或整次拒绝。字幕不重复，手改内容保留 |
| T15 | 同机同素材比较独立 EC、FC 单独运行、双进程冷启动和热缓存。对照局部刷新与完整重算 | 记录每份子计划的 IPC 轮次与字节数，确认没有逐帧或逐键命令。报告新增包体、峰值内存、临时磁盘、首帧、定位及返修到新帧 P50/P95、导出耗时和样本数。确定性路径逐帧一致，有损路径按事前容差验收 |

直连实验只在 C6 评估。FC 的 [SourceProvider](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/render/src/lib.rs#L48-L59) 按 `ItemId` 取源，[MediaSource](https://github.com/storytold/filmcraft/blob/e7345f6e04a9bb921c2613a6aa92d162edf39b3b/crates/media/src/lib.rs#L231-L251) 的 `FrameRequest` 只有时间和比例。需要按实例分配派生媒体 ID，验证预览和正式导出两条路径都能取到同一版本。禁止只接预览就移除母版。

每个节点提交复现命令、两仓提交号、构建特性、输入来源、前后工程差异、选区与映射记录、对照帧、音频结果及失败样例。优先扩展已有 [EC 集成测试](../crates/host/tests/it/timeline_interop.rs)，双进程测试另附可复现启动方式。未运行、拒绝支持、实测通过分别记录。
