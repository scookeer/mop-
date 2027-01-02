# 星野堆栈 v71.2.0

手机端星空 RAW 堆栈（Android，Rust 引擎 + Kotlin 壳）：星点对齐多帧降噪、
地面冻结合成。v70 界面改版为任务向导式，新增进阶延时摄影；
审计五项（posts 拆分 / Winsorized 拒绝默认关 / 线性高分检测默认开 /
CFA 校准 / 深空 Lanczos-3 重采样）合入；v71 修复延时同进程
第二趟崩溃与校准帧 P1–P8 问题，CFA 校准有校准帧时默认开。
v71.1 新增 TIFF 输入全链（8/16 位/浮点、LZW/Deflate、线性/sRGB 口径
自动判定+手动覆盖）并补 FITS Bayer 彩色去马赛克、压缩 FITS 明确拒绝、
diag 输入格式明示；TIFF/FITS 须整组选入堆栈模式。
版本历史见 CHANGELOG.md。项目许可证尚未选定。

## 现行功能口径（与历史版本说明分开）

- **AI 降噪 / noX 缩星：现行版本不提供。** ONNX Runtime 已移除，
  对应开关入口已砍（旧存档键被忽略）；`nox-pack-v1` Release 已删除，
  `nox_color_fp16-v1.zip` 直下链接失效，请勿再引用。历史版本中关于
  AI 降噪、noX 可选包（约 109MB）与直下链接的说明仅为历史记录，
  不代表现行功能；AI 相关能力降级为二期工程，条件成熟
  （线性域 + 真实数据 + GPU/NPU 可选模型包）再重开。
- **缩星 S1 超峰（实验，默认关）**：内置 ncnn full25 模型
  （param+bin 合计约 1.85MB，复用已有 ncnn 运行时）二趟分离
  starless 后做峰值钳制缩星 + 环带流量返还；宿主同门半高降约
  6.6–8.9%、超峰中位 0DN。已知副作用：密星组弱星尾 <0.9 占比
  约 41%、changed 最高约 12%、流量尾 <0.9 占 1.3–7.8%；仅支持
  JPG 显示域，与 TIFF/PNG 16 位/FITS 导出冲突时启动前明示三选一；
  资产缺失/推理失败明示 effective=0 与原因并降级，像素不动。
  真机未验，摘要核 requested/effective/changed。
- **候选版本 v72.3.19（versionCode 473，候选包，未合并/未发布/真机未验）**：
  本包以八 patch（P1→P2→长按→cut-ort→s1-exceed→mask→ncnn-exp→
  noxrow-cut）串行终树为候选 diff 基线；正式包 v72.3.18 本地未到，
  无法逐文件核对的差异以正式包到后复核为准，不宣称已与正式包对齐。
  full25 权重来源按「用户提供合成训练包、我方 Colab 自训权重」记录；
  尚缺许可依据逐项：权重作者/权利人书面确认、自训权利依据、合成
  训练包的来源与数据许可原文、训练代码许可、权重出处与派生链记录、
  权重 license 原文、再分发条件（内置 APK/商用/修改/再授权）、署名
  要求、商标/专利/免责条款——补齐前不宣称已具备分发依据。
  Gradle/Compose 全量构建以 CI 构建为候选验证路径；CI 结果未出前
  不宣称豁免成立或构建通过，CI 失败则停在备包状态。

## Current features (separate from historical notes)

- **AI denoise / noX star-shrink: not available in current builds.**
  ONNX Runtime has been removed and the corresponding switches are
  gone (legacy saved keys are ignored). The `nox-pack-v1` release has
  been deleted and the `nox_color_fp16-v1.zip` direct-download link
  is dead — do not reference it. Mentions of AI denoise, the noX
  optional pack (~109MB) and its download link in historical release
  notes describe past versions only, not current features. AI work is
  deferred to phase 2 (linear domain + real data + GPU/NPU optional
  model pack).
- **S1 exceed-peak star shrink (experimental, off by default)**:
  built-in ncnn full25 model (param+bin ≈1.85MB, reusing the existing
  ncnn runtime) separates a starless image in a second pass, then
  applies peak-clamped shrink with annulus flux return; host
  same-gate half-height reduction ≈6.6–8.9%, exceed-peak median
  0DN. Known side effects: weak-star tail <0.9 share ≈41% in dense
  fields, changed up to ≈12%, flux tail <0.9 share 1.3–7.8%. JPG
  display domain only; conflicts with TIFF/PNG-16/FITS export are
  surfaced before start with an explicit three-way choice. Missing
  assets or inference failure report effective=0 with a reason and
  fall back without touching pixels. Not yet verified on a real
  device; check requested/effective/changed in the summary.
- **Candidate v72.3.19 (versionCode 473; candidate package, not merged,
  not released, not verified on a real device)**: this package uses the
  eight-patch serial final tree (P1→P2→long-press→cut-ort→s1-exceed→
  mask→ncnn-exp→noxrow-cut) as the candidate diff baseline; the formal
  v72.3.18 package has not arrived locally, so differences that cannot
  be checked file-by-file remain subject to review once it arrives —
  alignment with the formal package is not claimed. The full25 weights
  are recorded as self-trained by us on Colab from a user-provided
  synthetic training pack; licence evidence still missing, item by
  item: written confirmation of the weight author/rights holder, basis
  for self-training rights, origin and data-licence text of the
  synthetic training pack, training-code licence, weight provenance
  and derivation-chain records, the weight licence text itself,
  redistribution terms (bundled APK/commercial use/modification/
  sublicensing), attribution requirements, and trademark/patent/
  disclaimer terms — distribution readiness is not claimed until these
  are supplied. Full Gradle/Compose verification is via CI as the
  candidate path; until CI results exist, neither an exemption nor a
  passing build is claimed, and a CI failure leaves this at packaging
  stage.


## StarStack Lab (offline benchmark)

A standalone Python research workspace is available in [`lab/README.md`](lab/README.md). It unifies source inventory, SHA-256 provenance, image-sequence diagnostics, same-source output comparison, and HTML reporting without changing the Android production app. Start with `python tools/starstack_lab.py doctor` and `python tools/starstack_lab.py init ./starstack-lab --dataset-id my-session`.

## 星色校准星表包与非商业用途 (v68.32.0)

本应用当前为**非商业用途**（含 GitHub 非商业发布）。随包星表
`android-app/src/main/assets/spcc/gaia_dr3_g11.spccpack` 为 Gaia DR3
抽取子集（全天 phot_g_mean_mag <= 11，1,247,240 星的
ra/dec/phot_g_mean_mag/bp_rp，经 Gaia Archive TAP 查询后打包，
SFSPCC02 格网格式，CRC32 校验）。数据来源：ESA/Gaia/DPAC。

Credit: ESA/Gaia/DPAC。This work has made use of data from the
European Space Agency (ESA) mission Gaia
(https://www.cosmos.esa.int/gaia), processed by the Gaia Data
Processing and Analysis Consortium (DPAC).

Gaia 数据许可证为 **CC BY-NC 3.0 IGO**（Creative Commons
Attribution-NonCommercial 3.0 IGO，非商业、须署名）：
https://creativecommons.org/licenses/by-nc/3.0/igo/ 。
任何商业使用（包括直接或间接获利）必须事先向 ESA 申请授权
(data.licences@esa.int)；商用授权尚未确认。若本应用转为收费或
商用，必须先取得授权或移除本星表包，不得直接商用分发。
署名全文见 `android-app/src/main/assets/spcc/NOTICE-GAIA.txt`。

注：本应用的星色校准为 Gaia BP-RP 色指数回归（plate solving +
孔径测光 + 鲁棒线性回归），不是光谱积分 SPCC；无解时回退并标注
`approx-starcolor-not-spcc`。
