# FilmCraft 联动基线（D00-03）

本文对应开发节点 [D00-03](development/D00-baseline/README.md#d00-03)，实现位于 `crates/filmcraft`
（`effectcraft-filmcraft`，L3，native only）。需求见
[FilmCraft 剪辑与合成联动需求](filmcraft-editing.zh-CN.md)，逐帧数据见
[filmcraft-cases.v1.json](filmcraft-cases.v1.json)。

## 版本核对

根 `Cargo.toml` 锁定八个 FilmCraft 库（`filmcraft-codecs / media / frame / color / time /
interchange / project / geom`），全部为同一 `rev = e7345f6e04a9bb921c2613a6aa92d162edf39b3b`
（FilmCraft 0.20.1），与 `filmcraft-cases.v1.json` 的 `filmcraftRevision` 一致。
`crates/filmcraft` 的 `probe::FC_REVISION` 常量记录同一修订，并有单元测试
（`probe::tests::the_pinned_revision_matches_the_lock_file`）核对根 `Cargo.toml` 中每个
`filmcraft-*` 依赖都在这个 `rev` 上；换 `rev` 必须单独开 PR 并同步该常量。

**生成预期值不代表引擎已支持相应映射。** 向量文件自带 `"kind": "requirements-only"`：
反播取模减一 Tick、渲染器按媒体帧率对齐、定格时效果时间与画面时间分离、30000/1001 混合帧率
和超过 4 000 秒的大 Tick，都是 FilmCraft 侧的行为约定；EffectCraft 引擎尚未被证明能复现这些
映射，验收归后续节点（C1–C3）。

## 受限工作进程协议（`crates/filmcraft/src/worker.rs`）

- 独立 EC 默认构建不引入任何 FC 应用层：`effectcraft-filmcraft` 不在 `effectcraft`、
  `effectcraft-cli`、`effectcraft-host`、`effectcraft-engine` 的依赖链里，只有显式启用可选
  剪辑模式的调用方（后续节点接入）才依赖它。
- 消息只有两种：`probe`（能力探针）和 `sub_plan`（类型化子计划）。子计划是封闭枚举
  （探测媒体、读序列、排片、切开、变速反播、定格、删除、另存副本），Worker 只接受这些，
  不转发任意 FC 指令、路径或脚本；未知 `op` 在解码处即失败。
- **授权目录检查**：`Confinement` 持有读、写授权根。缺授权根时整体拒绝启动
  （`NO_AUTHORIZED_ROOTS`）；每个子计划携带的路径在发送前逐项检查，`..` 不能逃出根，
  读根与写根互不通用，越界一律 `OUTSIDE_AUTHORIZED_ROOTS`。检查在传输层执行之前完成，
  被拒的子计划不会触达 Worker。路径按词法组件比较；符号链接指向根外的情况由 Worker 端
  在打开时按规范路径再拒一次。
- Worker 的拒绝是带代码的类型化回执（`PROTOCOL_MISMATCH`、`REVISION_MISMATCH`、
  `NO_AUTHORIZED_ROOTS`、`OUTSIDE_AUTHORIZED_ROOTS`、`UNSUPPORTED_SUB_PLAN`、`MEDIA`），
  协调器按代码区分后续动作，不出现笼统失败。
- 本节点交付的是协议、策略与其测试；进程拉起与受限 IPC 传输（本地管道）随 Worker 本体
  在后续节点交付，因此这里 `Worker` 的传输是可注入的闭包，便于对同一策略做行为测试。

## 能力探针（`crates/filmcraft/src/probe.rs`）

探针要求 Worker 报告协议版本、FilmCraft 修订与已实现的能力清单。协调器固定协议版本 1 和
锁版修订；任一不符即拒绝，不静默降级。能力清单（`subPlan.*` 八项）缺项会被列出而不是默认具备。

## 样例生成器（`crates/filmcraft/src/samples.rs`）

`generate()` 读取随包的 `filmcraft-cases.v1.json`，为每个用例分配生成工程实际使用的数字 ID，
输出已解析的样例文档（`effectcraft-filmcraft-samples/v1`）：

- `same-media-overlay`：A、B 解析为**同一素材项的两个不同放置**（同源不同实例，同一 item ID、
  不同序列范围），C 为独立 `tail` 项；每个放置附精确有理 Tick 的 `time`/`duration`/`sourceIn`。
- `reverse-2x`：逐序列帧给出源 Tick 与解码源帧；序列帧 180 在片段之外，向量中的 `null`
  保留为未命中（`hit: false`），不虚构命中。
- `hold-filters`：定格样例保留两条探针——画面恒为 45，效果时间在 `holdFilters` 关闭时为 50、
  开启时为 45。
- `mixed-rates`：30000/1001 序列 + 24 fps 源。生成器按帧号重新推导向量的 `expected` 四个 Tick
  和大 Tick（1 200 000 帧 @ 30000/1001 = 10 170 800 640 000 000），并报告是否一致；任一侧改动
  都会暴露而不是悄悄通过。大 Tick 用精确有理运算，往返不丢精度。

ID 分配是确定的：同一向量重复生成得到同一工程，测试据此比对。

## 测试

`cargo test -p effectcraft-filmcraft`：

- `worker`（单元）：空授权根拒绝启动；根内通过、根外/前缀同名兄弟目录/`..` 逃逸拒绝；相对路径
  需要基准目录；越界子计划在传输执行前被拒；信封只认 `probe`/`sub_plan`。
- `probe`（单元）：修订或协议不符即拒；缺项能力被列出；根 `Cargo.toml` 的八个 FC 依赖与
  固定 `rev` 一致。
- `samples`（单元）+ `tests/it`（集成，`tests/it/main.rs`）：A/B 共享同一 item、C 独立；时间落在
  帧边界；反播未命中保留 `null`；定格两条探针的效果时间不同；混合帧率与大 Tick 精确复算；
  生成确定性；子计划 JSON 往返；Worker 回执按类型化代码到达。