# RELEASE-READINESS · 全仓发布就绪台账

[开发总索引](../README.md) · [验收索引](../ACCEPTANCE.md) · [D09 任务包](README.md) · [D09-01 回归记录](D09-01-REGRESSION.md)

登记日期：2026-12-15；本次更新（同日）：合入 `feat/d06-08-commerce-client`（`bc67f8ae2`，D06-02..07/D07/D08 客户端商业桥，B0–B4 客户端侧）与 `feat/d09-01-regression`（`a07599167`，D09-01 回归记录）后刷新。本台账横跨两个仓库，汇总从 M0 到 B6 的全部验收状态，并给出操作者上线清单。**结论先行：两仓代码在本地全部完成并通过实测验证（Linux headless + Cloudflare staging）；`kinelume.dev` 生产结账与云算力满额计费保持关闭，开通前需要且仅需要第 3 节列出的操作者动作。** 所有"实测通过"均指相应记录中的 Linux/沙箱证据；Windows、真实浏览器、生产支付、真实 GPU 账单一律按未测/阻断登记（AGENTS.md Rule 15）。

## 1. 仓库与基线

| 仓库 | 路径 | 基线提交 | 内容 |
| --- | --- | --- | --- |
| EffectCraft 引擎仓（本仓） | `/media/vdb/AiAE`（分支 `feat/m2-core`） | 合并 HEAD `9a8016442`（合入 `bc67f8ae2` + `a07599167` 之后；本台账更新提交在其后）；回归快照基线 `bd6541d49c6ebe3fbdccd29c41bdcb516aa4a066`（2026-12-15 16:54 +0800） | D00–D06-01、D06-02..07/D07 客户端商业桥、D09-01 全部引擎侧代码、测试与验收记录；42 crate 工作区 |
| kinelume-web 官网/后端仓 | `/home/ctyun/文档/kinelume-web` | `b5fcdf00533880d7be06217220028c5b15d3fb97`（2026-12-15 01:15 +0800） | 官网静态站、Cloudflare Worker（B1/B2 商业 API、B4 云点数账本与 R2 存储）、B3 DO 中继、迁移 SQL、测试与验证脚本 |

关键合入链（引擎仓 `feat/m2-core`，自旧到新）：… → `7853fd73b`（D03-interactive）→ `024401269`（D05-harness）→ `5661ef0bd`（D00-03）→ `2f9e4d467`（D04 `f0495c8fe`，73/73）→ `df88ff8c1`（D05-H3 `c859b83e6`）→ `bd6541d49`（D06-01 commerce 合并；D09-01 回归快照基线）→ `2ea41190e`（D06-02..07/D07 客户端商业桥 `bc67f8ae2` 合并）→ `9a8016442`（D09-01 回归 `a07599167` 合并；两分支改动文件不相交，均无冲突）→ 本台账更新提交（`docs(d09)`）。

## 2. 验收台账

状态口径：**实测通过** = 有对应验收记录且本次或该记录提交时新鲜实测；**部分** = 有实现与部分证据、缺口如实列出；**未测/阻断** = 未运行或需操作者动作。引擎仓证据除注明外均为 Linux 6.14 headless、rustc 1.100.1、`CARGO_BUILD_JOBS=8`。

### 2.1 里程碑 M0–M4（[Viewer §3](../../agent-viewer.zh-CN.md)；M0–M4 构成首个可用版本）

| 节点 | 内容 | 证据 | 状态 |
| --- | --- | --- | --- |
| M0 基线 | 原版命令/能力记录、可复现测试工程、原版 CLI 测量 | [D01 ACCEPTANCE-RECORD §1–3](../D01-native-sdk/ACCEPTANCE-RECORD.md)（769 命令、夹具 sha256、194.7/177.1 ms）；D09-01 §2–3 在 `bd6541d49` 复测：命令 769 四项计数与基线一致、CLI 树 457 唯一 crate 与基线一致、帧 0 PNG 与基线逐字节一致 | 实测通过（Linux）；Windows 腿未测 |
| M1 轻量构建与 SDK | 独立无头运行时、类型化操作、单次事务、工程读写与导出；UI/CLI/MCP 隔离 | D01-01..07（S01–S06、A01，ACCEPTANCE-RECORD §4–5）；D09-01 §2 依赖树新鲜实测：cli/viewer/engine 树中 UI 工具链与 filmcraft/commerce/harness 工作区 crate 全部 0 命中 | 实测通过（Linux）；GPU 为可选组件、能力表如实报告 |
| M2 观看与定位 | 本机回环会话服务、真实帧传送、播放/定位/循环/缩放、迟到帧门 | [D02-ACCEPTANCE §4](../D02-viewer/D02-ACCEPTANCE.md)（A02：坐标往返 ≤0.5 px、乱序帧不覆盖、断连续渲）；D09-01 套件新鲜复跑 viewer 测试 | 实测通过（回环服务端）；**真实浏览器侧窗腿未测** |
| M3 精确选取 | 点选/框选/多选、同名重叠候选、透明孔、遮罩洞、可写叶属性、零历史 | D02-ACCEPTANCE §4（A03 十二测试，含 Subtract 遮罩洞落空） | 实测通过（原生侧）；辉光扩散端到端未测（D02 §6 如实登记） |
| M4 局部修改 | 数值栏与 Agent 共用计划/原生事务、预演/应用/撤销/重做/保存/导出 | [D03-ACCEPTANCE §4](../D03-precise-editing/D03-ACCEPTANCE.md)（A04–A09）+ [D03-01-BENCHMARK](../D03-precise-editing/D03-01-BENCHMARK.md)（S07）；D09-01 §5 在集成基线 `--release` 复测全部规模数字 | 实测通过 |

### 2.2 原生与兼容入口 S01–S09（[SDK §5](../../native-sdk.zh-CN.md)）

| 用例 | 证据（记录 · 提交） | 状态 |
| --- | --- | --- |
| S01 无桌面/无 MCP/CLI 的原生重开渲染 | D01-07（ACCEPTANCE-RECORD §5）；D09-01 §2 依赖树 + 本次套件 `d01_07_s01_headless_capabilities_are_reported_truthfully` 新鲜复跑 | 实测通过 |
| S02 区间乘法/成组写键各自一次事务 | D01-07 §5（撤销深度 8、journal 恒空、±1 tick） | 实测通过 |
| S03 静态/负缩放/零/隐藏 Z/插值/键元数据 | D01-07 §5 + 引擎既有测试（`crates/engine/src/tests/sdk.rs`），随本次套件复跑 | 实测通过 |
| S04 错目标/重复时间/末项失败无部分发布 | 引擎既有测试（D01-07 §5 注），随本次套件复跑 | 实测通过 |
| S05 争写唯一成功/重试安全/越权拒绝 | 引擎既有测试（`tests/confine.rs` 等），随本次套件复跑 | 实测通过 |
| S06 表达式/覆盖/拉伸/反向重开重放、明确拒绝 | D01-07 §5（修饰只生效一次、`.ecproj` 往返） | 实测通过 |
| S07 Code Mode 批读、进程外一次往返、取消/超额/过期不发布 | D03-01 §7（S07 集成 18 测试，真实回环线路）；本次套件 `effectcraft-sdk-client` 新鲜复跑 | 实测通过 |
| S08 Viewer 与 SDK 同基线一致、透明/代理/全算/释放可核查 | D03-ACCEPTANCE §4（A09/S08 九例平价矩阵）；本次套件 viewer/sdk-client 新鲜复跑 | 实测通过 |
| S09 MCP、CLI 分别复测且关闭适配器后 SDK 仍可用 | D03-01 §7（automation 7 + CLI 8）；本次套件 `effectcraft-automation`/`effectcraft-cli` 新鲜复跑 | 实测通过 |

### 2.3 独立合成与预览器 A01–A09（[Viewer §5](../../agent-viewer.zh-CN.md)）

| 用例 | 证据 | 状态 |
| --- | --- | --- |
| A01 音画基线（48 kHz PCM、三标记、无音轨对照、负控制） | D01-07 §4（导出生命周期、ffprobe/PCM 逐采样、三负控制检出）；D03-05 §7（旧入口回归）；D09-01：`a01_markers.wav` sha256 `c70490a4…`/1 536 044 B 与 D01-07 一致 + host A01 族 4 测试新鲜复跑全 PASS（含 37.3 s 真实解码腿） | 实测通过 |
| A02 浏览器/侧窗真实帧、缩放命中、迟到帧 | D02 §4（回环 TCP 客户端 12 组合往返） | 实测通过（服务端）；**真实浏览器未测** |
| A03 同名重叠/锁定/透明孔/单多组/辉光/框选 | D02 §4（12 测试） | 实测通过（辉光扩散端到端未测，见 M3 行） |
| A04 两入口只改目标光环 60 帧 XY | D03 §4（共用构造器 + 孪生会话逐字节） | 实测通过 |
| A05 30000/1001 fps、偏移/拉伸/反向/单帧/非法范围 | D03 §4 | 实测通过 |
| A06 删层留序号/撤销复用 ID/换工程/争写/重试 | D03 §4 | 实测通过 |
| A07 末项失败无部分写入、深度 8 一撤一redo、重开导出一致 | D03 §4 | 实测通过 |
| A08 关页续渲/重连版本/目录会话隔离 | D02 §4 + D03 §4（403/401/404、有界令牌集） | 实测通过 |
| A09 嵌套/特效工程局部刷新 vs 完整重算 | D03 §4（九例全矩阵逐字节） | 实测通过 |

### 2.4 剪辑与合成联动 C0–C3 / T01–T12（[联动 §7](../../filmcraft-editing.zh-CN.md)；证据仓 = 引擎仓）

| 用例 | 证据 | 状态 |
| --- | --- | --- |
| C0/T01 两种启动模式（纯 EC / 受限 FC worker） | [D00-04-ACCEPTANCE](../D00-baseline/D00-04-ACCEPTANCE.md)（7 测试、金丝雀零越权、真实子进程） | 实测通过（Linux）；Windows/浏览器腿未测（该记录 §4 如实登记） |
| C1/T02 粗剪、人机剪点相同、重开 | [D04-ACCEPTANCE §2–3](../D04-filmcraft/D04-ACCEPTANCE.md)（`f0495c8fe`，73/73） | 实测通过 |
| C2/T03–T06 透明回片、反查、PCM 384 000/声道、队列隔离 | D04-ACCEPTANCE §4–6 | 实测通过 |
| C3/T07–T09 绑定跟随剪点、联合撤销、故障恢复 | D04-ACCEPTANCE §7–8 | 实测通过 |
| T10–T12 反向/定格/混合帧率/非方形像素/整镜头替换 | D04-ACCEPTANCE §9：**仅 C3 拒绝路径证明**，非 C4 正向通过 | C3 拒绝实测通过；**C4 正向未验**（[FOLLOW-UP §C4](../FOLLOW-UP.md#c4) 另行排期） |
| T13–T15 / C5–C6 | 未排期 | 未测（后续开发） |

**filmcraft 复跑口径**：`effectcraft-filmcraft` 73/73 在 `f0495c8fe`（本基线直接祖先，含 511 s ProRes 全片回路）新鲜证明；按 D09-01 任务约束未在 `bd6541d49` 重跑——`git diff f0495c8fe..bd6541d49 -- crates/filmcraft/` 为空，其间仅 commerce（新增）与 harness（D05-05）两个 crate 变更且 filmcraft 均不依赖（D09-01 §2 树命中 0）；合入 `bc67f8ae2`/`a07599167` 后至 `9a8016442` 亦未触及 `crates/filmcraft/`（改动仅 commerce crate、`Cargo.lock` commerce 条目、xtask 分层配置与文档），直接引用该记录。

### 2.5 领域框架 H0–H3（[Harness §5](../../video-harness-skills.zh-CN.md)；证据仓 = 引擎仓）

| 用例 | 证据 | 状态 |
| --- | --- | --- |
| H0 同名异源技能可区分 | D05-01 registry 6 测试（[D05-ACCEPTANCE §1](../D05-harness/D05-ACCEPTANCE.md) 登记原样保留），随本次套件 `effectcraft-harness` 新鲜复跑 | 实测通过 |
| H1 按需加载、依赖解析、兼容性与锁版 | D05-ACCEPTANCE §3（六种拒绝模式、真实 Git 升级/回退、SHA-256 NIST 向量） | 实测通过 |
| H2 证据可回查、真实 SDK 计划受控执行 | D05-ACCEPTANCE §4–5（真实像素/PCM 证据、幂等重放、越权拒绝零副作用） | 实测通过 |
| H3 审片、有限返修、人工验收、升级重启不丢状态 | [D05-05-ACCEPTANCE](../D05-harness/D05-05-ACCEPTANCE.md)（六自动检查、返修环、记录恢复、宿主矩阵） | 实测通过（仅 `InProcessRustSdk` 宿主；MCP/浏览器/Windows 宿主矩阵显式 `Untested`） |

### 2.6 商业发行 B0–B6（[商业 §8](../../business-requirements.zh-CN.md)；跨两仓）

| 用例 | 引擎仓证据 | kinelume-web 证据（`b5fcdf0`） | 状态 |
| --- | --- | --- | --- |
| B0 发行配置与权属 | [D06-01 OWNERSHIP.md](../D06-billing/OWNERSHIP.md)（原创、MIT/Apache、无凭据、无新依赖、无商标使用）；`crates/commerce` 现为 L5 客户端商业桥（[D06-ACCEPTANCE §0](../D06-billing/D06-ACCEPTANCE.md)：`xtask layers` 核验零 UI 依赖、零反向依赖，`effectcraft`/`cli`/`viewer`/`engine` 均不依赖；native-only，不在 wasm32 目标集）；分层 law 实测：`CommerceMode::Disabled` 下全部上游路径 100% 可用且零计费、零网络（`disabled_mode_is_unmetered_and_never_refuses`、`disabled_mode_leaves_the_upstream_sdk_and_viewer_paths_untouched`、`region_isolation_and_disabled_mode_over_http`、`disabled_mode_makes_no_relay_calls`，真实引擎导出照常） | `wrangler.jsonc`：生产 `SITE_CLOSED="true"`、staging `"false"`；区域/币种配置（region=overseas） | **部分**：仓库侧事实核对与客户端分层 law 实测完成；发行主体权属/legal 签认**未核实**（OWNERSHIP §1，操作者） |
| B1 账号、支付、订阅、授权 | 客户端（[D06-ACCEPTANCE §2](../D06-billing/D06-ACCEPTANCE.md)，D06-04，10 测试）：Ed25519 离线验签与签发服务逐字节一致、SPKI/原始公钥双形态、篡改/跨区/跨主体/跨设备拒绝、到期+有界宽限三态且保留集完整、时钟回拨检测、设备/`jti` 撤销、离线免费导出有界预留与一次性对账、畸形令牌类型化拒绝（不 panic）；私钥永不入客户端（签名 helper 仅在测试树）。引擎不依赖支付商 SDK，符合商业 §4 分层 | `tests/commerce-b1-b2.test.mjs`：webhook 生命周期（验签/重放/乱序/取消保期/到期/部分与全额退款）、Ed25519 离线授权签发与验证、设备撤销——本次新鲜复跑 8/8 中占 3 项；staging 会话/账户 API 在线（200），staging 授权签名/checkout/webhook/R2 配置全 true | **部分**：客户端离线验签实测通过（`bc67f8ae2`）；沙箱/密封验证通过；**Creem 生产结账未测**，且生产部署落后于 HEAD（运行 `f27f138` 中期快照、缺授权签名路由，需从 ≥ `b5fcdf0` 重新 deploy；操作者：清单 3.2-1） |
| B2 本地导出计量 | D04-05 证据钩子 `effectcraft-filmcraft-export-evidence/v1`（成片证据、键名无计费面）；客户端（[D06-ACCEPTANCE §3–5](../D06-billing/D06-ACCEPTANCE.md)，D06-05..07，12+9+6 测试）：六元组导出账本（原子预留、交付文件真验证后一次结算、失败/取消零扣减）、Free 10/月与第 11 条 `QuotaExceeded`、跨月按原预留周期结算（真实 28/29/30/31 天月界）、末位并发唯一赢家、图片序列原子组、会员中心如实视图（无虚构余额）；**全出口一致已实测**：同一配额向量跑过类型化 SDK/Viewer 导出路由/本地 MCP/独立合成（comp）/FilmCraft 整片五个商业出口，EC `InternalMaster` 回片/预览/云下载零额度（`units_counted=0`）、FC 整片仅结算一次，全部真实引擎产物无占位 | `tests/commerce-b1-b2.test.mjs`：Free 10/月原子账本（预留/结算/释放/重放/冲突/竞争/多输出）——本次新鲜通过 | **部分**：客户端 gate 与五出口矩阵实测通过（`bc67f8ae2`；此前"全入口复跑记录未见"缺口已补）；服务端账本与样例行验证通过（kinelume-web）；真实服务端 DB 上的多设备/重装/撤销/跨月对账待外部（[D06-ACCEPTANCE §6](../D06-billing/D06-ACCEPTANCE.md)） |
| B3 云 MCP 中继 | 客户端（[D07-CLIENT-ACCEPTANCE](../D07-cloud-mcp/D07-CLIENT-ACCEPTANCE.md)，D07-01..04，9 测试）：出站 connect 设备绑定/授权/立即撤销、未授权根/`..` 穿越/符号链接在客户端本地网络前拒绝（`Confinement`，与中继服务端同规则且更严）、已授权受限任务经类型化 SDK 真实执行（轮询是查询非新提交）、`request_id` 幂等去重（重放回执/异内容冲突）、四档软阈值只观测不计费不升级、突发按会话隔离且健康会话不受影响、中继断开不阻断有效离线授权下的本地工作、Disabled 零网络调用。本地调用不依赖云 MCP，S09 已证 | `relay/`（DO 中继 worker）+ `relay/scripts/verify-b3-relay.mjs`（实机验证脚本，**未运行**）；`relay-staging.kinelume.dev` 在线（`/` 404，路由级） | **部分**：客户端侧实测通过（`bc67f8ae2`，进程内 `127.0.0.1:0` 回环 speak 中继 worker 精确契约，绝不触碰线上域名）；**线上边缘中继（`AccountRelayHub` WebSocket/DO）、真实外部 Agent 长链路与 D07-03 四档负载压测未测**（归操作者，清单 3.2-4；回环模拟不充当压测证据，商业需求 §3） |
| B4 云计算、存储、点数 | —（云端成片不重复扣本地额度的证据钩子见 D04-05）；客户端（[D06-ACCEPTANCE §4](../D06-billing/D06-ACCEPTANCE.md)，D08 客户端，9 测试含 B4）：**预算护栏在触网前**拒绝 unlimited/自动加购/未确认/非正上限（服务器日志零 `jobs/submit`，商业需求 §5.1）、任务生命周期 estimate→submit→heartbeat→settle 与 B4 账本行（越帽 `paused_budget`、异 lease/异回执拒绝、平台故障零扣费）、签名 R2 上传/下载真字节往返（超帽 413、伪造令牌 403） | `src/cloud-b4.ts` + `migrations/0003`：点数账本四参考行、预算预留/幂等结算、检查点暂停、并发上限、租户 R2 签名存储（穿越/跨租户 403）——`tests/cloud-b4.test.mjs` 本次新鲜通过；**staging 在线实测**：`/api/cloud/catalog` 返回价目版本 `2026-12-overseas-v1-b4-candidate`、5 SKU（sim/cpu/t4/l4/4090）、四档候选限额（Pro 800 点/25 GiB、Max 5000 点/100 GiB/4 并发/优先队列）、providers：colab（staging-only）、**runpod `configured=false`（待 `RUNPOD_API_KEY`）**、simulated | **部分**：客户端预算护栏与账本行语义实测通过（`bc67f8ae2`，真实 `ureq` 回环 HTTP）；密封测试 + staging 目录/账本 API 实测通过；**真实 GPU 满额计费未测**（D09-02，阻断于 Runpod 凭据）；`verify-b4-staging.mjs` 全链烟测脚本在库未运行（会在 staging 创建测试态） |
| B5 性能与成本 | **D09-01 本台账配套**：[D09-01-REGRESSION](D09-01-REGRESSION.md)（Linux 能力/性能矩阵；快照测于 `bd6541d49`，即 `feat/d06-08-commerce-client` 合入前——其后仅 commerce crate/分层配置/文档变更，其余 10 crate 零代码改动，见 §1 合入链） | — | **部分**：Linux 本地侧完成；Windows 本地与 Linux 云端满额成本（D09-02）阻断；D09-03 按实测冻结权益/规格随之阻断 |
| B6 发布验收 | H3 条件证据：若承诺 Harness 自动审片/返修/恢复，D05-05 记录在案（仅进程内 SDK 宿主） | 生产 503 关闭、staging 四档商店准备就绪（`f27f138`） | **阻断**：D09-04（分地区合规/运维）与 D09-05（四档全流程 + 发布裁决）未运行 |

### 2.7 D09 节点状态

| 节点 | 状态 | 说明 |
| --- | --- | --- |
| D09-01 同环境回归 | **完成**（Linux 腿，`a07599167` 已合入 `feat/m2-core`） | [D09-01-REGRESSION](D09-01-REGRESSION.md)——快照测于 `bd6541d49`（`feat/d06-08-commerce-client` 合入前）；Windows 腿与 GPU 平价、真实浏览器腿显式未测 |
| D09-02 真实负载与满额成本 | 阻断 | 前置 D08-05（staging 账本已验证）+ D04-08（已验）；需 `RUNPOD_API_KEY`、Windows 机器、真实账单对照 |
| D09-03 按实测冻结权益与规格 | 阻断 | 前置 D09-01（本记录）+ D09-02；SKU 费率/四档限额当前均为 **candidate**（staging 目录自报 `b4-candidate`），不得对外承诺 |
| D09-04 分地区发行条件与运维 | 阻断（操作者） | legal/税务/备案/监控/熔断/回滚演练；`SITE_CLOSED`/`STORE_CLOSED` 翻转决定 |
| D09-05 四档全流程与发布裁决 | 阻断 | 前置 D09-03/04；在全部 B0–B6 通过前，四档商业发行保持阻断（商业 §8） |

## 3. 操作者上线清单（Operator Launch Checklist）

### 3.1 代码已完成并本地验证（无需再动代码）

**引擎仓 `feat/m2-core` 合并 HEAD（Linux headless 全绿；回归快照基线 `bd6541d49`）：**

- 七项门禁在 `bd6541d49` 快照新鲜通过：fmt / layers / lock-patches / test-binaries（24 二进制）/ assets（49）/ pdf-deps / wasm（33 crate）——D09-01 §1；合入 `bc67f8ae2` 后 `commerce` 移至 L5、退出 wasm32 目标集（`ureq`/`ring` 为 native-only），wasm 集为 **32 crate**（[D06-ACCEPTANCE §1](../D06-billing/D06-ACCEPTANCE.md) 实测）；本台账更新时已在合并 HEAD 复跑全部工作区门禁
- **客户端商业桥（`bc67f8ae2`）**：`effectcraft-commerce` **62/62 通过、0 失败、0 跳过**（16 D06-01 原样保留 + 46 新增：B1 Ed25519 离线授权 10、B2 账本与会员中心 12、B1/B2/B4 客户端 HTTP 回环 9、B2 全出口一致 6、B3 中继客户端 9；clippy `-D warnings` 零告警、零新增第三方 crate；最慢项为真实 240 帧 1080p 渲染 ≈ 6.1 s）——[D06-ACCEPTANCE §1](../D06-billing/D06-ACCEPTANCE.md) · [D07-CLIENT-ACCEPTANCE §1](../D07-cloud-mcp/D07-CLIENT-ACCEPTANCE.md)
- 整合已测口径（12 crate）合计 **2205 通过、0 失败、0 跳过**：11 crate 套件快照 **2086/2086**（含 D01–D05 全部验收测试与 A01 解码腿，ffmpeg/ffprobe 在场新鲜执行；`Summary [70.702s] 2086 tests run: 2086 passed, 0 skipped`），其中 commerce 当时 16；commerce 现为 62（合并 HEAD 新鲜复跑），其余 10 crate 零代码变更（合并仅触及 `crates/commerce/`、`Cargo.lock` commerce 条目、xtask 分层配置与文档），故 11 crate 口径 `2086 − 16 + 62 = 2132`；加 `effectcraft-filmcraft` 73/73（引用 `f0495c8fe`，crate 零变更）= **2205**。**[D09-01-REGRESSION](D09-01-REGRESSION.md) 捕获的是 `bd6541d49` 上、`feat/d06-08-commerce-client` 合入前的快照**
- 运行时隔离新鲜证明：cli/viewer/engine/sdk-client/harness/commerce 树中 UI 工具链 0 命中、可选组件（filmcraft/commerce/harness）互不进入默认树——D09-01 §2；合并后 commerce 树新增 `ureq`/`ring` 等 native-only 依赖但仍零 UI、零反向依赖（[D06-ACCEPTANCE §0](../D06-billing/D06-ACCEPTANCE.md)）
- 发布包体与 CLI 平价：CLI 98 710 184 B（94.1 MiB）、命令 769（与基线一致）、帧 0 渲染与基线逐字节一致（sha256 `f6256290…fc3d`）、viewer-web WASM 785 467 B / 767.06 KiB（与 D02 同尺寸）——D09-01 §3
- `--release` 规模测速复现：N=600 写键热测 p50 SDK 2.564 ms vs 旧入口 19.576（`prop.addKey`）/ 21.840（`engine.batch`）ms（≈1/8 结论保持）；外部线路与进程内基线同量级——D09-01 §5

**kinelume-web `b5fcdf0`（密封测试 + staging 在线）：**

- `npm test`：8/8 通过、0 失败、0 跳过（B1 webhook/Ed25519 授权/设备撤销、B2 Free 10/月账本、B4 账本四参考行/点数来源与并发/R2 租户存储/生产门）——2026-12-15 新鲜复跑
- `npm run check`：静态检查通过（4 HTML、5 JS、本地链接/媒体/JSON）
- **staging.kinelume.dev 在线实测（2026-12-15）**：`/` 200；`/api/health` 200（`siteClosed=false`、`storeEnabled=true`、`checkoutConfigured/webhookSecretConfigured/licenseSigningConfigured/r2Configured` 全 true、`plansConfigured` basic/pro/max 全 true、价目版本 `2026-12-overseas-v1`）；`/api/store/plans` 200 四档在架（Free $0/10 条、Basic $8、Pro $25/800 点/25 GB/1 并发、Max $100/5000 点/100 GB/4 并发；付费三档 `checkoutReady=true`，云权益字段全部 `candidate=true`）；`/api/cloud/catalog` 200（B4 候选价目 `2026-12-overseas-v1-b4-candidate`、5 SKU、providers：colab staging-only、**runpod `configured=false`（待 `RUNPOD_API_KEY`）**、simulated）
- **kinelume.dev 生产关闭门实测（2026-12-15）**：`/` 503（"官网暂未对外开放"页）；`/api/checkout` 503 JSON `STORE_CLOSED`；`/api/cloud/*` 503（关闭页）；`/api/health` 200 可读（`siteClosed=true`、`storeEnabled=false`、`checkoutConfigured=false`）；`/api/store/plans` 200 可读（价目公开、`storeEnabled=false`）。与 `verify-b4-staging.mjs` 的生产 503 断言一致
- **生产部署落后于仓库 HEAD（实测发现）**：生产 `/api/health` 缺少 `licenseSigningConfigured` 字段、`/api/license/public-key` 不存在（落入关闭页 503）——该字段与路由均于 `f27f138` 引入，故生产运行的是 `f27f138` 开发中期的快照，**从未按当前提交重新部署**；开放生产前必须从当前 HEAD 重新 deploy（见 3.2-1）
- 生产 `SITE_CLOSED="true"`、staging `"false"`（`wrangler.jsonc`）；`.env.local`/密钥不在仓库（Rule 20 合规）

### 3.2 开通 `kinelume.dev` 生产结账与云算力前必须完成的操作者动作

按依赖顺序排列；每项完成前，相应权益保持关闭（商业 §8：不得先收钱后兑现）。

1. **Creem 生产密钥与真实结账测试（B1/B6，D09-04 前置）**
   - [ ] **先从当前 HEAD（≥ `b5fcdf0`）重新 deploy 生产**：实测生产运行的是 `f27f138` 开发中期快照（缺 `licenseSigningConfigured` 与 `/api/license/public-key` 路由），落后于仓库
   - [ ] 配置 Creem 生产 Secrets（`CREEM_API_KEY`/webhook 密钥，经 Cloudflare Secrets，不入库）+ 生产 `LICENSE_SIGNING_PRIVATE_KEY`/`LICENSE_PUBLIC_KEY_B64`
   - [ ] 真实下单→验签→权益→退款全链测试（沙箱事件不能替代，商业 §8 B1）
   - [ ] 对账演练：订单/订阅/权益分模型、重复与乱序事件、部分退款
2. **Runpod 凭据与真实 GPU 满额成本（B4/B5，D09-02）**
   - [ ] 注入 `RUNPOD_API_KEY`，staging 目录 `runpod.configured` 翻真
   - [ ] 真实 GPU 工作负载（常规剪辑/动态图形/复杂合成/4K 导出/预览返修）满额成本运行，供应商账单对照 D07/D08 用量
   - [ ] $0.50/$1.25/$1.75 每小时成本情景与贡献利润重算（D09-02 交付可重算明细）
3. **D09-03 按实测冻结首发权益与输出规格**
   - [ ] 将价目版本从 `2026-12-overseas-v1-b4-candidate` 冻结为正式版；四档点数/存储/并发/优先级绑定同一版本
   - [ ] 只列实测支持的尺寸/帧率/编码组合；核对购前说明与服务端扣费一致；B2 计次策略批准记录、B3 分档实测、B6 审片清单登记
4. **实机中继与 D07 真实远程负载（B3）**
   - [ ] 运行 `relay/scripts/verify-b3-relay.mjs`（绑定/撤销/真实 Agent 回执）
   - [ ] D07-03 四档负载矩阵（120/300/600/1200 每分 R，80%/100%/120%，跨月阈值，断线重连 ≤30 s 读回）
   - [ ] D07-04 真实外部 Agent 四档创作与中继成本
5. **Windows 原生回归 + 真实浏览器检查（D09-01 缺口）**
   - [ ] 运行 `kinelume-web/scripts/windows-d00-baseline.ps1` 与 Windows 腿对照（D00-04/D09-01 Windows 项）
   - [ ] 真实浏览器驱动 viewer-web 页面（A02 浏览器侧窗腿、页面 fetch 编排）
6. **法域合规、运维与发布裁决（D09-04/D09-05，B6）**
   - [ ] 发行主体权属/legal 签认（OWNERSHIP.md"未核实"项）、第三方许可审计签署、商标替换决定
   - [ ] 测试/正式环境隔离、退款客服、异常对账、监控告警、支出熔断、版本回滚演练
   - [ ] 经营统计仅匿名/聚合事件核对
   - [ ] D09-05 四档全流程（注册→购买→授权→Agent→制作→审片→导出→对账）+ 逐项 B0–B6 裁决
   - [ ] **以上全部通过后**，才翻转 `kinelume.dev` 的 `SITE_CLOSED`/`STORE_CLOSED` 开放生产结账与云套餐

## 4. 显式未测 / 阻断矩阵（Rule 15 汇总）

| 项目 | 状态 | 归属 |
| --- | --- | --- |
| Windows 原生回归 | 未测 | 操作者（清单 3.2-5） |
| 硬件 GPU 平价 / GPU 或有损路径容差 | 未测 | D09-02 / 操作者 |
| 真实浏览器交互驱动 | 未测 | 操作者（清单 3.2-5） |
| Creem 生产结账 | 未测（生产 503 关闭中） | 操作者（清单 3.2-1） |
| kinelume.dev 生产从 ≥ `b5fcdf0` 重新 deploy（现运行 `f27f138` 中期快照，缺授权签名路由） | 阻断 | 操作者（清单 3.2-1） |
| Runpod 真实 GPU 满额计费（D09-02） | 阻断（`configured=false`，待 `RUNPOD_API_KEY`） | 操作者（清单 3.2-2） |
| B3 线上边缘中继实机（WebSocket/DO）、真实外部 Agent 长链路与四档负载压测 | 未测（客户端侧 9 测试已实测：[D07-CLIENT-ACCEPTANCE](../D07-cloud-mcp/D07-CLIENT-ACCEPTANCE.md)；回环不充当压测证据） | 操作者（清单 3.2-4） |
| D09-03 权益/规格冻结 | 阻断（候选值不得承诺） | 操作者（清单 3.2-3） |
| D09-04 合规/运维、D09-05 发布裁决 | 阻断 | 操作者（清单 3.2-6） |
| C4（T10–T12 正向）、C5/C6、M5/M6、V3D | 未排期 | [FOLLOW-UP](../FOLLOW-UP.md) |
| D06-02..07 / D07-01..04 客户端验收记录（引擎仓） | **已交付**（`bc67f8ae2`）：[D06-ACCEPTANCE](../D06-billing/D06-ACCEPTANCE.md) · [D07-CLIENT-ACCEPTANCE](../D07-cloud-mcp/D07-CLIENT-ACCEPTANCE.md)，各含"待外部验收"分列（§6） | 剩余外部真实项随清单 3.2 与 D09-03/05 补 |

## 5. 证据索引

| 证据 | 位置 |
| --- | --- |
| D09-01 Linux 回归与能力/性能矩阵（快照测于 `bd6541d49`，commerce-client 合入前） | [D09-01-REGRESSION.md](D09-01-REGRESSION.md) |
| D00-01/D01-07 基线与原生验收 | [D01-native-sdk/ACCEPTANCE-RECORD.md](../D01-native-sdk/ACCEPTANCE-RECORD.md) |
| D02 观看/定位/选取验收 | [D02-viewer/D02-ACCEPTANCE.md](../D02-viewer/D02-ACCEPTANCE.md) |
| D03-01 外部 SDK 基准 / D03-02..04 交互验收 | [D03-01-BENCHMARK.md](../D03-precise-editing/D03-01-BENCHMARK.md) · [D03-ACCEPTANCE.md](../D03-precise-editing/D03-ACCEPTANCE.md) |
| D00-04 两种启动模式 / D04 剪辑联动 | [D00-04-ACCEPTANCE.md](../D00-baseline/D00-04-ACCEPTANCE.md) · [D04-ACCEPTANCE.md](../D04-filmcraft/D04-ACCEPTANCE.md) |
| D05-02..04（H1/H2）/ D05-05（H3） | [D05-ACCEPTANCE.md](../D05-harness/D05-ACCEPTANCE.md) · [D05-05-ACCEPTANCE.md](../D05-harness/D05-05-ACCEPTANCE.md) |
| D06-01 权属（B0） | [D06-billing/OWNERSHIP.md](../D06-billing/OWNERSHIP.md) |
| D06-02..07 客户端商业桥（B0/B1/B2/B4 客户端侧，62 测试套件） | [D06-billing/D06-ACCEPTANCE.md](../D06-billing/D06-ACCEPTANCE.md) |
| D07-01..04 设备中继客户端（B3 客户端侧，9 测试） | [D07-cloud-mcp/D07-CLIENT-ACCEPTANCE.md](../D07-cloud-mcp/D07-CLIENT-ACCEPTANCE.md) |
| kinelume-web 密封测试 | `tests/commerce-b1-b2.test.mjs`、`tests/cloud-b4.test.mjs`（`npm test`，本次 8/8） |
| kinelume-web staging 验证脚本（在库未运行） | `scripts/verify-b4-staging.mjs`、`relay/scripts/verify-b3-relay.mjs` |
| Windows 基线脚本（在库未运行） | `kinelume-web/scripts/windows-d00-baseline.ps1` |

复现（两仓）：

```sh
# 引擎仓（feat/m2-core 合并 HEAD；D09-01 快照命令见 D09-01-REGRESSION.md §9，测于 bd6541d49）
CARGO_BUILD_JOBS=8 cargo nextest run -p effectcraft-commerce   # 62/62（合并 HEAD 新鲜复跑）
# kinelume-web（b5fcdf0）
cd /home/ctyun/文档/kinelume-web && npm test && npm run check
curl -sS -o /dev/null -w "%{http_code}\n" https://staging.kinelume.dev/   # 200
curl -sS -o /dev/null -w "%{http_code}\n" https://kinelume.dev/           # 503
curl -sS https://staging.kinelume.dev/api/cloud/catalog | head -c 400
```