# D06 验收记录（客户端商业桥 · D06-02..07 · B0/B1/B2 客户端侧实测）

[开发总索引](../README.md) · [D06 任务包](README.md) · [验收索引](../ACCEPTANCE.md) · [商业需求 §1–2、§4、§7–8](../../business-requirements.zh-CN.md) · [D07 客户端记录](../D07-cloud-mcp/D07-CLIENT-ACCEPTANCE.md) · [D08 任务包](../D08-cloud-compute/README.md)

本记录留存 **客户端侧** 商业桥（`crates/commerce`，crate `effectcraft-commerce`）在本机的实际观测输出：D06-02..07 的客户端适配器、B0/B1/B2 的客户端证据。所有数字均为实测；**仅本地/客户端/进程内回环（loopback）验证的项与仍待 Operator 的外部真实项如实分列**（AGENTS.md Rule 15）。凡未在本机跑通的真实外部链路（Creem 生产结账、真实 Runpod 计费、Windows、线上 `kinelume.dev`/`staging.kinelume.dev`）一律标注"待外部验收"，不以回环模拟冒充上线证据。

## 0. 环境与代码基线

- 代码基线：分支 `feat/d06-08-commerce-client`，起点 `bd6541d49`（`feat/d06-01-commerce` 合入 `feat/m2-core` 的合并提交）。
- Rust：rustc 1.100.1 (20ddd0171 2026-11-25)，cargo 1.100.1 (3acc79c0c 2026-11-05)；cargo-nextest 0.9.152 (26ebeda79 2026-11-13)。
- 操作系统：Linux 6.14.0-37-generic x86_64 GNU/Linux（headless 实测）。
- 构建约束实测：`CARGO_BUILD_JOBS=8`。
- **零新增第三方 crate**：`git diff bd6541d49 -- Cargo.lock | grep '^+name = '` 为**空**。`Cargo.lock` 仅在 `effectcraft-commerce` 包条目下新增既有条目依赖（`base64`、`chrono`、`ring`、`sha2`、`thiserror 2.0.21`、`ureq`，以及工作区 `effectcraft-contracts/engine/media` 与 dev 的 `effectcraft-host/viewer/filmcraft/automation`、`tempfile`）——全部为 `Cargo.lock` 中**已存在**的包，无任何新包名。
- `ureq` 复用 `craft-libs` 的 `craft-update` 已在锁中解析的**精确 feature 集**（`default-features = false`，`features = ["rustls-no-provider", "_ring", "gzip", "platform-verifier"]`），因此默认 feature 会引入的 `webpki-roots` **不会**进入锁（实测 `Cargo.lock` 第 8653–8667 行 `ureq` 依赖集零变化）。
- 架构变更：`commerce` 由 **L0 移至 L5**（`xtask/src/main.rs` 的 `LAYERS` 由 `("commerce", 0)` 改为 `("commerce", 5)`；`docs/architecture.md` §1 同步）。L5 只向下依赖引擎栈（`contracts` L1、`media` L3、`engine` L4），**零 UI 依赖**；`effectcraft` / `effectcraft-cli` / `effectcraft-viewer` / `effectcraft-engine` **均不依赖** `effectcraft-commerce`（`cargo xtask layers` 核验，无任何 crate 反向依赖 commerce）。
- 分层 law（B0）：`CommerceMode::Disabled` 下所有上游/SDK/Viewer/CLI 路径 100% 可用——commerce 不在引擎或默认应用内留下任何计费/支付/中继逻辑；商业出口只在 `Enabled` 发行配置下激活。
- 全部验证只经真实 `ureq` HTTP 栈、真实 `ring` Ed25519、真实 `effectcraft_media::probe` 解码、真实引擎渲染队列/类型化 SDK/`effectcraft_host::FileExporter`、真实 FilmCraft 受限工作进程合成器；**没有任何 mock 端口、合成帧占位或硬编码哈希**。回环服务器（`tests/it/loopback.rs` + `miniworker.rs` / `minirelay.rs`）只在 `127.0.0.1:0` 上 speak `kinelume-web` 的精确 JSON 契约，**绝不触碰** `kinelume.dev` / `staging.kinelume.dev`。

## 1. 门禁与测试总数

复现命令（仓库根目录）：

```sh
cargo fmt --all -- --check
CARGO_BUILD_JOBS=8 cargo xtask layers
CARGO_BUILD_JOBS=8 cargo xtask lock-patches
CARGO_BUILD_JOBS=8 cargo xtask test-binaries
CARGO_BUILD_JOBS=8 cargo xtask wasm
CARGO_BUILD_JOBS=8 cargo clippy -p effectcraft-commerce --all-targets -- -D warnings
CARGO_BUILD_JOBS=8 cargo nextest run -p effectcraft-commerce
git diff bd6541d49 -- Cargo.lock | grep '^+name = '   # 必须为空
```

| 门禁 | 实测结果 |
| --- | --- |
| `cargo fmt --all -- --check` | 通过（零差异） |
| `CARGO_BUILD_JOBS=8 cargo xtask layers` | 通过（`layers: ok`；`commerce` 位于 L5，只向下依赖，零 UI crate） |
| `CARGO_BUILD_JOBS=8 cargo xtask lock-patches` | 通过（`Cargo.lock` 每个 `[patch]` 条目均被使用） |
| `CARGO_BUILD_JOBS=8 cargo xtask test-binaries` | 通过（24 个集成测试二进制、每 crate 一个；本 crate 仅 `tests/it/main.rs` 单一二进制，Rule 30） |
| `CARGO_BUILD_JOBS=8 cargo xtask wasm` | 通过（`wasm: ok (32 crates)`；`commerce` 现为 L5，**不在** wasm32 目标集内——其 `ureq`/`ring` 依赖为 native-only，L0–L4 与 UI/web 全部照常为 wasm32 构建） |
| `CARGO_BUILD_JOBS=8 cargo clippy -p effectcraft-commerce --all-targets -- -D warnings` | 通过（零告警；`unwrap/expect/panic/unimplemented/todo/unreachable` deny 全保留，零 silenced lints，零 `unsafe`，Rule 13） |
| `CARGO_BUILD_JOBS=8 cargo nextest run -p effectcraft-commerce` | **62/62 通过**（0 失败、0 跳过；最慢项 `the_d00_01_halo_artifact_delivers_through_the_gate` ≈ 6.1 s，为真实 240 帧 1080p 渲染） |
| `git diff bd6541d49 -- Cargo.lock \| grep '^+name = '` | **空**（零新增第三方包名） |

包内测试共 **62**（`cargo nextest run -p effectcraft-commerce` 全数通过），为单一二进制 `crates/commerce/tests/it/main.rs`（Rule 30）：

| 模块 | 测试数 | 归属 |
| --- | --- | --- |
| `commerce_mode` / `price_table` / `region_isolation` | 6 + 5 + 5 = **16** | **D06-01 原样保留**（Rule 31：公共 API 与测试零改动，全部继续通过） |
| `d06_license` | **10** | D06-04（B1）离线授权 |
| `d06_ledger` | **12** | D06-05..07（B2）导出账本与会员中心 |
| `d06_d08_http_loopback` | **9** | D06-02..06 + D08 客户端 HTTP（B1/B2/B4） |
| `d06_cross_entry_quota` | **6** | D06-06/07 所有商业出口一致（B2） |
| `d07_relay` | **9** | D07-01..04 客户端中继（B3，详见 [D07 客户端记录](../D07-cloud-mcp/D07-CLIENT-ACCEPTANCE.md)） |

新增 **46** 测试 + 保留 **16** = 62。

## 2. D06-04 · B1 有限期本地授权（10 测试，`tests/it/d06_license.rs`）

服务器签发的 `${payloadB64}.${signatureB64}` 令牌由客户端**离线验签**；令牌格式与签发服务 `kinelume-web/src/worker.ts::signEd25519Payload` **逐字节一致**：payload 序列化为 JSON、base64url（**无填充**）编码，Ed25519 签名覆盖该 base64url 字符串的 **ASCII 字节**（而非原始 JSON），签名本身亦为 base64url 无填充。验签接受 `/api/license/public-key` 返回的 RFC 8410 SPKI-base64 与原始 32 字节两种公钥形态。

**私钥永不入客户端**：生产代码只做验签；整个交付中唯一的签名 helper 位于集成测试树 `tests/it/testkeys.rs`（`ring::signature::Ed25519KeyPair`，测试专用）——集成测试二进制链接的库不带 `cfg(test)`，故这比库内 `#[cfg(test)]` 门更严格（库内零私钥、零签名路径）。

| 验收点 | 测试 | 实测 | 结论 |
| --- | --- | --- | --- |
| 签名格式与签发服务逐字节一致；签名覆盖 base64url 串而非原始 JSON | `the_token_format_matches_the_issuing_service_signing` | payload 部分 base64url 解码回精确 JSON；签名对 `payloadB64` 字节验签 `is_ok`，对原始 JSON 字节 `is_err` | 实测通过 |
| SPKI-base64 与原始 32 字节公钥均可验签；有效令牌 `Active` 且保留集完整 | `a_real_ed25519_token_verifies_under_spki_and_raw_keys` | 两种公钥解析出相同 32 字节；验签 `Active`、`grants()`、`preserved.all()`、`local_export_limit()=Some(10)` | 实测通过 |
| 篡改令牌/错误密钥/篡改 payload 均拒绝 | `tampered_tokens_and_wrong_keys_are_refused` | 翻转签名字符、他人密钥、payload 换 tier 后换签名 → 均 `BadSignature` | 实测通过 |
| B0 跨区/跨主体/跨设备令牌拒绝 | `cross_region_entity_and_device_tokens_are_refused` | `domestic` 令牌被 Overseas 发行拒 `RegionMismatch`；异主体 `EntityMismatch`；异设备 `DeviceMismatch` | 实测通过 |
| 到期 + 有界离线宽限；**每个状态**保留集完整 | `expiry_and_the_bounded_grace_window` | 到期前 `Active`；到期后宽限内 `InGrace`（`grants()` 仍真）；超宽限 `Expired`（`!grants()`）；三态 `preserved.all()` 均真（读/编辑/预览/保存/打开既有成片不被锁定，商业需求 §4.1） | 实测通过 |
| 时钟回拨检测；陈旧观测不替换有效状态 | `clock_rollback_is_detected_and_stale_state_never_replaces_valid_state` | 超 5 分钟容差回拨 → `ClockRollback`，上一次有效评估保留；容差内（NTP 校正）放行 | 实测通过 |
| 撤销设备 / 撤销 `jti` 即使在有效期也拒绝 | `revoked_devices_and_jtis_are_refused` | `revoke_device` / `revoke_jti` 后验签 `Revoked`；`LicenseStore::revoke_self` 后再次 observe 被拒，`preserved().all()` 仍真 | 实测通过 |
| 离线免费导出有界预留 + 重连**只结算一次** | `offline_free_reservations_are_bounded_and_reconciled_strictly_once` | 预留满 10 后第 11 条拒绝；释放槽可复用；`reconcile` 首轮 settled 3 / released 1 / unknown 1，**重复 reconcile 零变化**（`already_settled=3`） | 实测通过 |
| Store 串联验签/时钟/离线池；付费许可证不放大在途池 | `the_store_observes_licenses_and_bounds_the_offline_pool` | 免费许可证建池 limit=10；重观测付费许可证**不** enlarging 池（limit 仍 10、reserved 仍 1） | 实测通过 |
| 畸形令牌/未知版本/未来签发均以类型化错误拒绝（不 panic） | `malformed_tokens_are_refused_not_panicked` | 无点号、`a..b`、`v=99`、未来 `issuedAt` → `Malformed`/`UnsupportedVersion`/`InvalidPayload` | 实测通过 |

## 3. D06-05..07 · B2 本地导出账本与会员中心（12 测试，`tests/it/d06_ledger.rs`）

`ExportQuotaGate` 以 `(export_id, idempotency_key, frozen_project_version, output_spec_hash, entry_kind, purpose)` 六元组为键；**提交先原子检查并预留**，**交付文件先验证再结算一次**，失败/取消/未交付自动 `release` 零扣减。所有结算都验证**真实落盘文件**（工作区自带编码器写出的真 PNG，经 `effectcraft_media::probe` 真解码 + SHA-256 + `Confinement` 写根 + 源文件输出保护）。

| 验收点 | 测试 | 实测 | 结论 |
| --- | --- | --- | --- |
| Free 每权益月 10 条成功、第 11 条 `QuotaExceeded` 且拒绝零扣减 | `free_allows_ten_deliveries_and_refuses_the_eleventh` | 10 条 settle 后 `10/0/0`；第 11 条 `QuotaExceeded{settled:10,available:0}`；计数不变 | 实测通过 |
| 失败/取消/未交付释放预留、零扣减、槽可复用；迟到回执不重复释放 | `released_slots_are_reusable_and_late_receipts_do_not_double_release` | release 后 `8/0/2`；重复 release `already_released`；同键重放报 `Released` 态；新键重试 settle 成功；已结算 release 被拒 | 实测通过 |
| 重放/下载/复制/换路径不重复扣减 | `replays_and_path_changes_never_double_charge` | 同键同意图 `replayed` 同 id；同键异版本 `RequestConflict`；A 路径 settle 后 B 路径再 settle `already_settled`、`units_counted=0` | 实测通过 |
| `Preview`/`InternalMaster`/`CloudArtifactDownload` 永不占额度 | `zero_rated_purposes_never_consume_quota` | 四类零计价 purpose settle 后 `units_counted=0`、计数 `0/0/10`；旁路真实 FinalExport 仍计 1 | 实测通过 |
| Basic/Pro/Max 本地不限 | `paid_tiers_are_unlimited` | 三档各 12 条 reserve 均 `unlimited`、`state=Unlimited` | 实测通过 |
| 末位并发竞争只允许唯一赢家 | `the_last_slot_race_allows_strictly_one_winner` | 9 结算后两线程同抢末位 → `winners==1`、`9/1/0` | 实测通过 |
| 跨月在途任务结算**原预留周期**；真实 28/29/30/31 天月界（chrono） | `cross_month_settlement_and_real_month_boundaries` | 12 月预留、1 月交付 → 结算落 `2026-12`（`10/0/0`），`2027-01` 从 `0/0/10` 起；2027-02（28 天）、2028-02（闰 29 天）、2026-04（30 天）、2026-01（31 天）月界与半开区间逐条核对 | 实测通过 |
| `CommerceMode::Disabled` 不计额、永不拒绝（B0） | `disabled_mode_is_unmetered_and_never_refuses` | 50 条 reserve 均 `Unmetered`、计数 0 | 实测通过 |
| 输出验证为真：缺失/空/越界/摘要不符/受保护源均拒绝 | `output_verification_is_real` | 缺失、空文件、写根外、错摘要、`protect_source` 命中 → 均 `OutputNotVerified`；真 PNG 通过且 SHA-256 64 hex | 实测通过 |
| PNG 序列作为一次交付验证 | `png_sequences_verify_as_one_delivery` | 3 帧目录 `frames=Some(3)`；缺目录/空目录拒绝 | 实测通过 |
| 图片序列组**原子**预留两条；只剩一条整组拒绝 | `image_sequence_groups_reserve_atomically` | `reserve_group` 两条 `8/2/0`；一成一败 `9/0/1`；末位一条时两条组 `QuotaExceeded` 且零持有；单输出另行提交成功；组重放零新持有 | 实测通过 |
| 会员中心如实：等级/周期/订单/续费/退款 + Free 剩余 vs 付费不限 + 云用量槽；**无虚构余额、无 MCP 风控计数** | `the_member_center_is_truthful` | Free `Limited{10,4,1,5}`、付费 `Unlimited`（永不展示数字）；`cancel_at_period_end`、订单 `status/currency` 如实；`cloudUsage` 对齐 `/api/account/summary`；`brand_watermark=false`；序列化视图无 `mcpRequests`/`riskCounters` 字段 | 实测通过 |

## 4. D06-02..06 + D08 · 客户端 HTTP（9 测试，`tests/it/d06_d08_http_loopback.rs`）

真实 `HttpCommerceClient`（`ureq`，经 `CommerceTransport` trait）对进程内 `127.0.0.1:0` 回环服务器（`miniworker.rs`，speak `kinelume-web/src/worker.ts` + `cloud-b4.ts` 的精确端点路径与 JSON 字段名）端到端跑通。回环的两处**已记录简化**（见 `miniworker.rs` 头注）：存储签名令牌为 `sha256(secret|payload)` 而非线上 HMAC 信封；Creem 结账路由不在客户端范围（结账是浏览器流程，D06-03 服务端）。

| 验收点 | 测试 | 实测 | 结论 |
| --- | --- | --- | --- |
| `/api/health`、`/api/license/public-key`、`/api/store/plans` 真实 HTTP 应答；公钥可解析为真 SPKI | `health_public_key_and_plans_answer_over_real_http` | health `ok/region=overseas/licenseSigningConfigured`；公钥 base64 解析出的 32 字节 == 测试密钥原始公钥 | 实测通过 |
| 登录、设备列表、账户摘要、立即撤销 | `login_devices_summary_and_revocation` | 两设备登录列表为 2；摘要 free/`unlimited=false`/`available=10`/`cloudUsage.status=active_b4`；撤销设备-b 后其会话 `DEVICE_REVOKED` | 实测通过 |
| 签发的许可证用公布公钥**真实 Ed25519 验签** | `a_issued_license_verifies_with_the_published_public_key` | `/api/license/issue` 令牌经 `verify_license_token` + 公布公钥验签 `Active`；payload 与令牌内 payload 同一文档；异设备期望被拒 | 实测通过 |
| 导出 reserve/settle/release + Free 配额（第 11 条 `QUOTA_EXHAUSTED`） | `the_export_flow_and_the_free_quota_over_http` | reserve→replay→conflict→settle-once→release 全链路；10 条结算后第 11 条 HTTP 403 `QUOTA_EXHAUSTED` | 实测通过 |
| 付费账户 reserve 返回 `unlimited`、无预留、摘要不展示虚构剩余 | `a_paid_account_reserves_unlimited` | pro 账户 reserve `unlimited=true`、`reservationId=null`；摘要 `localExports.unlimited=true`、`limit=null` | 实测通过 |
| B4 客户端预算护栏：**网络前**拒绝 unlimited/auto_topup/未确认/非正上限 | `the_cloud_budget_guard_never_touches_the_network` | 五种非法预算请求均客户端拒绝（`UnlimitedBudgetForbidden`/`AutoTopupForbidden`/`BudgetNotConfirmed`），服务器请求日志**零** `/api/cloud/jobs/submit`（商业需求 §5.1：Agent 不得自行开启无限预算/自动购买点数） | 实测通过 |
| B4 任务生命周期 + 账本行（estimate→submit→heartbeat→settle） | `the_cloud_job_lifecycle_and_the_b4_ledger_row` | 100 点/授权 40 → 预留后 `60/40`；异 lease `INVALID_LEASE_TOKEN`；25 活跃秒 `running/25`；下一步越帽 `paused_budget/BUDGET_CAP_WOULD_EXCEED`；settle 25/释放 15/可用回 75；同回执 replay、异回执 `RECEIPT_CONFLICT`；平台故障零扣费 | 实测通过 |
| 签名 R2 上传/下载往返（真 PNG 字节 + 摘要一致）+ 超限/伪造令牌拒绝 | `the_signed_storage_round_trip` | sign-upload→PUT 真 PNG→sign-download→GET 字节逐等、SHA-256 一致；超 `maxBytes` 413；伪造令牌 403 | 实测通过 |
| 区域隔离 + Disabled 模式零网络调用 | `region_isolation_and_disabled_mode_over_http` | Disabled 客户端 health/store_plans/account_summary 均 `CommerceDisabled` 且服务器日志空；domestic 客户端拒 overseas 令牌 `RegionMismatch`；domestic 对 overseas 应答 `RegionMismatch` | 实测通过 |

## 5. D06-06/07 · 所有商业出口一致（6 测试，`tests/it/d06_cross_entry_quota.rs`）

同一 B2 配额向量跑过**每一个**商业出口，全部为真实引擎产物（真实渲染队列/类型化 SDK/`FileExporter`/真实 FilmCraft 合成器），无占位：

| 出口 | 实测 |
| --- | --- |
| 类型化进程内 SDK 导出（`Session::sdk().export`） | 真渲染、真落盘、真验证、结算一次 |
| Viewer 导出路由（`effectcraft_viewer::export_project`，即 `project.export` RPC 所跑的同一年型化操作） | 同上 |
| 本地 MCP（`effectcraft_automation` `render_frame` 写真帧文件） | 同上 |
| 独立合成导出（指定 comp，非时间线） | 同上 |
| FilmCraft 协同整片导出（真 `FcState` 工作进程合成器，真 PNG 序列 + 回执） | 整片**仅结算一次** |
| EC→FC 内部回片（`InternalMaster`）、预览、云成片下载 | **零额度**（`units_counted=0`） |

| 验收点 | 测试 | 实测 | 结论 |
| --- | --- | --- | --- |
| 同一向量五出口各交付一次（5 计额），零计价 purpose 零额度 | `the_same_b2_quota_vector_runs_across_every_commercial_exit` | 结算后 `5/0/5`；账本 8 条、五 `EntryKind` 均 `Settled`、零计价 purpose `units==0` | 实测通过 |
| Free 第 10 条成功、第 11 条拒绝（出口轮换）；付费同向量不限 | `the_free_tenth_succeeds_and_the_eleventh_is_refused` | 10 条轮换出口 `10/0/0`；第 11 条 `QuotaExceeded`；Basic/Pro/Max 各 12 条均 `unlimited` | 实测通过 |
| 失败释放槽 + 验证不合格不结算 | `failures_release_their_slots_and_verification_guards_the_settlement` | 越界输出引擎拒绝→release 零扣减；错摘要 settle `OutputNotVerified`、槽保持持有、release 后重试 settle 成功 | 实测通过 |
| `CommerceMode::Disabled` 下上游 SDK 与 Viewer 路径 100% 可用（B0） | `disabled_mode_leaves_the_upstream_sdk_and_viewer_paths_untouched` | 真导出照常；gate `Unmetered`、计数 0 | 实测通过 |
| D00-01 halo 产物（240 帧 1080p）经 gate 真实交付 | `the_d00_01_halo_artifact_delivers_through_the_gate` | `frames=240`、`1920×1080`、序列验证、`units_counted=1`、`1/0/9` | 实测通过 |
| FilmCraft 整片导出仅结算一次（重结算为 replay） | `the_filmcraft_full_film_export_settles_exactly_once` | 真 FC 合成 4 帧 + 回执；`frames.count=4`；settle `units_counted=1`、`1/0/9`；再 settle `already_settled` | 实测通过 |

## 6. 仍待外部验收的项（如实分列，Rule 15）

以下**未**在本机验证，须由 Operator 在外部真实环境补验；本记录的客户端/回环证据**不能**充当其上线证据：

| 项 | 归属 | 状态 |
| --- | --- | --- |
| Creem **生产**结账（真实下单、验签、续费/取消、重复/乱序/退款事件与服务端对账） | D06-03 服务端 + 浏览器流程 | **待外部验收**（客户端从不调用结账路由；订单/支付逻辑、Creem SDK 与服务端验签留在服务器，商业需求 §4.1） |
| 真实 Runpod 计费（生产 serverless GPU 派发、供应商账单对账、失败损耗） | D08 服务端（D08-03/05） | **待外部验收**（本记录只验证 B4 客户端预算护栏与账本行的客户端侧计量语义） |
| 线上 `kinelume.dev` / `staging.kinelume.dev` 端点真实联调 | B1/B2/B4 服务端 | **待外部验收**（测试绝不触碰线上域名，仅 `127.0.0.1:0` 回环） |
| Ed25519 签发私钥的保管与轮换（密钥留在服务器） | 服务端密钥管理 | **待外部验收**（客户端零私钥、零签名路径；签发 helper 仅存于测试树） |
| Windows 本地执行与导出 | B5 | **待外部验收** |
| 国内（CNY）发行合规门禁与支付适配 | D06 国内路径 | **待外部验收**（首发不含；`RegionConfig`/币种隔离的客户端侧已具备，国内月费/年费未冻结不得先承诺） |
| 真实服务端 DB 上的 B2/B4 账本对账（多设备、重装、撤销、跨月） | 服务端 + 真机 | **待外部验收**（本记录验证客户端 gate 与回环服务器的同规则账本语义） |

## 7. 权属与许可

本节点新增 `crates/commerce/src/{license,ledger,api_client,relay_client}.rs` 及 `tests/it/{d06_license,d06_ledger,d06_d08_http_loopback,d06_cross_entry_quota,d07_relay,testkeys,loopback,miniworker,minirelay}.rs`、本记录与 [D07 客户端记录](../D07-cloud-mcp/D07-CLIENT-ACCEPTANCE.md)，均为 EffectCraft contributors 原创工作，按仓库许可 [MIT OR Apache-2.0](../../../LICENSE-MIT) 发布。测试夹具全部为占位数据，不含真实商户、账号或凭据（AGENTS.md Rule 20）。权属与依赖许可清单见 [OWNERSHIP.md](OWNERSHIP.md)（D06-01 基线）；本节点未新增任何第三方依赖（零新增 crate）。