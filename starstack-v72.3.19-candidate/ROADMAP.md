# 路线图（未实现，勿视为已完成）

> 按 v67.4.33 现状整理。

1. **输入格式**：JPEG-XL 压缩 DNG 解码（需引入解码库）；富士 X-Trans 直读（单独排期，当前明确拒绝）；相机 RAW 与 DNG/JPG 混合帧组（当前须整组同类）。
2. **targetSdk 升到 35/36**：需处理强制 edge-to-edge、前台服务类型等行为变化后真机验证。
3. **Drizzle**、独立镜头畸变校正：暂缓。现有样张星点宽度约 5 像素，Drizzle 没有收益；样张 DNG 的 WarpRectilinear 是恒等变换。换到星点欠采样或带实际畸变参数的机型时再做。全景拼接目前只用单张照片切出的虚拟视角验证过，待多张实拍验证。
4. **MainActivity 继续拆分**：把裸 `Thread` 逐个迁到 ViewModel/协程。
5. **取消机制去 unwind**：进度回调返回 `Result`，沿调用链传播。
6. **断点续算真机验证**：主机端到端测试已通过，“杀进程后重启恢复”仍需实机确认。
7. **校正帧真机验证**：暗场/平场/偏置目前只用合成数据验证过。


## v68.0 外部真实数据对标（进行中）

1. 使用 `benchmarks/datasets.json` 管理公开数据源、格式、许可和覆盖缺口；原始数据不打包进源码。
2. 使用 `tools/astro_benchmark.py` 对同源输出做初步指标筛查；其星点计数/FWHM/SNR 均为相对指标，不可单独作为画质结论。已增加 `tools/reference_stack.py`，作为平移相位相关、仿射 ECC（平移/旋转/缩放/剪切）、mean/median/MAD sigma-clip/max 和暗平场校准的离线参考算法基线；仿射 ECC 尚未接入 Android/Rust 正式引擎。
3. 深空 RAW 优先用 AstroPix CR2（含 dark/bias）及 SR Astrophysics 数据；FITS 子帧用 Nocturne / OriginStack 样本。
4. 星野、流星和星轨必须补齐完整同机位多帧序列；单张示例图或 streak tiles 不能代替真实序列测试。
5. FITS 输入列为明确功能缺口；当前仅有 FITS 线性导出，需先设计 FITS 读取与格式边界测试，再接入 Android 导入工作流。
6. 所有外部对照均记录软件版本、处理参数、输出位深、裁切、耗时和峰值内存；线性堆栈与调色输出分开比较。

### FITS input implementation status (2026-12-19)

- [x] Define an independent reference reader/oracle for common primary-HDU FITS image layouts and metadata semantics.
- [x] Add synthetic regression fixtures for signed integer scaling, float input, mono/RGB layout, row order, BLANK, and truncation.
- [ ] Implement a native Rust FITS `LinearSource` and probe metadata path; keep values linear and avoid ARGB/8-bit conversion.
- [ ] Integrate Android file staging, MIME/extension detection, frame-kind routing, and user-facing errors.
- [ ] Decide and test production handling for integer BLANK / floating NaN pixels, unsupported extensions, FITS compression, and multi-HDU files.
- [ ] Run Rust tests, Android build, and Xiaomi 17 real-device tests before marking FITS import supported.

### FITS input integration gate
- [x] Implement isolated Rust primary-HDU decoding for 2-D mono / planar RGB, endian-aware BITPIX, BSCALE/BZERO, ROWORDER, and BLANK-to-NaN.
- [ ] Execute native Rust tests in a Cargo-capable environment and fix any compile/test issues.
- [ ] Define invalid-pixel propagation (mask-aware detector, registration, calibration, and accumulation); do not silently coerce BLANK/NaN to zero.
- [ ] Add FITS to task frame-kind protocol and Android URI staging only after mask semantics are defined.
- [ ] Add FITS calibration-frame support and mixed FITS/RAW/JPEG policy.

FITS invalid-data handling detail: `ProxyBuilder::accum` currently adds weighted RGB values without a finite-value/validity check. A NaN can therefore poison proxy buffers and detection statistics before the existing finite-value guard in `clip_sample`. Implement a validity plane at source read, propagate it through proxy downsampling/detection/quality/warp/accumulation, and only then expose FITS as a selectable input. Do not solve this by replacing invalid pixels with black.

### Validity-mask primitive update (2026-12-19 R8)
- [x] Add a reusable Rust `ValidMask` primitive with explicit black-vs-invalid semantics and strict bilinear support checks.
- [x] Add five focused Rust unit tests (not executed here: no Rust toolchain available).
- [ ] Extend `LinearSource::read_band` with a mask/validity output and implement it for DNG/F16/ARGB/mixed sources.
- [ ] Propagate validity through proxy generation, star detection, quality scoring, geometric warping, and final accumulation.
- [ ] Add a streaming FITS source (band reads, not whole-file decode) and connect Android URI staging/JNI frame-kind routing.


### v68.0 benchmark R9: mask-aware proxy ingestion
The source interface now exposes a compatibility-preserving masked band read, and both detection/proxy paths consume that mask. This prevents a decoder-provided invalid pixel from contaminating proxy statistics even when its numeric payload is finite. The default implementation derives validity from finite RGB only. Remaining work: implement source-specific masks, propagate support through resampling/warp and all accumulation paths, and connect a streaming FITS source through JNI and Android URI staging.

### R11 engineering note
- Frame-quality FWHM and exposure-match aperture flux now consume the proxy validity mask.
- Star detection itself is still not mask-aware: invalid proxy pixels are excluded from proxy accumulation and quality measurements, but detector candidate generation and centroid refinement still need explicit mask propagation.
- FITS input remains a prototype and is not connected to the Android frame-source pipeline.

### R12 follow-up
- [x] Prevent centroid refinement from using invalid pixels in its local support window.
- [ ] Make background estimation and flood detection mask-aware end-to-end.
- [ ] Complete streaming FITS source and Android/JNI import integration.

### R13 status
- Mask-aware initial star detection is now wired into both linear detection passes.
- Remaining detector work: validity-aware local background interpolation (current implementation uses median fill before background smoothing), edge/partial-mask characterization, and full Rust regression execution.
- FITS streaming source and Android URI/JNI import are still not implemented.

### R14: streaming FITS reader prototype
- Implemented seek-based `FitsStream::open` and `read_band` to avoid whole-image allocation during band access.
- Remaining integration: implement a `LinearSource` adapter, add FITS to `FrameKind` and task serialization, stage Android content URIs safely, and run Rust/Android/device tests.

### R15 FITS source integration status
- [x] Seek-based `FitsStream` adapted to `LinearSource` via `FitsLinSource`.
- [x] Native job dispatcher accepts homogeneous `fits` frame groups.
- [x] Per-worker forks reopen independent FITS streams; band reads preserve explicit validity masks.
- [ ] Android SAF/URI staging and Kotlin frame classification.
- [ ] Mixed FITS + DNG/RAW/JPEG frame groups and calibration-frame policy.
- [ ] Rust toolchain compile/test and Android/device validation.


## R16 status: Android FITS path connected (pending build validation)

The main stack picker, URI staging, native probe protocol, Rust FITS metadata probe, and homogeneous FITS stack dispatch are now connected in source. FITS + RAW/JPEG mixing and FITS calibration are deliberately rejected. Remaining work: run Rust tests/build, Gradle APK build, and end-to-end tests on Android with mono/RGB FITS, multiple BITPIX types, BLANK/NaN, cancellation, and large-file memory behavior.


## R17 status: FITS parser safety hardening

- Strict integer `BLANK` validation is in place for BITPIX 8/16/32/64.
- Global pixel limit now counts all planes, not only width × height.
- Added regression coverage for malformed BLANK metadata, streamed invalid masks, and RGB total sample limits.
- Remaining: run Rust unit tests and Android build; validate mono/RGB real-world FITS files and memory/cancellation on device.

### v68.0 FITS source status superseding the earlier historical checklist (R19)

- [x] Native primary-HDU FITS reader and streaming band source (`BITPIX` 8/16/32/64/-32/-64, mono/3-plane RGB, `BSCALE`/`BZERO`, `BLANK`, floating non-finite validity, row order).
- [x] `FitsLinSource` and homogeneous FITS task dispatch.
- [x] Android main-picker MIME/extension routing, URI staging, native metadata probe, and explicit rejection of mixed FITS/non-FITS groups and FITS calibration frames.
- [x] Validity-mask propagation through proxy ingestion, star detection, quality evaluation, geometric sampling, and final accumulation was implemented in R9-R13 and reused by the FITS source.
- [x] R19 removes the extra interleaved RGB band allocation from the production FITS linear-source path.
- [ ] Execute Rust unit tests and Android Gradle build in a toolchain-capable environment.
- [ ] Verify real-world mono/RGB FITS from multiple producers on Xiaomi 17, including NaN/BLANK, cancellation, large-file memory, and output comparison against Siril.
- [ ] FITS calibration frames and mixed FITS + RAW/JPEG groups remain unsupported by design until separately implemented and validated.

Source integration is not equivalent to a validated app feature: do not describe FITS input as device-verified until the outstanding build and device checks pass.

### R20 Android FITS source classification
- [x] Add a primary-HDU signature fallback for FITS documents whose content provider reports a generic MIME type or omits the `.fits` / `.fit` / `.fts` display-name extension.
- [ ] Verify the fallback against real SAF providers and cloud-drive document providers on Android; the current source check cannot establish provider-specific behavior.

### v68.0 Benchmark R21: invalid-pixel-aware scoring
- [x] Preserve integer FITS BLANK and floating NaN/Inf during offline benchmark analysis.
- [x] Exclude invalid samples from background/noise/percentile/star-candidate metrics and report invalid-pixel coverage.
- [x] Add synthetic regression tests for BLANK and non-finite input handling.
- [ ] Run the benchmark on downloaded, license-reviewed real RAW/FITS sequences and retain exact checksums/settings.
- [ ] Compare identical source sequences against Siril and StarFans desktop outputs; no such real-world comparison is claimed yet.


### Benchmark harness follow-up (R22)

- [x] Per-pixel invalid-sample-aware mean / median / max / sigma-clipped reference integration.
- [x] Preserve FITS BLANK / NaN / Inf through CLI stack input and output.
- [x] Preserve invalid masks through reference dark/flat calibration.
- [ ] Implement mask-aware geometric resampling for translation/affine registration, including valid-footprint propagation.
- [ ] Run same-source real RAW/FITS comparisons against desktop reference software; synthetic tests are not image-quality validation.


### Benchmark R23: masked translation registration
- [x] Add translation-only registration for frames with per-pixel invalid masks.
- [x] Propagate the moving-frame validity footprint through subpixel resampling; require complete bilinear support and valid reference pixels.
- [ ] Add masked affine / star-catalogue registration; current affine ECC path still rejects invalid samples.
- [ ] Validate against downloaded real FITS sequences and compare identical inputs with Siril / StarFans.

### v68.0 Benchmark R24：星点目录参考配准
- [x] 离线参考工具加入星点局部峰值检测、亚像素质心和归一化局部图块描述子。
- [x] 使用双向 ratio-test 与 RANSAC 相似变换估计，支持平移、旋转和等比缩放。
- [x] FITS 无效像素不参与星点描述子；变换后传播 moving/reference 有效掩码。
- [ ] 用真实深空/星野多帧序列评估匹配率、残差分布、边缘覆盖和失败率。
- [ ] 与 Siril / StarFans 使用相同输入、相同裁切做对照；当前 R24 仅通过合成星场验证。
- [ ] 评估并实现畸变/局部形变模型；当前相似变换不支持镜头畸变、剪切或局部场曲。
- [ ] 若离线算法通过真实数据验收，再设计 Rust 生产实现；本轮未改 Android/Rust 引擎。


### v68.0 Benchmark R25: star registration quality diagnostics
- [x] Report RANSAC candidate/mutual match count, inlier count and fraction.
- [x] Report inlier reprojection median/RMS/P95/max in pixels.
- [x] Report edge-region residuals separately where edge inliers exist.
- [x] Report coarse 4×4 spatial coverage to reveal clustered matches.
- [ ] Validate these metrics on real multi-frame RAW/FITS sequences and compare against Siril/StarFans outputs.
- [ ] Port only after real-data evaluation and Rust production-engine design review.


### v68.0 Benchmark R26：局部畸变模型交叉验证
- [x] 对星点目录 RANSAC 内点拟合二次局部残差模型，并用独立留出点与全局模型比较。
- [x] 以匹配数量、4×4 空间覆盖和留出误差改善作为启用建议门槛；输出拒绝原因，避免无证据启用局部扭曲。
- [x] CLI/诊断 JSON 暴露局部模型建议结果；默认配准矩阵和图像重采样行为保持不变。
- [ ] 在真实广角星野/深空序列验证径向畸变、边缘星点残差和留出集稳定性。
- [ ] 在真实数据确认有效后，再设计带有效掩码、雅可比/折叠保护的局部重采样；当前不执行局部 warp。
- [ ] 与 Siril / StarFans 使用同一原始序列进行对照；本轮没有生成桌面软件结果。

### v68.0 Benchmark R27：真实数据来源与文件审计
- [x] 核验 Nocturne 公开 Seestar FITS 样本的页面信息、CC BY 4.0 许可、八个目标、subframe/master 区分及公开下载入口。
- [x] 登记帧数差异和数据类型限制，防止把已堆栈 master 或 Seestar FITS 误当 DSLR RAW。
- [x] 登记 Siril M27 DSLR 案例和 ESO 公共 FITS 档案，明确各自用途与许可边界。
- [x] 增加本地源文件 SHA-256/大小/格式/处理参数审计工具。
- [ ] 下载并盘点至少一套真实深空 FITS 序列，运行 StarStack 与参考软件同源对照。
- [ ] 下载并盘点真实 DSLR RAW 星野地景序列；验证 RAW 解码、暗/平/偏置校准与前景掩码。
- [ ] 获得完整真实流星 RAW 连拍序列与完整星轨帧序列；当前公开资料不足以完成端到端验收。
- [ ] 在具备桌面软件与 Rust/Android 工具链的环境中完成 Siril/StarFans 对照、编译与真机验证。

### v68.0 Benchmark R28：批量序列质量报告

- [x] 对本地序列递归扫描并稳定列出受支持图像格式。
- [x] 为每帧生成 SHA-256、文件大小、图像指标、分析状态与错误原因。
- [x] 深空/星野提供仅用于同一序列内部比较的相对评分（FWHM、星点椭圆率、噪声、背景离散度）；底部帧只提示人工复核。
- [x] 流星/星轨不套用点星 FWHM 排名，保留诊断模式。
- [x] JSON/CSV 报告和自动化测试。
- [ ] 真实公开 RAW/FITS 数据下载、逐帧报告及 StarStack/Siril/StarFans 同源输出对照（依赖真实素材与桌面软件运行环境）。
- [ ] 将通过实测的质量指标与模型迁移到 Rust/Android 生产路径（需单独设计和编译验证）。

### R29 benchmark harness

- [x] Define a source-sequence identity and per-frame SHA-256 comparison manifest.
- [x] Reject mismatched output geometry instead of silently resampling/cropping.
- [x] Report native image diagnostics and reference-relative photometric/gradient residuals.
- [ ] Acquire and process a redistribution-permitted real sequence through StarStack, Siril, and StarFans with matched settings.
- [ ] Review star-field, background, color, artifact, meteor, and star-trail outputs visually and with domain-specific metrics.

### Benchmark R30：源帧真实性与三软件消费集合校验

- [x] 比较清单 schema v2 逐帧登记源文件路径和 SHA-256，并在比较前重新计算校验。
- [x] 每个软件输出显式登记其声明消费的源帧哈希集合；与基准序列不完全一致时拒绝比较。
- [x] 报告区分已校验源文件（schema v2）与仅声明哈希的旧清单（schema v1）。
- [x] 保持 schema v1 兼容并明确其不可验证边界。
- [ ] 真实执行 StarStack / Siril / StarFans，保留软件日志、项目配置和输出文件，核对其内部实际输入帧。
- [ ] 在真实线性 TIFF/FITS 输出上评估星点、背景噪声、颜色和结构伪影；不能用与参考图相似度代替绝对画质。

### Benchmark R31：流星/星轨亮结构形态诊断
- [x] 单图亮连通域的拉长结构数量、面积占比、主轴长度和轴向方向一致性。
- [x] 将详细诊断写入 JSON，并将核心字段加入序列 CSV。
- [x] 保持流星/星轨不使用点星 FWHM 质量排名。
- [ ] 用真实流星单帧与星轨多帧数据校准阈值，检查暗弱轨迹断裂、近邻结构合并和背景灯光误检。
- [ ] 实现跨帧轨迹连续性/断线诊断，并用真实序列验证；单图连通域不能替代时间维度分析。
- [ ] 与 StarStack、Siril、StarFans 的同源真实输出对照；当前仍缺实际运行结果。


### Benchmark R32：流星/星轨跨帧候选关联
- [x] 单帧亮结构增加质心坐标，供跨帧几何关联使用。
- [x] 在 meteor / star-trails 报告中增加相邻帧一对一候选关联、位移和方向差。
- [x] 区分近似静止/已配准关联与移动候选关联；不将其解释为目标身份。
- [x] JSON 输出逐条关联和阈值，CSV 保留每帧结构详情。
- [ ] 用真实序列校准位移/方向阈值，并处理帧间隔、漏帧和曝光时长差异。
- [ ] 增加相机运动补偿/配准输入，并在真实固定机位与跟踪机位素材上分别验证。
- [ ] 与真实 StarStack / Siril / StarFans 流星和星轨结果进行同源对照。


### Benchmark R33 follow-up

- [x] Translation-only phase-correlation compensation for adjacent streak frames.
- [x] Confidence and maximum-shift rejection with raw-coordinate fallback.
- [x] Synthetic tests for camera translation recovery and compensated stationary structures.
- [ ] Validate on licensed real meteor/star-trail sequences.
- [ ] Evaluate rotation/scale-aware registration and capture-order metadata before expanding temporal association.
- [ ] Do not port into the production Rust engine until real-sequence false-link rates are measured.
