# 星野堆栈 v3.1.7 源码首轮审查记录

## 本轮范围

已解压并静态检查 `rust/` 与 `seq-rust/`。项目结构为 Java Android Activity/Service 外壳 + Rust `cdylib` 图像引擎 + 手工 aapt2/javac/d8/APK 打包流程；当前源码包没有 Gradle 工程。

## 已完成的修改

1. **JNI 局部引用释放**：进度回调每次 `NewStringUTF` 产生的 `jstring` 现在在回调后立即 `DeleteLocalRef`；回调方法查找产生的 `jclass` 也会释放。原实现把这些引用留到整个 native 调用返回时才统一回收，长任务/频繁回调时存在局部引用表逐步膨胀的风险。
2. **版本号统一**：Manifest 是 `3.1.7`，但主界面 About 文本和版本获取失败时的兜底值仍显示 `3.0.7-diag3`，Rust crate 元数据仍是 `3.0.0`。已统一到 `3.1.7`。
3. **新增可配置构建脚本**：新增 `seq-rust/build_portable.sh`，不再依赖原 `build.sh` 中写死的 `$HOME/workspace/stacker/...` 路径；从相邻 `../rust` 读取引擎，允许通过 SDK/NDK/JDK 环境变量配置，并为 arm64 原生库加入 16 KB ELF 最大页对齐参数，APK 内 `.so` 以未压缩方式打包并用 `zipalign -P 16` 对齐。

## 首轮发现

### 高优先级

- **RAW 大图的内存预算尚未形成闭环**：Java 线性 RAW 路径以 DNG 实际尺寸进入 Rust；`MAX_DIM=3000` 只用于 8-bit 预览路径，不限制 RAW 线性路径。Java 当前 `w*h*64` 估算用于检查缓存磁盘空间，不是 RAM 检查。Rust 检测段自动最多 6 个 worker，每个 worker 会持有整帧解码数据；此外固定图样统计和累积路径还存在多组与像素数成比例的缓冲区。16 GB 物理内存并不等于应用进程可用堆内存，24MP/更高分辨率 RAW 多帧仍需真机压力测试和应用内存预算保护。
- **原始构建脚本不可直接复现**：`build.sh` 把 JDK、SDK、NDK、Rust 工程、签名文件和 APK 输出路径全部写死在 `$HOME/workspace/stacker`，而这些目录不在源码压缩包中。新脚本改善了路径和 16 KB 对齐，但仍需在具备 Android SDK/NDK 与 Rust Android target 的 Linux 构建机上实测。
- **没有发现 Rust 单元测试入口**：`rust/src` 中未检出 `#[test]` / `#[cfg(test)]`。项目有自检模块与参考 JSON，但这不等同于 Cargo 自动化测试。算法正确性仍需样片基准集验证。

### 中优先级

- **构建产物尚未验证**：当前执行环境没有 `rustc`、`cargo`、Android SDK/NDK、`android.jar`、`aapt2` 或 `adb`，因此本轮无法真实编译 Rust、编译 Java、签名 APK 或安装到小米 17。新脚本只通过 `bash -n` shell 语法检查，不能视为 APK 构建成功。
- **真机验证仍缺失**：需要在目标机验证 DNG/JPEG 混合输入、超大 RAW、长时间任务息屏、通知权限、后台限制、保存/分享、异常退出后缓存清理，以及 16 KB 页设备加载 `.so`。
- **当前只提供 arm64-v8a**：这与现代小米手机架构相符，但不覆盖 32 位或 x86 模拟器。

## 本轮检查结果

- 原始 ZIP 完整性：通过 `unzip -t`。
- 新构建脚本 shell 语法：通过 `bash -n`。
- Rust / Android 编译与自动化测试：未执行，原因是当前环境缺少工具链。
- APK：本轮没有生成，不能声称已可安装或已在小米 17 验证。

## 下一阶段建议

1. 先在有 Android SDK/NDK 和 Rust Android target 的构建机上执行 `seq-rust/build_portable.sh`，修复真实编译错误。
2. 增加基于 `ActivityManager.getLargeMemoryClass()`、输入像素数和 worker 数的内存预算策略；先做明确的安全上限/降并发，再考虑 RAW 降采样或分辨率档位，不能把“16GB RAM”直接当成应用可用内存。
3. 建立小型合成图测试集与真实 DNG/JPEG 回归集，覆盖星点检测、旋转/平移对齐、纯天空、地景蒙版、星轨、导出与异常输入。
4. 在小米 17 真机采集峰值 PSS、耗时、温度、线程数、缓存占用和结果图，依据数据调参。


## 第二轮修改（内存预算与并行调度）

1. **Java → Rust worker 参数打通**：`NativeEngine.Options` 新增 `threads` / `threadsDecode`，并在 stack spec 中序列化为 Rust 已支持的 `threads=` / `threads_decode=`。未设置时仍保留 Rust 原有自动策略。
2. **RAW 任务动态限并发**：RAW 尺寸探测完成后，使用 Android `ActivityManager.MemoryInfo` 获取系统可用/总内存，计算保守 worker 上限；累积类 worker 上限最多 4，解码/检测最多 6。按 12 bytes/pixel 估算单 worker 预算，至少保留 768 MiB 或总内存的 1/8 给系统，并将 worker 池预算限制在 1 GiB。若内存信息读取失败则退化为单 worker。
3. **不牺牲 RAW 画质**：本轮仅限制并行度，不做 RAW 降采样、不裁切、不更改堆栈权重或星点算法。分辨率与图像数据保持原样。

### 本轮验证边界

- 静态检查确认 Java spec 写出的键名与 Rust `job.rs` 读取的 `threads` / `threads_decode` 完全一致。
- 当前环境没有 `javac`、Android SDK/NDK、Rust/Cargo，无法完成编译和真机压力测试；本轮修改仍属于待工具链验证的源码变更。


## v54.0 变更审查

- 流星工作流获得独立引擎模式编号 `3`；既有模式编号保持不变。
- Rust 分发入口对 `MODE_METEOR` 克隆选项并强制 `meteor=true`，避免修改调用方状态，同时确保现有 meteor 分析/保护/融合阶段被启用。
- 该变更复用原天空配准实现，不改变通用天空模式及星轨模式路径。
- 编译与测试需在具有 Rust/Android 工具链的 CI 中验证。


## v55.0 复核补充

- 发现并修复：8 位回退引擎 `engine8::stack` 原先只显式识别星轨和纯天空，专属流星模式会落入默认地景分支；现已将流星模式映射至天空对齐并强制保留融合。
- 发现并修复：`PhotographyModeTest` 对 `fromPersisted` 的调用多传一个布尔参数，与生产代码签名不匹配。
- 未执行编译器验证；以上仍需 CI 编译与设备验收。


## v56.0 变更审阅

弱流星融合的连通域筛选新增协方差主轴比门槛（2.0）。该指标不依赖图像坐标轴方向，能区分紧凑团块与细长结构；但对大幅弯曲、断裂或较宽的流星轨迹可能更严格。新增纯数学测试覆盖横向、斜向细线与紧凑团块。由于当前环境缺少 Rust/Android 构建工具，本报告不代表编译或真机通过。建议先由 GitHub Actions 执行 Rust 与 Android 构建，再用真实流星/弱流星样片检查保留率。


## v57–v62 单包集成复核

- v57 蒙版边界防护已加入 `rust/src/skymask.rs`，并增加 3 项测试。
- v58/v59：全景工作流仍为 unavailable，尚无独立 panorama matcher/canvas/blender/export pipeline。
- v60：`TaskRequestStore` 持久化任务请求，不持久化 native accumulator/checkpoint；只能从源文件重启。
- v61：`dng::parse_opcode_list` 解析 GainMap 摘要，`lens_note` 明确仅报告；未执行实际校正。
- v62：没有目标机性能基准，不调整画质相关并发/滤镜参数，避免无数据调参。
- 本复核为源码静态审查，不代表 Rust/Android 编译通过。
\n\n## v63.0 检查点存储层补充\n\n新增 `BandStore` 检查点快照 API，支持流式保存/恢复、输入指纹校验、元数据边界/重叠检查和 FNV-1a 完整性校验。尚未接入 `linear::stack` 的帧级状态机，故不等同于完整断点续算。当前执行环境缺少 Rust/Gradle 工具链，需由 GitHub Actions 编译验证。\n\n\n## v64.0 增量审查\n\n- 检查点发布在同目录临时文件完成写入与 `sync_all` 后再 rename；新增父目录同步 best-effort。\n- 增加截断检查点拒绝恢复的回归测试，并检查失败恢复临时文件清理。\n- 风险/边界：检查点仍未接入 `stack_aligned_inner` 累加循环，尚不能恢复完整图像任务状态。\n- 本轮仅完成静态检查，未运行 Rust/Android 编译和测试。\n

## v65.0 请求身份指纹基础

- `TaskRequestStore` 新增 SHA-256 计算请求指纹，覆盖输入 URI 列表、校准帧 URI、图像格式、排序后的处理参数、排除圆及宽高比。
- 指纹不包含任务编号和创建时间，使同一计算请求可跨任务编号稳定比较。
- `StackViewModel` 在请求快照持久化后记录指纹前 16 位，便于诊断追踪。
- 新增单测覆盖参数 Map 顺序稳定性及输入/参数变更敏感性。
- **边界**：当前指纹仅覆盖请求描述，不读取 URI 背后的照片内容；native `BandStore` 检查点仍未接入帧累积恢复状态机，因此 v65.0 不宣称真正断点续算。
- 当前环境未执行完整 Android Gradle 构建或 Cargo 测试，需由 GitHub Actions 验证。
