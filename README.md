# 星野堆栈 StarStack

[English](README.en.md) | 中文

**在手机上完成星野照片堆栈：天空按星点对齐降噪，地面冻结不糊。**

当前版本：**v71.2.0**（versionCode 449 / crate 6.14.1）

下载（GitHub Release，APK + 源码 zip）：

https://github.com/scookeer/mop-/releases/tag/build-173-v71.2.0

> 状态如实标注：v71.2.0 已通过主机验证矩阵与 GitHub Actions #173
> 全绿构建；v71.1.0 的 FITS Bayer 与 TIFF 口径判定已真机对账通过，
> 其余**真机验证进行中**（含 v71 遗留项），欢迎反馈真机问题（见文末模板）。

## 为什么做这个

拍星野的人都知道：单张照片噪点重，多帧堆栈能把底噪压下去、让银河和
暗星显出来。但传统流程要等回家上电脑——先转格式、再进 Sequator 之类
的桌面软件对齐堆栈。星野堆栈把这条链路搬到手机上：现场拍完，选图，
堆栈，出片，不用等回电脑，也不用先把照片转一遍格式。

验收标准写死：堆栈后的细节与噪点必须可测地优于单张原图。每版用
四方同裁切 100% 放大对照验收——单张原图 / Siril 1.4.3 / Sequator /
星野堆栈，指标只作辅助，成片观感为准。

## 模式

- **地景**：天空按星点对齐堆栈，地面（山、树、房子）保持冻结，
  地平线处羽化融合。AI 语义抠图自动估计天空蒙版，细枝可保留；
  也可手动涂抹修正，权重过低会明确警告。
- **纯天空 / 深空**：全图对齐的深空式堆栈，带去光污染与深空调性；
  Lanczos-3 重采样，星色校准（SPCC 路线，见限制）。
- **星轨**：最大值堆栈生成星轨，自动处理帧间衔接。
- **流星**：堆栈降噪同时保留流星轨迹，轨迹清单可逐条检查去留。
- **彗星**：按彗核运动的对齐堆栈入口。
- **全景**：同相机同焦距照片按星点估计焦距与朝向后拼接，后台保活。
- **延时摄影**（v70 新增）：星点对齐稳定 + 地景冻结 + 去闪烁，
  导出视频；v71 修复同进程连跑第二趟闪退。

界面（v70 全面重设）：首页大卡选模式、三步向导（选图 → 参数 →
成片），参数带说明与分组折叠，运行中可取消，结果可长按与单张对比。

## 输入与输出

- **输入**：DNG 与七家相机 RAW 直读（佳能、尼康含 HE/HE*、索尼、
  富士、OM System、松下、宾得，Bayer 传感器）；非 Bayer 数据
  （如富士 X-Trans）明确拒绝，不会静默降级成预览图。
  JPEG/PNG 同样支持；横竖混组自动旋转。v71.1 起 TIFF 整组输入
  （8/16 位/浮点、LZW/Deflate，线性/sRGB 口径自动判定+手动覆盖）
  与 FITS 整组输入（含 Bayer 彩色去马赛克）同样支持堆栈模式，
  不与 RAW/JPG 混组，不支持的压缩/格式明确报错。
- **校准帧**：暗场 / 偏置 / 平场全链。v71 起 CFA 域校准为默认路径
  （有校准帧时默认开，无帧自动跳过）：检测/对齐与累积分离，
  坏点检测含主帧噪声项，错选校准帧（暗场选成平场等）明确警告，
  偏置相减可关。平场请同场次、同镜头、同焦距拍摄，
  跨场次借用会过校正，应用会警告但不硬钳制增益。
- **输出**：16 位 PNG / TIFF、32 位 FITS、JPEG。
  全程本地处理，不上传照片，不需要账号。

## 地景自动蒙版（AI + 物理一致性）

地景模式的天空/地面分割由三路融合，免手动涂抹：亮度断层贴合
（像素级贴合真实山脊线，穿过悬空树枝）、多帧动/不动一致性
（原图坐标下静止的是地面、按星点变换对齐的是天空）、AI 语义分割
（U2NetP + ncnn 原生库，失败自动回退前两路）。另有假星门控：
村庄灯火、近黑噪声被误检为星点时，不会把地平线拖进地面。

## 处理细节

- 星点检测与三角形匹配对齐，含多项式细化配准与链式对齐救援；
  对齐质量逐帧评估，坏帧自动剔除或降权，典型残差中位约 0.5px。
- 鲁棒 σ 累加与多档纯净降噪（轻 / 护暗星 / 强），暗星不被抹胖。
- 背景梯度拉平、银河增强（地平线附近自动渐隐）、近黑前景去紫。
- 相机 RAW 带落盘解码缓存，每帧只解码一次；HDR / drizzle /
  部分冻结开启时检查点自动关闭并明示。
- 多核并行，取消约 1 秒内生效；任务带检查点，中断后可断点续算，
  续算结果与不中断逐像素一致。

## v71.2.0 更新要点

- **打包分享按所选格式**：此前打包分享写死 PNG16，选 FITS/TIFF
  只对保存到相册生效；现打包主文件即所选格式，附 _view.jpg 预览。
- **TIFF16 导出 Deflate 无损压缩**：体积约降 35%（真实像素实测
  0.647×），像素逐位不变，线性 ICC 照旧；日常保存推荐 TIFF 16 位。
- **diag 标签修正**：frame_sources 按真实输入格式输出
  （TIFF 此前误标 FITS）。
- **验证**：cargo 两档 lib 351 + synthetic 11 全过，JUnit 108 过，
  地景/深空锚与 v71.1 逐字节一致，GitHub Actions #173 全绿。
  真机打包各格式/TIFF 导出耗时待验。

## v71.1.0 更新要点

- **TIFF 输入全链**：8/16 位整数、半浮点、32 位浮点、灰度/RGB/RGBA、
  无压缩/LZW/Deflate、方向标签；BigTIFF/JPEG 压缩/CMYK 等明确报错。
  线性/sRGB 口径自动判定（Siril 线性 TIFF16 不再被二次压暗，
  中间调 0.18 保住）+ 参数页手动覆盖，diag 明示判定依据。
- **FITS 补缺**：Bayer 彩色相机 FITS 正确去马赛克（此前静默当灰度），
  压缩 FITS 明确拒绝，diag/summary 明示输入格式。
- **验证**：20 样本逐像素对照、M20 FITS/TIFF 双臂残差同 0.09px；
  cargo 两档 lib 349 + synthetic 11 全过，JUnit 108 过，
  地景/深空锚与 v71 逐字节一致，GitHub Actions #172 全绿。
  真机验证进行中。

## v71.0.0 更新要点

相对上一公开版 v68.35.1，跨 v70、v71 两个大版本：

- **v70**：界面全面重设；进阶延时摄影；审计五项合入
  （posts 拆分、Winsorized 拒绝默认关、线性高分星点检测默认开、
  CFA 校准、深空 Lanczos-3 重采样）；深空调性开关关不掉修复；
  全景/延时后台保活。
- **v71 延时闪退修复**：AI 抠图模型每趟清理重载 + 限制推理线程，
  主机峰值内存 1011→673MB；同序列连跑复用先验不二次推理。
- **v71 校准帧 CFA 修复轮**（P1–P8 + 边缘）：M31 有效帧
  22→27 不再掉帧；M42 边缘亮点 2859→9、品红像素 666→0；
  错选守卫、diag requested/effective 明示、摘要文案修正。
- **验证**：39 臂验证矩阵（关键臂/跨组/锚点/守卫）跑完，
  cargo 默认与 camraw 两档测试全过（lib 341 + synthetic 11），
  Kotlin 类型检查 0 error，JUnit 108 过，GitHub Actions #169 全绿。
  无校准锚点按量级判定（线性域差异 meanabs ≤0.06/65535，
  边缘效应）；anchor-m45 边缘亮点 54→241 一条保留注记。
- **真机验证中**：延时/地景/纯天空同进程连跑、校准整链、
  SPCC 开关差等清单项尚未闭环，结论以真机回报为准。

## 已知限制（如实）

- 富士 X-Trans 暂不支持（明确报错，不静默降级）。
- SPCC 星色校准需填目标坐标，增益偏保守；坐标为空/无效或
  星表不可用时会启动前拦截或在摘要明示，不静默跳过。
- HDR 真实包围序列待实拍验证（当前为半合成验证）。
- drizzle 默认关，实验功能，净收益未证明。
- 已真机验证（小米 17，上一公开版）：佳能 EOS 60D 40 张 CR2
  纯天空 valid 40/40、残差中位 0.49px；尼康 10 张 NEF 地景
  valid 9/10、残差中位 0.65px；小占比地景自动冻结 66 张 DNG 闭环。
- 已知差距：M42 星云纹理约为 Siril 的 71%；NGC 7000 颗粒超
  Siril 约 6%；SPCC 星色位移约为增益的 1/5；全景近景前景可能
  因视差重影。尚未实现：JPEG-XL 压缩 DNG、独立镜头畸变校正。
- 危险参数值会持久化，暂无启动复核；同进程连跑回归覆盖仍在补齐。

## 技术构成

- 图像引擎：Rust，经 JNI 与界面通信；主机端可独立运行与测试
  （`sfcli`）。相机 RAW 经 LibRaw FFI 解码。
- 界面：Kotlin + Jetpack Compose。
- 构建需要 JDK 17、Android SDK、NDK、Gradle 与 Rust；
  细节见源码内 `BUILD_README.md`，版本历史见 `CHANGELOG.md`。
- CI 为阻断式：引擎测试与 Kotlin 单测不过不打包。

## 反馈与征集测试数据

抖音主页有「星野堆栈交流反馈群」（抖音 App 搜作者主页进群）；
GitHub 反馈请开 Issue。回报问题请附：手机型号 +
照片格式（DNG/CR2/NEF/ARW/JPG）+ 张数 + 模式；出问题附成片
截图和应用内导出的 diag/summary。特别缺：不同品牌 RAW、
带暗/偏/平校准帧的深空组、真实 HDR 包围、难抠地景
（细枝/水面/雪山）。

## 星色校准星表包与非商业用途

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

项目许可证尚未选定。

## 致谢与署名

- 「天空对齐堆栈 + 地面冻结」的合成思路借鉴了 Windows 软件 Sequator
  的 freeze ground 功能，仅为功能借鉴，未使用其任何代码、名称或素材，
  本应用为独立实现。
- 星点检测与星点对齐算法移植自
  [OpenSkyStacker](https://github.com/BenJuan26/OpenSkyStacker)
  （作者 Benjamin Schubert，MIT License）：StarDetector 星点检测、
  FOCAS 三角形匹配对齐与对齐后平均堆栈流程，并在此基础上增加了
  鲁棒多档检测、多项式细化配准、链式对齐救援、天空蒙版与冻结地面
  合成、背景梯度拉平、流星最大值融合等适配。
  MIT 许可证全文见应用内置 NOTICE 与 OpenSkyStacker 仓库。

关键词：星野堆栈 StarStack 手机堆栈 银河堆栈 星空堆栈 安卓天文摄影
手机拍银河 RAW堆栈 DNG堆栈 地景冻结 星点对齐 深空堆栈 延时摄影去闪烁
Sequator替代 Siril手机版 android astrophotography star stacking
landscape astrophotography milky way stacking sequator alternative
RAW stacking DNG stacking star alignment foreground freeze
deep sky stacking timelapse deflicker
