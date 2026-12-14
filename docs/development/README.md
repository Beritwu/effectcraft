# EffectCraft 开发需求总索引

**在同一个预览器里剪片、做合成特效，或把选中的对象交给外部 Agent 修改。** 先在 EffectCraft（EC）中验证限时修改、撤销和导出。接入 FilmCraft（FC）后，再验证剪点变化时特效仍然对准原动作。

[按前置条件派工](DEPENDENCIES.md) · [查公共接口](CONTRACTS.md) · [按用例查验收](ACCEPTANCE.md) · [查看后续开发与调查](FOLLOW-UP.md)

本轮根据 [8058f017 的需求原文](https://github.com/Beritwu/effectcraft/tree/8058f0178cab203a20f9b1bea1a415d54814436b/docs) 整理。**10 个任务包，55 个开发与验收节点，均待实现或待验证。** 编号用于派工，不能据此推算工期或完成率。原文保留产品定义、样例和完整验收条件，拆分页说明谁实现、依赖什么、如何验证。

## 从这里开始

可以同时启动 [D00-01](D00-baseline/README.md#d00-01) 的 EC 基线、[D00-02](D00-baseline/README.md#d00-02) 的公共输入与回执样例、[D00-03](D00-baseline/README.md#d00-03) 的 FC 工作进程、[D05-01](D05-harness/README.md#d05-01) 的技能样例和 [D06-01](D06-billing/README.md#d06-01) 的发行配置。单人推进优先做前两项，随后进入 D01。独立合成不等待 FC、云服务或技能库。

## 任务包与原需求

| 任务包 | 节点数 | 对应原编号 | 交付边界 |
| --- | ---: | --- | --- |
| [D00 基线与契约](D00-baseline/README.md) | 4 | M0、C0、P0 前置 | 双光环基线、共享样例、可选 FC 工作进程与两种启动模式 |
| [D01 原生 Rust SDK](D01-native-sdk/README.md) | 7 | P0、M1、M4 原生部分 | 无 UI 运行、精确引用、区间修饰、批量写键、单次事务与工程重开 |
| [D02 轻量预览器](D02-viewer/README.md) | 5 | P1、M2–M3 | 显示真实帧、定位、区分同名对象、分享确定选区 |
| [D03 精确编辑](D03-precise-editing/README.md) | 5 | P1、M4 交互部分、P2 | 数值栏与 Code Mode 共享计划，增量反馈。MCP、CLI 分开验收 |
| [D04 剪辑与合成](D04-filmcraft/README.md) | 8 | C1–C3 | 粗剪、透明回片、返修、整片导出、联合撤销与异常恢复 |
| [D05 视频创作 Harness](D05-harness/README.md) | 5 | H0–H3 | 技能注册、检索、素材证据、SDK 执行、审片与恢复 |
| [D06 会员与支付](D06-billing/README.md) | 7 | B0–B2 | 发行配置、支付、授权、会员中心、本地成片结算 |
| [D07 云 MCP](D07-cloud-mcp/README.md) | 4 | B3 | 设备中继、任务路由、正常创作足额、异常调用隔离 |
| [D08 云算力与存储](D08-cloud-compute/README.md) | 5 | B4 | 预算、点数、云工作器、存储、成片下载与账单核对 |
| [D09 发布验收](D09-release-gate/README.md) | 5 | B5–B6、M6 发布前报告 | 性能与成本实测、权益冻结、区域核验、全流程发布决定 |

## 按交付目标取任务

| 目标 | 到哪里验收 | 通过意味着什么 |
| --- | --- | --- |
| 无头原生 SDK | [D01-07](D01-native-sdk/README.md#d01-07) | 关闭桌面、MCP、CLI 仍可完成编辑、重开与成片解码 |
| 首个独立交互版本 | [D03-04](D03-precise-editing/README.md#d03-04) | M0–M4 可看、可选、可改、可复原。兼容入口的新接口由 [D03-05](D03-precise-editing/README.md#d03-05) 另验 |
| 首版剪辑联动 | [D04-08](D04-filmcraft/README.md#d04-08) | C0–C3 可从整片回到目标属性，重开后交付整片。复杂映射未支持时安全拒绝 |
| 视频领域框架 | [D05-05](D05-harness/README.md#d05-05) | 小型自制技能能完成执行、核对、返修与恢复，不给独立合成及剪辑增加前置要求 |
| 四档商业首发 | [D09-05](D09-release-gate/README.md#d09-05) | B0–B6 全部有实测证据。会员和计费须在公开发行前完成，云权益未通过不得先售 |

## 专项研究

- [FilmCraft 0.21.1 吸收研究](research/filmcraft-021/README.md) 核对现有能力、原生工作进程接线、透明母版与最终输出的高位深输入、示波器和导出效率。附[版本与源码证据](research/filmcraft-021/evidence.json)。接入与性能待运行验证。

- [分层角色动画接入研究](research/character-rig/README.md) 记录 PSD 自动绑定、角色播放、配音和时间轴缓存的方案，附[互通原型与两轮测试数据](research/character-rig/probe/README.md)。产品接入待评估。

## 需求原文

- [原生运行时与 Typed SDK](../native-sdk.zh-CN.md) 定义 P0–P2 和 S01–S09。[轻量合成与 Viewer](../agent-viewer.zh-CN.md) 定义 M0–M6 和 A01–A09。
- [FilmCraft 联动](../filmcraft-editing.zh-CN.md) 定义 C0–C6 和 T01–T15。[四组测试向量](../filmcraft-cases.v1.json) 提供预期输入输出。
- [视频创作 Harness 与 Skills](../video-harness-skills.zh-CN.md) 定义 H0–H3 与后续研究顺序。[AI 镜头修复](../ai-shot-repair.zh-CN.md) 记录可行性和实验方案。
- [二维图层的立体光影与材质](../advanced-3d-look.zh-CN.md) 定义独立扩展 V3D-01–06。先用现有灯光与可编辑材质制作片头，再验证环境反射、平面浮雕和可选离线材质包。附[源码核查](research/advanced-3d/README.md)与[验收镜头](research/advanced-3d/acceptance.md)。
- [商业发行需求](../business-requirements.zh-CN.md) 定义 B0–B6。海外月费为 USD 0 / 8 / 25 / 100，Free 每权益月 10 条成功本地成片。正常云 MCP 不另收费，平台算力独立计量，赠送点数、存储和并发仍待实测确认。

新增或变更需求时，先更新相应原文，再同步任务包、直接前置与验收索引。沿用已有节点号，新增节点顺延。上游产品状态与本分支规划分开查阅，现有代码分层和测试方法见[架构说明](../architecture.md)与[测试说明](../testing.md)。
