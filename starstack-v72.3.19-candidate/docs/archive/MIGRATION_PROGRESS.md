# StarStack Kotlin + Rust 迁移进度

## 本轮完成

- `CrashLog.java` 迁移为 `CrashLog.kt`，使用 Kotlin `object`，通过 `@JvmStatic` 保留 Java 静态调用入口。
- `StackService.java` 迁移为 `StackService.kt`，保留 Service 类名、Manifest 路径、`start/stop/updateProgress` 静态入口和通知行为。
- `DiagDump.java` 迁移为 `DiagDump.kt`，保留诊断文本格式、缓存落盘、Pictures/StarField/diag 镜像尝试，以及 `writeStackDiag` Java 调用签名。
- 三个旧 Java 文件已从 Java 源目录移除，避免同包同名类冲突。
- `SelfCheck` 已增加 Kotlin 静态门面 `SelfCheck.kt`，通过 `@JvmStatic` 保留 `MainActivity.java` 的原调用方式；原 833 行判定与存储实现改名保留为 `SelfCheckLegacy.java`，本轮没有重写判定算法。
- 当时 `MainActivity.java`、`NativeEngine.java`、`DiagFileProvider.java` 暂时保留；其中 `NativeEngine` 与 `DiagFileProvider` 已在后续阶段迁移，当前仅 `MainActivity` 仍保留 Java 主实现。
- Rust 图像引擎未改动，确保本轮只涉及 Android 服务/诊断层。

## 静态兼容性检查

- Java 调用点仍使用 `CrashLog.*`、`StackService.*`、`DiagDump.*`，Kotlin 侧均提供 `@JvmStatic` 方法。
- `StackService` Kotlin 类全限定名仍为 `com.muse.starfieldstacker.StackService`，与 Manifest 声明一致。
- `DiagDump.writeStackDiag` 保留 `List<NativeEngine.FrameRef>`、`String[]` 和三个字符串参数的 Java 互操作形态。

## 尚未验证

当前执行环境没有可用的 Android SDK/NDK、Gradle 命令和 Android 平台 `android.jar`，因此尚未运行真实 Gradle/Kotlin/Java/Rust 编译，也没有生成或签名 APK，更没有真机运行验证。上述完成项属于源码迁移和静态检查，不代表构建通过。

## 下一阶段建议

1. 在具备 Android SDK/NDK 的机器或 CI 上先完成一次 Debug 构建，修复编译层问题。
2. 在 Kotlin 门面稳定后，按“存储/可比性/阈值判定/报告生成”拆分迁移 `SelfCheckLegacy.java`，使用固定 JSON 样本逐项比对输出；在完成前保留旧实现作为回退基线。
3. 抽离 `MainActivity` 中的任务状态、进度回调、选图和堆栈流程到 ViewModel/use-case 层。
4. 最后再迁移 JNI facade；Rust 星点检测、配准和堆栈算法单独开分支做画质优化与回归测试。

## 本轮补充：SelfCheck 兼容门面

- 新增 `SelfCheck.kt`，提供 `dir`、`lastFile`、`historyDir`、`loadRef`、`process`、`zipStored` 六个 `@JvmStatic` API。
- 原 `SelfCheck.java` 仅重命名为 `SelfCheckLegacy.java`，构造器同步改名；其判定阈值、JSON 格式、历史记录和 ZIP 算法未改动。
- `MainActivity.java` 的三个调用点仍保持 `SelfCheck.lastFile(...)`、`SelfCheck.zipStored(...)`、`SelfCheck.process(...)`。
- 这是迁移过渡层，不应描述为 833 行自检实现已经全部转换成 Kotlin。

## 本轮补充：Rust 星点检测输入边界加固（未改变正常输入算法）

- `detect()` 在分配图像缓冲区前验证宽高为正、像素数乘法安全、像素数不超过内部 `i32` 索引上限，并要求输入长度与尺寸完全匹配；非法输入返回空检测结果，避免越界读取/整数溢出。
- `generate_sky_background()`、`resize_bilinear()` 和 `gaussian_blur31()` 增加尺寸与缓冲区长度校验，非法参数不再继续索引。
- `compute_stats()` 对极小图像确保采样区域至少有一个像素，并增加空采样兜底，避免中位数数组索引越界和除零。
- 新增 5 个 Rust 单元测试，覆盖非法宽高、输入长度不匹配、1×1 极小图、resize 参数异常和背景输入异常。
- 这些改动只作用于非法/极端边界输入；正常有效图像的阈值阶梯、星点阈值、连通域、质心计算与排序规则未调整。
- 当前容器没有 `cargo`/`rustc`，测试已写入但未能执行；不可视为 Rust 编译或测试通过。


## 本轮补充：NativeEngine JNI 门面迁移为 Kotlin

- 将 `NativeEngine.java` 完整迁移为 `NativeEngine.kt`，保留 `com.muse.starfieldstacker.NativeEngine` 类名。
- 保留 `MODE_*`、`ENHANCE_*`、`MW_*` 常量的 Java 静态字段形态；`Options`、`FrameRef`、`Result`、`ProgressCallback` 仍是相同的嵌套类型，并通过 `@JvmField` 保留 Java 字段访问方式。
- 通过 `@JvmStatic private external fun runJob(...)` 保留 `NativeEngine.runJob` 的静态 native 方法形态，Rust 侧 JNI 导出符号无需改名。
- `probe`、`stack`、`maskModel`、`maskRender`、`export16`、`exportTiffFloat` 等静态 API 保持原类名、方法名、参数顺序和返回类型；对 Java 调用方保留 `IOException` 声明。
- 将原本非原子 `jobSeq` 改为 `AtomicInteger`，避免并发任务分配 job 编号时发生竞态；任务 spec/result 协议、输出字段和图像处理算法没有改变。
- 删除 Java 版 `NativeEngine.java`，避免同名类冲突。`MainActivity.java` 和 `DiagDump.kt` 无需改调用路径。

### 本轮验证

- 使用本地 `kotlinc` 编译 `NativeEngine.kt`，并用 `javap` 检查 JVM ABI：确认静态 native 方法仍为 `NativeEngine.runJob(String, String, NativeEngine.ProgressCallback)`，嵌套类与 Java 字段均按预期生成。
- 该检查使用了轻量 Android Base64 / 诊断类桩，因此只验证 Kotlin 语法与 JVM ABI，不等同于 Android Gradle 构建。
- 尚未执行完整 Android/NDK 构建、真实 JNI 装载或设备测试。


## 本轮补充：DiagFileProvider 迁移为 Kotlin

- 将 `DiagFileProvider.java` 迁移为 `DiagFileProvider.kt`，保留 Manifest 中的类全限定名和 `AUTHORITY` 常量。
- 通过 `@JvmStatic uriFor(String)` 保留 `MainActivity.java` 的静态调用方式。
- 保留只读打开、`.zip` MIME 类型判断、`share_` 前缀切换到 `cache/selfcheck/`、其余文件走 `cache/diag/` 的行为。
- 保留纯文件名校验，拒绝包含 `/` 或 `..` 的路径片段；不改变 Manifest 的 `exported=false` 与 URI grant 配置。
- 使用轻量 Android API 桩完成 Kotlin 编译检查；未在真实 Android SDK 上验证 Provider 生命周期和跨应用 URI 授权。

## 本轮补充：V6 状态管理升级（StackViewModel）

- 新增 `StackViewModel.kt`：状态机 IDLE/RUNNING/CANCELLING/SUCCEEDED/FAILED/CANCELLED，进度快照原子替换，主线程 Listener 分发，按任务 id 隔离过期回调。
- `MainActivity` 删除 `volatile boolean stacking`，任务状态/进度/取消统一由 `stackVm` 单一状态源管理；旋转经 `onRetainNonConfigurationInstance` 保留实例，`setListener` 异步回放恢复进度 UI。
- 进度回调改走 `publishProgress`（取消中丢弃，不覆盖正在取消提示）；前台服务 StackService 通知刷新保持原样；窗口部件统一由 `applyStackState` 渲染。
- 取消机制：运行中堆栈按钮变为取消堆栈；协作式取消，阶段边界（逐帧复制间隙、probe 前、两次 native stack 调用前、native 返回后）`checkCancelled` 抛 `CancelledException`，取消分支清理上一趟结果并防误保存。
- 已知限制：Rust 引擎无中断通道，native stack 执行中的取消需等本次调用返回后才生效（期间状态显示 CANCELLING）；完成后的预览/结果展示仍写在 Activity 侧的完成块里，旋转后预览不恢复（存量行为，待后续把执行管线迁入 ViewModel）。
- 验证状态：当前环境无 Android SDK、JDK、Gradle、kotlinc，本轮为源码级静态迁移与人工静态审查，未编译、未真机运行；`StarStackArchitecture.CURRENT_STAGE` 更新为 TASK_ORCHESTRATION。

## 本轮补充：V6.1（检测修复 + 中断取消 + ViewModel 宿主 + 目录规范）

- **检测修复（关键）**：发现 V6 在 onCreate 漏注册 `stackVm.setListener(this::applyStackState)`，状态机从未驱动过 UI；已补上（回放经主线程队列投递，onCreate 结束后视图已建好）。
- **中断取消（原第 6 项）**：`onProgress` 签名改为 `(IILjava/lang/String;)Z`（Kotlin 返回 Boolean，Java 进度 lambda 返回 `!stackVm.isCancelRequested()`）。Rust 侧 `Callback::call` 走 CallBooleanMethod（槽位由 GetMethodID=33 与 CallVoidMethod=61 实测锚点推导为 37；⚠ 构建机必须按 lib.rs 注释老规矩 jni.h 逐项计数 + JVM harness 真调复核）；接收线程置 AtomicBool，工作线程在下一进度发送点 panic `__USER_CANCEL__`，复用既有 catch_unwind 防护写 ok=0 + cancelled=1 标准 result（rc=2）；Java catch(Throwable) 顶部按 isCancelRequested 归入 cleanupAfterCancel。取消不再等 native stack 跑完。
- **ViewModel 宿主（原第 5 项前半）**：MainActivity 改 extends androidx.activity.ComponentActivity，`new ViewModelProvider(this).get(StackViewModel.class)`，删除手写 onRetainNonConfigurationInstance。成功完成块整体退役：产物入 `StackViewModel.ResultData`（preview/format/encoded/summary/runId/selfCheckSection），由监听者 applyStackState(SUCCEEDED) -> bindResultUi() 在当前页面绑定，旋转后恢复预览/保存/分享；失败/取消 clearResult()；文件清理带 isDestroyed()/isChangingConfigurations() 守卫，诊断弹窗按 runId 只弹一次。
- **目录规范（原第 7 项）**：SelfCheck.kt 移入 src/main/kotlin。
- **未做**：执行管线协程化（worker 仍是 Activity 内裸 Thread，copyUriToFile/decodeToArgb 等 helper 仍在 MainActivity）、SelfCheckLegacy.java 迁移、原第 1-4 项小修。
- **验证状态**：环境无 JDK/SDK/cargo，源码级静态迁移 + 人工审查，未编译未真机；JNI 槽 37 与全部改动须构建机编译 + harness 复核。

## 本轮补充：V6.2（1~7 全量优化）

- **第 1 项 SelfCheckLegacy 迁 Kotlin**：834 行 Java 逐分支/逐格式串翻译为 `object SelfCheckLegacy`（src/main/kotlin），花括号 1355/1355 机械平衡校验通过（修正：此处曾误写 1353）；`SelfCheck.kt` 门面零改动（object 成员与 Java 静态同调用语法）。原 Java 移至工作区 backup/。⚠ 回归 fixtures 本环境无法运行，语义等价性需构建机按原计划 diff/跑样张复核。
- **第 5 项执行管线迁 ViewModel（后半）**：`StackViewModel` 改 `AndroidViewModel(app)`，新增 `startPipeline`——排序/复制/probe/组帧/native stack/预览/自检/保活/清帧全部在 VM 内 32MB 大栈线程（保留 v3.0.3 经验栈深，未用 viewModelScope——协程池栈不可配置，留待自定义 Dispatcher）；helper 抽出为 `FrameIo.kt`（页面侧 6 处调用点已改 `FrameIo.*`）。`MainActivity.startStacking` 瘦身为组参 + beginTask + 通知权限 + startPipeline 一行调用；失败/取消页面收尾迁入 applyStackState FAILED/CANCELLED（Toast/诊断按 taskId 防重放）。
- **第 2/3 项**：通知刷新改应用上下文；取消中通知栏显示“正在取消…”。
- **第 4 项**：管线 finally 按 `frame*` 前缀清 .src/.argb 帧临时文件（产物在独立 run 目录不受影响）。
- **本轮教训（记录）**：本环境 shell/sed 的 `a\` 多行、变量路径重定向、`^    }$` 范围地址均不可靠——sed 范围删除曾误吞堆栈整段，已按原文逐段重建；此类改动今后一律走 edit_file。
- **验证状态**：无 JDK/SDK/cargo，全部源码级静态迁移；JNI 槽 37 与编译需构建机 harness 复核。

## 2026-11-25 MainActivity 全量 Kotlin 迁移（本次）

- MainActivity.java（1595 行）迁入 MainActivity.kt（1677 行），41 个方法逐一对应，源码集内 .java 文件数归零。
- 迁移中修正 3 处编译级问题：stackVm.isBusy 是 Kotlin 属性不可当函数调用（2 处）；StackViewModel.Listener 是普通 interface 非 fun interface，改用显式 object 表达式；kv.getOrDefault 换为等价取值加默认值。
- 修复构建阻断项：AndroidManifest 的 package 属性在 AGP 8.7.3 下直接失败，已删除，namespace 由 build.gradle.kts 提供。
- 移除 Compose 死配置（工程内零 Compose 代码），activity-compose 替换为 androidx.activity:activity。
- 注意：以上全部仅经静态核对，仍未编译。


v36.57: Compose-owned immutable parameter state introduced; stack option construction now reads the Kotlin state snapshot. Android build/device validation remains pending.


### v36.59 Compose 主界面接管
MainActivity 的旧主界面 View 树已移除，参数与运行状态统一通过 Kotlin state model 投影到 Compose。Android 系统选择器、分享与少量专用编辑/信息弹窗仍由 Activity 承担。APK 构建和真机回归待 GitHub Actions 与设备验证。


### v36.60 图像引擎与性能安全升级（合并路线首轮）

- DNG/TIFF IFD 增加目录范围、条目数、字段类型/数量、外部字段偏移检查；验证像素上限、CFA 映射、黑白电平、色彩元数据、Tile/Strip 几何和数据区间。
- 无损 JPEG SOF 解析增加段长度与分量表边界检查。
- 新增损坏 IFD、越界字段、短输入、截断 JPEG SOF 单元测试。
- RAW 解码并行改为按图像尺寸与 Android 系统可用内存估算工作集；常规尺寸保持引擎自动并行，仅内存压力较高时限制解码 worker，不改变分辨率和像素值。策略抽为纯 Kotlin 函数，并增加 4 组 Android 单元测试。
- Android versionCode=60 / versionName=3.2.6-image-engine；Rust crate 版本同步 3.2.6。
- 本轮复用既有 DNG、质量评估、Sigma 截断、星点对齐、分带堆栈和 16 位输出，不宣称新增 CR3/NEF/ARW 等厂商 RAW 格式支持；DNG GainMap 仍只报告、不校正。
- 验证边界：纯 Kotlin 内存预算函数已通过本地 kotlinc 冒烟测试；本工作环境无 cargo/rustc、Gradle/Android SDK，新增 Rust 测试尚未执行；需由 GitHub Actions 完成 Cargo 测试和 Android 构建，再由小米 17 完成 DNG/JPEG 混合与大图压力回归。


### v36.61 星点对齐防崩溃与残差筛选边界加固

- `refine_from` 不再对鲁棒仿射拟合结果中的可选矩阵直接 `unwrap()`；拟合未产生有效仿射矩阵时跳过该候选，避免异常候选触发 panic。
- 残差筛选改为按两组切片的共同长度安全遍历；长度不一致时不越界，NaN/无穷残差不进入内点集合。正常、长度匹配且残差有限的筛选语义保持不变。
- 增加残差列表短于星对列表、空残差列表及 NaN 残差的回归测试。
- Android versionCode=61 / versionName=3.2.7-alignment-guard；Rust crate 版本同步 3.2.7。
- 验证边界：本编辑环境没有 Cargo/Rust、Gradle/Android SDK；已完成源码结构检查与 ZIP 完整性检查，Rust 单测和 APK 构建须由 GitHub Actions 执行，最终由小米 17 真机验收。

### v37.0 综合升级启动（当前阶段）

- 以用户已真机验证通过的 v36.61 为唯一开发基线。
- 首轮加固 8 位 ARGB 临时帧读取：帧索引、尺寸、像素数量和文件字节长度均在访问/分配前验证；截断或长度异常的输入返回明确错误。
- 增加对应 Rust 回归测试，并统一应用 versionCode=70、versionName=3.7.0-comprehensive，Rust crate 版本同步 3.7.0。
- 星点对齐、融合、RAW、性能、Compose 和画质评测仍属于 v37.0 后续集成目标，不在本阶段宣称已完成。
- 当前环境没有 Cargo/Rust、Gradle/Android SDK；尚未执行编译与测试，需由 GitHub Actions 和小米 17 真机完成验收。


### v37.0 RAW/DNG 解码入口纵深校验（本轮）

- Bayer 解码入口统一校验 Probe 与实际输入字节序、尺寸、像素上限、显示方向、CFA、黑白电平、白平衡/颜色矩阵。
- 复核公开 Probe 中每个数据块的偏移、长度与几何范围，防止不可信元数据绕过 TIFF probe 阶段。
- 完整帧区域解码与紧凑区域解码增加区域边界和 checked allocation 验证。
- 新增 6 项 DNG 解码入口测试，并检查 ColorMatrix1 可逆性；当前环境无 Cargo/Rust，未实际运行。正常 DNG 去马赛克与色彩转换公式未改动。


### v37.0 Sigma 融合输入保护（本轮）

- `clip_sample` 增加权重、均值、噪声估计和 RGB 样本有限性检查，避免 NaN 通过阈值比较后污染融合累加器。
- 保持有限样本的亮度计算、Sigma 门限与累加顺序不变。
- 新增 2 项 Sigma 单元测试，覆盖 NaN/Infinity 污染防护、正常内点保留和离群点剔除；未运行 Cargo 测试。DNG 入口同时增加 ColorMatrix1 可逆性及最终色彩变换有限值检查。


### v37.0 星点对齐验收门有限值保护（本轮）

- `accept_transform` 显式拒绝非有限拟合残差/仿射系数/归一化尺度，以及非法多项式系数。
- 独立验证星数达到 100 时，验证中位误差与 ≤2px 比例必须有限，比例限定在 [0,1]。
- 新增 3 项验收测试，覆盖 NaN 拟合残差、非有限验证指标与正常有效变换；未运行 Cargo。


## v37.0 后续加固记录
- 画质评估：FWHM 输入尺寸、星点坐标和背景有限值校验；帧质量规划前清洗异常统计值。
- Sigma 融合：逐像素权重/索引/亮度/噪声有限值检查，累加器异常时阻止污染输出。
- 新增 2 项 quality 单元测试；尚未执行 cargo test，等待 GitHub Actions 验证。

### v37.0 内部推进：BandStore 临时存储安全性
- 已完成 `rust/src/store.rs` 的尺寸/溢出/元素宽度/条带边界校验。
- 临时文件采用唯一文件名与 `create_new`，避免同进程同 run_id 重用时互相截断；Drop/close 仍负责清理。
- 新增 3 项单元测试，尚未在本地运行 Rust 测试或编译。


### v37.0 内部推进：导出内存与 DNG 缓存生命周期
- 8 位 ARGB 与 float RGB 结果输出改为固定 16K 像素分块写入，避免整图级额外字节数组。
- DNG 解码缓存增加 job 作用域清理守卫，覆盖正常返回、错误和 panic 展开；守卫置于 job 层，避免并行 fork 的帧源提前清除共享缓存。
- 新增 2 项导出字节序测试和 1 项缓存清理测试；未运行 Cargo，需 CI 验证。

- v37.0：并行帧源处理中的 DNG 解码线程预算使用 RAII 恢复，防止任务异常退出后全局线程上限残留。


- v37.0：`NativeEngine.runJobSpec()` 增加 `try/finally` 协议文件回收，覆盖 JNI 异常、取消及结果解析失败等退出路径。


- v37.0：新增 Android 新任务启动前的孤儿工作文件回收，覆盖帧暂存、DNG 解码缓存、job 协议文件及非当前进程创建的 BandStore 临时文件。仅保证异常退出后可清理并重新计算，不提供断点续算。

- v37.0 Android 帧输入内存优化：RAW 混合输入与 8 位输入的非首帧改为逐行 ARGB 写入；首帧 Bitmap 也逐行写入，避免完整 `IntArray` 副本。增加输出长度/尺寸溢出检查及 Bitmap 回收。
- RAW worker 预算增加极端尺寸乘法溢出保护；`RawMemoryBudget.kt` 已单独 kotlinc 编译，4 项运行时断言通过。完整 Android 工程未构建，FrameIo 仍需 GitHub Actions/设备验证。


### v37.0 内部推进：纯天空浮点结果零复制转移
- `stack_landscape()` 的纯天空分支不再对 `acc.f_r/f_g/f_b` 执行整平面 `clone()`，改为 `Option::take()` 转移所有权。
- 该分支之后不再读取这三个 `Accum` 浮点平面；输出内容与数值不变，减少 3 个全尺寸 `f32` 平面的重复分配（约 12 bytes/pixel）。
- 地景蒙版混合分支仍需生成独立输出平面，本轮未改变其计算路径。
- 仅完成源码静态检查；Rust 编译、单元测试与 APK 构建尚未运行。


## v38.0 综合升级（本轮）
- 新增混合曝光匹配：从代理图中提取未饱和亮星积分亮度中位数，基于参考帧估算逐帧乘性增益，限制 0.25–4.0；有效星点不足时自动回退。
- 增益在对齐 warp 后、背景加性偏移前应用，并同步进入 Sigma 第二遍，保持两遍融合的线性像素域一致。
- Compose 新增混合曝光匹配开关，默认关闭；JNI spec 与 Rust job 参数链路已贯通。
- 新增亮星统计、缺失数据回退、增益边界与曝光比例单元测试。
- Android versionCode=80 / versionName=3.8.0-comprehensive；Rust crate/Cargo.lock 同步 3.8.0。
- 本地仅完成 Kotlin 参数状态文件编译与跨层参数链路静态断言；当前环境无 Cargo/Rust、Gradle、Android SDK，Rust 测试和 APK 构建仍须 GitHub Actions 验证。


## v39.0 综合升级（本轮）
- 校正帧暗场/偏置/平场统一使用逐像素 MAD sigma-clipping 鲁棒主帧。
- 使用分带 RAW 读取；缓存目标约 32 MiB，极端单行缓存超过 64 MiB 时安全拒绝。
- 平场 NaN/Infinity/非正值和尺寸异常防护，无效网格回退单位增益。
- 新增瞬时尖峰剔除、少样本回退、无效平场防污染测试。
- Android versionCode=90 / versionName=3.9.0-comprehensive；Rust crate/Cargo.lock 同步 3.9.0。


## v40.0 综合升级（本轮）

- 修正 v38.0 混合曝光匹配的光度测量域：不再使用背景曝光归一化、伽马后的检测代理星点值。
- ProxyBuilder 同时生成原始线性亮度代理与紧凑剪切掩码；在星点位置执行局部背景环扣除的 3.5px 孔径光度。
- 对孔径内任一接近剪切的 RGB 样本剔除该星；先筛除饱和/无效星，再选取最多 200 颗有效星求中位数，至少 8 颗才启用曝光匹配。
- 新增合成测试：验证线性光度随曝光倍数变化、饱和星剔除，避免检测代理伽马值影响增益估计。
- 光度临时平面仅在曝光匹配开启时分配，测量后立即释放；剪切状态采用 u8 掩码而非额外 f32 平面。
- Android versionCode=100 / versionName=4.0.0-comprehensive；Rust crate/Cargo.lock 同步 4.0.0。
- 当前环境缺少 Rust/Cargo、Gradle 和 Android SDK，尚未执行编译、单元测试或 APK 构建。

## v41.0（源码加固）
- ARGB 暂存统一采用同目录 `.part` 写入、长度校验、同步落盘与原子替换。
- 清理逻辑覆盖帧/校准帧原子写入中断残留。
- 新增写入失败保留旧目标、成功替换和孤立 `.part` 清理测试。
- 未声称实现暂停/继续或进程死亡后的断点续算；现有引擎尚无安全检查点协议。
- 编译、单元测试和真机测试待 GitHub Actions / 用户设备验证。


## v41.1（CI 编译修正）
- 修复 `rust/tests/synthetic.rs` 中 `quality::measure()` 测试调用与八参数接口不一致的问题，缺失的线性光度数据显式传入 `None, None`。
- Android versionCode 111 / versionName 4.1.1-comprehensive；Rust crate 4.1.1。
- 尚待 GitHub Actions 实际 Cargo 测试与 APK 构建验证。

## v42.0 综合升级（进行中）

- 版本标识升级至 Android `versionCode=120` / `versionName=4.2.0-comprehensive`，Rust crate `4.2.0`。
- 新增 `TaskJournal` 原子写入任务快照，并接入 `StackViewModel.dispatch()`；进程重启后可识别上次处于 RUNNING/CANCELLING 的异常中断任务，并在主界面初始化诊断日志后记录阶段与进度。该能力仅用于诊断提示，不代表可续算；现有帧缓存清理策略和引擎中间态尚未形成可恢复检查点。
- `TaskJournal` 使用同步读写、临时文件 + fsync + 原子替换、严格状态/数值校验，避免并发进度回调写坏任务快照。
- Rust RSS 采样改为读取 `/proc/self/smaps_rollup` 或 `/proc/self/status` 的 `VmRSS` KiB 字段，不再假设系统页大小恒为 4 KiB；增加解析边界测试。
- 在线性 RAW/8-bit 共用的 `linear::stack()` 入口增加图像宽高、像素乘积及帧数预检，阻止负尺寸、零尺寸、溢出尺寸在进入大数组/带存储分配前触发错误或异常。
- BandStore 临时空间预检的 `statvfs` 字节换算改为饱和乘法并限制在 `i64::MAX`，避免极端文件系统计数在乘法后回绕成负数；增加边界测试。
- BandStore 释放平面时按偏移合并相邻空闲区间，使后续较大的平面分配可复用连续空间，降低临时文件不必要增长；新增合并/复用测试。
- 当前验证：`TaskJournal.kt` 独立 kotlinc 编译通过。Rust/Cargo 与 Android Gradle 构建环境不可用，尚未执行完整工程编译、单元测试或 APK 构建；不得视为真机验证通过。


### v42.0 后续加固：BandStore 碎片区间边界
- 空闲区间合并由饱和加法改为显式 checked arithmetic；如果合并长度理论上溢出，则保留为独立区间，不生成被截断/扩大的分配元数据。
- 新增非相邻空闲区间测试：当中间平面仍存活时，前后空洞不能被合并；较大平面分配应追加文件空间，避免覆盖仍在使用的数据。
- Rust 测试源码已加入，但当前环境无 cargo/rustc，未执行测试。


## v42.0 综合审计补充（六阶段）

- 修复任务终态与共享帧缓存清理之间的全局任务闸时序：`globalBusy` 延后到 `finally` 完成清理后释放，防止新任务启动后被旧任务清理误删输入帧。
- 新增 `docs/V42.0_COMPREHENSIVE_AUDIT.md`，记录六阶段真实调用链、已实现边界与待完成项目。
- 核实当前 UI/NativeEngine/Rust 模式入口为地景、纯天空、星轨三种；流星是融合选项，不是独立主模式；全景没有完整用户端到端入口。
- 断点续算、暂停/继续、全景、设备级压力测试及完整 Rust/Android 构建仍未完成，不作虚假完成声明。
- RAW 并发预算与 Rust 实际自动上限对齐：Rust 在高内存设备可自动使用 8 个解码 worker，旧逻辑对 6 worker 预算返回 0 会意外放开自动 8 worker；现仅在预算支持 8 worker 时沿用自动策略，新增 65MP/6-worker 测试。

## v43.0 DNG Opcode 元数据安全加固（开发包）

- Android `versionCode=130` / `versionName=4.3.0-dng-opcode-audit`，Rust crate `4.3.0`。
- GainMap 解析增加 checked arithmetic、网格/几何/载荷范围检查及非有限/非正增益样本拒绝。
- 日志明确输出图像平面索引、平面数与网格平面数。
- 新增畸形 GainMap 回归测试；当前环境无 Rust/Gradle 工具链，测试和 APK 构建尚未执行。
- **GainMap 仍未应用到像素校正**；需要先核实 DNG 规范语义和执行顺序，避免错误平面校正或重复补偿。


## v44.0 OpcodeList 解析边界加固（开发包）

- Android `versionCode=140` / `versionName=4.4.0-opcode-parser-hardening`；Rust crate 与 Cargo.lock 同步 `4.4.0`。
- OpcodeList 条目数超过安全上限时明确拒绝部分解析；截断头部/载荷输出结构异常标记，不再静默当作空列表。
- `be32` 偏移范围使用 checked arithmetic；TIFF OpcodeList 标签自身的负长度、偏移/长度越界会明确报告，不再伪装成未发现 GainMap；新增超限、截断、极端偏移及逐字节截断前缀测试。
- 本版不改变 RAW 像素处理链，GainMap 仍只报告不校正。
- 当前环境无 cargo/rustc/gradle/Android SDK，Rust 测试与 APK 构建待 CI 验证。


## v45.0 OpcodeList 资源预算与长度一致性

- 基于 v44.0；Android versionCode=150 / versionName=4.5.0-opcode-budget-hardening；Rust crate 与 Cargo.lock 同步 4.5.0。
- GainMap 采样预算从“每个 opcode 单独限额”提升为“每个 OpcodeList 聚合限额”，单个列表最多扫描 4,000,000 个增益采样，避免多个合法大图叠加造成过量 CPU 工作。
- OpcodeList 必须完整消费 TIFF 标签声明的字节长度；尾随未消费字节作为结构异常报告。已避免截断错误重复追加诊断标记。
- 新增尾随字节和精确空列表回归测试。
- 本环境无 Rust/Cargo 与 Android Gradle 工具链，未执行 Rust tests 或 APK build；需 CI 验证。

## v46.0 任务诊断日志完整性

- 基于 v45.0；Android versionCode=160 / versionName=4.6.0-task-journal-integrity；Rust crate 与 Cargo.lock 同步 4.6.0。
- TaskJournal 写入升级为 STJ2 + CRC32，读取时校验校验和、尾随字节和文件大小；继续兼容 STJ1 旧日志，下一次写入升级为 STJ2。
- 增加损坏检测、旧格式迁移、超大文件拒绝和中断确认测试；已消费的中断记录会标记为已记录终态，避免每次启动重复报告。
- 明确仍不支持从任务快照断点续算，避免将诊断进度误认为可恢复检查点。


## v47.0 TaskJournal 临时快照崩溃恢复

- 基于 v46.0；Android versionCode=170 / versionName=4.7.0-task-journal-recovery；Rust crate/Cargo.lock 同步 4.7.0（Rust 引擎逻辑未改动）。
- TaskJournal 读取优先验证已提交主快照；主快照无效时才校验 `.part` 临时快照，要求文件大小、格式、CRC32 和字段约束全部通过。
- 完整临时快照会尝试提升为主快照；提升失败时仍返回已验证记录。无效临时文件不参与恢复。
- 新增临时快照恢复、主快照优先级、损坏临时文件拒绝测试。
- 本轮本地独立 Kotlin/JVM 测试结果以交付说明为准；完整 Android Gradle/APK 构建仍需 CI 验证。

## v48.0 任务请求快照与异常后重跑

- 基于 v47.0；Android versionCode=180 / versionName=4.8.0-task-request-recovery；Cargo crate/Cargo.lock 同步 4.8.0，未改 Rust 图像算法。
- 新增 `TaskRequestStore`：持久化输入 URI、校正帧 URI、格式、引擎参数和排除区；CRC32、长度/数量限制、`.part` 恢复与原子替换。
- 异常中断后，日志 taskId 与请求快照 taskId 匹配时提示用户；校验持久化 URI 读取授权后，可选择从原始照片重新处理，并恢复原任务参数。
- 成功/失败/取消终态清理请求快照。
- 明确边界：这是从头重跑恢复，不是真正 RAW 计算续算；配准矩阵、累计融合数据和中间处理状态尚未持久化。
- 本地 Kotlin/JVM smoke test 通过；完整 Android/Gradle 构建与真机验证尚未执行。


## v49.0 摄影工作流体系前置

- 新增独立 `PhotographyMode` 注册表，用户工作流 ID 与 Rust 引擎 mode ID 解耦，避免后续增加模式破坏既有 native 协议。
- 将“流星摄影”作为可用工作流加入：底层复用纯天空对齐，并强制启用现有流星保留融合；其能力边界在 UI 和文档中明确说明。
- 全景拼接进入模式注册表但保持禁用，避免在匹配/几何校正/融合/导出链路完成前误导用户。
- Compose 模式选择由注册表驱动，并按模式能力显示对应参数区；任务快照增加 workflowMode，旧快照仍可按旧引擎 mode 读取。
- 新增工作流注册表测试。完整全景、独立流星算法、Android 构建与真机测试仍待后续。

## v50.0 摄影工作流参数策略层
- 新增 `PhotographyWorkflowPolicy`，将界面保存的用户偏好与实际传入 Rust 引擎的有效参数分离。
- 地景模式独占地面降噪与地平线偏移；纯天空/流星模式允许星点对齐质量参数；星轨模式独占尾迹渐隐，并屏蔽地面降噪和星点对齐质量参数。星轨仍保留现有 Rust meteor 开关，因为该开关同时控制固定图样抑制。
- 流星模式强制启用流星融合；切换模式不会清除用户此前的参数偏好。
- 增加策略单元测试，覆盖各模式参数隔离和偏好保留。
- 此版本未实现全景拼接像素链路，也未宣称新增底层算法；需继续完成各模式专属算法与全景工作流。


## v51.0 摄影模式推进
- 已增加地景天空蒙版覆盖诊断（天空/地面/羽化/无效值），仅报告、不改变像素算法。
- 增加蒙版统计 Rust 单测，待 Rust CI 执行。
- Compose 摄影模式区标题统一。


## v52.0 星轨输入有限值保护

- 星轨累积增加逐样本有限值保护，异常 NaN/Infinity 按 0 忽略，正常有限值仍沿用原最大值+渐隐语义。
- 完成摘要报告异常样本数量；新增 3 项纯 Rust 单元测试。
- Android/Rust 版本同步 5.2.0 / versionCode 220。
- 当前环境无 Cargo/Rust/Gradle/Android SDK，未执行编译和测试，需 CI 与真机验收。


## v53.0 星轨输入范围诊断
- 在 v52.0 非有限输入保护基础上增加只读统计：异常值、负值、超过 1.0 的有限值和有限非负最大值。
- 诊断按 RGB 通道样本计数，不参与融合，不改变图像结果。
- 新增两项 Rust 单元测试；待 GitHub Actions 实际执行。
- Android/Rust 版本同步 5.3.0 / versionCode 230。


## v54.0 流星摄影独立引擎模式

- 新增 Rust / Kotlin `MODE_METEOR=3`，原有 0/1/2 模式编号不变。
- 流星摄影工作流改为传递独立模式 ID；Rust 入口对该模式强制打开现有流星融合，再复用天空对齐管线，防止调用方漏传开关导致模式名与实际行为不一致。
- 新增/更新 Kotlin 工作流测试，验证专属模式 ID 和融合能力声明。
- Android versionCode=240 / versionName=5.4.0-meteor-engine-mode；Rust crate/Cargo.lock 同步 5.4.0。
- 本版不声称新增流星检测算法；算法与阈值不变。Cargo/Gradle/真机验证待 CI 与设备完成。


## v55.0 流星摄影 8 位回退链路一致性

- 修复 8 位预览/回退引擎未识别 `MODE_METEOR` 的问题：此前该模式会落入默认地景分支；现在显式走纯天空对齐，并强制启用已有流星融合。
- 模式参数通过克隆解析，调用方原始参数不被改写。
- 新增 Rust 单测覆盖 8 位流星模式映射、强制融合和输入选项不变。
- 修复 v54.0 中 `PhotographyMode.fromPersisted` 单测多传布尔参数导致的 Kotlin 编译问题。
- Android versionCode=250 / versionName=5.5.0-meteor-fallback-parity；Rust crate/Cargo.lock 同步 5.5.0。
- 当前环境未安装 Cargo/Rust 与 Android Gradle 构建工具，未执行编译、测试、APK 或真机验收。


## v56.0 弱流星候选形态筛选

- 弱流星候选连通域在原有尺寸、像素密度和覆盖率条件后，增加基于二维坐标协方差的主/次轴比筛选。
- 使用主轴方向而非包围盒宽高比，避免斜向流星因包围盒接近正方形而被误拒；紧凑噪声团更难通过。
- 仅对通过初筛的少量连通域累计几何矩，避免为所有标签无条件分配多组大数组。
- 新增横向/斜向细长轨迹通过、紧凑噪声团拒绝的 Rust 单测。
- Android versionCode=260 / versionName=5.6.0-meteor-shape-filter；Rust crate/Cargo.lock 同步 5.6.0。
- 当前环境无 Cargo/Rust/Gradle/Android SDK，未执行编译、测试或真机验收；需 CI 和真实流星样片确认阈值不会误伤弯曲/宽流星。


## v57.0–v62.0 单包集成推进（本次）

- 以 v56.0 为唯一基线，统一 Android versionCode=320 / versionName=6.2.0-v57-v62-integrated，Rust crate 版本 6.2.0。
- v57 地景蒙版输入安全加固：尺寸/像素规模检查、非有限与画外星点过滤、蒙版网格一致性检查、剪影缓冲区长度检查、门控行带边界检查；新增 3 项 Rust 单测。
- 经源码核对确认：全景工作流仍注册但不可选；任务快照仅支持从源文件重启，不支持 Rust 累积器中间续算；DNG GainMap 当前只解析并报告，没有进入像素校正链路。
- 为避免伪完成，本包没有开启未实现的全景模式，没有把请求快照冒充真正断点续算，也没有把 GainMap 诊断冒充实际校正。具体缺口与实现要求见 `docs/V57_V62_COMPREHENSIVE.md`。
- 验证：源码静态检查与 ZIP 完整性检查；当前环境无 Cargo/Rust、Gradle/Android SDK，Rust 单测和 Android 构建未执行，真机未验证。
\n\n## v63.0 持久化检查点存储层\n\n- 以用户已确认编译成功的 v62.0 为基线，新增 `BandStore` 流式检查点保存/恢复 API。\n- 检查点包含活动/空闲平面目录、输入参数指纹和数据完整性校验；采用临时文件 + 同目录原子替换。\n- 该能力尚未接入 `linear::stack` 帧边界，不能宣称完整堆栈任务已支持中途续算。详见 `docs/V63.0_UPGRADE.md`。\n\n\n## v64.0 检查点持久化可靠性加固\n\n- `BandStore::save_checkpoint` 在原子 rename 后增加父目录同步 best-effort。\n- 新增截断检查点恢复拒绝及临时文件清理测试。\n- 明确该阶段仍是存储层能力，未接入堆栈逐帧执行循环，不能称为端到端断点续算。\n- 本轮未具备 Cargo/Rust/Android SDK，测试与 APK 构建需在用户的 Actions 环境执行。\n

## v65.0 请求身份指纹基础

- `TaskRequestStore` 新增 SHA-256 计算请求指纹，覆盖输入 URI 列表、校准帧 URI、图像格式、排序后的处理参数、排除圆及宽高比。
- 指纹不包含任务编号和创建时间，使同一计算请求可跨任务编号稳定比较。
- `StackViewModel` 在请求快照持久化后记录指纹前 16 位，便于诊断追踪。
- 新增单测覆盖参数 Map 顺序稳定性及输入/参数变更敏感性。
- **边界**：当前指纹仅覆盖请求描述，不读取 URI 背后的照片内容；native `BandStore` 检查点仍未接入帧累积恢复状态机，因此 v65.0 不宣称真正断点续算。
- 当前环境未执行完整 Android Gradle 构建或 Cargo 测试，需由 GitHub Actions 验证。


## v6.6：源内容身份清单

- 新增 `TaskSourceManifest.kt`：对 light/dark/bias/flat 文件以 1 MiB 缓冲流式计算 SHA-256；记录 taskId、请求指纹、输入角色、路径、长度和摘要。
- 清单格式带 magic/version 与 CRC32，采用 `.part`、`fsync`、原子 rename 提交；读取时校验格式、条目数量和 CRC。
- `StackViewModel.startPipeline` 在 RAW 输入与校正帧准备后生成清单，保存到 `files/starstack_checkpoints/task_<taskId>.source`；失败仅写诊断，不阻断正常堆栈。
- 新增 3 项 JUnit 测试：序列化往返/匹配、源内容变化检测、清单损坏检测。
- 版本号更新到 Android 6.6.0 / versionCode 360，Rust crate 6.6.0（算法未改）。
- **限制**：这是源内容身份清单，不是 LAccum 检查点，也不提供断点续算。`/proc/self/fd` 路径依赖当前进程文件描述符，不能直接充当跨进程恢复凭据。Android/Rust 完整构建与真机测试尚未执行。


## v66.1.0 源内容清单稳定 URI 修正

- 清单格式升级为 v2，保存可跨进程重新打开的 `content://` / `file://` URI，不再把 `/proc/self/fd/<n>` 作为未来恢复依据。
- 创建清单时对实际传入 native 的文件路径流式计算 SHA-256，同时记录对应的稳定 URI；未来恢复时可重新打开 URI 并复核摘要。
- 读取兼容 v1 旧路径清单，新写入统一为 v2；增加 URI 内容变化、不可访问源失败关闭及 CRC 损坏测试。
- Android versionCode=361 / versionName=6.6.1-stable-uri-source-manifest；Rust 引擎未改。
- **边界**：这只是输入来源身份清单修正，不是 LAccum/帧计划/配准状态持久化，仍未实现真正的 RAW 中途续算。Android Gradle/Kotlin 测试、APK 构建与真机验证未执行。


## v66.2.0（BandStore 检查点分配器恢复回归）

- 为 BandStore 检查点增加回归测试：保存时包含已释放的相邻平面，恢复后再次分配更大元素平面，验证空闲区可正确复用且文件不增长。
- 同时验证恢复后的活动平面仍可读取，避免只验证数据字节而漏掉分配器元数据恢复。
- Android versionCode=362 / versionName=6.6.2-bandstore-recovery-regression；Rust crate/Cargo.lock 同步 6.6.2。
- 本版本仅加强 BandStore 存储层恢复测试，不代表 LAccum/配准计划/帧游标已可恢复，也未接入 linear::stack 的自动断点续算。

## v66.3.0 线性堆栈恢复事务日志基础

- 新增 `linear_checkpoint.rs`：定义线性堆栈阶段日志，包含阶段、图像尺寸、帧统计、Pass A/Pass B 工作单元完成位图、源指纹、BandStore 检查点文件名、LAccum 平面句柄及关键标志。
- 日志采用版本 magic、长度边界、CRC32、临时文件 + fsync + 同目录原子 rename；恢复时必须匹配源指纹，并拒绝路径穿越、非法阶段游标、超限工作单元、非有限噪声值和损坏数据。
- 新增 4 项 Rust 单元测试，覆盖往返/指纹门控、CRC 损坏、路径与阶段约束、边界值。
- Android versionCode=363 / versionName=6.6.3-linear-recovery-journal；Rust crate/Cargo.lock 同步 6.6.3。
- **严格边界**：本版建立并测试恢复事务日志格式，尚未将日志写入 `linear::stack` 执行循环；`LPlan`/`Transform`/`LAccum` 的完整序列化、Pass A 安全提交点、Pass B 逐带恢复和 Android 自动恢复尚未接通。因此本版仍不宣称端到端断点续算。需在后续版本完成执行循环接入，并通过真实进程中断测试。
- 当前编辑环境未提供 Cargo/Rust/Gradle 工具链，本轮未运行 Rust 单测或 Android 构建；仅完成源码静态检查和源码包完整性检查。


## v66.4.0（配准计划检查点基础）
- 新增 `linear_plan_checkpoint`：对 LPlan 的星点门控数据、Transform 仿射/多项式参数、CorrGrid、FineField、色度校正格、帧权重和曝光偏移进行有界序列化。
- 支持 CRC32、原子写入、最大文件/数组限制、非有限数拒绝及恢复解码。
- 修正 `linear_checkpoint::PLANE_SLOTS`：LAccum 当前有 15 个平面句柄，旧值 14 会漏掉最后一个句柄；样例与编解码长度同步修正。
- 增加配准计划 round-trip、CRC 损坏、非法权重、重复帧索引和原子文件读写测试；事务日志新增平面槽位及阶段游标边界测试。
- 注意：配准计划快照尚未接入 `stack_aligned_inner` 的执行与恢复状态机；LAccum 数据平面、Pass A/Pass B 的安全提交/回滚仍待完成。


## v66.5.0（检查点 generation 事务绑定）

- 新增 `linear_checkpoint_bundle`：将 BandStore 数据快照、LPlan 配准计划快照与 LinearJournal 绑定为同一 generation。
- 写入顺序为 BandStore -> LPlan -> Journal；Journal 最后提交，作为 generation 的提交记录。generation 文件名不可复用，避免新快照覆盖旧 journal 引用的数据。
- 恢复时先校验 journal 指纹，再恢复 BandStore 与 LPlan，并交叉核对图像尺寸、有效帧数量、帧索引范围和平面句柄。
- LinearJournal 格式升级到 `SFLJ0003`，增加 plan checkpoint 文件名字段；旧格式不会被误读为新格式。
- 新增 bundle 往返测试和 generation 名称边界测试。
- **边界：** 当前仍是可调用的持久化协调层，尚未接入 `accumulate_pass_a` / `apply_sigma_clip_pass_b` 的实际执行循环；因此尚不提供端到端任务中断续算。


## v66.6.0（LAccum 元数据模式补全）

- LinearJournal 升级为 `SFLJ0004`，增加 `chroma_gw`、`chroma_gh`、`chroma_cell`，避免恢复时丢失 LAccum 的色度校正格几何。
- 将 15 个持久化平面句柄定义为稳定槽位常量（SUM_R/G/B/W、SUM_SQ、MAX_R/G/B、ARG、MEAN_R/G/B、SIGMA、COVERAGE、FIXED_PATTERN_FLAG），不再依赖隐式数组顺序。
- Pass A 日志校验要求四个基础累积平面句柄存在；色度格参数需全禁用或完整、有限且处于边界内。
- generation 保存时要求配准计划帧索引严格递增，防止有效计划被以不同顺序恢复。
- 新增色度格往返、非法几何和缺失基础累积平面测试。Android versionCode=366 / versionName=6.6.6-accumulator-state-schema；Rust crate 与 Cargo.lock 同步 6.6.6。
- **边界：** 本版补全 LAccum 检查点元数据描述，但尚未从运行中的 LAccum 自动捕获/重建状态，也未接入 Pass A/Pass B 执行循环。仍不宣称端到端断点续算。

## v66.7.0（检查点恢复交叉校验）

- 将配准计划帧索引顺序校验抽为共享函数，保存和恢复均要求严格递增且处于任务帧范围内，避免只在写入端校验、恢复端遗漏。
- 恢复 Pass A generation 时，检查 SUM_R/G/B/W 四个基础累积平面均已分配且句柄互不别名。
- 新增恢复路径计划顺序/帧范围测试。
- Android versionCode=367 / versionName=6.6.7-checkpoint-restore-validation；Rust crate/Cargo.lock 同步 6.6.7。
- **边界：** 仍未接入 `accumulate_pass_a` / `apply_sigma_clip_pass_b` 的真实执行循环；不宣称已实现端到端断点续算。DNG GainMap 像素校正和全景引擎仍未完成。
- 构建工具链可用性需在打包前检查；未运行的测试不标记为通过。


## v66.8.0（事务状态迁移 API 与跨模块安全加固）
- LinearJournal 新增 Pass A/Pass B 工作单元状态迁移 API，并强制阶段推进条件；接口文档明确必须先发布对应不可变数据 generation，再提交 Journal。
- 检查点保存/恢复拒绝所有跨槽位重复平面句柄，并核对每个引用平面均已分配。
- linear::stack 对未知摄影模式编号明确失败，不再默认落入地景模式。
- DNG GainMap 诊断解析改用 checked usize 索引，避免网格索引在 u32 运算时溢出。
- 新增状态迁移、句柄别名和未知模式回归测试源码。Android versionCode=368 / versionName=6.6.8-transaction-state-and-mode-guards；Rust crate/Cargo.lock 同步 6.6.8。
- **边界**：工作单元 API 尚未接入 Pass A/Pass B 实际循环；未实现端到端断点续算。GainMap 仍未作用于像素，全景引擎未完成。当前环境未运行 Cargo/Gradle 测试与 APK 构建。


## v66.9.0（LAccum 运行时检查点捕获/重建桥接）
- 在 `linear.rs` 中增加 `checkpoint_journal_from_accum`，按稳定的 15 个槽位将运行时 `LAccum` 平面句柄及帧统计、噪声估计、门控、Sigma 标志和色度格几何映射到 `LinearJournal`。
- 增加 `save_accum_generation`，将实时 `LAccum` 与 `BandStore`、`LPlan` generation 协调器连接，作为 Pass A/Pass B 循环后续接入的统一保存入口。
- 增加 `restore_accum_from_bundle`，从已通过 bundle 交叉校验的 generation 重建运行时 `LAccum` 元数据；派生的 gate grid 按需重建，纯诊断耗时计数从 0 开始。
- 增加运行时捕获→generation 持久化→加载→LAccum 重建的 Rust 集成测试源码，并覆盖帧统计不一致拒绝。
- Android versionCode=369 / versionName=6.6.9-laccum-checkpoint-bridge；Rust crate/Cargo.lock 同步 6.6.9。
- **边界：** 本版建立了实际 `LAccum` 结构与持久化 bundle 之间的捕获/重建桥接，但尚未在 `accumulate_pass_a` 的区域任务边界、`finalize_pass_a` 或 `apply_sigma_clip_pass_b` 中调用它；因此仍未实现进程中断后的自动续算。GainMap 像素校正和全景引擎仍未完成。
- 当前运行环境未提供 Cargo/Rust/Gradle 工具链，本轮未执行 Rust 测试、Android 编译或真机验证。

## v66.10.0（检查点工作单元协议与引擎几何对齐）
- 将 Pass A 512 行 chunk、短尾合并阈值 128 行、Pass B 128 行 band 的常量集中到 `linear_checkpoint`，线性引擎与检查点协议共用同一常量，减少游标几何漂移。
- `LinearJournal::validate` 现在根据图像高度精确核验 Pass A/Pass B 位图长度；错误长度、错误阶段游标一律拒绝恢复。
- 帧统计从“总和不得超过帧数”收紧为 `valid_frames + skipped_frames == frame_count`，拒绝无法归类的输入帧。
- 新增 `next_pass_a_unit` / `next_pass_b_unit`，用于从有效事务日志定位第一个未提交区域/条带。
- 新增分块边界（512/513/639/640/4096 行）、位图长度、恢复游标和状态迁移测试源码。
- Android versionCode=370 / versionName=6.7.0-checkpoint-work-unit-schema；Rust crate/Cargo.lock 同步 6.7.0。
- **边界：** 本版仅把检查点工作单元定义与引擎分块几何对齐，尚未将检查点保存/恢复接入 Pass A、Pass A 结算和 Pass B 执行循环；端到端中断续算仍未完成。GainMap 像素校正、全景拼接仍未实现。
- 当前环境只有 Java，没有 Cargo/Rust/Gradle 工具链，未运行单元测试或 Android 构建。


## v66.11.0（工作单元几何单一来源与边界安全）

- Pass A 的区域范围由 `linear_checkpoint::pass_a_work_unit_ranges` 统一生成，堆栈引擎不再重复实现 512 行分块和短尾合并规则。
- Pass B 的条带范围由 `pass_b_work_unit_range` 统一生成，Journal 的条带数量与执行引擎使用同一常量和边界定义。
- Pass B 条带计数改用 64 位中间计算，避免 `height + band_rows - 1` 在接近 `i32::MAX` 时溢出；Pass A 区域末端使用饱和加法。
- 新增工作单元几何测试，覆盖短图、边界高度、尾块合并、完整覆盖、无重叠及接近最大高度的计数边界。
- 本版本没有把检查点接入 Pass A/Pass B 的逐单元事务提交；仍不能宣称进程中断后可从中间区域自动续算。
- Android versionCode=371 / versionName=6.7.1-canonical-work-unit-geometry；Rust crate/Cargo.lock 同步 6.7.1。


## v66.12.0：LAccum 平面类型与阶段生命周期校验

- BandStore 暴露活动平面元素类型查询；generation 保存和恢复两端均核验 15 个 LAccum 槽位的物理类型：ARG/COVERAGE 为 U8，其余（包括固定图案标记）为 F32。
- Pass A 结算成功释放 SUM_R/G/B、SUM_W、SUM_SQ 后立即将对应运行时句柄清为 -1，避免后续检查点序列化已释放的平面 ID。
- Pass B 检查点校验阶段生命周期：拒绝仍引用已释放累积平面的状态，并要求均值、Sigma 和覆盖率平面存在；Complete 检查点要求最终均值与覆盖率平面存在。
- 新增错误平面类型、释放句柄、Pass A 结算平面生命周期和 Pass B 阶段布局回归测试源码。
- Android versionCode=372 / versionName=6.7.2-accumulator-plane-type-validation；Rust crate/Cargo.lock 同步 6.7.2。
- **边界：** Pass A/Pass B 逐工作单元事务仍未接入实际执行循环；尚未完成端到端中断续算。GainMap 像素校正和全景引擎仍未实现。
- 当前环境只有 Java，没有 Cargo/Rust/Gradle 工具链，未运行 Rust 单元测试或 Android 构建。


## v66.13.0：检查点工作单元事务提交接口

- 新增 Pass A / Pass B 工作单元提交 API，使用 journal 副本推进完成位；只有 BandStore 与配准计划 generation 成功写入且 journal 最后提交后，才更新调用方内存状态。
- 提交失败时保持原 journal 不变，避免内存完成游标超前于持久化事务。新增 Pass A 失败原子性测试源码。
- **边界：** 当前 API 尚未接入真实并行累积循环；Pass A/Pass B 的安全逐单元恢复仍未完成。GainMap 像素校正和全景引擎仍未实现。
- Android versionCode=373 / versionName=6.7.3-transactional-unit-commit-api；Rust crate/Cargo.lock 同步 6.7.3。
- 当前环境没有 Cargo/Rust/Gradle 工具链，未运行 Rust 单元测试或 Android 构建。

## v66.14.0：检查点 generation 生命周期与孤立文件回收

- 新 generation 的 journal 原子发布成功后，回收当前 journal 未引用的旧/孤立 `linear-*.bandstore` 与 `linear-*.plans` 文件，避免每次提交都永久累积整份图像快照。
- 仅清理普通文件，保留当前 journal 所引用的文件和所有无关命名文件；清理失败不影响已经提交成功的事务结果。
- 新增提交后回收回归测试源码。
- **边界：** 尚未把提交 API 接入 Pass A/Pass B 实际并行循环，端到端中断续算仍未完成。
- Android versionCode=374 / versionName=6.7.4-checkpoint-generation-retention；Rust crate/Cargo.lock 同步 6.7.4。


## v66.15.0
- 检查点恢复拒绝符号链接和非普通文件；generation 冲突检测覆盖悬空符号链接。


### v66.16.0：任务隔离的检查点恢复安全
- 移除按通用 `linear-*` 前缀执行的 generation 自动清理，避免共享检查点目录时误删其他任务快照；待任务 ID 命名空间贯通后再实现任务级回收。
- 恢复时增加事务日志普通文件检查，拒绝 journal 符号链接。
- 新增事务日志符号链接拒绝与跨任务 generation 保留测试。
- 明确记录：Pass A/Pass B 实际循环、Finalize 事务化以及 JNI 稳定任务身份贯通仍未完成。


### v66.17.0：修复检查点截断测试的可变借用编译错误
- 修复 `rust/src/store.rs` 中 `checkpoint_rejects_truncation_without_leaving_restore_files` 测试：`BandStore::alloc_zeroed` 需要可变借用，将局部变量改为 `let mut store`。
- Android `versionCode=377` / `versionName=6.7.7-checkpoint-test-mutability-fix`；Rust crate 与 Cargo.lock 同步 `6.7.7`。
- 本次针对 v66.16.0 GitHub Actions 日志中的唯一致命 Rust 编译错误进行修复；截图中其余项目为 warning，不作为本次构建失败原因。


### v66.18.0：修复请求指纹规范常量缺失
- 根据 v66.17.0 GitHub Actions 日志，Rust release 编译和 JNI so 生成成功，Android Kotlin 编译因 `TaskRequestStore.kt` 引用未定义的 `FINGERPRINT_SCHEMA` 失败。
- 在 `TaskRequestStore` companion object 定义 `FINGERPRINT_SCHEMA=1`，并说明规范字段/编码布局变化时必须递增；不改变当前指纹参与字段及顺序。
- 新增升级说明。Android versionCode=378 / versionName=6.7.8-fingerprint-schema-constant-fix；Rust crate/Cargo.lock 同步 6.7.8。
- 独立 Kotlin 编译检查通过；完整 Gradle 构建和实机验证仍待 GitHub Actions 与设备确认。


## v66.19.0：源内容指纹
- 为 v2 源内容清单增加独立的规范化 SHA-256 指纹，绑定任务、请求、帧角色/顺序、URI、长度和文件内容摘要。
- 增加内容变化、帧序变化、确定性及 v1 拒绝测试。
- 当前仍是 Android 侧源身份能力，尚未接入 Rust Pass A/Pass B 检查点恢复。
\n## v66.20.0：原生检查点身份桥接\n- Kotlin 将 task ID、request fingerprint、source content fingerprint 与稳定 native checkpoint 目录写入 job spec。\n- Rust 验证身份并原子建立/核对 identity.v1，拒绝身份不一致的目录复用。\n- 当前仅为身份链路，不代表累积数据断点续算已完成。\n

## v66.21.0：Pass A / Pass B 引擎级事务提交与恢复

- 将 Android 任务检查点目录、源内容指纹和请求指纹接入 `LinOptions`，Rust 线性引擎使用 `source:request` 组合指纹绑定计算快照。
- `accumulate_phase` 在对齐计划生成后尝试恢复已提交 bundle；尺寸、帧数、计划和指纹必须一致，否则拒绝复用。检测与配准阶段仍会重跑，避免把未持久化的检测缓存误当作恢复状态。
- Pass A 在检查点模式下按规范区域串行执行。每个区域所有平面写入成功后，才提交新 generation 和完成位；失败时旧 generation 仍是唯一有效提交。
- Pass B 在检查点模式下按规范条带串行执行，采用相同的写完再提交规则。未启用检查点的任务继续使用原有并行路径。
- Pass A 最终化采用可重放边界：最终化期间不发布半成品；若中断，恢复上一个完整 Pass A generation 并重做最终化。完成最终化后才发布 Pass B 或 Complete 状态。
- 每次新 generation 的 journal 原子提交后，仅清理上一个 journal 精确引用的两个文件；不按前缀清理，不碰孤儿文件或其他任务文件，避免逐单元快照造成无限磁盘增长。
- 新增连续 generation 提交后精确回收上一代文件的回归测试。
- 限制：检查点模式下 Pass A / Pass B 使用串行工作单元，以保证快照一致性；检测和配准仍会重新执行。当前环境没有 Rust/Cargo/Gradle 工具链，尚未完成完整编译、Rust 测试或设备验证。

## v67.0：RAW 输入一致性与故障定位强化

- 基于 v66.21 源码基线，DNG 帧源创建时为读取失败提供帧序号与完整路径；整帧、分带读取失败也保留对应输入上下文。
- 对有效 DNG RAW 帧统一检查显示画布尺寸，拒绝不同分辨率 RAW 在同一帧源中继续进入分带去马赛克，防止尺寸不匹配造成越界或错位写入。
- 混合帧源空输入改为明确返回错误；DNG、F16、ARGB 临时帧源的文件打开/读取失败补充路径信息。
- 修正线性检查点模块中过期的“尚未接入 Pass A/Pass B”注释；修正 About 页面过期版本号与断点续算状态描述。
- 新增缺失 DNG 文件、空混合帧源、不同 RAW 画布尺寸回归测试源码。
- Android `versionCode=390` / `versionName=6.9.0-starstack-v67.0`；Rust crate/Cargo.lock 同步 `6.9.0`。
- **未完成项如实保留：** DNG GainMap 像素校正、真正 Drizzle、全景引擎、星轨缺口填补与飞机/卫星精细编辑未在本版伪装成已实现功能，仍需独立算法实现和样本验证。
- 当前容器未安装 Rust/Cargo/Gradle 工具链，本版未完成编译、Rust 测试或 APK/真机验证。
