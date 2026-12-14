# D00 · 建立可复现的基线

[开发总索引](../README.md) · [公共契约](../CONTRACTS.md) · [验收索引](../ACCEPTANCE.md)

交付 M0、P0 前置约定和 C0。独立合成与剪辑联动分开测量。D00-01 至 D00-03 能分别启动，D00-04 在原生 SDK 和本机页面可用后补齐。开发独立合成不用等待 D00-04。

<a name="d00-01"></a>

### D00-01 记录原版行为并创建双光环工程

**前置**　无

按 [Viewer §2、§3、§5、§6](../../agent-viewer.zh-CN.md) 记录 EC 提交、工具链、目标、构建特性、硬件和输入来源。分别测原 CLI、完整应用、[无头装配](../../../crates/host/src/lib.rs) 可用的路径，分开留存生产依赖树与运行跟踪。对照 [CLI 清单](../../../apps/effectcraft-cli/Cargo.toml) 与 [bench_ops](../../../apps/effectcraft-cli/src/main.rs) 找出 UI 依赖。保留上游原编辑器。

在 EC 根目录采集原版基线，完整应用与无头会话的实际启动方式一并记录。

```sh
cargo tree --locked -p effectcraft-cli -e normal
cargo build --locked --release -p effectcraft-cli
cargo run --locked --release -p effectcraft-cli -- commands --json
cargo run --locked --release -p effectcraft-cli -- render-frame --demo --frame 0 --out baseline.png
cargo xtask layers
```

另交付可重复生成的 1920 × 1080、30 fps、240 帧工程，含背景、遮挡前景、两个同名光环、偏移图层、缩放曲线和跟手轨迹。两环在合成第 126 帧局部重叠。固定素材、字体、采样、随机种子和色彩设置，保存原始属性与无损帧。复跑能定位同一目标并比对结果。区分原有失败、环境缺失和未测项。示例首帧仅用于检查环境。同时交付 [A01 双声道与无音轨对照](../../agent-viewer.zh-CN.md#a01-audio) 和 [720 帧性能副本](../../native-sdk.zh-CN.md#sdk-benchmark)，各附生成方法与摘要。

<a name="d00-02"></a>

### D00-02 确定跨入口的输入、结果和失败样例

**前置**　无

从 [SDK §3–§4](../../native-sdk.zh-CN.md) 和 [Viewer §4](../../agent-viewer.zh-CN.md) 整理可复用的类型与样例，覆盖授权范围、身份、四种时间域、实例路径、能力查询、帧与选区引用、计划、差异和回执。按 [公共契约](../CONTRACTS.md) 列出责任方。SDK 内部类型与对外编码分开，协议编码待测。

分别为区间乘法和批量写键给出独立输入、预期写集、受保护项及撤销后的状态。另给出过期选区、错代次、同号重试、同号换参、最后一项失败和空操作样例。各入口应能从同一输入推导唯一预期结果。此处交付的是可供实现和测试引用的约定，S02–S06 的运行证据归 D01。联动样例按[五种时间](../../filmcraft-editing.zh-CN.md#fc-effect-time)另列 FC 效果 Tick、缺项和拒绝结果，独立 EC 保留四种时间域。

<a name="d00-03"></a>

### D00-03 锁定可选剪辑工作进程并生成联动样例

**前置**　无

核对 [Cargo.toml](../../../Cargo.toml) 中八个 FC 库与 [四组测试向量](../../filmcraft-cases.v1.json) 的版本。以 [FilmCraft 0.20.1](https://github.com/storytold/filmcraft/tree/e7345f6e04a9bb921c2613a6aa92d162edf39b3b) 作为对照，在该检出目录按 [剪辑 §2](../../filmcraft-editing.zh-CN.md) 记录构建和依赖。

```sh
cargo build --locked --release -p filmcraft-cli --no-default-features
cargo tree --locked -e normal -p filmcraft-cli
```

交付可按需启动的受限 Rust 工作进程、类型化子计划与能力探针、授权目录检查、样例生成器。旧 CLI 仅供测量。独立 EC 默认构建不引入 FC 应用层。保留 [EC 交换测试](../../../crates/host/tests/it/timeline_interop.rs) 作对照。

验证生成器会把 A/B/C 角色解析为本次工程实际 ID，保留原向量中不命中的空值。核对同源不同实例、反播、定格、混合帧率和大 Tick。生成预期值不代表引擎已经支持相应映射。从同一快照分别读出[定格画面与效果时间](../../filmcraft-editing.zh-CN.md#fc-effect-time)，核对开关两态和无 EC 绑定时的空值。

<a name="d00-04"></a>

### D00-04 用 SDK 验收两种启动模式

**前置**　[D00-03](../D00-baseline/README.md#d00-03)、[D02-01](../D02-viewer/README.md#d02-01)

按 [剪辑 §7 T01](../../filmcraft-editing.zh-CN.md) 在 Windows 与无桌面 Linux 关闭 MCP 和 CLI，分别启动纯 EC、带工作进程的 EC。通过 SDK 提交受限的最小子计划、读回结果、记录能力表和两种模式的资源差。分别关闭浏览器后核对任务仍能继续，纯 EC 可复用 D02-01 的 A08 记录。

移除 FC、可选模型或授权根，另测工程中的越界引用。独立 EC 仍可用，受影响的能力明确报告原因，禁止越权读写。两仓版本、进程启动方式、权限样例和失败日志随结果提交。页面行为尚未实测时，T01 相应项保持待验。
