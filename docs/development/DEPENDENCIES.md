# 任务依赖与并行开发

[开发总索引](README.md) · [公共契约](CONTRACTS.md) · [验收索引](ACCEPTANCE.md)

**按节点派工，不必整包串行。** 下表的直接前置用于判断何时可以完整交付。接口样例、测试准备和不依赖实现的部分可以提前进行。下游列只表示会用到这份交付，开始下游工作前还要检查该行的其他前置。分工顺序可调整，产品验收条件以原文为准。

## 第一批可以同时启动

| 任务 | 首份交付 | 交接方向 |
| --- | --- | --- |
| [D00-01](D00-baseline/README.md#d00-01) | 原版依赖树、双光环工程和对照帧 | D01 拆出轻量运行时，D09 用相同环境复测 |
| [D00-02](D00-baseline/README.md#d00-02) | 对象、时间、差异、回执与失败样例 | D01 实现共用类型，D02、D03 和 D04 复用 |
| [D00-03](D00-baseline/README.md#d00-03) | FC 锁版工作进程、权限探针和四组样例 | 与 EC 原生工作并行，接入真实 SDK 和页面后再验 T01 |
| [D05-01](D05-harness/README.md#d05-01) | 两个同名异源的自制技能样例 | SDK 可用后接检索、证据和执行 |
| [D06-01](D06-billing/README.md#d06-01) | 区域、发行权属和版本化套餐 | 账号、支付、授权和导出规则可先用测试事件验证 |

## 跨包交接

- **原生编辑只做一次。** [D01-04](D01-native-sdk/README.md#d01-04) 实现区间修饰和成组写键。[D01-07](D01-native-sdk/README.md#d01-07) 通过后，预览器、外部 SDK、适配器、FC 排片和本地计费联调可以分头推进。[D03-04](D03-precise-editing/README.md#d03-04) 负责交互验收。
- **先把整片做出来，再验所有出口。** [D04-05](D04-filmcraft/README.md#d04-05) 提供 FC 真实成片供 [D06-07](D06-billing/README.md#d06-07) 对账。绑定跟剪、恢复和安全拒绝继续做到 [D04-08](D04-filmcraft/README.md#d04-08)。两条线在 B5 前汇合。
- **本地购买可用后，中继与算力分开。** [D06-06](D06-billing/README.md#d06-06) 后可分别做设备授权和平台资源账本。[D08-05](D08-cloud-compute/README.md#d08-05) 对照两条路径的实际费用。云端成片不再消耗本地导出次数。
- **交付目标分开记录。** [D05-05](D05-harness/README.md#d05-05) 独立验收领域框架。[D09-05](D09-release-gate/README.md#d09-05) 汇总四档首发证据。提供或承诺 Harness 自动审片、自动返修或恢复时，按 [B6](../business-requirements.zh-CN.md#b6-review) 追加 D05-05 的实测证据。这是有条件的发布要求，表中仅列无条件前置。M5–M6 的创作扩展、C4–C6 和未定选型另见[后续开发](FOLLOW-UP.md)。

<a name="v3d"></a>

## 立体光影专项的直接前置

[专项需求](../advanced-3d-look.zh-CN.md)单独排期。V3D-01 和 02 可用现有命令及渲染测试并行起步。03 取 01 的灯光样例，04 取 02 的逐层覆盖，05 取 02、04 的材质与采样约定。03 和 04 互不阻塞。

[V3D-06](../advanced-3d-look.zh-CN.md#v3d-06) 按每项能力交付。无头编辑复用 [D01-02](D01-native-sdk/README.md#d01-02) 至 [D01-06](D01-native-sdk/README.md#d01-06) 的保护、时间、事务和重开。交互返修复用 [D03-01](D03-precise-editing/README.md#d03-01) 至 [D03-03](D03-precise-editing/README.md#d03-03) 的计划与失效范围。既有任务无反向依赖。

## 逐项查前置与下游

下面每一行都可直接打开任务正文。任务包中“前置”一栏记录直接依赖，调整后同步更新此表的两个方向。

### D00 · 建立可复现的基线

| 任务 | 直接前置 | 直接下游 |
| --- | --- | --- |
| [D00-01 记录原版行为并创建双光环工程](D00-baseline/README.md#d00-01) | 无 | [D01-01](D01-native-sdk/README.md#d01-01) |
| [D00-02 确定跨入口的输入、结果和失败样例](D00-baseline/README.md#d00-02) | 无 | [D01-03](D01-native-sdk/README.md#d01-03) |
| [D00-03 锁定可选剪辑工作进程并生成联动样例](D00-baseline/README.md#d00-03) | 无 | [D00-04](D00-baseline/README.md#d00-04)、[D04-01](D04-filmcraft/README.md#d04-01) |
| [D00-04 用 SDK 验收两种启动模式](D00-baseline/README.md#d00-04) | [D00-03](D00-baseline/README.md#d00-03)、[D02-01](D02-viewer/README.md#d02-01) | [D04-02](D04-filmcraft/README.md#d04-02) |

### D01 · 无头运行时与原生 Rust SDK

| 任务 | 直接前置 | 直接下游 |
| --- | --- | --- |
| [D01-01 隔离无头装配](D01-native-sdk/README.md#d01-01) | [D00-01](D00-baseline/README.md#d00-01) | [D01-02](D01-native-sdk/README.md#d01-02) |
| [D01-02 复用命令层原有保护](D01-native-sdk/README.md#d01-02) | [D01-01](D01-native-sdk/README.md#d01-01) | [D01-03](D01-native-sdk/README.md#d01-03) |
| [D01-03 实现类型化引用、时间域和批量快照](D01-native-sdk/README.md#d01-03) | [D00-02](D00-baseline/README.md#d00-02)、[D01-02](D01-native-sdk/README.md#d01-02) | [D01-04](D01-native-sdk/README.md#d01-04) |
| [D01-04 分别实现区间修饰与成组写键](D01-native-sdk/README.md#d01-04) | [D01-03](D01-native-sdk/README.md#d01-03) | [D01-05](D01-native-sdk/README.md#d01-05) |
| [D01-05 预演、去重和单次发布](D01-native-sdk/README.md#d01-05) | [D01-04](D01-native-sdk/README.md#d01-04) | [D01-06](D01-native-sdk/README.md#d01-06) |
| [D01-06 保存、重开、重放与独立导出](D01-native-sdk/README.md#d01-06) | [D01-05](D01-native-sdk/README.md#d01-05) | [D01-07](D01-native-sdk/README.md#d01-07) |
| [D01-07 交付原生验收记录](D01-native-sdk/README.md#d01-07) | [D01-06](D01-native-sdk/README.md#d01-06) | [D02-01](D02-viewer/README.md#d02-01)、[D03-01](D03-precise-editing/README.md#d03-01)、[D03-05](D03-precise-editing/README.md#d03-05)、[D04-01](D04-filmcraft/README.md#d04-01)、[D05-02](D05-harness/README.md#d05-02)、[D05-03](D05-harness/README.md#d05-03)、[D06-06](D06-billing/README.md#d06-06) |

### D02 · 观看、定位与精确选取

| 任务 | 直接前置 | 直接下游 |
| --- | --- | --- |
| [D02-01 按需打开本机会话](D02-viewer/README.md#d02-01) | [D01-07](D01-native-sdk/README.md#d01-07) | [D00-04](D00-baseline/README.md#d00-04)、[D02-02](D02-viewer/README.md#d02-02) |
| [D02-02 传送真实帧并支持播放定位](D02-viewer/README.md#d02-02) | [D02-01](D02-viewer/README.md#d02-01) | [D02-03](D02-viewer/README.md#d02-03)、[D03-03](D03-precise-editing/README.md#d03-03)、[D04-02](D04-filmcraft/README.md#d04-02) |
| [D02-03 把点击和框选映射到合成坐标](D02-viewer/README.md#d02-03) | [D02-02](D02-viewer/README.md#d02-02) | [D02-04](D02-viewer/README.md#d02-04) |
| [D02-04 解析重叠候选和可写叶属性](D02-viewer/README.md#d02-04) | [D02-03](D02-viewer/README.md#d02-03) | [D02-05](D02-viewer/README.md#d02-05) |
| [D02-05 分享稳定选区](D02-viewer/README.md#d02-05) | [D02-04](D02-viewer/README.md#d02-04) | [D03-02](D03-precise-editing/README.md#d03-02) |

### D03 · 精确修改、增量反馈与兼容入口

| 任务 | 直接前置 | 直接下游 |
| --- | --- | --- |
| [D03-01 外部 SDK 与 Code Mode](D03-precise-editing/README.md#d03-01) | [D01-07](D01-native-sdk/README.md#d01-07) | [D03-02](D03-precise-editing/README.md#d03-02) |
| [D03-02 数值栏与 Agent 共用预演和应用](D03-precise-editing/README.md#d03-02) | [D02-05](D02-viewer/README.md#d02-05)、[D03-01](D03-precise-editing/README.md#d03-01) | [D03-04](D03-precise-editing/README.md#d03-04) |
| [D03-03 增量失效与二进制反馈](D03-precise-editing/README.md#d03-03) | [D02-02](D02-viewer/README.md#d02-02) | [D03-04](D03-precise-editing/README.md#d03-04) |
| [D03-04 验收完整交互流程](D03-precise-editing/README.md#d03-04) | [D03-02](D03-precise-editing/README.md#d03-02)、[D03-03](D03-precise-editing/README.md#d03-03) | [D04-03](D04-filmcraft/README.md#d04-03)、[D05-05](D05-harness/README.md#d05-05)、[D07-04](D07-cloud-mcp/README.md#d07-04)、[D09-01](D09-release-gate/README.md#d09-01) |
| [D03-05 适配 MCP 和 CLI](D03-precise-editing/README.md#d03-05) | [D01-07](D01-native-sdk/README.md#d01-07) | [D06-07](D06-billing/README.md#d06-07)、[D07-02](D07-cloud-mcp/README.md#d07-02)、[D09-01](D09-release-gate/README.md#d09-01) |

### D04 · 剪辑、合成与整片交付

| 任务 | 直接前置 | 直接下游 |
| --- | --- | --- |
| [D04-01 C1 读取一致快照并排出三个镜头](D04-filmcraft/README.md#d04-01) | [D00-03](D00-baseline/README.md#d00-03)、[D01-07](D01-native-sdk/README.md#d01-07) | [D04-02](D04-filmcraft/README.md#d04-02) |
| [D04-02 C1 在同一预览器定位和粗剪](D04-filmcraft/README.md#d04-02) | [D04-01](D04-filmcraft/README.md#d04-01)、[D02-02](D02-viewer/README.md#d02-02)、[D00-04](D00-baseline/README.md#d00-04) | [D04-03](D04-filmcraft/README.md#d04-03) |
| [D04-03 C2 从 B 建立透明绑定并回片](D04-filmcraft/README.md#d04-03) | [D04-02](D04-filmcraft/README.md#d04-02)、[D03-04](D03-precise-editing/README.md#d03-04) | [D04-04](D04-filmcraft/README.md#d04-04) |
| [D04-04 C2 从整片反查图层并局部返修](D04-filmcraft/README.md#d04-04) | [D04-03](D04-filmcraft/README.md#d04-03) | [D04-05](D04-filmcraft/README.md#d04-05)、[D04-06](D04-filmcraft/README.md#d04-06) |
| [D04-05 C2 重开双工程并导出整片](D04-filmcraft/README.md#d04-05) | [D04-04](D04-filmcraft/README.md#d04-04) | [D04-07](D04-filmcraft/README.md#d04-07)、[D06-07](D06-billing/README.md#d06-07) |
| [D04-06 C3 让绑定跟随剪点](D04-filmcraft/README.md#d04-06) | [D04-04](D04-filmcraft/README.md#d04-04) | [D04-07](D04-filmcraft/README.md#d04-07) |
| [D04-07 C3 联合提交、撤销与故障恢复](D04-filmcraft/README.md#d04-07) | [D04-05](D04-filmcraft/README.md#d04-05)、[D04-06](D04-filmcraft/README.md#d04-06) | [D04-08](D04-filmcraft/README.md#d04-08) |
| [D04-08 C3 验证超出首版范围时能安全停止](D04-filmcraft/README.md#d04-08) | [D04-07](D04-filmcraft/README.md#d04-07) | [D09-02](D09-release-gate/README.md#d09-02) |

### D05 · 视频创作 Harness 与技能管理

| 任务 | 直接前置 | 直接下游 |
| --- | --- | --- |
| [D05-01 H0 登记一份可移植的技能资产](D05-harness/README.md#d05-01) | 无 | [D05-02](D05-harness/README.md#d05-02) |
| [D05-02 H1 按需检索、解析依赖并锁定版本](D05-harness/README.md#d05-02) | [D05-01](D05-harness/README.md#d05-01)、[D01-07](D01-native-sdk/README.md#d01-07) | [D05-04](D05-harness/README.md#d05-04) |
| [D05-03 H2 从固定素材取得可回查的证据](D05-harness/README.md#d05-03) | [D01-07](D01-native-sdk/README.md#d01-07) | [D05-04](D05-harness/README.md#d05-04) |
| [D05-04 H2 从技能意图生成可审查的 SDK 计划](D05-harness/README.md#d05-04) | [D05-02](D05-harness/README.md#d05-02)、[D05-03](D05-harness/README.md#d05-03) | [D05-05](D05-harness/README.md#d05-05) |
| [D05-05 H3 审片、局部返修和重启恢复](D05-harness/README.md#d05-05) | [D05-04](D05-harness/README.md#d05-04)、[D03-04](D03-precise-editing/README.md#d03-04) | 框架验收 |

### D06 · 会员、支付与本地成片导出

| 任务 | 直接前置 | 直接下游 |
| --- | --- | --- |
| [D06-01 发行配置与权属清单（B0）](D06-billing/README.md#d06-01) | 无 | [D06-02](D06-billing/README.md#d06-02) |
| [D06-02 账号、设备与权益记录（B1）](D06-billing/README.md#d06-02) | [D06-01](D06-billing/README.md#d06-01) | [D06-03](D06-billing/README.md#d06-03)、[D06-04](D06-billing/README.md#d06-04)、[D06-05](D06-billing/README.md#d06-05) |
| [D06-03 支付事件、订阅与对账（B1）](D06-billing/README.md#d06-03) | [D06-02](D06-billing/README.md#d06-02) | [D06-06](D06-billing/README.md#d06-06) |
| [D06-04 有限期本地授权（B1）](D06-billing/README.md#d06-04) | [D06-02](D06-billing/README.md#d06-02) | [D06-06](D06-billing/README.md#d06-06) |
| [D06-05 本地导出预留与结算（B2）](D06-billing/README.md#d06-05) | [D06-02](D06-billing/README.md#d06-02) | [D06-06](D06-billing/README.md#d06-06) |
| [D06-06 本地购买到成片与会员中心（B0–B2）](D06-billing/README.md#d06-06) | [D06-03](D06-billing/README.md#d06-03)、[D06-04](D06-billing/README.md#d06-04)、[D06-05](D06-billing/README.md#d06-05)、[D01-07](D01-native-sdk/README.md#d01-07) | [D06-07](D06-billing/README.md#d06-07)、[D07-01](D07-cloud-mcp/README.md#d07-01)、[D08-01](D08-cloud-compute/README.md#d08-01)、[D09-04](D09-release-gate/README.md#d09-04) |
| [D06-07 所有商业版出口一致（B2）](D06-billing/README.md#d06-07) | [D06-06](D06-billing/README.md#d06-06)、[D03-05](D03-precise-editing/README.md#d03-05)、[D04-05](D04-filmcraft/README.md#d04-05) | [D08-05](D08-cloud-compute/README.md#d08-05) |

### D07 · 云 MCP 设备中继与任务路由

| 任务 | 直接前置 | 直接下游 |
| --- | --- | --- |
| [D07-01 设备绑定、授权与撤销（B3）](D07-cloud-mcp/README.md#d07-01) | [D06-06](D06-billing/README.md#d06-06) | [D07-02](D07-cloud-mcp/README.md#d07-02) |
| [D07-02 真实 Agent 远程执行与回执（B3）](D07-cloud-mcp/README.md#d07-02) | [D07-01](D07-cloud-mcp/README.md#d07-01)、[D03-05](D03-precise-editing/README.md#d03-05) | [D07-03](D07-cloud-mcp/README.md#d07-03) |
| [D07-03 正常高频放行与异常隔离（B3）](D07-cloud-mcp/README.md#d07-03) | [D07-02](D07-cloud-mcp/README.md#d07-02) | [D07-04](D07-cloud-mcp/README.md#d07-04) |
| [D07-04 四档真实创作与中继成本（B3）](D07-cloud-mcp/README.md#d07-04) | [D07-03](D07-cloud-mcp/README.md#d07-03)、[D03-04](D03-precise-editing/README.md#d03-04) | [D08-05](D08-cloud-compute/README.md#d08-05) |

### D08 · 平台云计算、点数与存储

| 任务 | 直接前置 | 直接下游 |
| --- | --- | --- |
| [D08-01 资源价目表与点数账本（B4）](D08-cloud-compute/README.md#d08-01) | [D06-06](D06-billing/README.md#d06-06) | [D08-02](D08-cloud-compute/README.md#d08-02)、[D08-04](D08-cloud-compute/README.md#d08-04) |
| [D08-02 预算确认、预留与幂等结算（B4）](D08-cloud-compute/README.md#d08-02) | [D08-01](D08-cloud-compute/README.md#d08-01) | [D08-03](D08-cloud-compute/README.md#d08-03) |
| [D08-03 单供应商工作器与任务恢复（B4）](D08-cloud-compute/README.md#d08-03) | [D08-02](D08-cloud-compute/README.md#d08-02) | [D08-05](D08-cloud-compute/README.md#d08-05) |
| [D08-04 租户存储、访问与生命周期（B4）](D08-cloud-compute/README.md#d08-04) | [D08-01](D08-cloud-compute/README.md#d08-01) | [D08-05](D08-cloud-compute/README.md#d08-05) |
| [D08-05 免安装制作、下载与双向对账（B4）](D08-cloud-compute/README.md#d08-05) | [D08-03](D08-cloud-compute/README.md#d08-03)、[D08-04](D08-cloud-compute/README.md#d08-04)、[D06-07](D06-billing/README.md#d06-07)、[D07-04](D07-cloud-mcp/README.md#d07-04) | [D09-02](D09-release-gate/README.md#d09-02) |

### D09 · 性能、成本与商业发布验收

| 任务 | 直接前置 | 直接下游 |
| --- | --- | --- |
| [D09-01 原版与轻量版同环境回归](D09-release-gate/README.md#d09-01) | [D03-04](D03-precise-editing/README.md#d03-04)、[D03-05](D03-precise-editing/README.md#d03-05) | [D09-03](D09-release-gate/README.md#d09-03) |
| [D09-02 真实工作负载与满额成本](D09-release-gate/README.md#d09-02) | [D08-05](D08-cloud-compute/README.md#d08-05)、[D04-08](D04-filmcraft/README.md#d04-08) | [D09-03](D09-release-gate/README.md#d09-03) |
| [D09-03 按实测冻结首发权益与输出规格](D09-release-gate/README.md#d09-03) | [D09-01](D09-release-gate/README.md#d09-01)、[D09-02](D09-release-gate/README.md#d09-02) | [D09-05](D09-release-gate/README.md#d09-05) |
| [D09-04 分地区检查发行条件和运维准备](D09-release-gate/README.md#d09-04) | [D06-06](D06-billing/README.md#d06-06) | [D09-05](D09-release-gate/README.md#d09-05) |
| [D09-05 四档全流程与发布裁决](D09-release-gate/README.md#d09-05) | [D09-03](D09-release-gate/README.md#d09-03)、[D09-04](D09-release-gate/README.md#d09-04) | 商业发布决定 |
