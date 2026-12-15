# D07 客户端验收记录（设备中继客户端 · D07-01..04 · B3 客户端侧实测）

[开发总索引](../README.md) · [D07 任务包](README.md) · [验收索引](../ACCEPTANCE.md) · [商业需求 §2–3、§6、§8](../../business-requirements.zh-CN.md) · [D06 记录](../D06-billing/D06-ACCEPTANCE.md)

本记录留存 **设备中继客户端**（`crates/commerce/src/relay_client.rs` + `tests/it/d07_relay.rs`，crate `effectcraft-commerce`）在本机的实际观测输出：D07-01..04 的客户端侧证据。所有数字均为实测；**仅本地/进程内回环（loopback）验证的项与仍待 Operator 的外部真实项如实分列**（AGENTS.md Rule 15）。

> **诚实范围分界（关键）**：生产环境的设备通道在授权 `connect` 之后会升级为 **WebSocket** 长连接（`kinelume-web/relay/src/relay-worker.ts` 的 `AccountRelayHub`）。本客户端的状态机、受限路径校验（`Confinement`）、`request_id` 幂等去重与软阈值计数是**传输无关**的，本记录用进程内 `127.0.0.1:0` 回环服务器（`tests/it/minirelay.rs`，speak 中继 worker 的精确 JSON 契约）证明这些客户端逻辑。**线上边缘中继、真实外部 Agent 接入与 B3 压测数字（D07-03 分档复跑、D07-04 真机长链路）属外部真实验收**，回环模拟不充当其证据（商业需求 §3：压测回放不能代替真实创作）。测试**绝不触碰** `kinelume.dev` / `staging.kinelume.dev`。

## 0. 环境与代码基线

- 代码基线：分支 `feat/d06-08-commerce-client`，起点 `bd6541d49`。
- Rust：rustc 1.100.1 (20ddd0171 2026-11-25)；cargo-nextest 0.9.152 (26ebeda79 2026-11-13)；Linux 6.14.0-37-generic x86_64（headless）。
- 构建约束实测：`CARGO_BUILD_JOBS=8`；**零新增第三方 crate**（`git diff bd6541d49 -- Cargo.lock | grep '^+name = '` 为空，详见 [D06 记录 §0](../D06-billing/D06-ACCEPTANCE.md)）。
- 客户端实现：`RelayClient`（出站 connect、受限任务提交、幂等去重、立即撤销、观测软阈值、按会话突发隔离）+ `RelayTaskDispatcher`（在设备上经类型化 SDK 执行已授权任务，执行时再校验 `Confinement`，纵深防御）+ `HttpRelayTransport`（真实 `ureq`）。
- 全部验证只经真实 `ureq` HTTP 栈、真实 `effectcraft_engine::confine::Confinement`（符号链接/间接引用解析）、真实引擎渲染队列/类型化 SDK/`FileExporter`；回环服务器只在 `127.0.0.1:0` 上 speak 中继 worker 契约。

## 1. 门禁与测试总数

复现命令见 [D06 记录 §1](../D06-billing/D06-ACCEPTANCE.md)（同一 crate、同一二进制）。`cargo nextest run -p effectcraft-commerce` 共 **62/62 通过**，其中本节点 `tests/it/d07_relay.rs` 占 **9** 测试；`cargo xtask layers`（commerce L5）、`cargo xtask wasm`（commerce 不在 wasm 目标集）、`clippy -D warnings`（零告警、零 silenced lints、零 `unsafe`）、`git diff … Cargo.lock | grep '^+name = '`（空）全部通过。

## 2. D07-01 · 设备绑定、授权与撤销（B3）

设备**主动发起出站连接**；按账号/设备/会话授权，限定可读写目录，提供撤销入口。工程与素材默认留在设备。

| 验收点 | 测试 | 实测 | 结论 |
| --- | --- | --- | --- |
| 出站 connect 授权设备并携带能力与授权根；health 报告无点数计费模型；设备列表显示连接 | `the_outbound_connect_authorizes_and_lists_the_device` | `health.billingModel="no_mcp_credits"`；connect 回执携带 capabilities 与归一化 allowedRoots；`list_devices` 显示 1 台已连设备 | 实测通过 |
| 未授权根、`..` 穿越、符号链接、间接引用全部在**客户端本地、网络前**拒绝 | `unauthorized_roots_traversal_and_symlinks_are_refused_locally` | 根外路径、`sub/../../etc/passwd`、指向根外的符号链接、指向根外的符号链接目录间接引用 → 均 `PathDenied`；中继请求日志**零** `/api/relay/tasks`（`Confinement` 解析符号链接后拒绝，与中继服务端 `isPathAllowed` 同规则且更严） | 实测通过 |
| 撤销立即生效：被撤设备的后续任务在本地即时拒绝；自我断开后任务等待重连 | `revocation_blocks_subsequent_tasks_immediately` | 账号撤销设备后首次提交 `DEVICE_REVOKED` 并标记；后续提交 `DeviceRevoked`（**网络前**，日志不增）；自我 `disconnect` 后 `NotConnected` | 实测通过 |

## 3. D07-02 · 真实 Agent 远程执行与回执（B3）

支持能力发现、已授权的类型化计划路由、任务状态查询和必要回执，复用原生权限、编辑事务及请求去重。**区分查询已有任务与发起新任务**。

| 验收点 | 测试 | 实测 | 结论 |
| --- | --- | --- | --- |
| 已授权受限任务经类型化 SDK 真实执行（真导出到受限路径）；轮询是查询而非新提交 | `an_authorized_confined_task_runs_over_the_sdk` | 提交→`dispatched`、`billed_credits=0`；`RelayTaskDispatcher::run` 经 `Session::sdk().export` 真渲染 `frames=4`；`poll_task` 读回既有任务、`billedCredits=0`；未知 id `TaskNotFound`（轮询绝不创建） | 实测通过 |
| 同号同内容重放既有回执（零双改/零双扣）；同号异内容冲突 | `idempotent_dedup_replays_and_conflicts` | 首提交 `replayed=false`；同键同意图 `replayed=true` 同 id、存储回执一致；同键异 params `RequestConflict`；设备只执行一次 | 实测通过 |

## 4. D07-03 · 正常高频放行与异常隔离（B3）

按商业需求 §3 初始观测值配置月度与每分钟**软阈值**；阈值**只供观测和风控，不作为硬配额、账单或升级条件**。突发恶意按会话隔离，不拖垮正常会话。

| 验收点 | 测试 | 实测 | 结论 |
| --- | --- | --- | --- |
| 四档软阈值表与需求初始值一致；跨阈值仍放行、仍零扣费、不升级 | `soft_thresholds_are_observational_never_billing` | Free/Basic/Pro/Max = 100k/500k/1M/5M 月、120/300/600/1200 分；种子 100 000 后观测 `SoftExceededAllowed` 且 `month_requests=100 001`；新月份从 0 恢复 `Normal`；经中继越阈提交仍成功、`billed_credits=0`、`softThresholdStatus="soft_exceeded_allowed"` | 实测通过 |
| 突发恶意按会话隔离；同中继上的健康会话继续提交与轮询 | `burst_isolation_keeps_healthy_sessions_moving` | 会话 A 种子 1 条后连发 12 次冲突重放 → 第 13 次 `SessionIsolated`（本地拒绝）；同中继健康会话 B 仍 `submit_task` 成功（`billed_credits=0`）并 `poll_task` 读回 | 实测通过 |

## 5. D07-04 · 四档真实创作与中继成本（B3 客户端侧）

中继不产生账单；云故障/撤销**不阻断**已有有效本地授权下的正常本地工作。

| 验收点 | 测试 | 实测 | 结论 |
| --- | --- | --- | --- |
| 中继断开后，有效离线许可证（宽限窗内）下本地编辑/导出继续 | `a_disconnected_relay_does_not_block_local_work_under_a_valid_offline_license` | 许可证 `InGrace`；账号撤销设备→客户端标记 revoked→远程任务 `DeviceRevoked`；**本地**真引擎导出照常（`frames=4`）、本地配额 gate 结算一次（`1/0/9`）——云故障不阻断本地工作（商业需求 §3） | 实测通过 |
| `CommerceMode::Disabled` 下中继客户端零网络调用（B0） | `disabled_mode_makes_no_relay_calls` | health/connect/list_devices 均 `CommerceDisabled`；中继请求日志空 | 实测通过 |

## 6. 仍待外部验收的项（如实分列，Rule 15）

以下**未**在本机验证，须由 Operator 在外部真实环境补验；本记录的客户端/回环证据**不能**充当其上线证据：

| 项 | 归属 | 状态 |
| --- | --- | --- |
| 线上边缘中继（`AccountRelayHub` WebSocket 长连接、Durable Object 任务队列、断线重连 flush） | B3 服务端 | **待外部验收**（本客户端逻辑传输无关，回环只证客户端侧） |
| 真实外部 Agent 接入（发现、批量编辑、审片、两轮返修到成片的真机长链路） | D07-02/04 | **待外部验收** |
| B3 分档压测数字（每档 5/10/5 分钟、首试/最终成功率、排队 P50/P95、断线恢复 ≤30 s） | D07-03 隔离环境复跑 + D07-04 真机 | **待外部验收**（商业需求 §3 B3 压测表；回环不产生真实排队/网络耗时） |
| 四档真实创作的中继成本核算（空闲/长连接、消息、日志、预览流量、突发负载） | D07-04 / B5 | **待外部验收** |
| 真实服务端会话/设备/权益表上的授权与撤销对账 | B3 服务端 | **待外部验收**（本记录验证客户端 gate 与回环中继的同规则授权语义） |

## 7. 权属与许可

本节点新增 `crates/commerce/src/relay_client.rs`、`tests/it/{d07_relay,minirelay}.rs` 与本记录，均为 EffectCraft contributors 原创工作，按仓库许可 [MIT OR Apache-2.0](../../../LICENSE-MIT) 发布。测试夹具全部为占位数据，不含真实商户、账号或凭据（AGENTS.md Rule 20）。本节点未新增任何第三方依赖（零新增 crate）。