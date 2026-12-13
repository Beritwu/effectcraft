# EffectCraft 分层角色互通实验

[研究报告](../README.md) 记录技术方案与验证边界。[evidence](evidence/) 保存已跑完的数据。即使不运行脚本，也能直接查这些结果。代码针对固定的上游测试素材，不加载你的工程或上传图片。它是接口可行性测试，尚未接入 EffectCraft。

## 复跑

测试环境为 Python 3.12、Node.js 24.24.0。进入 `docs/development/research/character-rig/probe/` 目录，在独立的 Python 环境中运行以下两行。Windows 也可用 py -3.12 代替 python。

```sh
python -m pip install -r requirements.txt
python run.py --full
```

第一次会从 raw.githubusercontent.com 读取 sources.json 指定的 91 个固定版本文件，共约 1.46 MB。下载内容包括生成器源码、WebAssembly 播放器、Iki 测试 PSD、Rigby2D 测试代码和许可文本。每份文件都核对 SHA-256。仓库未内嵌这些第三方文件。脚本不安装系统服务，不需要 API Key、独立显卡或 JVM。已有完整 upstream 缓存时可用 python run.py --offline --full。去掉 --full 可省掉生成提速对比。每次运行会在本目录新建 result- 开头的文件夹。

这里用预先取得的同一批文件验证了完整的离线流程。在线下载分支需本地网络能访问上面的站点，未在本环境端到端验证。

## 实验输入与许可

[下载清单](sources.json) 固定原作者仓库的提交、路径、字节数、Git blob 和 SHA-256。仅手动运行实验时获取这些文件。它们不参与 EffectCraft 的构建或发行。

| 来源 | 用途 | 实验所选许可 |
| --- | --- | --- |
| Wzhang3912/image2live2d | 生成代码和 samples.py 在临时目录绘制的两个合成样例 | Apache-2.0 |
| tsunehimatoi/psd2live | targets/web 内的 p2l_runtime.wasm 与 runtime、targets/web 许可文本 | MIT |
| zeikar/iki | examples/editor/fixtures/sample-psd/sample.psd，四层矩形测试件 | MIT |
| jaisurya-dev-art/rigby2d | 自动绑定对照与上游单元测试 | MIT |

## 主要文件

| 文件 | 用途 |
| --- | --- |
| bridge.py | 将生成器返回的 Rig 直接编码成 .p2lrt v2。运行时不依赖中间 JSON。脚本为了隔离检查，额外写出和读回一份 JSON |
| sample.py | 在空目录生成两个上游测试角色并绑定 |
| check.mjs | 检查参数、网格、动作、物理、定序重放和绘制耗时。update 和 full 的两个数字依次为中位数和 P95，单位毫秒 |
| quality.mjs | 比较预乘透明度下的裁边误差、口型越界和逆序读取缓存的复现性 |
| psd_trial.py、psd_trial.mjs | 检查 Iki 的 320 × 320 矩形 PSD。这里的 Pillow 解码器只认该文件的哈希，生产端用 EffectCraft 自身的 PSD 解码 |
| speed.py | 在临时副本中比较原版和批量透明度计算，不改上游文件。基准先跑原版，再跑优化版 |
| rigby_input.py、compare.mjs | 从同一批未绑定全身图层构造 Rigby2D 的输入，比较默认分类和指定角色两组结果 |
| profile_rig.py | 可选的 cProfile 诊断脚本，运行前将 upstream 目录加入 PYTHONPATH。[profile.log](evidence/profile.log) 可直接查看首次结果 |

## 读数边界

- check.json 的 inactive、quiet 和 clipNoMotion 依次记录未产生几何或透明度变化的参数、未响应的物理输出、没有改动参数的动作。三者为空也不能代表所有姿势都美观。
- check.json 的 diff、maxDiff 对应直通透明度的 RGBA 字节。接近透明的边缘反预乘时 RGB 可以差很多。quality.json 的 trim 比较预乘 RGBA。两者不能混用。
- mouthOverflow 每项给出无遮罩和加遮罩的两组 [越界像素, 嘴部像素]。sweep 从 0 到 1 每次增加 0.1。jump 统计与顺播基准不一致的通道数。
- 本实验覆盖普通混合、每层一张 PNG、规则根级 Warp、参数形变、透明度、预设动作和摆动物理。除可选口部遮罩外，没有实现通用蒙版树、嵌套变形器、任意旋转骨架、复杂混合、通用 IK 或布料。样例写出器仅处理受信、符合这些假设的数据。部分超出范围的字段会被略过。
- 复跑会执行固定版本的第三方开源测试代码。产品分发前请对实际引入的模块和依赖生成清单并附相应许可、版权、修改与适用的 NOTICE 信息。勿把此测试环境作为产品发行包。
