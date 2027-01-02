## v72.3.21 (versionCode 475, 候选副本未合并/未发布/真机未验)
- diag: s1exceed_diag 恒写 provider 串与 changed any/R/G/B/luma 五键+channel_def (含 eff0/失败/conflict 零值), Kotlin fallback 同步五键。
- 引擎失败明示: rc=1/无 result 时 diag 写 engine_rc/engine_stage/result 状态 (present/missing/stale/empty)/last progress/stderr 尾; 进程内 JNI 无 stderr 通道明示 unavailable_inprocess 不伪造; 成功 diag 不变。
- 线性导出 (env 门控默认关): SF_VARMAP_OUT 导出真时域方差 sig/meanlum f32 平面+varmeta; SF_LINRGB_OUT 导出线性 RGB 三通道均值 f32+linmeta; 未设 env 零行为变化, 设 env 像素恒等。
- S1 缩星仍实验档默认关; 真机 27 项 17 通过/3 部分/7 未验不销账。

## v72.3.20 (versionCode 474, 候选包未合并/未发布/真机未验)
- 紧急修复: v72.3.19 Build207 包内 libskyseg_ncnn.so 为旧 vendored prebuilt、不含 nativeStarlessTile, S1 实验档开启必 effective=0。根因 scripts/build_skyseg_ncnn_android.sh 源码构建失败后静默回退 vendored .so (仅 WARN)。本版删除 prebuilt 捷径与回退, ncnn (OPENMP=OFF/VULKAN=OFF) + skyseg_jni.cpp 必须源码构建、失败即构建失败日志原文可见; 构建后符号守卫 nativeSegmentSky+nativeStarlessTile 缺一不许出包 (脚本层+workflow APK 层双守卫)。其余功能零改动。

## v72.2.1 (versionCode 453, crate 6.16.1)
- 筛片灾难误排修: 筛片 landscape 口径含流星地景 mode3; gradient 硬门须相对基线显著异常 (spread_excess>0.25), spread 惩罚相对组内基线; 单一原因排除占比>30% 整组降级降权提示 (多类硬坏不降级)。真机 117 DNG 误排 116 修后同渐变组 keep117。
- 存储残留修: diag 新增 storage_usage 用量行 (11 类+total); share/selfcheck zip 只留最近 1 个不等 24h; 终态删 checkpoint/result 留 1 趟/512MiB 上限保留, 跑完目标 <150MB 待真机复测。
- 自动反馈: 设置/关于+结果页「反馈问题」入口, 默认打包 diag+summary+崩溃日志+版本/设备/存储+一句话描述 (硬上限 256KB, 成图可选默认不带) 系统分享; 自动上传客户端 HTTPS POST 占位端点只排队不联网, 点上传才传, 失败退避/离线排队/限频/2MB 上限, 无密钥, 正式端点另拍。

## v72.2.0 (versionCode 452, crate 6.16.0)
- 筛片评分 (加强第2项): 相对高分位基线评分 (星数/FWHM/背景/椭圆度分项+权重明示), 保留/降权/排除三动作, 硬坏才排除, 薄云与 gradient_light 只降权不排除, 参考/流星/地景帧保护, 默认不自动删 (只评分标记 screen=1/screen_apply=0), 结果页一键排除/撤销下一趟应用; 原因标签签名优先+加权缺额归因, 不确定带 _approximate 明示近似; diag frame_score/frame_action/exclude_reason/score_baseline/screen_counts。
- 流星加强: 仅可信轨迹 (置信=SNR+长度+孤立度, 硬门长>=90px/SNR>=6/conf>=0.60, 共线/craft 不加强), 分档增益弱2.8/中2.0/强1.5x 羽化源增量等比不硬染, 开关关闭/仅弱/全部默认关带说明, spec meteor_enhance 恒写防残留, diag requested/effective/条数/增益分布; 静态图与流星视频共用增量。
- 存储治理: StorageGovernance 11 类占用统计 + 冷启动 purge (无任务在跑时调用并记 diag 占用行): 工作目录 v3/pano/timelapse 残留全清, share/selfcheck 24h, diag 上限 5MiB 保 last-diag, 历史缩略图留 20, mask 留 1; 检查点主凶治理: 任务终态立即删本任务 checkpoint 全目录 (bandstore 约 51B/px), 冷启动只留最近 1 个中断可续算 (超 7 天亦清), result 临时产物只留最近 1 趟, 中间产物总量上限 512MiB 触发全清 checkpoint/result/share; 用户成片永不自动删。
- 验证见交付 REPORT.md (cargo 两档冷跑/Kotlin/JUnit/锚); 真机未验项按 CHECKLIST.md。

## v72.1.0 (versionCode 451, crate 6.15.1)
- 流星飞行器共线守卫: GAP 800->200 + 链>=3 (链=2 须高速且 gap<100) + 推进方向一致性 (最长单调子序列, 可跳离群首点); 35 条真流星保留 2->17/35, 真飞行器 7/7 删, 镇安 100 帧保留 9 零误伤变化, 漏检双段 diag 计数+速度分布 (镇安漏检 2 对速度 56/133)。diag effective 如实报实际删除数 (SF_KEEP_CRAFT=1 明示未删除), direction_unknown 拆已判定/真未知。
- 静默失效防线第1项: requested/effective/reason 三件套清单 (diag/summary 共用), meteor_effective 改真实输出像素计数 (零输出 reason=no_meteor_output), drizzle 残留 scale 不再冒充 requested 且未生效清 0.00 (原因 conflict_hdr/conflict_partial/not_applied), 流星融合/流星雨视频两行默认同源同开, 校准帧在场未生效原因非空 (frames_present_not_applied/cfa_not_applied_legacy_fallback)。
- 验证见交付 REPORT.md (cargo 两档冷跑/Kotlin/JUnit/锚); 真机未验项按 CHECKLIST.md。

## v72.0.0 (versionCode 450, crate 6.15.0)
- 实时流星雨视频: 流星模式结果页生成 (不重跑堆栈), 干净底图+真实轨迹按帧序出现、0.32 秒画出、余迹衰减消退, 方向判定带贴边守卫, 飞行器排除, 无可用流星明确报错; diag 记 requested/effective/条数/方向统计。轨迹补丁 SFTR2 (兼容 SFTR1 读取)。
- 星轨生长视频: 星轨模式结果页生成, 逐像素增长帧号揭示成图、结尾定格与成图逐像素一致, 帧数 <10 明确提示不生成。
- 视频生成保活: 复用 StackService 前台服务+部分唤醒锁 (与全景/延时同口径), 进度同步通知, 启动失败记日志不静默。
- 选图突破 100 张: 分批累积去重 (校准帧同口径) + 文件夹单层导入 (子文件夹/非照片/重复计数明示) + 格式筛选芯片 (全部/JPG/DNG/RAW/TIFF/FITS, 按扩展名判定, 默认全部); 跨批 TIFF/FITS 混选拦截、延时超 600 明示。
- 弱流星保留 A+B+D 默认全开 (用户 2026-12-28 拍板): A blob 门 60→40px/长宽比 6→4.5 (SF_BLOB_A=0 关), B 共线碎片桥接保连通 (SF_BLOB_BRIDGE=0 关), D summary 分类前/剔除/分类后保留分开写; diag 明示 A/B requested/effective。四臂实测 M4 覆盖 0.70→0.92、中位增量 15→124 入名单, 真实组零误留。
- 图标 A 流星山脊: 前景矢量+背景 #0B1B3D (自适应图标安全区缩放)。
- 验证与未验项见交付 REPORT.md / CHECKLIST.md (真机闭环由用户按清单做)。

## v71.2.0 (versionCode 449, crate 6.14.1)
- 打包分享按所选格式出主文件 (修此前 shareRun 写死 PNG16+_view.jpg, 所选 FITS/TIFF 只对保存到相册生效, 真机抓到): 主文件走与保存相同的 writeByFormat(resultFormat), FITS 无 16 位平面时同保存降级 PNG; 保留 _view.jpg 预览 (选 JPG 时不重复) + summary/selfcheck/diag; 选 PNG16 时主文件即 PNG16 一份。
- diag frame_sources 标签修正: 按真实输入 kind 输出 (TIFF 线性帧此前误标 FITS), 线性+星轨两处统一; 附带 CalibSource 委托 is_linear_data/source_label (校准包裹的 FITS/TIFF 此前被当已成像帧的静默错口径一并修正)。
- TIFF16 导出 Deflate 无损压缩 (Compression=32946+Predictor=2, 手写动态 Huffman DEFLATE 零外部 crate, 不小于存储块自动退存储): M20 真实像素 16.6MB->10.7MB (0.647x), 回读像素 maxdiff=0, libtiff 可开; 线性 ICC 照旧。
- 验证: cargo 两档 lib 351+synthetic 11、Kotlin 类型检查 0 error、JUnit 108、锚回归与 v71.1 逐字节见交付 REPORT.md。真机打包各格式/TIFF 导出耗时/Photoshop 打开与既有欠账按 CHECKLIST.md 验。

## v71.1.0 (versionCode 448, crate 6.14.0)
- TIFF 输入全链新增 (零外部 crate 手写 LZW/DEFLATE): 经典 TIFF 大小端、8/16 位整数/16 位半浮点与有符号/32 位浮点、灰度/RGB/RGBA、无压缩/LZW/Deflate、Predictor 1/2/3、strip/tile、chunky/planar、Orientation 1-8、多页取第一页明示; BigTIFF/JPEG 压缩/调色板/CMYK/32 位整数等明确报错不静默降级。
- TIFF 数值口径自动判定+手动覆盖 (Siril 线性 TIFF16 挂 sRGB ICC 实测靠 ICC 分不出来): 浮点/ICC Linear->线性; 天文软件 (Siril/PixInsight/Sequator 等) 16 位->线性; 8 位与修图软件 16 位->已成像 sRGB (EOTF 线性化); 判不准 16 位默认线性。参数页 TIFF 整组时出现「TIFF 口径 自动/线性/已成像 sRGB」(默认自动、持久化、预览即时反映), spec 恒写 tiff_domain, diag 恒写 requested/effective/rule+software。Siril 真实线性样本中间调 0.18 保住 (旧判定压至 0.027)。
- FITS 补缺 (输入 v71 已有): Bayer CFA (BAYERPAT 四相位+偏移) 双线性去马赛克, 修此前静默当灰度复制; 压缩 FITS (RICE/GZIP) 明确拒绝; diag/summary 明示 input_format。TIFF/FITS 须整组选入堆栈模式, 不与 RAW/DNG/JPG 混组 (双层拦截), 校准帧不支持明示; 全景/延时未接。
- 验证: 20 样本逐像素 maxdiff<=6e-8、负样本 5 全拒绝、M20 Bayer FITS vs 同源 TIFF16 残差同 0.09px; cargo 两档与锚回归见交付 REPORT.md。真机选图/口径预览/大 TIFF 内存与 v71 遗留项按 CHECKLIST.md 一并验。

## v71.0.0 (versionCode 447, crate 6.13.0)
- 延时同进程第二趟必崩修复: AI skyseg 全局 ncnn Net 每趟 clear+重载、opt.num_threads=2 在 load 前设置 (旧 set_num_threads 为 no-op 实际全核推理, 主机峰值 RSS 1011->673MB); 延时 AI 先验按参考帧 uri+画布缓存, 同序列连跑不二次推理; 两处 segmentSky 前后加 CrashLog MARK。地景堆栈同风险面同覆盖。
- calib CFA 修复轮 P1-P8+边缘: 检测/对齐与累积分离 (检测不减 subtract 防图样噪声掉帧, M31 valid 22->27); 主偏置相减可关 (spec 恒写); flat_norm sigma>1% 自适应平滑; 坏点阈值含主帧 sigma+张数/坏点/clamp 警告; n=3/4 对称截尾; 错选守卫 (subtract 基底/flat 角中心比警告, legacy 全无效平场显式报错); diag 统一键+requested/effective+warnings_b64; 摘要文案修正; 电平警告阈值 4DN; demosaic 边缘 tap reflect101 (M42 dist0 2859->9、magenta 666->0)。
- 用户拍板 (2026-12-25): CFA 有校准帧时默认开 (无帧自动跳过不报错, 开关保留可关回 legacy, spec calib_cfa 恒写 0/1); flat 不做增益钳制, 过校正靠警告+平场须同场次提示 (跨组借平场 cc1.200 已警告明示); enhance 外圈 2px 排除不做 (dist0 已个位数); 无校准锚按量级判定 (interior meanabs 0.078-0.109/255, anchor-m45 dist0 54->241 注记保留)。
- 残留审计第1项两处低风险修复: dark_subtract 改恒写 0/1 (与 tone_deepsky/reject_winsor/calib_cfa/bias_subtract 同族防同进程残留); 延时 AI 先验缓存键加内容标识 (文件大小+mtime, 同 uri 替换不误命中)。
- 验证与未验项见交付 REPORT.md / CHECKLIST.md (真机闭环由用户按清单做; 残留审计其余项与地景 lin 补算结果待回)。

## v70.0.0 (versionCode 446, crate 6.12.0)
- 大版本合并 (2026-12-24 用户拍板): UI 全面改版方案甲任务向导式 (首页三组大卡/二级模式手选/三步向导/参数五折叠组带说明与危险警告/运行锁定/参数持久化/长按单张对比/历史缩略卡; workflowId 不重编号, 延时=7、窄带 5 隐藏、彗星 6); 进阶延时摄影 (星点对齐稳定+地面冻结+去闪烁+MediaCodec MP4, 闪烁修复为最终画布测光 log 域均值窗多遍迭代+死区); 全景与延时合成前台服务保活; 深空调性同进程连跑串扰修复 (恒写 0/1+env 残留守卫+连跑回归测试)。
- 审计 Phase2/3 五项合入 (全量验证后按用户定版默认): posts 7372 行拆 13 模块等值重构 (MAD 全局默认关; pxboost 死默认统一为 0、ASINH_B 单一基数 21+亮天空标定偏移 +2, 输出不变); variance Winsorized 拒绝合入默认关 (legacy 保锚, 高级选项实验入口, requested/effective 明示); detect 线性半分高分辨检测默认开 (残差六组大降, 镇安残差反升终图持平盯防); calib CFA 拜耳域逐像素校准合入实验 opt-in (默认 legacy RGB 路径, M31 掉帧/过校正与 M42 边缘亮点两异常归因中, 界面明示); resample Lanczos-3 合入策略 A (深空档默认 lanczos3、地景/纯天空非深空档 bilinear, diag 明示实际核)。
- 明示口径: normalize_bg 引擎恒开不改默认、界面明示开关暂不能关; drizzle 保持默认关实验; SPCC alpha 不动。项目许可证未选定, 本版不写选定许可证 (Gaia 星表包 CC BY-NC 署名见 README/NOTICE)。
- 验证与未验项见交付 REPORT.md / CHECKLIST.md (真机闭环由用户按清单做)。

## v68.35.1 (versionCode 445, crate 6.11.39)
- 地景识别修复 (2026-12-23 真机 66 张 DNG 竖拍复现: 地景只占左下小块时三段星点到底规则误判 all_sky, 成片地景被吃): 连贯地面段否决 all_sky (最低星点 <0.90h 的列连贯 >=12.5% 宽且段中位 <0.88h); 兜底: all_sky 但最终蒙版地面占比 >0.5% (AI/涂抹压出) 仍合成冻结地面并在 summary 明示; 地面时序合成计时单列 (此前未计量, 真机涂抹跑后期 156.5s 中约 117s 无归属即此段)。
- 涂抹界面: 五滑杆加中文说明 (作用/调大调小/推荐值), 标签提亮, 手动优先权重 0% 红色警告 (此前涂了不生效且无提示, 0 经持久化一直带入)。
- 未验证: 真机闭环 (小块地景自动识别/涂抹界面观感), 纯天空误判靠单测+回归组把关。

## v68.35.0 (versionCode 444, crate 6.11.38)
- 合并出版 (底树 v68.34.0 + 七线 patch 顺序 drizzle->残留->旋转->SPCC->窄带移除->版本戳->HDR, 冲突 7 hunk 手工均为 drizzle 插入打断锚点): ①drizzle 深空 1.5x/2x 实验功能默认关 (drop 重叠核、pixfrac 默认 0.7、仅纯天空、与部分冻结/HDR 不能同开、检查点关、抖动摘要明示; 主机实测细节净增益未证明, 颗粒更平滑, 峰值 RSS 1.3-1.74GB/store 至 7.28GB 真机未验); ②残留调参 (亮天空 LC 0.45/B23/purity cap 0.15, grain 暗 0.38/亮 0.5xg, sat/flat 数据定版不改); ③横竖混组自动旋转 (EXIF 归一多数帧画布, 镜像明确报错, frame_rotations); ④SPCC 修复星表包 CRC 口径混比 (自 v68.32 起 Android 端从未生效) + hint/包不可用启动前拦截 + requested/effective 明示 + 栈内 full_scale 16; ⑤窄带入口去掉、彗星保留 (六模式, workflowId=5 占位不复用/彗星 6 不重编号, 旧快照回退地景, SHO/HOO 引擎保留无入口, 彗星中断重启 jobKind 恢复修复); ⑥diag/summary 版本头 (crate 版单一来源 Cargo.toml, gradle 解析拼 versionName, 引擎自报 crate 对账); ⑦HDR 收紧 (EXIF 增益真值, effective/曝光组只算 valid 帧, 回退门+饱和门, 8bit 高光滚降, FITS 线性调性, 弥散饱和检测兜底+平移种子; 无真实包围子帧, 半合成验证, 真机未闭环)。
- 验证 (主机合并树 sfcli camraw, 四方同裁切附图见交付 REPORT): 地景 SmallTree/FarmDrill/镇安100 与 v68.34 逐字节相同; M45 valid28 星云 prom25 3103 (Siril 3748, 83%)/hp13.91 (Siril +3%)/紫晕 0.36; M42 valid30 core lap5.36 (Siril 7.58, 71% 未对齐)/field Y45.5/品红 0; NGC7000 valid19 core hp2.73 (Siril +6%)/prom40 485 (81%); cargo/Kotlin 语法层见 REPORT。
- 未验证: 真机全部 (Gradle 全构建/六模式/彗星链路/SPCC 解包 diag/版本头/drizzle 内存/横竖混组/HDR 真实包围/AI 加载), SPCC 星色位移约增益 1/5, drizzle 收益未证明默认关。

## v68.34.0 (versionCode 443, crate 6.11.37)
- 合并出版 (底树 v68.33.0 + 四线 patch 顺序 Phase1->M45->M42->NGC7000): ①Phase1 止血九项 (st_cnt/p_arg u8->u16 防 >=256 帧回绕、sigma_r 量级自适应下限、r0 鲁棒 sigma 直替、refine_centroid NaN 全校验、地景首帧地面灯过滤、edge 抽样全图均匀、SPCC 饱和星剔除+质心精修、aligner abs; winsorized 死代码未接入 Phase2; p_arg U16 后旧检查点 fail-closed 报错, 升级须清检查点或壳层指纹带版本, 自动 fresh 重跑待拍板未改); ②M45 颗粒/紫晕 (深空 cubic warp 默认开、色度增益 0 档弱化、显示域频带再平衡 grain0.5/pxboost0.2、asinh B 20->21、紫晕 exc 封顶 8 全模式默认开锚变更 SF_TONE_PURPLE_CAP=0 回旧); ③M42 亮天空门 rel_pre<0.04 (粗网格拉平默认全关待拍板 env 可回 0.5、purity 封顶 0.3/tau0.2、MW shrink 0、LC 增益 0.7、k 钳 0.42->0.55/hp_cap 3.3->7.6/悬崖平滑, sat 系数 1.0 未改 1.5 未测); ④NGC7000 穹顶门 (LC 增益 x(1-0.92g)、k>=0.10 时 B+4/kx0.45、拉平量随 corr 偏差自适应 0.5->0.625)。合并冲突 3 处手工: ds_bg_sub_k 单测断言 B=21 重算、flat scale 亮门全关与穹顶自适应以 dome_dev 分流 (M42 偏差0.066 全关/NGC 0.335 取0.625/中间 smoothstep)、LC 亮门0.7 与穹顶 scale 相乘 (NGC 满触发 0.056)。合并交互两处重标定: 穹顶门限 spread 16-36->24-40 (亮门后 M42 spread 22.2 误触发 g=0.23, 重标后 M42/M45 g=0、NGC 43.2+ g=1); 亮天空 grain 默认关 (消融 M42 core lap 4.51->4.92, grain 按暗天空标定、亮天空吃星云纹理, pxboost 保留)。无 .rej/.orig 残留, 相对 v68.33 共 16 文件差异 (含版本/CHANGELOG/关于页)。
- 验证 (主机合并树 sfcli camraw, 100% 放大同裁切 vs Siril/Sequator 附图逐项见交付 REPORT; M42/NGC/镇安无 Sequator 同组参考如实标注): M45 28/0 星云 hp13.18 (Siril 13.51)/lap33.64 (33.38)/prom40 182 (172)/紫晕0.24px每星 (Siril 4.8, v68.33 16.4), prom25 2407 仍输 Siril 3749; M42 30/0 core lap4.92 (Siril 7.58, 65% 未对齐)/field Y44.4 (Siril 43.9, v68.33 53.4 灰抬基本消除)/品红0, core Y116.0 vs Siril 107.2 仍过冲; NGC7000 19/0 (v68.33 18/1, r0 后多对齐1帧) 中心 Y86.8 vs Siril 83.7 偏差+3.1 (v68.33 +35.2 穹顶消除)/星云 prom40 488 (Siril 601, 81%)/bg Y43.1 vs 48.1; SmallTree 9/1 与 v68.33 差0.21%px (仅紫晕 cap); 镇安100 100/0 与 Phase1 线逐字节一致 (r0 星表变化 diff22.9%px 平均0.16级); FarmDrill 9/0 sky Y-2.8 (r0) lap/hp/prom40 同档。cargo test 两档 280+11 全过 (271+Phase1 7+紫晕1+穹顶1)。
- 未验证: 真机全部 (Gradle 全构建/Kotlin 编译/AI 加载/SPCC 解包 hint/混合帧组内存/竖拍蒙版/关于页链接/五模式入口, 真机闭环用户做)、cubic 累积耗时约+40% 与内存真机未验、SPCC 开启堆栈交互、>=256帧真实序列、sat 系数1.5、中间 spread 穹顶门插值。残留: M42 core lap 约 Siril 65%/prom40 57%、NGC 星云 prom40 81% 且颗粒 hp 超 Siril 约30%、M45 prom25/顶边亮带/Y中位与色比未向 Siril 靠、亮天空拉平全关暗角梯度不校正、r0 直替星表变小残差微升 (定版保留直替)、检查点跨版本 fail-closed 须清检查点、纯 RAW 首帧横竖混组仍报错未自动旋转。

## v68.33.0 (versionCode 442, crate 6.11.36)
- 合并出版 (底树 v68.32.0 + A/B/C 三线 patch, 用户拍板以 Siril 为标准对齐、颗粒接受升到 Siril 同档, B=14 细颗粒判定作废): A Siril 对齐 (弱星 PSF 豁免 sigma 截断 + M42 深空背景扣除 k 自适应 + asinh B=20/k 钳 0.42 定版); B M42 纹理 ds_tex 深空档限定 (粗网格稳健平面+径向 IRLS 修正半量 / MW det 收缩阈值 x0.25 / purity 平滑 strength 封顶 0.6+tau 0.35 / k>0 时 tone_sat 超出部分按 1-1.0k 收敛, sat 系数与 flat 半量按 B 线定版未改, SF_DS_TEX=0 全关); C 三项 (亮星淡紫晕定向去饱和 SF_TONE_PURPLE_DESAT / 低覆盖边缘色度中位修复 SF_EDGE_REPAIR 亮度守恒默认开地景跳过 / SPCC 归一锚随增益 alpha=0.5 SF_SPCC_DISP_COMP)。合并冲突 1 处手工: linear.rs A 线 dump_stage/SF_NO_PURITY_SMOOTH 与 C 线边缘修复同插入点, 边缘修复在 purity 之前; B/C 其余仅行偏移 (C posts.rs 1 hunk fuzz 落点后移, 函数体与 C 树逐字一致)。无 .rej/.orig 残留。相对 v68.32 共 11 文件差异 (含版本/CHANGELOG/关于页)。
- B/k/hp_cap 联动定版: ds_tex 减平滑后 M42 全量 rel_noise 0.00129->0.00987, 旧颗粒预算 hp_cap=2.2 (B=14 口径) 下 k=0.146<0.30 归零会抵消 A 线 B=20/k=0.42 定版; hp_cap 默认 2.2->3.3 (恢复 k 钳 0.42 所需最小 3.24 取整留余量, 预算仍低于 Siril hp core 4.06/field 7.32)。对照臂 SF_DS_BG_HP_CAP=2.2 实测 k=0/core-field 差 48.0, 定版 k=0.420/core-field 70.6 (Siril 63.3); M45 rel 0.096 仍 k=0, M42 子集 rel 0.0192 仍 k=0 悬崖残留。
- 验证 (主机合并树 sfcli camraw, 100% 放大同裁切 vs Siril/Sequator 附图逐项见交付 REPORT, M42/镇安无 Sequator 同组参考如实标注): M45 28/0 星云 prom40 179 (Siril 172)/lap 34.52 (33.38)/hp 16.46 (13.51 颗粒略超同档), 星 FWHM 9.21 (9.30)/紫晕 16.4px/星 (4.8, v68.32 56.3)/顶边色度中位 13 (Siril 42); M42 30/0 core lap 3.72 (Siril 7.58, 49% 未对齐)/hp 1.71 (4.06)/prom40 24 (44)/品红 0, field prom40 11 (35)/Y 灰抬 53.4 vs 43.9 残留; SmallTree 9/1 与 v68.32 近同地景未带坏; FarmDrill 9/0 (无 v68.32 同组锚); 镇安100 100/0 md5 与 A 线逐字节一致; DNG 前3 开关全关回 v68.32 锚等值 (13px +-1 级浮点序噪声, 非逐字节如实标注); SPCC assets 包复跑 solved=1/内点 654/增益 R1.17672 B1.06934 (合并后线性域口径); cargo test 两档 271+11 全过 (267+弱星1+ds_bg_sub1+robust_plane1+purple1)。
- 未验证: 真机全部 (Gradle 全构建/Kotlin 编译/AI 加载/SPCC 解包 hint/混合帧组内存/竖拍蒙版/关于页链接/五模式入口, 真机闭环用户做)、SPCC 开启堆栈与 B=20/ds_tex 交互、NGC7000 等中间天空。残留: M42 纹理/弱星仍远输 Siril (线性域像素带约 1/8)、M45 颗粒略超 Siril+亮星晕环+顶行仍亮于内区、紫晕 16.4 vs 4.8 红翼平台未根治、field 灰抬、k 子集悬崖、SmallTree 冠区/地面发灰。

## v68.32.0 (versionCode 441, crate 6.11.35)
- 合并出版 (底树 v68.31.0 + 五 patch, 全部干净合入零冲突、仅行偏移, 无 .rej/.orig 残留): ①弱项修复 v6834-weakfix (相对 v68.31, 5 文件) + asinh 收档 asinh-b14 (相对 weakfix 树, 深空档 asinh 枢轴默认 B=19->14 用户判定, S=0.21 不变): 深空星云 asinh 拉伸、亮星淡青/粉翼去饱和起点 170->110、JPG 极端蓝偏弱中性化 (B/G>1.32 才触发)、红绿频闪虚线飞机判据 (max 通道剖面+占空比兜底); 弱星主杀手定位为 purity 平滑 (消融关掉 5sigma 弱星 +87%/+58%), 弱化扫描失败未采纳、换判据列专项。②混合帧组 tier2 (相对 v68.31, 6 文件) + 7/8 tier78 (相对 tier2 树, 4 文件): RAW/DNG/JPG/PNG 混合组线性域归一尺寸/方向/曝光 (FITS 仍须整组明确报错, JPG 色域不可恢复 summary 注明)、跨格式径向畸变差对齐兜底 (Farm RAW+机内 JPG valid 3/6->6/6)、竖拍方向全链 EXIF 1/3/6/8 (含 PNG eXIf 补齐)、高质量 JPG 四方对照 (Farm 机内 JPG 提取, 非单独下载序列, 如实标注)。③SPCC 星表包 spcc-pack (相对 v68.31, 13 文件) + gaia_dr3_g11.spccpack 随 assets (Gaia DR3 G<=11 全天 1,247,240 星, raw 10,639,712B/deflate 约 9.55MB, md5 e9072995, CRC32 be908ba0) + NOTICE-GAIA 署名: assets 解包校验->hint 输入->调性前标定->增益天空限定进调性链->label 透传, opt-in 默认关, 无解回退 approx-starcolor-not-spcc 不冒充, 诚实命名 Gaia BP-RP 回归非光谱积分 SPCC。README/关于页/NOTICE 注明: 本应用当前为非商业用途 (含 GitHub 非商业发布), 数据来源 ESA/Gaia/DPAC, Gaia 数据 CC BY-NC 3.0 IGO (非商业须署名), 商业使用须事先向 ESA 申请授权、商用授权尚未确认, 转商用须先授权或移除星表包。关于页版本号同步 v68.32.0、混合帧组说明更新 (旧文案整组须同一类 RAW 已过时)。
- 验证 (主机合并树 sfcli camraw, 各 patch 原 spec 口径, 100% 放大同裁切 vs Siril/Sequator 附图逐项记录见交付 REPORT; M42/镇安无 Sequator 同组参考如实标注): 四组产物 md5 与各 patch 锚逐字节一致 (合并未扰动) — SmallTree valid 9/1 e683c37b (weakfix 锚), M45 深空档 valid 28/0 aabbfa34 (asinh B=14 锚; 星云裁切 lap 21.5/hp_mad 9.9, Siril 33.4/13.5、Sequator 11.2/5.9, 翼部色度 24, 品红 px 3, 弱星 prom40 77 低于 Siril 172 为收 B 已知交换), M42 30亮+校准 valid 30/0 805f7c38 (B=14 锚; 核心品红 px 185->0, lap 2.29 仍远低于 Siril 7.58 未宣称对齐), 镇安100 valid 100/0 764c53a5 (weakfix 锚; 天空 B/G 1.484->1.226, ridge 水平轨迹段消失)。SPCC assets 包 job=spcc 复跑: label gaia-bprp-regression, 内点 657/残差中位 0.682px, 增益 R1.15827/B1.04402, CRC be908ba0, 与 spcc-pack 报告逐值一致。cargo test 两档 267+11 全过 (257+weakfix3+tier2 4+tier78 3; spcc-pack 无新增单测)。
- 未验证: 真机全部 (混合帧组选图/内存、SPCC 解包与 hint 输入、竖拍蒙版、AI 加载等既有项)、Gradle 全构建、Kotlin 编译。残留: purity 弱星判据专项、M42 星云纹理/背景灰抬、M45 顶边彩噪带与弱星显示突出度、SmallTree 冠区/地面抬亮发灰、混合组异尺寸内存与纯组内尺寸不一、SPCC 扩展包下载管理/hint 预设/盲解/Siril PCC 对照未做、调性吸收大部分 SPCC 增益待拍板。

## v68.31.0 (versionCode 440, crate 6.11.34)
- 合并出版 (底树 v68.30.0 + 三 patch, 均以 v68.29.0 为底): ①像素级手动蒙版 (format=2 带符号 alpha 平面, 画笔硬度/羽化/强度写进 alpha, 手动最后套用、预览/堆栈同序, weight<1 让回自动, 部分冻结选区复用同一平面, 旧 format=1 网格逐字节保留; UI 四工具+双指缩放 1-16x 精确逆映射, 旧网格迁移; UI 平面为预览底图分辨率 <=1024 边、非 RAW 全分, 引擎已支持全分平面); ②SPCC opt-in 默认关 (job=spcc: 四边形哈希 hinted plate solving + Gaia BP-RP 孔径测光回归, 诚实命名 gaia-bprp-regression 非光谱积分 SPCC; 星表包未随附、下载管理/hint 输入/调性链接线未做, 纯天空模式 UI 最小入口为禁用开关+说明不假装生效, 无包/无 hint/解算失败回退 approx-starcolor-not-spcc 明确标注; Gaia 数据 CC BY-NC 3.0 IGO, 商用须 ESA 授权); ③细致修复 (亮星品红环/黑月牙: unsharp 亮度化+高光去饱和向白点+MW 输出地板 60%; 冻结地面多帧时序截尾均值默认开、开关保留关回参考帧, 地面去紫两层; 弱星 MW 收缩 0.5->0.25; M45 顶边红带流星融合双守卫 feather>=0.5+边缘 48px 不注入)。合并冲突 2 处手工解决: SPCC 分发臂排在 v68.30 新增 export_fits32 之后; 地面时序默认开与 v68.30 深空键并列, 并补 Policy 层地景缺省开 (原缺省关会盖掉引擎/UI 默认)。
- 验证 (主机合并树 sfcli camraw, 新默认口径地景 ground_denoise=1/纯天空深空档开, 100% 放大同裁切 vs Siril/Sequator 附图逐项记录见交付 REPORT): SmallTree valid 9/1 新锚 md5 54b2c6ac, 全图品红 1467->6, 地面栅栏裁切 sigma 3.61->1.45 (Sequator 1.83)、冠区 sigma 3.10->1.68, 天空 sigma 1.23->1.32 (Sequator 1.94); M45 深空档 valid 28/0 新锚 9e3fabf5, 全图品红 1284->181、星云裁切 122->2, 黑甜甜圈消失星核转白, 顶边红带消失 (顶行噪点带残留), 星云仍弱于 Siril autostretch; 镇安100 valid 100/0 新锚 533f2b7b, 村庄地面 sigma 0.59->0.20 (单张 1.00), 蓝偏未消, 多保留 1 条轨迹段 (剔除飞机 54->53, ridge 裁切可见) 为残留待归因; SPCC 无包回退复跑标签 approx-starcolor-not-spcc 增益 R1.117/B0.979 与原报告逐值一致。cargo test 两档 257+11 全过 (244+像素蒙版5+SPCC5+细致修复3)。
- 未验证: 真机全部 (蒙版编辑器手势、SPCC 入口显示、地面时序观感与位移鬼影、AI 加载等既有项)、Gradle 全构建、Kotlin 编译。残留: UI 蒙版平面非全分/无撤销栈, SPCC 星表包与下载管理未做/广角盲解不承诺, 地面近黑中性化可能让彩色灯光雪景偏灰, M45 星云弱于 Siril/顶行噪点带, 镇安蓝偏与多保留轨迹段。

## v68.30.0 (versionCode 439, crate 6.11.33)
- 合并出版 (底树 v68.29.0 + 深空 patch v6829-deepsky/deepsky.patch, 以 v68.27.0 为底, 9 文件干净合入仅偏移): ①主暗场全量相减 dark_subtract (鲁棒主帧整幅扣除, 优先暗场/无则偏置, 开而无帧明确报错不静默降级, SF_DARK_SCALE 默认 1, 坏点修补照常, 内存预检计入主帧); ②32 位浮点 FITS 导出 export_fits32 (lin32 快照无 lin16 量化/16.0 钳顶, 选 FITS 默认走 FITS32、无 lin32 回退 FITS16); ③深空档 tone_deepsky (弱星云调性 + 跳过 256px 天光减除只做 4x3 粗网格拉平, SF_DEEPSKY_GLOW=1 可恢复; 归因 M45 星云淡主因是天光减除把弱星云当背景扣掉)。
- 界面补齐 (原 patch 残留): 纯天空 (深空) 模式「更多设置」新增深空档调性/主暗场相减两开关; 深空档在纯天空模式默认开 (可关, 偏好保留), 主暗场默认关; 地景等其它模式 Policy 门控一律关、默认不变。darkSubtract/toneDeepsky/exportFits32 进任务快照 options, 自动纳入检查点 request_fingerprint (全量哈希), 旧快照无键恢复时保持关不套新默认。新增 Policy 单测覆盖默认/门控。
- 验证 (主机合并树 sfcli camraw, 量测同 v6829-deepsky 同框口径): M45 28CR2 默认对比 1.097/线性星云 SNR 0.642 -> 深空档 1.322/1.239 (patch 报告 1.095->1.315、0.64->1.24, 显示差为 v68.29 色比), 天空 sigma 2.57->2.92; M42 30亮+8/8/8校准 主暗场背景 0.05439->0.05392 (-0.9%)、星云超额/背景 1.69%->1.73%, +深空档对比 1.131/SNR 5.389 (报告 1.125/5.39); SmallTree 默认 valid 9/1 md5 3f23dfac、镇安100 valid 100/0 md5 849c108a, 均与 v68.29 逐字节一致; cargo test 两档 244+11 全过 (242+深空2)。100% 放大同裁切对比图 (M45/M42 星云+星点 vs Siril/Sequator) 随交付报告, 差距逐项记录: 我方亮星黑月牙/粉核、M42 星云范围与纹理仍远弱 Siril autostretch 且矩形光晕未消 (均为既有残留, 默认档同现、非本版引入), 噪点颗粒我方最细、Sequator 品红偏色与卫星点列保留。
- 未验证: 真机全部 (深空开关界面/默认开观感、主暗场、FITS32 大文件导出、AI 加载等既有项)、Gradle 全构建、Kotlin 编译。残留: 粗网格仍吃部分星云 (SNR 1.24 vs 全关拉平 1.74)、M42 显示拉伸弱于 Siril、长曝光/高温暗场与偏置主帧相减路径未覆盖。

## v68.29.0 (versionCode 438, crate 6.11.32)
- 合并出版 (底树 v68.28.0 + 三个已验证 patch, 均以 v68.27.0 为底): ①天空色比自适应中性化 (posts.rs adaptive_tone_ratios: 正常档目标 R0.88/B1.16、绿穹光穹档 R0.95/B1.34 按原始背景色比对数插值, SF_TONE_NEUT=0 精确回旧 0.84/1.30, 前景公式不触、地面不变紫由构造保证); ②部分冻结+HDR 包围 (partial_mode 0平均默认/1冻参考/2时序中值, 选区复用涂抹蒙版或 partial_rect; hdr=1 强制曝光匹配 ±4EV + 饱和感知权重, 高光由短曝帧补; 开启时禁用检查点并明示; UI 更多设置入口); ③SHO/HOO 窄带合成 + 彗星双栈 (job=sho 多组子栈+通道平移配准+palette 映射+可选连续谱相减, job=comet 星空/彗星双栈蒙版内替换羽化合成、手动标记或 comet_auto 差分定位; 摄影模式新增「窄带合成」「彗星双栈」, 窄带分组选图界面未接入显式拦截)。合并冲突仅 1 处: linear.rs LinOptions 尾部 partial 三字段与彗星 frame_offsets 同位, 手工并列保留; 另补 SHO/彗星子栈中间产物壳侧临时文件回收 (原报告合并残留)。新功能默认全关, 既有 job=stack 默认口径除色比目标外不变。
- 验证 (主机, 合并树 sfcli camraw): SmallTree 默认+AI valid 9/1 md5 3f23dfac (色比新口径, 天空顶区 B/G 1.133->1.072、R/G 0.904->0.928, 地面中位逐值不变); 镇安100 valid 100/0 md5 849c108a 与 v68.28 逐字节一致 (已成像输入不走调性, 蓝偏未改善为已知残留待拍板); DNG 前3新锚 8a3dcfb5 (旧锚 1bd3f146, SF_TONE_NEUT=0 回旧已在色比 patch 验证); 合成冒烟 partial 冻参考 frac 0.0248/中值 std 0.0183、HDR 盘均值 0.873->2.370 (真值 2.5) 核峰 3.039、SHO 配准误差 0.86-1.34px、彗星合成峰 0.950/auto 定位误差 3.48px, 与各 patch 报告逐项一致; cargo test 两档 242+11 全过 (231+色比1+partial/hdr5+nbcomet5)。四方图沿用各 patch 报告 (v6829-color/v6830-partialhdr/v6831-shocomet)。
- 未验证: 真机全部 (新模式界面与启动、涂抹选区交互、HDR/部分冻结/彗星真实序列、AI 加载)、Gradle 全构建、Kotlin 编译。残留: HDR 高光只在 lin16/浮点可见 (8bit 调性未适配)、彗星蒙版内星轨点列、SHO 无宽带星层星色非真实/逐组校准未做、镇安 JPG 蓝偏、光穹阈值仅两点标定。

## v68.28.0 (versionCode 437, crate 6.11.31)
- AI 地景抠图优化 (审计 v6828-audit 方案 1+2+3): 旧 semantic 融合被 gate 锁死在 DP 脊线 ±5px 过渡带、其后被 motion 4px 网格全图覆写, 树冠/细枝零作用 (冠区 fg 19% vs semantic 64%), 最终蒙版过渡像素 32-42%、纯天空 mk≈0.93 混入约 6% 参考单帧。新管线顺序 DP 脊线 -> motion 证据 -> semantic 全域置信约束 -> guided 最后吸附 -> re-clamp: 高置信地面 cap 到 0.01 / 高置信天空 floor 到 0.99, 中间概率不约束, 亮度否决 (银河/透空不被误判地面切、暗细枝不被强制天空) + motion 反证否决; weight 0.35 重新标定为全强度。motion 改 ds=2 面积平均 + 置信重标定 + logit 非对称融合与极端值锐化治天空软塌 + 边缘感知平滑。guided 口径统一: 最后一步、AI 开/关都跑、预览/堆栈同参 r=3/eps=0.002 (预览去双重 guided, 无 motion 差异 result 标注), 堆栈带式实现; 色度豁免阈值 mk<=0 放宽到 <=0.05, 消除 guided 经全局色度统计放大成地面漂移。weight 默认全链统一 0.35 (旧四处 0.35/0.55/0.65 不一致)。SF_MASK_V2=0 逐字节回 v68.27; 旋钮 SF_SEM_STRENGTH/SF_MOTION_DS/GAIN/SHARP/SF_GUIDED_R/EPS/SF_CHROMA_EXEMPT_THR, 诊断 SF_DUMP_MASK_STAGE/SF_MOTION_STATS。
- 验证 (主机全分 AI 开/关 A/B, 四方同图亲眼): SmallTree 蒙版过渡 40.1%->3.7%、冠区 fg 19.3%->62.3%、纯天空 mk 0.944->0.992、细枝保留 11%->100%、透空误杀 16.2%->0.5%, σ 1.27->1.20 (单张 3.80/Sequator 1.72), valid 9/1 md5 d96cccb1; FarmDrill 过渡 32.4%->0.6%、mk 0.929->0.994, valid 9/0; 镇安100 过渡 41.5%->14.5% (20 帧审计口径对照)、右下灰雾 mk 0.37->0.950, valid 100/0 无塔块紫带流星保留; 三组 AI 开/关地面 med 差均为 0 (全局漂移消除)。SF_MASK_V2=0 SmallTree 逐字节命中 v68.27 4323d094; DNG 前3锚不变 1bd3f146 (纯天空不走地景管线)。cargo test 两档 231+11 全过 (新增单测 10)。残留: 天空 med 抬高/主体 lap 略降待调性再平衡, 镇安过渡仍 14.5%, semantic 384 分辨率与 alpha matting 未做, 新增难抠序列 0 组。
- 未验证: 真机全部 (AI skyseg 加载/推理时延内存、新蒙版成片观感、预览页显示)、Gradle 全构建。

## v68.27.0 (versionCode 436, crate 6.11.30)
- 成片发灰/细节优化 (五组新序列基线+四组扫描定版, 归因见交付目录 TONE-ANALYSIS.md): v68.24 为救地面把黑点抬到背景 3%、背景锚 76、LC 增益砍半且负向近关, 叠加色度金字塔+成品色度平滑系统性去饱和, 阴影段整段垫灰、中段对比被 gamma 枢轴压平 (五组天空 dark<16 占比全 0, 堆栈只降噪不升对比)。修法天空/前景分开: 天空黑点 0.03->0.12、前景维持 0.03 (双枢轴曲线按完整剪影因子逐像素混合, 纯天空全图走天空曲线); 天空背景锚 76->70、前景锚维持 76; 天空枢轴指数 x1.25 陡化、前景维持 1.0; LC 增益 1.0->1.6、负向限幅 2->8 且负向只作用天空 (地面不被压塌); mode1 饱和回补 1.12 只作用天空 (前景近黑色度不放大防再变紫); 色度金字塔基线档弱化 [0.03,0.15,0.45,0.80,0.82]->[0.10,0.30,0.60,0.88,0.90] 还细节尺度色度。purity/MW 维持 v68.26 定版 (扫描未再动)。env 回 v68.26: SF_TONE_BP=0.03 SF_TONE_PE=1 SF_TONE_DISP=76 SF_LC_GAIN=1 SF_LC_CAP_LO=2 SF_LC_NEG_FG=0 SF_TONE_SAT=1 SF_CHROMA_GAINS="0.03,0.15,0.45,0.80,0.82" (DNG 前3逐字节命中旧锚 713b2a20)。新增旋钮 SF_TONE_BP_SKY/FG、SF_TONE_DISP_FG、SF_TONE_PE_FG、SF_TONE_SAT_FG、SF_CHROMA_SMOOTH_AMT、SF_TONE_UNSHARP (后两默认=旧值)。
- 验证 (主机全分, 四方同图亲眼: 单张/Siril 1.4.3/Sequator 1.6.2 Wine/新版): SmallTree valid 9/1 md5 4323d094, 天空/银河中位 74.6/108.2->67.8/124.2 对比 1.45->1.83, 银河 lap 9.26->11.55 (Sequator 9.18), σ 1.12->1.27 (单张 3.80/Sequator 1.72), 地面中位/lap 27.5/22.7->28.8/21.3 不压死, 天空色比 0.912/1.162; FarmDrill valid 9/0 对比 1.70->2.00 银河 lap 8.95->10.62 σ0.94 地面 27.8/13.8 (天空仍偏绿 B/G 1.00 为场景光穹, 未硬纠); M45 valid 28/0 天空 66.3->58.2 σ2.56 (单张 15.54) 主体 lap 10.98->12.98, 星云仍淡于 Siril autostretch 如实标注; NGC7000 valid 18/1 天空 63.8->55.0 对比 1.135->1.247 主体 lap 3.94->4.64 σ0.78 北美星云粉红可见。回归: 镇安100 valid 100/0 md5 34fc33b8 无塔块黑雾、银河清晰流星保留; Farm valid 9/0; DNG 前3新锚 1bd3f146、env 回旧逐字节命中 713b2a20。cargo test 两档 221+11 全过。
- 残留/未验证: truck 序列全量对齐失败 (180s 星轨帧临界被拒, 既有); NGC7000 首帧方向标与余帧不一致混选整组报错 (引擎不做方向归一, 既有); 高质量 JPG 组缺口未覆盖; M45 星云显形仍弱于 Siril; 真机全部、Gradle 全构建未验证。

## v68.26.0 (versionCode 435, crate 6.11.29)
- 前景变紫修复 (用户判定 v68.25 地面/树更紫): 归因量化坐实两条——调性色比增益全图乘性且 bg_lum 变小使 expo 抬升、近黑前景色度被放大 (地面暗部 B/G 1.185->1.250), 且传给调性的前景平面地平线下清零、地面未标记; purity 细节保护全图触发保留地面紫粒。修法: 色比增益+曝光只作用天空 (完整剪影因子含地面按 1-fg 渐隐, 前景回 v68.24 gain=1/expo_old, SF_TONE_GAIN_FG=0 回旧), 细节保护只作用天空 (SF_PURITY_DETAIL_FG=0 回旧)。地面暗部 B/G 回 1.185、树暗部 1.250->1.167, 天空去紫保留 0.920/1.147。
- 银河细节再增益 (全分扫描, 噪声预算 σ~1.2): purity 细节感知 TEX0 0.7/TEX1 1.4/TAU 0.7/ALPHA 1.0, MW 标准档带通增益超出部分 x1.5 + 细节收缩阈值 x0.5 (强档不变, 旋钮 SF_MW_GAIN_SCALE/SF_MW_SHRINK_SCALE)。银河 lap 8.35->9.26 (Sequator 9.18), 天空 σ 0.90->1.12 (单张 3.80/Sequator 1.72)。
- 验证 (主机): Small Tree 全分+AI valid 9/1 md5 c2df1832, 四方同裁切亲眼确认地面树不紫、银河细节可见提升、无黑晕; 镇安100 valid 100/0 bottom90 15.77 无塔块黑雾紫带; Farm valid 9/0 天空色比 0.919/1.000; DNG 前3新锚 713b2a20; cargo test 两档 257+11 全过 (244+像素蒙版5+SPCC5+细致修复3)。
- 未验证: 真机全部 (含 σ1.12 颗粒感与手机 DNG 观感)、Gradle 全构建。

## v68.25.0 (versionCode 434, crate 6.11.28)
- 银河高频细节补齐: purity 背景平滑 (median3+gauss1.2) 加细节感知 (仅轻/标准档, 强档不变) —— 相干纹理保护 (梯度能量 box r4 平滑与条带中位比, 银河尘埃带/星云团处平滑权重最多削 95%, 随机噪声不相干不触发) + 细节层软阈值回注 (|lum-small| 超 1.2σ_d 部分按 0.9 保留)。SF_PURITY_DETAIL=0 精确回 v68.24, 旋钮 SF_PURITY_TEX0/TEX1/TEX_MAX/TAU/ALPHA。
- 天空偏紫灰修正: 根因是调性 (enhance=1) 把背景中和到线性目标色比 R1.07/B1.52, gamma 后显示 R/G=1.03/B/G=1.20。目标改 0.84/1.30, 实现为 sub 中和到旧目标 + 乘性增益 gain=new/old 等比推向新目标 (加性硬推会把地面 R/B 扣到 0)。SF_TONE_RATIO_R=1.07 SF_TONE_RATIO_B=1.52 精确回旧。更激进 0.78/1.22 在 Farm 把天空推成青绿 (B/G 0.97), 取中间档。
- 验证 (主机): Small Tree 全分+AI valid 9/1 md5 224d7977, 天空/银河/树冠/地面中位 74.7/108.1/63.7/28.8, 银河 lap 6.74->8.35 (Sequator 9.18, purity 全关上限 8.69), 天空噪声 σ 0.84->0.90 (单张 3.80/Sequator 1.72), 树冠/地面 lap 15.68/24.11, 天空色比 1.028/1.222 -> 0.920/1.147 (单张 0.857/1.095, Sequator 0.908/1.092), 地面无紫带。env 回旧 Small Tree 逐字节命中 v68.24 6823916d; DNG 前3新锚 8a07f11f, 回旧命中 f21b3ff9。镇安100 valid 100/0 无塔块黑雾紫带; Farm NEF valid 9/0 天空色比 0.919/1.000。cargo test 两档 221+11 全过 (新增色比单测)。
- 未验证: 真机全部 (含手机 DNG 新色比观感)、Gradle 全构建。

## v68.24.0 (versionCode 433, crate 6.11.27)
- 成片细节/调性修复 (Small Tree 四方对照: 单张/Siril 1.4.3/Sequator 1.6.2 Wine/我们): v68.23 消黑晕后细节调性仍四方最差 (天空/银河/地面中位 36.8/63.7/0.4)。后期链逐项全分消融坐实主因是调性枢轴: BG_DISP=36 太暗、黑点 15% 锚与全局局部对比负向 det×2.4 (限幅 -6) 把地面/冠内压到 0; 其次纯净平滑强度 1.0 全量替换背景吃细节、地景梯度全强度扣除洗淡银河对比、蒙版羽化 40px 过宽。MW 标准档/norm_bg/q_weight/cubic 消融无细节增益, 不动; 色度收缩/尖峰清理关掉冠面发紫, 保留; despeckle 开关未接线引擎 (既有)。
- 默认调整 (均可回旧): 调性 BG_DISP 36->76、黑点 0.15->0.03、LC 增益 2.4->1.0/负限 6->2/正限 30->24 (env SF_TONE_DISP/SF_TONE_BP/SF_TONE_PE/SF_LC_GAIN/SF_LC_CAP_HI/SF_LC_CAP_LO 覆盖); 纯净降噪默认档 护暗星->轻 (引擎+UI 默认与预设同步, 界面可切回); 地景梯度校正默认半强度 (SF_GRAD_AMT=1 回旧); 蒙版羽化短边 1%->0.25% (SF_FEATHER_FRAC=0.01 回旧), 预览羽化同步收窄。诊断 env SF_NO_CHROMA_SMOOTH/SF_NO_SPIKE。
- 验证 (主机): Small Tree 全分新默认+AI valid 9/1 md5 6823916d, 天空/银河/树冠/地面中位 74.7/108.1/63.4/27.5 (Sequator 85.3/111.0/70.0/39.1, 单张 61.6/80.2/48.2/27.9), 天空噪声 σ 0.84/归一 0.011 (单张 3.80/0.062, Sequator 1.72/0.020), 树冠/地面高频 lap 13.94/22.70 超 Sequator 7.95/7.79, 银河 lap 6.74 仍低于 Sequator 9.18 (如实标注); 无黑晕不退化。旧 env+denoise_level=1 精确回 v68.23 产物 ab541ad9; DNG 前3新锚 f21b3ff9, 旧口径精确命中 2d8a4362。镇安100 valid 100/0、Farm NEF valid 9/0、Star NEF 对齐失败为既有。cargo test 两档 220+11 全过。
- 未验证: 真机全部 (含手机 DNG 新调性观感)、Gradle 全构建。

## v68.23.0 (versionCode 432, crate 6.11.26)
- 修复地景大树冠黑晕/雾块 (Small Tree 实测, v67.4.33 起即存在): 根因是剪影因子的天空参照格 (256×64) 被高出地平线的大块树冠填满, 格中位本身是树冠暗部, 暗判定永不成立, 冠区因子恒 0; 树冠于是被当纯天空进 MW 银河增强的背景层/带通 (半径约 min(w,h)/1152×108) 压出软黑晕, 并污染梯度采样与调性局部对比。消融坐实: mw=0 黑晕大部消失, AI/norm_bg/meteor/motion 开关与黑晕无关。
- 剪影参照加行参照下限: 同行有效格 p65×0.95 作参照下限, 地平线以下行向下延续最后一行天空参照 (否则树干/地面参照被上方树冠格污染, 连通域在树干断开)。Small Tree 半分冠区因子>0.5 占比 0.0%→59.7%, 天空区 0.0%。
- 后期阶段前景排除: MW 背景层采样/带通参照排除前景 (膨胀 6px)、输出权重 ×(1-fg); 梯度采样与校正权重 ×(1-fg); 纯净平滑与调性 LC 只排除天空侧前景 (模型地平线以上), 地面整片排除曾把地平线下地面带抬成紫色噪带, 已按此收窄。SF_NO_FG_POST=1 / SF_NO_FG_ROWREF=1 可回退旧行为供 A/B。
- 验证 (主机): Small Tree 全分默认口径+AI valid 9/1, 黑晕团消失, 树形接近单张/Sequator 实跑; 天空噪声 σ 0.62 vs 单张 5.31 (显示域, 天空亮度不同, 归一后约 4.8× 优于单张); DNG 前3锚 md5 2d8a4362 逐字节命中; Farm NEF valid 9/0。镇安100 valid 100/0、cargo test 两档 220+11 全过。Siril 1.4.3 同序列实跑 (纯天空对齐, 无地面冻结) + Sequator 1.6.2 Wine 实跑 + 单张四方同裁切对照图随交付。
- 未验证: 真机全部、Gradle 全构建。成片整体调性仍暗于 Sequator/单张预览, 属既有调性口径, 本版未动。

## v68.22.0 (versionCode 431, crate 6.11.25)
- 合入 r60 副本修复: 流星接续容差 45px/3.5° + 帧差≤4/间隙<800 护栏 (误留飞机段消除); 校准帧方向兼容 (传感器尺寸校验 + 主帧 orientation 1–8 旋回, M42 竖拍暗/偏置可带校准堆栈); versionCode 428→431 (可覆盖 v68.4.2 安装)。
- AI skyseg 真正默认生效: Gradle 新增 buildSkysegArm64 挂 preBuild, assemble 自动产 libskyseg_ncnn.so (不再须手动跑脚本; -PskipSkyseg=true 可跳过); CMake 16KB 页对齐 flag, 主机 NDK 实编验证 LOAD p_align=0x4000。
- AI 不再依赖预览页: 不进蒙版页直接堆栈时, 堆栈前后台解底图生成 semantic 进堆栈; 中断恢复快照保存 semantic 缓存; 换选图作废旧 semantic 防旧先验堆新图。生成失败回退 DP 不阻塞。
- AI 融合权重 0.55→0.35, 且先验融合前 smoothstep 锐化 (0.55/0.30) 压 U2NetP 暗地面残余概率尾巴: 并只在蒙版过渡带融合 (内部区域 gate=0)。镇安子集底部中位旧融合 18.3 / 新融合 18.3 (AI 关 17.0), 地面抬亮未完全消除, 见交付报告残留。
- 未验证: 真机全部 (覆盖安装、skyseg 加载、AI 成片)、Gradle 全构建。

## v67.4.33
- **FITS 输入归一化（真缺陷）**：`FitsLinSource` 此前把 FITS 物理值（如 16 位 ADU 0–65535）原样送进引擎线性域（白=1.0），实测 20 帧合成序列输出 lin16 全部 65535（整幅死白）。现按整组第一帧确定统一系数：整型按容器范围（BZERO=32768/2³¹ 视为无符号）、浮点按分层最大值（≤2 视为已归一化，≤98304 按 ADU/65535，其余除以自身最大值），整组同一系数。新增 `engine_scale_by_container_and_float_range` 单测。
- **流星保留在“纯净处理关闭”时失效（真缺陷）**：流星融合的纯天空门依赖逐像素 σ 平面，而 σ 只在 `purity` 开启时累积；关闭后 `noise_sig` 退化为 0.7×背景亮度，暗天空上的流星被整条拒绝且无提示（合成 3 条流星仅保留 1 条，其余只剩均值稀释的约 4%）。现在 `purity || meteor` 时都累积 σ；默认路径（purity 开）逐字节不变。
- 新增 `tools/synthetic_bench/`：固定种子合成序列（深空含银河椭圆与卫星轨迹、地景静态地面、3 条流星、星轨），以“已知变换”预言机（mean/median/σ 截断/max）为参照，逐项对 sfcli 输出做星点质心/流量/FWHM/噪声/流星保留/地面保真对照；`check.py` 带断言，可作回归。
- 验证：`cargo test --release` 217 单元 + 11 集成通过；Python 工具测试 57/57；合成对标 ALL CHECKS PASSED。**未做**：真实 RAW/JPG 序列（本环境网络白名单拒绝天文数据站点）、Siril/PixInsight/Sequator/StarFans 同源实跑、Gradle APK 构建、真机。
- 顺带：清理 `linear.rs` 未用 import；修复 `fits.rs` 测试缺 `std::io::Write` 导致 `cargo test` 无法编译（此前无 Cargo 环境从未被发现）。
- 详见 `benchmarks/SYNTHETIC_CROSSCHECK_V67.4.33.md`。

## v68.0 Benchmark R26
- 新增二次局部残差模型的交叉验证诊断：以全局仿射变换为基线，在星点对应关系上拟合低阶空间残差，并使用独立留出点评估误差改善。
- 只有匹配点数量和 4×4 空间覆盖达标，且留出集误差达到设定改善幅度时，才建议进一步考虑局部畸变校正；否则明确报告拒绝原因，避免星点集中或模型过拟合造成错误形变。
- `align_star_catalog(..., return_diagnostics=True)` 与 CLI JSON 自动包含 `local_distortion_model` 诊断。此版本只做模型选择评估，不执行局部重采样，不改变图像像素、默认配准矩阵或 Rust/Kotlin 生产引擎。
- 新增已知径向场畸变、无畸变场景和空间覆盖不足三类合成测试。Python 自动化测试 42/42 通过，`py_compile` 与数据集 JSON 语法检查通过。
- 未执行真实 RAW/FITS 序列、Siril/StarFans 同源对照、Rust/Android 构建或小米 17 真机验证；合成测试不能替代真实镜头畸变验收。

## v68.0 Benchmark R25
- 为 `align_star_catalog` 增加可选 `return_diagnostics=True`，在不破坏原四值返回接口的前提下，输出 RANSAC 匹配数/内点数/内点率、内点重投影误差 median/RMS/P95/max、画面边缘内点残差，以及 4×4 网格空间覆盖率。
- CLI 的 `--align-to-first star_catalog` 将上述诊断写入 JSON 报告，便于比较不同帧、参数和软件版本；指标明确属于几何拟合质量，不单独等同最终画质。
- 新增合成星场回归断言，检查亚像素相似变换恢复后的重投影误差、边缘样本和空间覆盖。
- Python 自动化测试 39/39 通过。未执行真实相机序列、Siril/StarFans 同源对照、Rust/Android 构建或小米 17 真机验证。本轮仅修改离线 Python 基准工具，不改变生产引擎。

# 变更日志

## v68.0 Benchmark R23
- 新增 `align_translation_masked` 参考配准路径：对 FITS BLANK / NaN / Inf 进行独立有效性识别；仅在配准估计临时图中修补无效小区域，不将修补值写入结果。
- 对移动帧执行亚像素平移重采样，同时重采样有效性支撑图；仅当参考像素有效且移动帧双线性采样足迹完整（support ≥ 0.999）时输出有效像素，其余保持 NaN。
- CLI 新增 `--align-to-first translation_masked`。普通 translation 和 affine ECC 仍要求有限输入；masked affine 尚未实现。
- 新增掩码平移恢复、输出有效足迹传播和重叠不足拒绝测试。Python 自动化测试 37/37 通过。
- 本轮只改离线 Python 对照工具，不修改 Rust/Kotlin 生产引擎。未执行真实 RAW/FITS 下载、Siril/StarFans 同源对照、Rust/Gradle 构建或小米 17 真机验证。

按版本倒序。详细说明见各版本文档；v66 及更早的文档已归档到 `docs/archive/`（原始内容未改动）。

## v68.0 对标测试工具链（基于 v67.4.32，不改变 APK / Rust 引擎版本号）
- 扩充 Python 参考测试引擎 `tools/reference_stack.py`：平移亚像素相位相关配准、mean/median/MAD sigma-clip/max 参考堆栈、明确 master dark/flat 前置校正约定的线性校准函数。明确标注这些是对照基线，不是 StarStack 生产引擎，也不等同 PixInsight/Siril 的全部算法。
- 新增 7 项参考算法测试：亚像素平移恢复、单帧热像素拒绝、单帧流星线保留、均值堆栈降噪、暗场/平场校正、形状与非有限值保护；连同原有 5 项图像/FITS 测试共 12 项 Python 测试全部通过。
- 修复 Python 测试从仓库根目录运行时的模块导入路径；统一命令为 `python -m unittest discover -s tools -p 'test_*.py' -v`。
- 补充 Siril 官方实战数据集目录（M27 1.8GB、NGC2359 8.7GB、NGC3572 7.8GB、Didymos 4.4GB、OU4 4.2GB、彗星 2.9GB）、IMO 视频流星数据库参考，以及 StarFans 官方功能清单。StarFans 官网当前版本为 1.1.7，覆盖星野/深空、星轨、堆栈延时、流星堆栈、窄带和后期处理。
- FITS 规范核对：除 BITPIX/BSCALE/BZERO 外，ROWORDER（TOP-DOWN/BOTTOM-UP）会影响图像方向及拜耳阵列解释。当前 StarStack Android 端仍是 FITS 导出，不支持 FITS 输入；将 FITS 导入列为独立功能设计，不通过改文件选择器伪装成已支持。
- 不改 Rust/Kotlin 生产算法：当前环境无 Cargo/Android 构建工具链，贸然修改核心代码无法完成编译与回归验证。12 项通过仅证明 Python 对照工具正确运行，不证明生产引擎通过真实 RAW/FITS 画质测试。
- 详细说明：`docs/EXTERNAL_BENCHMARK.md`、`benchmarks/REFERENCE_STACKS.md`、`benchmarks/VALIDATION_THIS_PASS.md`。

## v67.4.32
- 四项问题修复合入（用户 2026-12-18 拍板全部修复）：①JPG 地景假星劫持地平线——地景判定纯星点不看亮度，村庄灯光/近黑噪声假星把逐列地平线拉到 91.9%（真实山脊约 80%）并在地面围出天空孤岛致成块重影、灯光拖轨。加门控：模型地平线中位−洪泛边界中位 >5% 画面高才介入填实地面、封顶地平线，正常地景不触发。镇安 111 张地平线 81.7%、valid 111/111、灯光成点。②银河核下淡色三角块——星点断崖高于山脊+剪影雕刻固定阈值把陡降天空当剪影冻结；门控触发时地面起始下移 3 格+羽化斜坡、雕刻阈值按亮度斜率外推，三角视觉消除，代价贴山脊带梯度 −10%。③M31 30 张纯天空累积段 panic——大位移时子带源范围回退与区域不一致致索引负数回绕；源带出帧贴边薄带+区域包含兜底，M31 30 张 valid 27/30 跑通，M42 30 张产物逐字节不变。④Farm Drill NEF 直读对齐只剩 1 张——拟合成功但死在全星表验收门（直读检出星少、锐星像帧间对应率封顶 50–56%<60% 门限）；首轮有效不足一半时放宽门重试（星对比不放宽），Farm NEF valid 1/9→9/9，Star shots 星轨组仍不无差别放行。
- 锚点：Small Tree 地景 e11801d0…、DNG 前3 b80c93ef…、佳能纯天空前10 a43637a6…、Farm JPG 279f71d1… 逐字节不变；Star JPG 因放宽重试 valid 2→4 产物变化（行为改进）。versionCode 427，crate 6.11.21。真机、Gradle 全构建未验证。

## v67.4.31
- 修复关于页 GitHub 链接点击 404：v67.4.30 用 Linkify 自动识别生成 span，真机实测点击后浏览器地址栏为 github.com/scookeer%…（URL 被编码/截断），GitHub 返回 404；CHANGELOG.md 也被误识别成链接。改显式 ClickableSpan 绑定两个精确 URL（源码与发布页 https://github.com/scookeer/mop-、OpenSkyStacker 仓库），点击 Intent ACTION_VIEW 打开；CHANGELOG.md 不再成链接。纯界面改动，引擎未动、crate 保持 6.11.20，锚点不变。versionCode 426。真机点击未验证。

## v67.4.30
- 关于页加入源码与发布页链接：关于文案顶部新增「源码与发布页: https://github.com/scookeer/mop-」，关于弹窗内网址经 Linkify 可点击、用系统浏览器打开（Intent ACTION_VIEW），OpenSkyStacker 仓库链接一并可点。纯界面改动，引擎未动、crate 保持 6.11.20，锚点不变。versionCode 425。真机点击跳转未验证。

## v67.4.29
- 地景紫色修复合入（默认开）：①连通剪影全高追踪（自底部逐列、不依赖估高地平线，连通域补漏柱体上段）+ 调性域按地面压暗中性化，累积门控同步冻结剪影；②成品域（argb、色度平滑后）近黑去紫，线性数据不动。`SF_PURPLE_CARVE=0` / `SF_PURPLE_TONE=0` 可分别关、全关产物与 v67.4.28 逐字节相同。Small Tree 地景真机口径 valid 9/10、跳过文件 (9)、残差中位 0.65px 不变；柱1 R−G/B−G +39/+50 → 0/0、柱2 +61/+81 → +1/+1、地平线带 +26/+35 → +1/+1，上空/银河区中位不变。归因：单帧近黑前景通道比被白平衡与调性抬升显形，非镜头紫边。
- 检查点 journal 新增剪影因子平面槽位（MAGIC SFLJ0006，旧检查点不可续用、升级后中断任务从头跑）；检查点空间估算 100 → 108 B/px。断点续算（两处中断点）产物与不间断逐字节一致。
- summary 跳过帧带真实文件名（重排时附原选择序号对照），不再只报「原选择第 N 张」——选图次序与引擎时间顺序错位时会误读跳过了哪张。
- 锚点：DNG frames66 前 3 帧默认产物因②零星触发（changed 0.243%、区域中位不变）换新锚 `b80c93ef60deb507cb15763a9f3ad754`，env 全关精确回到旧锚 `b38f81b8…`；佳能纯天空前 10 张 changed 0.075%、区域中位不变。cargo test --release 默认与 --features camraw 均 188 单元 + 11 集成通过。真机、Gradle 全构建未验证。

## v67.4.28
- corr_grid 默认改回关闭：job.rs 与 linear.rs 默认值此前为 true，与注释「验收未达标、默认关闭」及 v36.54 决定矛盾（合并时带回）。现默认 false，spec `corr_grid=1` 仍可开。**行为变更、锚点换新**：frames66 前 3 帧 DNG 锚 md5 由 `2db15128698d1891ba86fa6153ec8067` 变为 `b38f81b8f54cf9f36fb14fb29a1eafbb`（mean|diff| 0.016/255，残差中位 0.10px 不变，显式 `corr_grid=1` 精确回到旧锚）；Small Tree NEF 地景 10 张与纯天空 4 张产物逐字节不变。
- 校准内存预检：build_calib 进入前按像素估算峰值（坏点检测 12 B/px；主帧三平面 f32 12 B/px、偏置+平场并存 24 B/px，50MP 约 1.2 GB，另加条带缓冲 64 MiB），预算为 MemAvailable 一半、封顶 2 GiB、下限 1 GiB（`SF_CALIB_MEM_BUDGET_MB` 可覆盖）；超预算明确报错并给出降法（只选平场省一份主帧等），不再可能被系统静默杀掉。摘要新增「校准内存预检」行。Siril M8/M20 校准档（10 亮+15 暗+5 平+5 偏置）复跑 valid 10/10、残差 0.40px，产物 md5 `01f1630782c5f0f939a2ee13598b5c0a`（与 v67.4.17 锚差异含 corr_grid 默认变更与期间版本演进，mean|diff| 0.025/255）。
- 全景输出上限默认 40MP → 24MP（Kotlin 侧不传 max_pixels，引擎默认生效）：保存时全分辨率 Bitmap 由约 160MB 降到约 96MB。Dead Tree 全景（3354×2843）24MP 默认与显式 40MP 产物逐字节一致。
- DNG/JPG 精确缩放：DNG 查看/全景改用 ImageDecoder.setTargetSize 精确目标尺寸（6048 长边、maxDim 4096 时旧幂次采样砍到 3024，现恰 4096）；decodeSampled 采样档改为「解码长边仍 ≥ maxDim 的最大 2 的幂」再精确缩放（4032、maxDim 3000 时旧 2016 → 现 3000），解码长边 < 2×maxDim、瞬时内存有界。
- 全景取消补三处检查：星点检测逐张、配对内层循环按行、颜色偏移逐边。此前无关图拒绝要跑满全部焦距档才响应取消，现配对内层每行可中断。
- 主机验证：三锚中 NEF 两锚逐字节不变、DNG 锚按上换新；cargo test --release 默认与 --features camraw 通过（见 BUILD_README）；Kotlin 改动 kotlinc 语法层检查无新增错误（缺 Compose/AndroidX 依赖的 unresolved 除外）。真机、Gradle 全构建未验证。

## v67.4.27
- 解码缓存空间门槛下调：固定预留 768 → 256 MiB。临时文件峰值实测（10 张 NEF 地景峰值 1,846 MiB = 缓存 467 + BandStore 1,378）显示 BandStore 估算 64 B/px 实际用了 92%（峰值 59.0 B/px）不能降，768 MiB 预留峰值时占用为 0（产物在缓存清理后才写）。新门槛：10 张 NEF 2,731 → 2,218 MiB、90 张 NEF 6,469 → 5,956 MiB、90 张手机 DNG 3,696 → 3,184 MiB。
- 检查点单独空间判定：检查点新旧两代 generation 保存峰值约 100 B/px 此前不在任何公式内（10 张 NEF 含检查点实际峰值约 3,972 MiB，门槛只写 2,731），保存失败直接报错终止任务。现在任务开始前分开判定：可用空间须覆盖缓存门槛之外再加检查点估算（10 张 NEF 另需约 2,336 MiB）；不够时优先保留解码缓存、自动关闭检查点，摘要与界面明确注明「检查点因空间不足已关闭…本次中断后无法续算」，任务照常完成。保存中途仍失败时报错说明是空间问题及需要的量。
- 主机验证：三锚产物 md5 逐字节不变（NEF 10 张地景、4 张纯天空、DNG frames66 前 3 帧）；tmpfs 三档空间模拟（4 张 NEF + 检查点）充足档缓存与检查点都开、中等档缓存开检查点自动关、极小档缓存回退检查点关，三档产物 md5 均与锚点一致、临时文件无残留。真机、Gradle 全构建未验证。

## v67.4.26
- 相机 RAW 解码缓存：`CameraRawSource` 接上与 DNG 同口径的落盘 u16 Bayer 解码缓存。此前相机 RAW 无分带熵解码，累积 pass A/B 按带并行、每带每帧整帧重解 LibRaw（4040 行高约 41 次/帧），且被解码串行锁全部排队——10 张 NEF 地景主机总计 760.1s 中解码占 437.4s。现在每帧只解一次，分带只读缓存矩形；空间判定与 DNG 共用（空间不足回退无缓存并在摘要注明），临时文件结束后自动清理。校准主帧（暗/平/偏置 master）帧源同样启用缓存，不再每带重复解码校准 RAW（DNG 校准源一并受益）。
- 主机验证（产物逐字节不变）：Small Tree 4 张 NEF 纯天空墙钟 461.8s → 281.4s、解码阶段 195.8s → 7.0s，argb md5 与修复前一致；10 张 NEF 地景 valid 9/10、墙钟 6m20s（v67.4.25 为 13m06s）、解码阶段 446.5s → 18.2s，产物 md5 与 v67.4.25 一致；DNG 回归锚 frames66 前 3 帧 md5 精确命中；cargo test --release 默认与 --features camraw 均 184 单元 + 11 集成通过。真机、Gradle 全构建、竖拍方向、真实校准 RAW 序列效果未验证。

## v67.4.25
- 相机原生 RAW 直读合入：NEF/CR2/CR3/ARW/RAF/ORF/RW2/PEF 等 Bayer 机型（含尼康 Z9 HE/HE*）经 LibRaw（0.23.0-Snapshot202611，CDDL-1.0，独立 `libsfraw.so`，源码 vendored 于 `third_party/libraw`）直接进线性管线，无需先转 DNG。地景/纯天空/星轨/流星四模式、暗/平/偏置校准帧、全景拼接、蒙版底图预览均走同一帧源。富士 X-Trans、Foveon、像素偏移移（ARQ）、mRAW/sRAW、索尼无损中/小档明确报错拒绝，不静默降级预览图；相机 RAW 须整组使用，不能与 DNG/JPG 混合。
- 黑电平兜底：LibRaw snapshot 对富士 RAF、Pentax DNG 的黑电平返回 0。现按「报告值 → fuji/dng levels → 光学黑边框中位数 → 机型表」兜底：Pentax K-1 II DNG 边框估计 65，富士 GFX50S II 边框被解码器填零、机型表给 64，X-T5（仍拒绝）数值 1020；其余样本黑电平与原型逐个一致，未被兜底改动。
- HE/HE* 内存：相机 RAW 解码全局串行（单帧峰值约 508MB，多帧并发请求不叠加），管线其余阶段仍并行。
- 构建：Gradle preBuild 自动用 NDK clang++ 编 arm64 `libsfraw.so`（静态 STL，不依赖 libc++_shared.so，16KB 页对齐）并随包；Android 引擎默认启用 camraw，主机 sfcli 需 `--features camraw`。
- 版本号跳过 24：仓库已有 `starfield-v67.4.24-source.zip`（内容未核），为避免同名不同内容顺延为 v67.4.25（versionCode 420，crate 6.11.16）。
- 主机验证：七家 28 张样本 20 张 Bayer 进管线、8 张明确拒绝（原型报告「21/7」为计数笔误，清单本身即 8 张拒绝）；Small Tree 10 张 NEF 地景时间顺序 9/10；DNG 回归锚 frames66 前 3 帧 md5 精确命中。真机、Gradle 全构建、竖拍方向、校准帧真机未验证。

## v67.4.23
- 全景拼接入口移到摄影模式：模式排新增第五个「全景」块，点按直接进入全景选图流程（独立流程，不切换堆栈模式、堆栈设置不适用）；「工具与关于」里的旧入口删除。v67.4.22 已真机运行确认（原生库加载成功）。

## v67.4.22
- 全景焦距搜索下限 0.55 → 0.30 倍长边：≤19mm 等效超广角（手机 13mm 超广角约 0.375）此前永远匹配不上且报错误导；合成超广角三面板验证焦距估计与真值一致，Dead Tree 全景产物逐字节不变。
- 校准帧不再被静默忽略：非全 DNG 帧组（混合/纯 JPG）带校准键时引擎明确报错，纯 JPG 路径也把校准帧传给引擎让错误浮到界面。
- 纯 JPG 分辨率断崖修复：采样解码在 2 的幂次采样后补一档精确缩放，长边 3001~5999 的图不再被砍到一半以下（4032 宽手机 JPG 出图长边 3000 而非 2016）。
- 不同宽高比的帧不再被静默拉伸：解码到目标尺寸前检查比例，差超过 1% 明确报错。
- 对齐验收改评估最亮 400 颗参考星：JPG 伽马提亮后检测星数达数千、大半是不可重复暗星，全星表 2px 命中率把正确拟合误杀在 60% 门下（Small Tree JPG 地景/纯天空 4/10 → 10/10，残差不变；DNG 地景仍 7/10）。
- 地景模式银河增强权重在地平线以上 220px 内渐隐：树冠下辉光区此前被 MW 增益增强成带直边的橙色矩形带（Small Tree JPG 复现，斑块区 R 均值 17.1 → 1.6）。
- 蒙版有星格强制天空只在地平线曲线以上成立，曲线以下假星不再在地面开天空孤岛。

## v67.4.21
- 校准预处理提速：主帧鲁棒均值的条带高度上限 clamp(1, 4) → clamp(1, 128)，让原有 32MiB 条带预算生效。主机实测（Siril M8/M20 数据）5 平+5 偏置总耗时 12m36s → 6m58s，产物逐字节不变；15 平+15 偏置由预处理 12m42s 未完变为全程 11m06s 跑完。条带缓冲上限约 42.7MiB（原生堆），真机内存峰值未验证；校准源不走解码缓存的深层慢因未动。

## v67.4.20
- 合并两棵同名 v67.4.19：全景拼接一支与地景修复一支合为一棵，版本号顺延以免混淆。
- 地景堆栈三处修复（真实地景序列主机验证，Nightscape Images 练习 RAW 10 张 NEF 转 DNG）：
  - 天空蒙版改用多帧星表并集估计，星表过滤对参考帧同样施加；此前单帧星少时地平线估到画面 42%（真实 77%）、地面洪泛漏进天空。
  - 洪泛屏障与累积门控的膨胀半径随星点稀疏度自适应；此前星稀时门控覆盖斑驳，成图天空出现大块圆角矩形斑。
  - 检测选档跨帧不一致时统一对齐星表（截到最亮 K 颗）；此前星数在 100 颗门槛附近分裂成两档时可致整组对齐失败。
- 验证：该序列时间顺序地景档对齐 1/10（失败）→ 7/10，纯天空档 1/10 → 6/10；同档子集地景档 2/7 → 5/7，斑块基本消失，地面冻结锐度保持。全景拼接用同站 4 张竖向全景 RAW 面板验证：4096 长边拼成 3359×2842，焦距估计偏差 +3%，链接误差 0.9–1.6px；近景枝条多重影、全分辨率直喂引擎匹配失败两项已知。真机未验证；旧检查点续算未验证。

## v67.4.19
- 新增全景拼接：选 2～12 张照片，按星点估计焦距与各张朝向，球面投影融合，裁掉黑边。地景部分可能错位。
- 修复纯星空被误判出地平线（星点一直分布到画面底部时按纯天空处理）。
- 修复带旋转标记的 JPG 读入后方向不对。

## v67.4.18
- JPG/PNG 改走与 DNG 相同的线性管线（旧的 8 位管线删除），去光污染、降噪强度、轨迹清单现在对它们也生效；按原图观感输出，不再自动提亮。
- 应用 DNG 自带的镜头暗角校正图（按 RAW 四个颜色通道）；手机机型自带的校正量通常较小。
- 处理暗场/偏置/平场时显示进度并可取消。
- 点按成片可全屏缩放查看，并与单张原图切换对比。
- 星野模式可手动涂抹天空/地景，覆盖自动识别结果。
- 删掉星点圆化、单通道彩点抑制、固定图样否决的引擎代码。
- 代码整理：`linear.rs` 拆成多个子模块（输出逐字节一致）；`MainActivity.kt` 拆出导出等部分。
- 旧版本的中断任务检查点不能续算（解码结果已改变）。

## v67.4.17
- 修复暗场校正实际不生效：原先在去马赛克和颜色转换之后相减，绿色通道阈值估得过低，整个暗场被判为无效。现在直接在原始拜耳数据上找固定热像素并用同色邻点修补（偏置帧单独使用时同理）。

## v67.4.16
- 去光污染（纯天空/流星模式）真正生效，分轻/标准/强三档：标准和强档减掉平滑的天光背景、压低天空亮度并中和偏色。
- 纯净降噪分轻/护暗星/强三档，默认护暗星，暗星不再被抹胖。
- 轨迹清单：列出保留下来的轨迹（判为流星或疑似飞机/卫星），可逐条去掉或恢复；补齐细轨迹上的缺口。
- 热像素过滤提速（结果逐像素一致）。
- 删掉单通道彩点抑制、星点圆化两个开关；彩噪抑制合并为标准/加强；固定图样否决默认关闭。

## v67.4.15
- 提速：可续跑模式下累加与 sigma 第二遍改为多核并行，中间数据最多每 60 秒存一次（原来每个小块都整份存盘）；对齐改为每批 4 帧并行；内存充裕时放宽累积线程预算。
- 取消：长循环内检查取消标志，约 1 秒内生效。
- 进度：百分比按整个任务计算，不再在 sigma 第二遍、流星融合、调色阶段停在 100%；去掉只针对检测阶段的剩余时间估计。
- 代价：任务中途被系统杀掉时，续跑最多重做约 1 分钟的计算。

## v67.4.14
- 流星主体缺绿、变成红紫条纹：帧间 σ 把流星帧本身算了进去，改为剔除该帧后计算。
- 流星上的黑点：固定热像素否决误伤流星轨迹，现在对轨迹内部小洞做回填。
- 流星周围紫色光晕、亮星周围黑环/绿环：彩噪抑制不再把色度推过中性（容差取本带色度噪声）。
- 细局部场的放行条件增加“中位残差下降”一项（仅镜头模型帧）。
- 验证范围：实拍 95 帧中的 16 帧；Android 端未在开发环境编译。

## v67.4.13
- 对齐新增“镜头畸变 + 单应”模型，修复广角镜头四角拖线/重影（Xiaomi 15 Ultra 实拍两帧验证：角区对齐残差 0.79/0.50/0.25 → 0.43/0.35/0.11 px）。仅当 1.5 px 内匹配星数增加时采用；摘要显示“镜头畸变对齐模型: N 帧采用”。
- 断点续跑的配准计划格式升级 (SFLP0002)，旧版本的断点不能续用。

## v67.4.12
- PNG 16 位改为输出调好亮度的成品（与 JPG 同一套调性，16 位精度）；线性数据仍用 TIFF 16 位 / FITS。
- 流星融合只保留检出的轨迹（长直线或细长连通块），其余注入撤销。短于约 60 px 的流星会丢失。
- 对齐残差超过 max(2.5×中位, 0.6 px) 的帧不参与流星融合。

## v67.4.11
- 修复：线性 PNG 16 位 / TIFF 16 位导出嵌入线性 sRGB ICC 配置文件。此前未声明色彩空间，看图软件把线性数值当 sRGB 解读，画面几乎全黑。像素数值不变，文件 MD5 会变。

## v67.4.10
- 修复：每次打开页面（含任务运行中页面重建）都误报“上次运行没有正常结束”。原因是判断写在本次“会话开始”之后。现在先判断再写，且每个进程只判断一次。
- 诊断：任务运行中页面销毁不再记为“会话正常结束”；日志新增页面重建、页面销毁、点击“取消堆栈”三类记录。引擎无改动。

## v67.4.9
- 界面改版第 2 步（首页重构，仅 Compose）：照片缩略图条（前 5 张 + “+N”）、4 个带自绘图标的摄影模式块、预设胶囊移到模式之前、常用设置保留在首页、原“更多选项”改为底部弹层“更多设置”、去掉卡片序号。引擎无改动。详见 docs/V67.4.9_NOTES.md

## v67.4.8
- 修复：v67.4.7 虽让 95 帧全部对齐，但序列后段（引擎帧序 72 起）的三次精修、边缘延伸、细局部场三个阶段仍被同一道健全性门拦下，退化到低阶模型，对齐残差从 ~0.33 px 跳到 0.8–1.1 px（成图左下角出现星点拖尾）。现在三个阶段与最终校验共用同一放行逻辑（星表证据充分时放宽行列式带）。详见 docs/V67.4.8_NOTES.md

## v67.4.7
- 修复：95 帧序列后 23 帧（第 73–95 帧）被“对齐失败”整段跳过。根因：对齐收尾的“位移场健全性”门里雅可比行列式带 0.80~1.25 是在短序列上标定的，长序列的真实地球自转（视场转近 9°）会让合法变换越线，导致本来对得很准的帧被直接丢弃；现在星表匹配证据充分（≥300 颗评估星、最近邻中位 ≤1.5px、命中率 ≥60%）时放宽到 0.5~2.0，相似偏离 250px 灾难上限不变。跳帧原因现在写出具体被拒的门和数值。详见 docs/V67.4.7_NOTES.md

## v67.4.6
- 修复：95 帧序列在“正在对齐星点”卡住十几分钟且无法取消。对齐失败的帧不再逐个试遍全部已对齐帧，每帧最多尝试最近的 12 个锚点（主机实测一次失败配对约 1.9 s，成功仅 0.04 s）。详见 docs/V67.4.6_NOTES.md

## v67.4.5
- 界面改版第 1 步（深空蓝配色）：自定义主题、卡片加标题与描边、开关/分段选择器、底部固定“开始堆栈/取消”栏（带进度）。仅改 Compose 界面，引擎与 UI 契约不变。对齐相位每尝试一个锚点都上报进度（此前整个相位只报一次，失败帧多时界面长时间停在 1% 且无法取消）；去掉系统白色标题栏。详见 docs/V67.4.5_NOTES.md

## v67.4.4
- 修复：任务编号复用时遗留的旧检查点不再让任务失败（清理后重来）；新增拍摄时间间隔、累积分段耗时、跳帧原因门限诊断。详见 docs/V67.4.4_NOTES.md

## v67.4.3
- 高斯/盒式模糊与圆盘膨胀提速（输出逐位不变，主机合成序列 86s→46s）；对齐跳帧原因给出具体门限与实测值。详见 docs/V67.4.3_NOTES.md

## v67.4.2
- 跳过帧原因区分"本帧问题"与"累计漂移超出模型"；release 缺省 debug 签名可安装。详见 docs/V67.4.2_NOTES.md

## v67.4.1（热修复）
- 修复真机上断点续算在“提交检查点身份”处报 `Permission denied (os error 13)` 导致整个任务失败：Android 禁止在应用私有目录创建硬链接，改为硬链接失败时回退 `rename`；并且纯文件系统类错误不再让任务失败，只是本次不可用断点续算并在结果页说明。详见 `docs/V67.4.1_HOTFIX.md`。

## v67.4
- 隔离开发工具 `gates.rs`（`devtools` feature），默认库约少 2700 行；清理全部 warning 与死代码。
- 新增断点续算主机端到端测试（取消后续算，结果与不中断逐像素一致）。
- `starround` 的 10 参数函数改用 `Strip`/`Deconv` 结构体。
- 删除迁移期桩文件；`SelfCheckLegacy` 更名为 `SelfCheckJudge`；隐藏“双三次重采样”开关；缩短“关于”文字（保留 MIT 署名）。
- 文档归档，新增 CI 工作流（debug 模式 `cargo test`）。详见 `docs/V67.4_UPGRADE.md`。

## v68.0 benchmark harness 增量（基于 v67.4.32 源码）
- 参考对齐工具新增 OpenCV ECC 仿射配准，可模拟平移、旋转、缩放与剪切；保留原亚像素平移相位相关方法。
- CLI 对齐参数改为 `--align-to-first translation|affine`，输出记录所用方法及变换矩阵/质量分数。
- 新增合成旋转/缩放回归测试；本轮 Python 工具测试 14/14 通过。
- 这是离线 benchmark 工具增量，不是 Android/Rust 生产引擎升级；仿射 ECC 未接入手机端。

## 近期版本文档

- [StarStack v67.3 升级记录](docs/V67.3_UPGRADE.md)
- [StarStack v67.2.1 编译热修复](docs/V67.2.1_HOTFIX.md)
- [StarStack v67.2 升级记录](docs/V67.2_UPGRADE.md)
- [StarStack v67.1：帧输入与分带读取安全加固](docs/V67.1_UPGRADE.md)
- [StarStack v67.0：天文摄影全流程升级基线](docs/V67.0_UPGRADE.md)

## 归档版本文档（v36–v66）

- [StarStack v66.21.0](docs/archive/V66.21.0_UPGRADE.md)
- [v66.20.0：原生检查点身份桥接](docs/archive/V66.20.0_UPGRADE.md)
- [v66.19.0：源内容指纹](docs/archive/V66.19.0_UPGRADE.md)
- [v66.18.0 升级说明](docs/archive/V66.18.0_UPGRADE.md)
- [v66.17.0 升级说明](docs/archive/V66.17.0_UPGRADE.md)
- [v66.16.0：任务隔离的检查点恢复安全](docs/archive/V66.16.0_UPGRADE.md)
- [v66.15.0：检查点恢复文件安全校验](docs/archive/V66.15.0_UPGRADE.md)
- [v66.14.0：检查点 generation 生命周期与孤立文件回收](docs/archive/V66.14.0_UPGRADE.md)
- [v66.13.0：检查点工作单元事务提交接口](docs/archive/V66.13.0_UPGRADE.md)
- [StarStack v66.12.0 升级说明](docs/archive/V66.12.0_UPGRADE.md)
- [StarStack v66.11.0 升级说明](docs/archive/V66.11.0_UPGRADE.md)
- [StarStack v66.10.0 升级说明](docs/archive/V66.10.0_UPGRADE.md)
- [v66.9.0 升级说明](docs/archive/V66.9.0_UPGRADE.md)
- [v66.8.0 升级说明](docs/archive/V66.8.0_UPGRADE.md)
- [v66.7.0 升级说明](docs/archive/V66.7.0_UPGRADE.md)
- [StarStack v66.6.0 升级说明](docs/archive/V66.6.0_UPGRADE.md)
- [StarStack v66.5.0 升级说明](docs/archive/V66.5.0_UPGRADE.md)
- [v66.4.0 升级说明](docs/archive/V66.4.0_UPGRADE.md)
- [v66.4.0 五条主线范围核对](docs/archive/V66.4.0_SCOPE_MATRIX.md)
- [v66.3.0 升级说明](docs/archive/V66.3.0_UPGRADE.md)
- [v66.2.0 升级说明](docs/archive/V66.2.0_UPGRADE.md)
- [v66.1.0：源内容清单改用稳定 URI](docs/archive/V66.1.0_UPGRADE.md)
- [v66.0：源内容身份清单](docs/archive/V66.0_UPGRADE.md)
- [v65.0 请求指纹与续算身份基础](docs/archive/V65.0_UPGRADE.md)
- [StarStack v64.0 升级说明](docs/archive/V64.0_UPGRADE.md)
- [StarStack v63.0：持久化计算平面检查点基础](docs/archive/V63.0_UPGRADE.md)
- [v62.0 v57–v62 单包集成版本](docs/archive/V62.0_UPGRADE.md)
- [StarStack v57.0–v62.0 合并推进说明](docs/archive/V57_V62_COMPREHENSIVE.md)
- [v56.0 弱流星形态筛选](docs/archive/V56.0_UPGRADE.md)
- [v55.0 流星摄影 8 位回退链路一致性](docs/archive/V55.0_UPGRADE.md)
- [v54.0 流星摄影独立引擎模式](docs/archive/V54.0_UPGRADE.md)
- [StarStack v53.0：星轨输入范围诊断](docs/archive/V53.0_UPGRADE.md)
- [StarStack v52.0：星轨输入有限值保护](docs/archive/V52.0_UPGRADE.md)
- [StarStack v51.0：地景蒙版诊断与摄影工作流完善](docs/archive/V51.0_UPGRADE.md)
- [v49.0 摄影工作流前置](docs/archive/V49.0_UPGRADE.md)
- [StarStack v48.0 升级记录](docs/archive/V48.0_UPGRADE.md)
- [StarStack v47.0 升级记录](docs/archive/V47.0_UPGRADE.md)
- [StarStack v46.0 升级记录](docs/archive/V46.0_UPGRADE.md)
- [StarStack v45.0 升级记录](docs/archive/V45.0_UPGRADE.md)
- [StarStack v44.0 OpcodeList 解析边界加固](docs/archive/V44.0_UPGRADE.md)
- [StarStack v43.0 DNG Opcode 元数据安全加固](docs/archive/V43.0_UPGRADE.md)
- [StarStack v42.0 六阶段综合审计记录](docs/archive/V42.0_COMPREHENSIVE_AUDIT.md)
- [StarStack v42.0 综合升级（开发中）](docs/archive/V42.0_UPGRADE.md)
- [StarStack v41.0 源码能力与未完成项审计](docs/archive/V41.0_AUDIT.md)
- [StarStack v41.0 综合源码加固](docs/archive/V41.0_UPGRADE.md)
- [StarStack v40.0 综合升级](docs/archive/V40.0_UPGRADE.md)
- [v38.0–v40.0 源码能力审查表](docs/archive/V40.0_AUDIT.md)
- [StarStack v39.0 综合升级](docs/archive/V39.0_UPGRADE.md)
- [StarStack v38.0 综合升级](docs/archive/V38.0_UPGRADE.md)
- [StarStack v37.0 综合升级](docs/archive/V37.0_UPGRADE.md)
- [StarStack v36.61 对齐器边界加固](docs/archive/V36.61_UPGRADE.md)
- [StarStack v36.60 图像引擎与性能升级记录](docs/archive/V36.60_UPGRADE.md)

## 其他归档
- `docs/archive/MIGRATION_PROGRESS.md`、`MIGRATION_PLAN_KOTLIN_RUST.md`、`REVIEW_REPORT.md`、`REVIEW_V35_OPTIMIZATION.md`、`COMPOSE_MIGRATION_STATUS.md`、`README-v34-legacy.txt`、`v34-to-v36.1-optimize.patch`：迁移期与早期评审材料，内容已不代表现状。

### Benchmark tooling follow-up: FITS reference reader

- Added a strict Python FITS primary-image reference reader for 2-D mono and planar RGB data, covering BITPIX 8/16/32/64/-32/-64, BSCALE/BZERO, BLANK, and ROWORDER.
- Added fixtures for scaling, row orientation, grayscale expansion, planar RGB ordering, BLANK handling, and truncated/unsupported input rejection.
- This is benchmark/test infrastructure only; it does not enable FITS import in the Android app or Rust production engine.

### v68.0 benchmark R5 (native FITS decoder groundwork)
- Added a dependency-free Rust FITS primary-HDU decoder for mono/RGB linear data, integer and floating BITPIX variants, BSCALE/BZERO, BLANK validity markers, and row orientation.
- Added native unit tests. This decoder is not yet connected to the production frame-source/JNI/Android import path; FITS import remains unavailable until invalid-pixel masks are supported end-to-end.

### v68.0 benchmark R6 (non-finite sample containment)
- Hardened the linear proxy accumulator to reject non-finite RGB samples and invalid weights before they can contaminate proxy sums, background estimates, star-detection inputs, or quality cells.
- Hardened the final staging accumulator with the same finite-value/positive-weight contract for aligned and unaligned samples.
- Added Rust regression tests for NaN/Infinity containment in proxy and final accumulation.
- This is defensive groundwork, not a complete FITS validity-mask implementation: invalid locations currently contribute no proxy weight, but an explicit validity plane is still needed to prevent masked holes from affecting all detection/registration algorithms and to support interpolation correctly.

## R7 FITS mask integration audit
- Audited the `LinearSource -> ProxyBuilder -> detector/quality -> geometric resampling -> stage_sample` path.
- Documented why finite-value guards are not equivalent to a spatial validity mask, the required interface semantics, and regression coverage.
- No production engine behavior changed; FITS input remains incomplete.

## v68.0 benchmark R8 (validity-mask primitive)
- Added a reusable Rust `ValidMask` primitive with explicit valid-black semantics, finite-RGB derivation, checked dimensions/coordinates, area coverage, and strict bilinear-neighbour validity.
- Added five Rust unit tests. The module is exported from the linear pipeline, but is not yet threaded through frame sources, detection, quality, geometric warping, or accumulation; FITS input remains unavailable.
- Python reference suite passes 20/20. Rust/Android compilation was not possible in this environment because Rust/Cargo and Android build toolchains are unavailable.

### v68.0 benchmark R9 (mask-aware proxy ingestion)
- Added a backward-compatible mask-aware band-read method to `LinearSource` and consumed it in serial/parallel proxy construction.
- Proxy downsampling now excludes invalid samples even when a decoder marks a finite-valued pixel invalid.

### v68.0 benchmark R10 (validity-aware final accumulation)
- Pass A and Pass B of the normal linear stack now read explicit validity planes and skip invalid samples before accumulation/clipping.
- For aligned frames, the validity plane is transformed with the same geometry and a conservative 0.999 support threshold prevents interpolation through invalid holes.
- This is not yet a complete FITS feature: FITS streaming source, detector/quality mask propagation, Android URI staging/JNI routing, and device validation remain outstanding.

## v68.0 Benchmark R11
- Propagated proxy validity into frame-quality evaluation.
- FWHM and linear aperture photometry now reject star measurements whose complete sampling region intersects invalid pixels.
- Added regression coverage for masked star regions and minimum valid-star sample counts.

## v68.0 Benchmark R12
- Use validity-mask-aware centroid refinement in serial and parallel frame detection paths.
- Reject centroid updates when the complete local support window contains invalid pixels; add regression tests.
- Initial background estimation/flood detection still requires full mask propagation.

## v68.0 Benchmark R13
- Added `detector::detect_masked` and routed both linear detection passes through proxy validity masks.
- Invalid/non-finite pixels are excluded from robust background/noise statistics and cannot seed or join flood-filled star components.
- Background construction uses the median of valid samples as a temporary fill value for invalid locations; detection statistics and components still strictly exclude those locations.
- Added Rust regression tests for malformed masks and invalid hot-pixel exclusion. Rust tests remain unexecuted where the Rust toolchain is unavailable.

## v68.0 Benchmark R14
- Added seek-based `FitsStream` primary-HDU reader. It parses the FITS header once and reads requested image bands directly from disk, including planar RGB, integer/float BITPIX, BSCALE/BZERO, BLANK validity, and ROWORDER handling.
- Added a band-read regression test. This is a native Rust API prototype; it is not yet wired into `LinearSource`, `FrameKind`, JNI, Android URI staging, or the production task flow.
- FITS input must therefore still be considered unsupported in the Android app until the complete source and UI chain is integrated and built.

## v68.0 Benchmark R15
- Added `FitsLinSource`, a `LinearSource` adapter over seek-based `FitsStream`; requested bands are decoded directly into linear RGB planes and explicit BLANK/non-finite validity is preserved through `read_band_with_mask`.
- Added native job dispatch for homogeneous `fits` frame groups (`frame=fits:<path>` in the native task specification). Mixed FITS/RAW/JPEG groups and Android URI selection are not yet enabled.
- FITS frames must share dimensions. Worker forks open independent file streams.
- Validation limitation: this environment has no Rust toolchain or Android build environment; compile, Rust unit tests and device validation remain outstanding.


## v68.0 Benchmark R16

- Connected Android main-stack file selection and URI staging to the existing native FITS streaming source.
- Added FITS-aware native probe routing using the original URI display-name extension, rather than temporary `/proc/self/fd` or `.src` names.
- Rust probe now validates FITS metadata with `FitsStream::open` and returns image dimensions without materializing image pixels.
- Homogeneous FITS frame groups route to the linear stack; mixed FITS groups and FITS calibration inputs fail with explicit messages.
- Not build- or device-validated; FITS support remains limited to standalone homogeneous frame groups.


## v68.0 Benchmark R17

- Hardened FITS header validation: integer `BLANK` cards are parsed strictly and checked against the active `BITPIX` integer range; malformed/out-of-range cards now fail instead of silently treating undefined pixels as valid.
- Applied the global pixel safety limit to the total sample count including all RGB planes in both whole-image and streaming readers. This closes the gap where a three-plane image could pass a per-plane check while exceeding the intended total decode limit.
- Added Rust regression tests for malformed/out-of-range `BLANK`, streamed invalid-pixel masks, and RGB total-pixel overflow, plus Python source-contract checks.
- Rust and Android builds remain unexecuted in this environment; R17 is a source-level hardening increment, not a validated APK release.

## v68.0 Benchmark R18
- Unified full-frame and streaming FITS handling for floating NaN/Inf and out-of-f32-range samples: such samples become invalid pixels rather than causing the full-frame decoder to reject the entire image.
- RGB pixels are now invalidated as a whole when any channel is undefined; the streaming reader normalizes all channels to NaN whenever its per-pixel validity mask is zero.
- Added Rust regression tests for mono float NaN/Inf parity and RGB per-channel invalidation.
- Rust/Android compilation and device validation remain pending in an environment with the respective toolchains.

## v68.0 Benchmark R19
- Added `FitsStream::read_band_planes`, a direct planar RGB band reader that writes into the linear engine's existing R/G/B buffers and validity plane.
- Switched `FitsLinSource` to the direct planar API. The production FITS band path no longer allocates an additional interleaved `Vec<[f32; 3]>` or performs a second channel-deinterleave pass for every band. The compatibility interleaved reader remains available for existing callers/tests.
- Added Rust regression tests comparing planar and interleaved outputs/masks and rejecting undersized channel buffers; updated Python source-contract coverage.
- Python suite: 29/29 passed; Python bytecode and benchmark JSON checks passed. Rust tests, Android build, and Xiaomi 17 device validation remain unexecuted because this environment lacks the Rust/Android build toolchains.

## v68.0 Benchmark R20
- Hardened Android FITS source classification: extension and MIME remain the fast path, but when providers supply a generic MIME or omit the filename extension, the app now checks the staged file's first FITS card (`SIMPLE  = T`) before routing it to the native FITS probe.
- This fallback uses the already staged/seekable source and does not decode image pixels. Unknown non-FITS files continue through the existing DNG/RAW probe route.
- Added a Python source-contract check for signature-based classification. Python suite: 30/30 passed; bytecode and dataset JSON checks passed. Kotlin/Gradle, Rust, and Xiaomi 17 device validation remain pending.

## v68.0 Benchmark R21：无效像素感知的质量指标
- 修复 `tools/astro_benchmark.py` 对 FITS 无效像素的错误处理：此前读取后统一 `nan_to_num`，会把 BLANK / NaN / Inf 变成数值 0，污染背景中位数、噪声估计、局部极大值和 FWHM 测量；同时 `finite` 统计因此失去意义。
- FITS 整数 `BLANK` 现在在 BSCALE/BZERO 前按原始整数值识别，并检查 BLANK 类型与 BITPIX 数值范围；浮点 NaN/Inf 保留为无效样本。
- 质量分析现在只用有效像素计算背景、分位数、噪声和背景分块统计；形态学检测临时以背景值填补无效点，但候选星和测量窗口仍严格排除无效区域。
- 报告新增 `invalid_pixel_count` / `invalid_pixel_fraction`，CSV 同步显示无效像素比例，避免不同输出因坏像素数量不同而被误判为噪声/背景改善。
- 新增两项回归测试：整数 FITS BLANK 保留为 NaN；NaN/Inf 不会被当作黑像素参与质量指标。Python 测试 32/32 通过。
- 该轮只修改离线 Python 对标工具，不修改 Android/Rust 生产引擎；没有下载或实测真实天文数据，Rust/Gradle/真机测试未执行。


## v68.0 Benchmark R22

- Made the reference stack oracle invalid-pixel aware for mean, median, max and median/MAD sigma-clipped integration. NaN/Inf samples are excluded per pixel; output pixels with no valid contributors remain NaN.
- Updated the benchmark CLI to preserve FITS invalid samples through stacking instead of sanitizing them to zero.
- Made reference dark/flat calibration preserve the intersection validity mask and derive flat normalization from finite flat samples.
- Explicitly reject geometric registration when any input contains invalid samples; mask-aware resampling is not yet implemented, so the tool avoids silently corrupting masks.
- Added regression tests for masked integration and calibration. Python suite: 35 tests.

## v68.0 Benchmark R24
- 新增星点目录配准 `align_star_catalog`：在有效区域检测星点局部峰值，以亚像素质心构建归一化局部图块描述子，通过双向 ratio-test 匹配和 RANSAC 拟合相似变换（平移、旋转、等比缩放），拒绝低内点率结果。
- 支持输入含 FITS BLANK / NaN / Inf：星点目录提取时跳过触及无效区域的描述子；几何变换后同步重采样移动帧有效性支撑图，与参考帧有效掩码取交集，不完整双线性足迹保持 NaN。
- CLI 新增 `--align-to-first star_catalog`，输出 moving-to-reference 矩阵、有效像素数和 RANSAC 内点率。该路径属于离线 Python 对照基准，不是 Android/Rust 生产引擎功能。
- 新增合成星场旋转/缩放/平移恢复、无效像素传播及不可匹配场景拒绝测试。Python 自动化测试 39/39 通过。
- 未下载真实 RAW/FITS 序列，未执行 Siril/StarFans 同源对照；Rust/Gradle/小米 17 真机验证未执行。

## v68.0 Benchmark R27：真实数据集登记与可复现审计
- 核验 Nocturne 公开 Seestar FITS 样本页：8 个目标、页面合计 6h27m、subframes 与 stacked master 同时提供，许可为 CC BY 4.0 且要求署名；登记各目标帧数、曝光、master 尺寸和公开下载入口。
- 标注 IC 1805 与 Sh2-108 的 master 帧数和 subframe 目录帧数不一致，要求实际下载后重新盘点，不把软件接受帧数误当源帧数。
- 核验 Siril 官方 M27 1.8GB DSLR 案例（Canon 60D）作为 RAW 实测候选；由于所查页面没有明确整包再分发许可，限定为本地评测，不进入源码 ZIP。
- 增加 ESO Science Archive FITS 兼容性来源登记，并明确科学仪器 FITS 不等同消费级 DSLR 星野数据。
- 新增 `tools/dataset_audit.py`：按数据集登记 ID，为本地源文件生成 SHA-256、文件大小、格式、软件版本和精确参数 JSON 审计记录；拒绝未知数据集、缺失文件和不支持的扩展名。
- 新增审计工具单元测试；不把外部原始数据打包进源码。
- 真实源帧下载与实际堆栈仍未执行：当前容器外网 DNS/下载不可用，且无桌面 Siril/StarFans 运行环境。因此 R27 是来源与可复现审计工具升级，不宣称完成真实图像对照。

## v68.0 Benchmark R28：批量序列质量报告与可复现输入清单

- 新增 `tools/sequence_quality.py`：支持单文件/目录递归发现、稳定排序、重复路径去重、逐帧分析、失败帧保留、SHA-256/文件大小记录，并导出 JSON 与 CSV。
- 深空与星野配置提供序列内部相对质量分数，使用星点 FWHM、椭圆率、噪声 MAD 与背景分块离散度的百分位排名；底部样本只标记人工复核，不自动剔除。
- 流星与星轨配置强制 diagnostic-only，不用点星 FWHM 给线状目标打分，避免指标语义错配。
- RAW 审计后缀扩展到参考读取器支持的常见厂商格式；RAW 实际解码仍依赖可选 `rawpy`。
- 新增 5 项序列报告测试，覆盖目录发现、哈希、排序/评分、星轨/流星禁评分、失败帧保留和 CSV 导出。
- 这仍是离线基准工具，不修改 Android/Rust 生产堆栈引擎；未下载真实数据、未运行 Siril/StarFans 同源对照，也未执行 Android 编译/真机验证。

## Benchmark R29

- Added a same-source stack-output comparison harness with strict source-frame SHA-256 manifest validation and exact output-geometry checks.
- Added photometrically fitted pixel residual, correlation, and gradient residual diagnostics against an explicit reference output.
- Added an example three-software comparison manifest and synthetic regression tests.
- No production Rust/Kotlin engine changes; no claim of completed real-data Siril/StarFans comparison.

## v68.0 Benchmark R30：同源对照输入真实性校验

- 比较清单升级为 schema v2：逐帧列出本地源文件路径与 SHA-256；比较前实际读取源文件并重新计算哈希，任何缺失或内容变化都会中止，避免只在 JSON 中手填哈希就被误认为已核实。
- 每个软件输出必须声明实际使用的源帧 SHA-256 集合，并与数据集源帧集合完全一致；缺帧、多帧、帧替换或集合不一致均拒绝比较。
- 比较报告新增 `source_frame_verification`，明确区分 `verified` 与旧版 schema v1 的 `declared_only_unverified`。schema v1 保持兼容，但不再让用户误以为其源帧已被工具核验。
- 更新三软件比较清单模板，要求记录 StarStack、Siril、StarFans 各自消费的源帧哈希及准确版本/参数。
- 新增源文件篡改、软件消费帧集合不一致、schema v2 正常核验等回归测试。Python 全量测试 57/57 通过。
- 本轮只增强离线比较工具，不修改 Rust/Kotlin 生产引擎。尚未获得真实三软件运行输出；软件声明的 consumed hashes 仍是操作记录，工具无法从软件内部证明其真实读取行为，需保留原始日志/项目文件作为额外证据。

## v68.0 Benchmark R31
- 为离线图像质量分析增加亮结构连通域形态诊断：报告拉长结构数量/像素占比、最长主轴范围、轴向方向一致性，以及最多 20 个主要结构的面积、椭圆程度和方向。
- 序列 JSON 保留详细结构诊断，CSV 增加便于筛查的简要字段；流星/星轨模式仍为诊断模式，不套用点星 FWHM 评分。
- 增加合成斜向流星线检出与均匀背景无误报测试。Python 自动化测试 59/59 通过，语法检查、数据集 JSON 检查通过。
- 指标仅为单张图像的亮结构形态提示，不等于流星识别、跨帧轨迹连续性或画质排名；尚未在真实流星/星轨序列验证。本轮未修改 Rust/Kotlin 生产引擎，未执行 Android 构建或真机测试。


## v68.0 Benchmark R32：流星/星轨跨帧候选关联
- 单帧拉长结构新增质心坐标，保留原有面积、拉长度、主轴范围和方向指标。
- 流星/星轨序列增加相邻帧候选关联：按质心位移阈值与轴向角度差门限进行一对一贪心匹配，分别统计近似静止/已配准关联和移动候选关联。
- JSON 增加 `temporal_streak_analysis`，记录帧顺序假设、阈值、逐条关联和限制说明；CSV 为每帧保留候选结构详情 JSON。
- 明确要求输入帧按拍摄顺序命名且处于共同像素网格；若相机有抖动/视场漂移，应先配准。该算法只提供几何候选关联，不识别流星、飞机或卫星，也不能证明物理连续性。
- 新增跨帧静止/移动候选关联测试，并验证形态质心输出。Python 自动化测试 61/61 通过。
- 仅修改离线 Python 基准工具；未修改 Rust/Kotlin 生产引擎，未下载或验证真实流星/星轨序列，未执行 Siril/StarFans 同源对照、Android 编译或真机测试。


## Benchmark R33 - translation-compensated temporal streak analysis

- Added adjacent-frame phase-correlation registration for meteor/star-trail sequence diagnostics.
- Camera translation is removed from streak centroid displacement when the registration response and shift safety checks pass.
- Registration is explicitly translation-only; rotation, scale, parallax, rolling shutter and local distortion remain unsupported.
- Low-confidence, dimension-mismatched, invalid-overlap or excessive-shift estimates are rejected and associations fall back to raw coordinates with a visible registration flag.
- Added synthetic camera-shift recovery and compensation tests. This remains a benchmark-only tool change; Rust/Kotlin production stacking is unchanged.
