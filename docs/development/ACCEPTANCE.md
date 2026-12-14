# 按原编号查验收

[开发总索引](README.md) · [前置与下游](DEPENDENCIES.md) · [公共契约](CONTRACTS.md) · [后续开发](FOLLOW-UP.md)

S、A、T 共 33 个用例。下表给出取证位置，完整输入和通过条件沿用各节原文。H、B 为框架和发行节点，单独列出。一次测试可支持多项验收，只有覆盖对应条件的记录才可复用。本页没有产品实测通过记录。

<a name="shared-cases"></a>

## 跨模块验收样例

| 用例 | 共用输入与判定 | 交接要求 |
| --- | --- | --- |
| A01、S02–S03、S07、B5 | [240 帧音画基线](../agent-viewer.zh-CN.md#a01-audio)与 [720 帧性能副本](../native-sdk.zh-CN.md#sdk-benchmark) | D00-01 交工程与摘要，D01-07、D03-01、D09-01 分别留存正确性与性能结果 |
| T04、T10 | [五种时间记录](../filmcraft-editing.zh-CN.md#fc-effect-time) | D00-02 定义记录，D00-03 生成样例，D04-04 复核偏移层，D04-08 验拒绝，C4 验正向 |
| H3、B6 | [审片路径及技能清单](../business-requirements.zh-CN.md#b6-review) | D09-03 登记声明，D09-05 按声明核验。提供或承诺相应自动化或恢复能力时追加 D05-05 的 H3 证据 |
| B2–B5 | [导出计次](../business-requirements.zh-CN.md#b2-ledger)、[中继压测](../business-requirements.zh-CN.md#b3-load)、[云预算](../business-requirements.zh-CN.md#b4-ledger) | D06–D08 分别取证。D09-03 核对已批准规则、分档实测与账单，模拟结果不可充当上线证据 |

## 原生与兼容入口

[SDK §5](../native-sdk.zh-CN.md) · S01–S06 汇总到 [D01-07](D01-native-sdk/README.md#d01-07)。每个操作先比结果，再比速度。

| 用例 | 取证任务 | 必查结果 |
| --- | --- | --- |
| S01 | [D01-01](D01-native-sdk/README.md#d01-01)、[D01-07](D01-native-sdk/README.md#d01-07) | 无桌面、MCP、CLI 与自动化分发依赖，原生可重开渲染 |
| S02 | [D01-04](D01-native-sdk/README.md#d01-04)、[D01-05](D01-native-sdk/README.md#d01-05) | 区间乘法、成组写键各自一次事务、一次历史、一次变更事件，旧命令分发为零 |
| S03 | [D01-04](D01-native-sdk/README.md#d01-04) | 逐帧与边界前后 1 Tick，负值、零、隐藏 Z、插值与键元数据 |
| S04 | [D01-03](D01-native-sdk/README.md#d01-03)、[D01-05](D01-native-sdk/README.md#d01-05) | 错目标、重复时间和末项失败无部分发布，空操作保留重做分支 |
| S05 | [D01-02](D01-native-sdk/README.md#d01-02)、[D01-05](D01-native-sdk/README.md#d01-05) | 争写唯一成功，丢响应及撤销后可安全重试，越权读写被拒 |
| S06 | [D01-06](D01-native-sdk/README.md#d01-06) | 表达式、覆盖、拉伸、反向及重映射重开重放，无法支持时明确拒绝 |
| S07 | [D03-01](D03-precise-editing/README.md#d03-01) | Code Mode 批读，进程外提交一次往返，取消、超额、过期不发布 |
| S08 | [D03-03](D03-precise-editing/README.md#d03-03)、[D03-04](D03-precise-editing/README.md#d03-04) | 相同基线下 Viewer 和 SDK 一致，透明、代理、全算、释放与字节可核查 |
| S09 | [D03-05](D03-precise-editing/README.md#d03-05) | MCP、CLI 分别复测 S02、S04、S05，关闭适配器后 SDK 仍可用 |

## 独立合成与预览器

[Viewer §5A](../agent-viewer.zh-CN.md) · 用 [D00-01](D00-baseline/README.md#d00-01) 生成的工程。交互结果在 [D03-04](D03-precise-editing/README.md#d03-04) 汇总。M5 实拍和 M6 复用见[后续开发](FOLLOW-UP.md)。

| 用例 | 取证任务 | 必查结果 |
| --- | --- | --- |
| A01 | [D01-07](D01-native-sdk/README.md#d01-07)、[D03-05](D03-precise-editing/README.md#d03-05) | SDK 无头成片可解码，帧数、时基、音频正确。旧入口独立回归 |
| A02 | [D02-02](D02-viewer/README.md#d02-02)、[D02-03](D02-viewer/README.md#d02-03)、[D02-04](D02-viewer/README.md#d02-04) | 浏览器与实测侧窗使用实际帧，缩放后仍命中同一目标，迟到帧不覆盖 |
| A03 | [D02-04](D02-viewer/README.md#d02-04)、[D02-05](D02-viewer/README.md#d02-05) | 同名重叠、锁定、透明孔、单组、多组、辉光和框选，选取不产生历史 |
| A04 | [D03-02](D03-precise-editing/README.md#d03-02) | 两入口只改目标光环的 60 帧 XY，另一光环、段外、轨迹和亮度不变 |
| A05 | [D03-02](D03-precise-editing/README.md#d03-02) | 30000/1001 fps、偏移、拉伸、反向、段外选键、单帧和非法范围 |
| A06 | [D02-05](D02-viewer/README.md#d02-05)、[D03-04](D03-precise-editing/README.md#d03-04) | 删层留序号、撤销复用 ID、换工程、争写和网络重试 |
| A07 | [D03-04](D03-precise-editing/README.md#d03-04) | 末项失败无部分写入，历史深度 8 时一次撤销重做，重开与导出一致 |
| A08 | [D02-01](D02-viewer/README.md#d02-01)、[D03-04](D03-precise-editing/README.md#d03-04) | 关页继续渲染、重连版本正确、目录与会话隔离 |
| A09 | [D03-03](D03-precise-editing/README.md#d03-03) | 嵌套和特效工程局部刷新对照完整重算，未知影响扩大重算 |

## 剪辑与合成联动

[联动 §7](../filmcraft-editing.zh-CN.md) · [四组向量](../filmcraft-cases.v1.json) 只给出 T02–T06 与 T10 的部分样例。T07 等操作、故障注入、音画检查须按原文补测。**T10–T12 分两次判定**，C3 检查尚未支持时的拒绝行为，C4 另验全部正反例。

| 用例 | 取证任务 | 必查结果 |
| --- | --- | --- |
| T01 | [D00-03](D00-baseline/README.md#d00-03)、[D00-04](D00-baseline/README.md#d00-04) | 独立、联动两模式，缺组件、缺根、越界与关闭页面 |
| T02 | [D04-01](D04-filmcraft/README.md#d04-01)、[D04-02](D04-filmcraft/README.md#d04-02) | A、B 同源但实例不同，240 帧粗剪可重开，人机剪点相同 |
| T03 | [D04-03](D04-filmcraft/README.md#d04-03)、[D04-04](D04-filmcraft/README.md#d04-04) | 144 帧透明母版仅用 120 帧，连续返修仍只有一条叠加且可反查 |
| T04 | [D04-04](D04-filmcraft/README.md#d04-04) | 序列 126 对应合成 48，只改合成 `[42,102)` |
| T05 | [D04-05](D04-filmcraft/README.md#d04-05) | 黑白彩底无重复预乘，解码有特效，编码前 PCM 每声道 384000 采样 |
| T06 | [D04-03](D04-filmcraft/README.md#d04-03)、[D04-05](D04-filmcraft/README.md#d04-05) | 代理错误、母版离线、部分失败与无关队列隔离 |
| T07 | [D04-02](D04-filmcraft/README.md#d04-02)、[D04-06](D04-filmcraft/README.md#d04-06) | C1 基础剪辑，C3 绑定跟随、独立性、锁轨和解绑各验一次 |
| T08 | [D04-07](D04-filmcraft/README.md#d04-07) | 并发与重试不重写，联合撤销与重做恢复两工程、绑定和母版 |
| T09 | [D04-07](D04-filmcraft/README.md#d04-07) | 注入写盘、校验、指针切换及取消故障，重启只见完整版本 |
| T10 | [D04-08](D04-filmcraft/README.md#d04-08)、[C4](FOLLOW-UP.md#c4) | 反向、定格、混合帧率、大 Tick、插帧与效果时间 |
| T11 | [D04-08](D04-filmcraft/README.md#d04-08)、[C4](FOLLOW-UP.md#c4) | 非方形像素、空间反解、透明孔、转场与嵌套来源 |
| T12 | [D04-08](D04-filmcraft/README.md#d04-08)、[C4](FOLLOW-UP.md#c4) | 整镜头替换只动授权实例，精剪与短素材安全处理 |
| T13 | [C5](FOLLOW-UP.md#c5) | 检测取消无写入，确认单个切点，旧结果失效 |
| T14 | [C5](FOLLOW-UP.md#c5) | 中文文稿与字幕保护配乐、手改内容及绑定 |
| T15 | [C6](FOLLOW-UP.md#c6) | 同机单双进程、局部与完整重算、代理及可选直连 |

## 领域框架与商业发行

[框架 §5](../video-harness-skills.zh-CN.md) · [商业 §8](../business-requirements.zh-CN.md)。H0–H3 可独立验收。B0–B6 逐项核验当前四档首发。

| 编号 | 取证任务 | 必查结果 |
| --- | --- | --- |
| H0 | [D05-01](D05-harness/README.md#d05-01) | 同名异源技能可区分，有版本、能力和来源 |
| H1 | [D05-02](D05-harness/README.md#d05-02) | 按需加载、依赖解析、兼容性与锁版 |
| H2 | [D05-03](D05-harness/README.md#d05-03)、[D05-04](D05-harness/README.md#d05-04) | 证据可回查，真实 SDK 计划有受控执行回执 |
| H3 | [D05-05](D05-harness/README.md#d05-05) | 审片、有限返修或人工验收，升级重启不丢状态 |
| B0 | [D06-01](D06-billing/README.md#d06-01)、[D06-06](D06-billing/README.md#d06-06)、[D09-04](D09-release-gate/README.md#d09-04) | 权属与地区配置独立，关闭商业服务不影响基础路径 |
| B1 | [D06-02](D06-billing/README.md#d06-02)、[D06-03](D06-billing/README.md#d06-03)、[D06-04](D06-billing/README.md#d06-04)、[D06-06](D06-billing/README.md#d06-06)、[D08-05](D08-cloud-compute/README.md#d08-05) | 订单、订阅、对账与离线授权可追溯，会员中心反映真实权益 |
| B2 | [D06-05](D06-billing/README.md#d06-05)、[D06-06](D06-billing/README.md#d06-06)、[D06-07](D06-billing/README.md#d06-07) | 免费第 10 条成功、第 11 条拒绝，付费本地不限，各入口规则一致 |
| B3 | [D07-01](D07-cloud-mcp/README.md#d07-01)、[D07-02](D07-cloud-mcp/README.md#d07-02)、[D07-03](D07-cloud-mcp/README.md#d07-03)、[D07-04](D07-cloud-mcp/README.md#d07-04) | 真实外部 Agent 中继可撤销，正常高频可恢复，风控不收费 |
| B4 | [D08-01](D08-cloud-compute/README.md#d08-01)、[D08-02](D08-cloud-compute/README.md#d08-02)、[D08-03](D08-cloud-compute/README.md#d08-03)、[D08-04](D08-cloud-compute/README.md#d08-04)、[D08-05](D08-cloud-compute/README.md#d08-05) | 有预算才执行，点数与账单一致，租户隔离，成片不重复扣本地额度 |
| B5 | [D09-01](D09-release-gate/README.md#d09-01)、[D09-02](D09-release-gate/README.md#d09-02)、[D09-03](D09-release-gate/README.md#d09-03) | 能力、性能与真实满额成本复核后冻结可售权益 |
| B6 | [D09-04](D09-release-gate/README.md#d09-04)、[D09-05](D09-release-gate/README.md#d09-05) | 按声明核验审片、返修和技能范围，目标地区合规与运维证据齐全，四档全流程可核验 |

<a name="v3d"></a>

## 立体光影专项验收

[专项需求](../advanced-3d-look.zh-CN.md)的 V01–V12 单列，均待实测，不计入 S、A、T 或发行门禁。按[镜头 A、B](research/advanced-3d/acceptance.md#shots)逐项只改一个变量，保留对照工程、原始帧与解码结果。

| 专项用例 | 交付节点 | 核验重点 |
| --- | --- | --- |
| [V01–V04](research/advanced-3d/acceptance.md#cases) | V3D-01、02 | 旧工程、环境源、投影、逐层材质与透明回片 |
| [V05–V08](research/advanced-3d/acceptance.md#cases) | V3D-03、04、05 | 镜面预滤、缓存失效、法线方向、贴图缺通道与异常输入 |
| [V09–V12](research/advanced-3d/acceptance.md#cases) | V3D-06 随各项验收 | 精确返修、乱序和分片、CPU/GPU 一致性、性能与盲评 |

## 交付记录

每条结论附节点和用例号、提交号、平台与构建特性、输入来源、复现命令、期望与实测、证据位置和已知限制。结果分为未测、实测通过、实测失败和当前不支持。预期应拒绝的用例需同时证明拒绝理由正确且无越权副作用。涉及联动时记录两仓版本，涉及商业服务时只附脱敏回执。代码检查按[仓库测试说明](../testing.md)执行。
