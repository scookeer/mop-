# 星野堆栈 StarStack

**在手机上完成星野照片堆栈：天空按星点对齐降噪，地面冻结不糊。**

StarStack is an Android app for stacking night-sky photos on the phone itself.
It aligns frames on the stars, averages them to suppress noise, and keeps the
foreground frozen instead of smeared by the sky's motion — the workflow
landscape astrophotographers know from desktop tools, done entirely on-device.

当前版本：v67.4.23（versionName `6.11.14-starstack-v67.4.23`）

## 为什么做这个

拍星野的人都知道：单张照片噪点重，多帧堆栈能把底噪压下去、让银河和暗星显出来。
但传统流程要等回家上电脑——先转格式、再进 Sequator 之类的桌面软件对齐堆栈。
星野堆栈把这条链路搬到手机上：现场拍完，选图，堆栈，出片，
不用等回电脑，也不用先把照片转一遍格式。

## 五种摄影模式

- **地景**：天空按星点对齐堆栈，地面（山、树、房子、栅栏）保持底图冻结，
  两者在地平线处羽化融合。自动估计天空蒙版，也可手动涂抹修正。
- **纯天空**：全图对齐的深空式堆栈，适合没有地面的构图；
  带去光污染（轻/标准/强三档），压低天光背景、中和偏色。
- **星轨**：最大值堆栈生成星轨，自动处理帧间衔接。
- **流星**：堆栈降噪的同时保留流星轨迹，轨迹清单可逐条检查去留，
  飞机和卫星的轨迹可以单独剔除。
- **全景**：选 2～12 张同相机同焦距照片，按星点估计焦距与朝向后拼接成大图。

## 输入与输出

- **输入**：DNG（无压缩或无损压缩）走完整的线性 RAW 流程；
  JPEG/PNG 同样支持堆栈、去光污染、降噪与轨迹清单，按原图观感输出。
  相机原生 RAW（CR3/NEF/ARW 等）当前请先转换为 DNG（直读正在开发，见路线图）。
- **校准帧**：支持暗场 / 偏置 / 平场。暗场与偏置用于在原始拜耳数据上
  检测并修补固定热像素，平场做粗网格增益校正；DNG 自带的镜头暗角
  校正图（GainMap）会自动应用。
- **输出**：16 位 PNG / TIFF（带 ICC）保留完整线性成果，也可导出 JPEG。
  成片可全屏缩放查看，并与单张原图切换对比。

## 处理细节

- 星点检测与三角形匹配对齐，含多项式细化配准与链式对齐救援；
  对齐质量逐帧评估，坏帧自动剔除或降权。
- 鲁棒 σ 累加与多档纯净降噪（轻 / 护暗星 / 强），暗星不被抹胖。
- 背景梯度拉平、银河增强（地平线附近自动渐隐，避免辉光被增益成色带）。
- 多核并行计算，取消约 1 秒内生效；任务带检查点，
  中断后可断点续算，续算结果与不中断逐像素一致。
- 全程本地处理，不上传照片，不需要账号。

## 技术构成

- 图像引擎：Rust（`sfengine`，cdylib + rlib + 命令行 `sfcli`），无第三方依赖，
  经 JNI 与界面通信；主机端可独立运行与测试。
- 界面：Kotlin + Jetpack Compose。
- 构建需要 JDK 17、Android SDK 35、Android NDK、Gradle 与 Rust
  （`aarch64-linux-android` target）；细节见源码内 `BUILD_README.md`，
  版本历史见 `CHANGELOG.md`。

## 当前状态与已知限制

这是一个持续迭代中的个人项目，功能面已基本完整，验证面仍在补齐，请如实看待：

- 已在小米 17 真机运行确认（原生库加载成功）；完整功能回归仍在进行。
- 地面冻结已用真实地景序列在主机端验证；不同机型的 DNG 版式仍需逐个确认。
- 尚未实现：相机 RAW 直读（原型已在副本上用七家样本验收，待合入）、
  JPEG-XL 压缩 DNG、Drizzle、独立镜头畸变校正。
- 全景拼接的近景前景可能出现重影（视差所致），地景部分可能错位。

## 路线图

1. 相机 RAW 直读：基于 LibRaw 的帧源，覆盖索尼、佳能、尼康、富士、
   松下、OM System、宾得等主流品牌（原型验收完成，合入中）。
2. 富士 X-Trans 支持。
3. 真机功能回归与更多机型 DNG 验证。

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
