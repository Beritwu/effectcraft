# D06-01 权属与许可清单（B0）

交付节点 [D06-01](README.md#d06-01)：新增成果权属、上游及依赖许可、素材与商标替换检查记录。
本记录只写本仓库中可核对的事实；无法从仓库核实的一律标注"未核实"，不推断、不补齐。
核对日期：2026-12-14。

## 1. 新增成果的权属

本节点新增：

- `crates/commerce/`（crate `effectcraft-commerce`）：区域发行配置、版本化价目表与引擎侧权益检查的纯数据结构与测试。
- `docs/development/D06-billing/OWNERSHIP.md`（本文件）。

两项均为 EffectCraft contributors 的原创工作（original work），无第三方代码、素材或文案混入，
按仓库许可 [MIT OR Apache-2.0](../../../LICENSE-MIT) 发布（根 `Cargo.toml` 的 `workspace.package.license`）。
测试夹具全部为占位数据（`"Entity A (placeholder)"`、`"merchant/overseas/test"` 等），不含真实商户、
账号或凭据（AGENTS.md 规则 20）；crate 的 `description` 与本记录一并声明"无支付逻辑、无凭据"。

代码中出现的第三方名称（海外收款服务 Creem、国内微信支付/支付宝、egui、chrono 等）仅作为
需求文档已有的配置数据名称出现，不是对任何第三方代码、素材或商标的引用或再分发。

**未核实**：个人/公司发行主体的权属与授权关系（谁是海外个人经营者、国内哪家公司运营、
其新增成果如何归属）属于法律事实，仓库内没有可核对的材料；正式发布前须由发行负责人
按[商业需求 §7](../../business-requirements.zh-CN.md)核查并记录，本清单不代答。

## 2. 上游与依赖许可

仓库自身的许可与第三方材料的登记方式（以下均可在仓库内核对）：

- 仓库代码：MIT OR Apache-2.0（根 `Cargo.toml`）。
- 每个非代码素材在 [`ATTRIBUTION.md`](../../../ATTRIBUTION.md) 登记（作者、来源、许可），并有同名
  `.attribution` 边车文件；`cargo xtask assets` 检查两边覆盖全部素材。
- 捆绑字体的完整许可文本在 [`NOTICE`](../../../NOTICE) 随每个包发布；
  `assets/fonts/OFL-*.txt` 保留上游副本。
- 大文件语料（AEP 测试工程、photocraft-corpus）为贡献者自制或固定提交号 + sha256 校验拉取，
  见 `ATTRIBUTION.md` 与 AGENTS.md "Paths and conventions"。
- 新增依赖的许可须在 storytold/craft-contrib 的 standards/licences.md 上，未上者须先有已合并的 RFC
  （AGENTS.md 规则 26）。本 crate 只依赖 `serde`、`serde_json`（均已在 workspace 依赖表中，
  MIT OR Apache-2.0），不新增第三方依赖。

**未核实**：完整依赖树（含传递依赖）的逐项许可审计不在本节点范围；`cargo xtask ci` 的
lock-patches / pdf-deps 门禁与 craft-contrib 的许可清单是仓库指定的核对渠道，本记录只确认
本节点未新增依赖。

## 3. 素材与商标替换检查

- `docs/brand/` 下的 ArtCraft 名称、字标与图形（`artcraft-logo*`、`artcraft-mark*`）是 ArtCraft Team
  的商标，非开源，不适用 MIT OR Apache-2.0；使用条件在
  [`docs/brand/LICENSE-brand.txt`](../../brand/LICENSE-brand.txt)：只能在 EffectCraft 本身、其
  文档和官方构建中原样使用。派生版或修改版**必须移除或替换这些标记**，且不得称其为 ArtCraft 产品。
  每个品牌文件有 `.attribution` 边车（license: `LicenseRef-ArtCraft-Trademark`），
  `ATTRIBUTION.md` 有对应行。
- 应用图标（`assets/app-icon/`）为 EffectCraft 贡献者原创（独角兽图形，MIT OR Apache-2.0），
  不含 Adobe 图标体系；`ATTRIBUTION.md` 开头明确"no Adobe iconography"。
- 本节点新增代码与文档不使用任何品牌图形；crate、配置结构、测试夹具中的产品名只用
  "EffectCraft" 与本仓库自有名称，未使用其他公司的商标化产品或功能名（AGENTS.md 规则 22）。
  区域配置的 `app_id`、`product_name` 等为占位字段，发行前由发行负责人按各商店要求填入。
- 按[商业需求 §7](../../business-requirements.zh-CN.md)，正式发行前须核查"原商标替换"；
  对国内独立发行是否需要在自有品牌下替换呈现，属于发行决定，**未核实**，本记录仅登记
  现有标记的许可边界如上。

## 4. 结论

- 本节点新增内容：原创、MIT OR Apache-2.0、无凭据与真实商户数据、无新增依赖、无商标使用。
- 待发行负责人线下完成（本仓库无法核实）：发行主体权属与授权关系、完整依赖树许可审计的
  正式签署、国内发行的商标替换决定与合规门禁（商业需求 §7、§8 的国内独立验收）。