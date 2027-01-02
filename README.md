# 星野堆栈 StarStack

[English](README.en.md) | 中文

**在手机上完成星野照片堆栈：天空按星点对齐降噪，地面冻结不糊。**

当前版本：**v72.3.20**（Build 209 / versionCode 474 / crate 6.17.7，APK sha256 `49620030de0c8b53aef9c7fcce93270cb564e8a7c19cf77ea6a4aad75c762736`）

下载（GitHub Release，仅 APK）：

https://github.com/scookeer/mop-/releases/download/build-209-v72.3.20/StarStack-v72.3.20-debug.apk

> 状态如实标注：v72.3.18 已通过 cargo 385+11、Kotlin 0 error、
> JUnit 250、合成锚点 141200c0 与 GitHub Actions #201 全绿构建。
> 本版修复 M42 亮核心周围方形亮台座（MW 宽带基底方形足迹，
> ds_bright wide_cap 2.0→1.2；主机 12 帧四边台阶均值
> 20.77→9.30→6.82DN，非框远区同量级重标定已披露）。
> noX 可选包真机导入就绪（sha256 已校验）；本版修复整帧堆分配
> OOM 后，魅族 20 真机 M42 四帧实测 AI 降噪 effective=1
> （changed 18.645%）、缩星 effective=1（changed 0.125%）、
> 双开两者均 effective=1——AI 真生效首次真机成立（实验档，
> 默认全关；开态整趟约 10 分钟量级，成图观感收益待更多场景
> 对照）。AI 缩星/降噪与筛片历史臂默认全关，关时成片与既往
> 版本逐字节一致。内置自训降噪模型（2.19MB）与 ONNX Runtime
> （arm64，deflate 入包），APK 约 42.97MB；缩星/降噪需另行
> 导入 noX 可选包（约 109MB）：
> https://github.com/scookeer/mop-/releases/download/nox-pack-v1/nox_color_fp16-v1.zip
> 解压后在参数页选 onnx 本地导入（应用不联网下载）；未装包时
> 开 AI 明示 effective=0/no_model_pack。筛片真实标定未验，
> 欢迎反馈真机问题（见文末模板）。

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
- **星轨**：最大值堆栈生成星轨，自动处理帧间衔接；v72 起结果页可生成星轨逐帧生长视频，结尾定格成图。
- **流星**：堆栈降噪同时保留流星轨迹，轨迹清单可逐条检查去留；v72 起结果页可生成实时流星雨视频（干净底图上真实流星按帧序划过、余迹衰减消退）。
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

## v72.3.20 更新要点（S1 缩星实验档 + 砍 ORT）

- **砍 ORT/AI/nox 入口**：APK 42,984,518B → 27,812,228B。AI 降噪/缩星旧入口移除，降为二期工程。
- **S1 超峰缩星（实验档，默认关）**：ncnn full25 去星 + 超峰回收，宿主组合臂半高降 7.83–11.81%、弱星 prom<0.9 占比 0–2.37%（真机验收中）。与 PNG16/TIFF/FITS 冲突时启动前三选一，不静默改格式。
- **v72.3.19 缺陷说明**：该版原生库缺缩星入口、S1 必 eff0，已删除该 Release，请勿使用；v72.3.20 已修复并加双 JNI 符号守卫，缺符号构建直接失败。
- **签名注意**：临时 debug 签名与旧版不同，安装前须先卸载旧版。

## v72.3.18 更新要点（M42 方框修复）

- **根因**：银河增强宽带背景层把亮星云核心经盒模糊
  摊成方形足迹台座（边界约 x2712–3408/y1560–2304），
  非显示拉伸/valid 覆盖/对齐/tone 分块。
- **修复**：ds_bright 路径 wide_cap 默认 2.0→1.2。
  主机 12 帧四边台阶 8.35/11.37/11.55/5.93 →
  5.51/10.85/8.07/2.86DN（四边 ≤ Siril 同坐标参照），
  梯度峰再降 5–13%、边宽不收窄；核心不降反升。
- **副作用如实**：全图宽带重标定非局部修框，非框
  远区 changed 45.9%/mean_abs 1.10DN；prom40 保留
  89.7–95.3%、lap −8.8%；合成锚（yanglei 口径）
  685d79ad→283fc2a4（maxabs 1DN），CI 锚 141200c0
  四臂不变。NGC/M45 主机回归未测。
- **验证**：cargo 385+11、Kotlin 0 error、JUnit 250、
  Actions #201 全绿，APK 42,984,518B。

## v72.3.17 更新要点（功能批12+13 明示化，默认不变）

- **关于/反馈/分享/预览/存储（批12）**：关于页链接单一
  来源、失效明示；反馈预填如实、分享 prune 明示删除
  明细；延时预览无帧占位明示不冒充；关于页新增
  存储统计段。
- **失败明示（批13）**：SPCC/HDR 早期失败 reason 不再
  误报（not_run 明示）、calib_requested 口径统一、
  恒写键补齐、清单 detect 不再硬编码覆盖。
- **验证**：cargo 385+11、Kotlin 0 error、JUnit 250、
  锚点 141200c0 四臂逐字节不变、Actions #200 全绿，
  APK 42,984,418B。默认全关、关态像素不变。

## v72.3.16 更新要点（功能批10+11 明示化，默认不变）

- **反馈/选图/history（批10）**：反馈同秒连存不再覆盖、
  成图超限丢图明示；混尺寸 diag 恒写帧数/尺寸组/画布、
  纯 JPG 启动前空间预检明示；筛片 history 三元组恒写、
  非法基线明示 invalid（越界不冒充生效）。
- **六模式入口（批11）**：空选/单帧/彗星不足3张/全景
  超限/未知模式均启动三元组明示（start_requested/
  effective/reason），界面前置拦截；模式切换清运行态
  残留（筛片名单/通知），不静默下发。
- **验证**：cargo 385+11、Kotlin 0 error、JUnit 243、
  锚点 141200c0 四臂逐字节不变、Actions #199 全绿，
  APK 42,977,598B。默认全关、关态像素不变。

## v72.3.15 更新要点（功能批7+8+9 明示化，默认不变）

- **全景/延时/星轨/选图（批7）**：全景 RAW/JPG 混排
  顺序修复、延时持久化选择被 clamp 明示、星轨 0 帧
  明示报错、全景追加/文件夹导入超上限明示、全景
  保存失败明示。
- **参数开关明示（批8）**：clip_chroma_guard/
  gradient_level 补 requested/effective/reason 三元组
  与无效禁用明示（此前真未生效/同像素误报）；
  interp_cubic 删残留链、旧键明示不覆盖 lanczos3。
- **导出/分享（批9）**：导出计划单一口径
  （exportPlan），FITS/PNG16/TIFF 降级文案与 diag
  明示（effective 粒度 tiff16/fits16/fits32/
  tiff16_float）；分享主/预览文件恒重写防旧文件
  冒充、失败明示删半截；竖拍蒙版方向不一致预览
  明示忽略（mask_paint_ignored 恒写）；API<29
  FITS 落 Downloads。
- **验证**：三 patch 串行零 reject（仅 offset）、
  cargo 383+11、Kotlin 0 error、JUnit 239、锚点
  141200c0 四臂逐字节不变、Actions #198 全绿，
  APK 42,965,498B。默认全关、关态像素不变。

## v72.3.14 更新要点（存储治理+清单明示，默认不变）

- **存储触顶修复（批5）**：触顶清理补 ai/preview/mask
  文件模式（此前 freed=0 帽不收敛）；nox 包与可续跑
  checkpoint 冷/会话口径统一不再误删；会话清理覆盖
  diag/history/mask/pano 与冷 purge 对齐；usage 补根级
  大文件统计。当前结果组在触顶清理时保留，保存到
  相册不再被清理拦截；空结果点保存明示反馈（此前
  静默无反应）。
- **清单明示（批6）**：彗星模式恒写
  comet requested/effective/reason 三件套并出清单条目；
  drizzle/流星加强意图被模式清零时明示 reason；
  流星加强写结构化 diag 键（档位/计划/实际像素）。
- **验证**：两 patch 串行（批6 一 hunk 因注释文本差异
  手工对齐）、cargo 380+11、Kotlin 0 error、JUnit 236、
  锚点 141200c0 四臂逐字节不变、Actions #197 全绿，
  APK 42,956,866B。默认全关、关态像素不变。

## v72.3.13 更新要点（实验档，默认关）

- **AI 真生效（真机首证）**：v72.3.12 四臂同一 OOM 原文
  （整帧 float 一次申请 290,742,352B、512MiB 堆距 OOM
  225MB）。本版 AI 输入改流式：argb mmap 堆外、nox
  tile512/step256 直写、denoise 直方图统计+行带累积，
  整帧 Java 堆分配归零；provider OOM 时回首趟并明示
  reason=out_of_memory。魅族 20 M42 四帧：降噪
  effective=1 changed 18.645%、缩星 effective=1
  changed 0.125%、双开均 effective=1。代价：开态整趟
  约 10 分钟量级（首趟+AI+二趟），默认关。
- **APK 体积**：.so 改 deflate 入包（useLegacyPackaging），
  APK 69,270,806→42,951,086B（省 26.3MB）；安装时解压、
  磁盘双占。
- **验证**：两 patch 串行零 reject、cargo 379+11、Kotlin
  0 error、JUnit 228、锚点 141200c0 逐字节不变、Actions
  #196 全绿。默认全关。

## v72.3.12 更新要点（实验档，默认关）

- **nox 推理失败明示+回退**：包导入 READY 后真机四臂仍
  inference_failed 且错误被吞。本版 diag 恒写 ai_error_stage/
  class/message（+b64 原文）与实际 provider；OrtException 且
  未用 XNNPACK 时关 session 切 XNNPACK 重试一次
  （provider=xnnpack_fallback），OOM/链接错误不重试。
  主机同口径 session+单 tile eff1（IO fp32/内部 fp16）；
  真机是否 eff1 待复验，不预判。
- **SPCC/平场明示**：SPCC 解算失败 requested=1/
  reason=not_solved（此前静默写 0）；flat_applied 实写
  不再推断。
- **PNG16 降级明示**：无 lin16 降 PNG8 时清单改
  effective=png/reason=missing_lin16 并文案明示。
- **验证**：三 patch 串行零 reject、cargo 379+11、Kotlin
  0 error、JUnit 227、锚点 141200c0 逐字节不变、Actions
  #195 全绿，APK 69,270,806B。默认全关。

## v72.3.11 更新要点（实验档，默认关）

- **AI diag 修正块**：真机 v72.3.10 八臂复验开态 diag 仍
  requested=0——修正发生在 diag 落盘后，只改内存清单。本版
  回退时同步追加 DiagDump 修正块（supersedes 首趟清单）并
  前置 summary 修正清单，开态 requested=1/reason 可核。
- **验证**：cargo 379+11、Kotlin 0 error、JUnit 226、锚点
  141200c0 不变、主机开态三臂 requested=1、Actions #194
  全绿，APK 69,270,810B。默认全关；真机复跑未验。

## v72.3.10 更新要点（实验档，默认关）

- **AI 开态 diag 修正**：真机 v72.3.9 五臂发现 AI 开关打开后
  摘要 requested=0、reason 空——根因是二趟编排回退首趟结果时
  清单随首趟（AI 双关）清零，且任务快照恢复不含 AI 开关。
  本版回退时按用户开关改写清单 requested=1/effective=0/
  reason（如 no_model_pack），快照存/恢复 AI 与背景梯度开关。
- **深空档调性明示**：非纯天空/深空模式清零时 diag 恒写
  tone_deepsky requested/reason=mode_not_deepsky，不再静默。
- **文案对齐**：AI 降噪说明/警告改实验态口径（二趟编排、
  失败降级回首趟、摘要核 requested/effective）。
- **验证**：cargo 379+11 过、Kotlin 0 error、JUnit 225 过、
  合成锚点 md5 141200c0 不变、主机开态三臂 requested=1
  （无包 reason=no_model/no_starless 明示）、GitHub Actions
  #193 全绿，APK 69,270,810B。默认全关不变；真机复跑 AI
  真生效、nox 导入与成片观感未验。

## v72.3.9 更新要点（实验档，默认关）

- **AI 降噪/缩星可启用（默认关）**：内置自训降噪模型 fp16
  （2,194,382B，项目自有，溯源见包内 PROVENANCE）+ ONNX Runtime
  1.32.0 arm64-only；缩星/降噪都需 noX 可选包做星层分离，
  在参数页显式导入本地文件（约 109MB，不随基础包分发、不联网），
  未装包开则明示 effective=0/no_model_pack、像素不动。
  NGC 密集场有密度/changed 回退并明示。真机开/关对照未验。
- **筛片历史臂（实验，默认关）**：开关开后用近 3 次同场景成功趟
  分数中位数抬高降权线（系数 0.92/0.75，真实坏帧未标定），
  护栏保底 keep≥3，diag 三键常写 requested/effective/reason。
- **体积**：APK 69,270,806B（较 v72.3.8 +38,519,880B，
  ORT .so 未压缩存储口径）；16KB 页对齐已核。
- **验证**：cargo 379+11 过、Kotlin 0 error、JUnit 218 过、
  合成锚点 md5 141200c0 不变、GitHub Actions #192 全绿。

## v72.3.8 更新要点

- **AI 链代码入版（默认关）**：缩星/AI 降噪开关、门控与
  ai_chain diag 五键口径落地；不带模型资产与运行时，
  开启时明示未生效，不改默认、不改成片像素（锚佐证）。
- **关于页版本修正**：正文首行随 versionName，不再写死旧版。
- **验证**：cargo 375 过、Kotlin 0 error、JUnit 197 过、
  合成锚点 md5 141200c0 不变、GitHub Actions #191 全绿。

## v72.3.7 更新要点

- **校准 diag 补齐**：无校准帧时 dark/bias subtracted 三键常写 0，
  新增 flat_applied 标记平场是否生效，失败/未生效不再静默缺失。
- **彗星文案修正**：删除不存在的手动标记入口说法，自动定位失败
  明示换一组照片重试。
- **验证**：cargo job 23 过、Kotlin 0 error、JUnit 174 过、
  合成锚点 md5 141200c0 不变、GitHub Actions #190 全绿。
  不改默认、不改成片像素；真实校准/彗星链待真实素材验证。

## v72.3.6 更新要点

- **场景预设**：深空/地景/流星一键预设，只批量设置已有参数；
  背景归一化只在深空预设默认开，全局默认关（引擎恒开靠明示文案）。
- **反馈本地保存**：反馈包可存到 Download/StarStackFeedback，
  失败明示，不恢复网络权限，邮件反馈不变。
- **诊断弹窗/存储触顶修复**：旧诊断日志展示后确认，不再冷启动重复弹；
  存储触顶清理覆盖 band/frame/calib 等工作文件。
- **验证**：Kotlin 0 error、JUnit 174 过、GitHub Actions #189 全绿。
  真机验证中；筛片系数与 AI 运行时未验、未入本版。

## v72.3.5 更新要点

- **筛片兜底**：多数坏帧时中位数基线会被污染导致坏帧漏检，背景基线
  改 p25、flux 兜底改 p75；70% 过曝组坏帧标出 14/14、好帧误排 0
  （组守卫降为降权）。真实坏帧检出率待真机/真实素材验证。
- **筛片双兜底（未接线明示）**：历史基线臂 screen_dual 已入引擎，
  模拟暗场景+多数坏帧三档检出 100%/误排 0；但历史分数来源接线未做，
  当前生产路径仍走原 screen，未启用。
- **HDR noop 修复**：HDR 开但无包围（no_bracket）时产物曾与关闭改动
  7.19%，现累积端按 requested&&effective 门控，同曝光组开/关逐字节
  一致改动 0%。真实包围高光恢复仍待实拍验证。
- 此前 v72.3.4：亮小方框、checkpoint 存储、参数开关四项修复。
- **验证**：cargo 两档 lib 368 + synthetic 11 全过，JUnit 161 过，
  锚点逐字节一致，GitHub Actions #188 全绿。真机验证中。

## v72.3.4 更新要点

- **亮小方框修复**：深空成片中星云核心周围出现的方形亮台座（银河
  宽频带与局部对比大半径模糊把核心摊成方形）已门控修复，伪影超额
  12.33→3.00/255、方边消失，M42 弱星与纹理指标不降，地景成片逐字节
  不变。残余 3.00/255 未达 ≤2 目标，如实保留。
- **checkpoint 存储治理**：每趟终态执法只留最近 1 个 checkpoint，
  diag 新增终态清理后的真实残留行，冷启动清理防竞态，taskId 不再
  跨进程碰撞。模拟连跑 10 趟净增 0。
- **参数开关四项修复**：clip_chroma_guard 真正接线（关时保留纯色
  离群像素）、gradient_level 深空明示跳过不再误报、normalize_bg
  UI 默认与引擎对齐、彗星半径标注自动。开关逐项开/关对照实验验证。
- 此前 v72.2–v72.3.3：筛片评分、流星加强、背景提取、锚点回归进 CI、
  固定签名可覆盖升级、AI 抠图同进程连跑崩溃修复、SPCC 真机实证。
- **验证**：cargo 两档 lib 367 + synthetic 11 全过，JUnit 161 过，
  锚点逐字节一致，GitHub Actions #187 全绿。真机验证中。

## v72.0.0 更新要点

- **实时流星雨视频**：流星模式结果页直接生成，不重跑堆栈；干净底图
  固定，提取的真实流星按真实帧序出现、快速画出、余迹衰减消退，
  保留源像素真实颜色；飞行器/卫星轨迹排除，无可用流星明确报错。
  短弱流星可能过不了轨迹长度门、不进视频；去轨迹底图可能留极淡残影。
- **星轨生长视频**：星轨模式结果页生成逐帧生长视频，结尾定格与
  成图一致；帧数少于 10 张明确提示不生成。视频生成带前台服务保活。
- **选图三项**：分批累积去重突破系统选择器 100 张上限；文件夹
  单层导入（子文件夹/非照片/重复计数明示）；格式筛选
  全部/JPG/DNG/RAW/TIFF/FITS（按扩展名判定，筛掉张数明示），
  只想选某一种格式时不用再逐张挑。
- **弱流星保留修复（默认开）**：短流星保留门放宽 + 共线碎片桥接
  保连通，summary 检出/剔除/保留分开写；主机真值集短流星覆盖
  0.70→0.92 恢复保留，真实组零新增误留。极弱档流星仍可能漏检。
- **新图标**：流星山脊（英仙座绿头橙尾划过冻结山脊）。
- **验证**：cargo 两档 lib 353 + synthetic 11 全过，JUnit 117 过，
  深空锚与 v71.2.0 逐字节一致，GitHub Actions #174 全绿。
  视频真机编码/方向/残影、选图三项、弱流星真机重堆待验。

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
- v72 视频真机未验：编码耗时、方向观感、底图残影、息屏保活以
  真机回报为准；短弱流星可能不进流星雨视频，极弱流星仍可能漏检。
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
