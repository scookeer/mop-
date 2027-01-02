# StarStack Java → Kotlin + Rust 迁移记录

## 本轮目标：迁移基础工程，不改动图像算法

- 保留 `rust/` 目录、Cargo crate 名称 `sfengine`、JNI 导出入口和 spec/result 文件协议。
- 新建标准 Android Gradle 工程 `android-app/`，启用 Kotlin、Compose、Lifecycle、Coroutines。
- 原有 Java 文件整体迁入 `android-app/src/main/java/`，先作为兼容基线，不做批量自动翻译。
- 新增 Kotlin 迁移边界说明类；后续按服务层、任务层、UI 层逐步替换 Java。
- Gradle `preBuild` 调用 `scripts/build_rust_android.sh`，单独编译现有 Rust `arm64-v8a` 动态库，并将其放入 APK。
- Manifest、applicationId、minSdk、targetSdk、versionCode 与原版保持兼容；版本名称仅标记迁移基础版。

## 分阶段实施

1. **基础工程（已完成源码搭建）**：Gradle + Kotlin 工程骨架；Rust JNI 动态库构建接入。
2. **服务层迁移（源码迁移已完成首批）**：`CrashLog`、`DiagDump`、`StackService` 已迁移为 Kotlin，并保留 Java 静态调用兼容入口；仍需在 Android 构建环境验证。
3. **任务层迁移**：抽离 `MainActivity` 中的任务调度、内存预算、进度和状态管理，使用 Kotlin Coroutines / ViewModel。
4. **界面迁移**：分屏替换为 Compose，不一次性重写全部界面。
5. **JNI 门面迁移**：已将 `NativeEngine` 包装层迁移为 Kotlin；继续保持 JNI 符号、参数协议、回调行为不变，并在 Android 真机构建中验证。
7. **Android Provider 迁移**：`DiagFileProvider` 已迁移为 Kotlin，Manifest 类名与 URI 静态入口保持兼容。
8. **验收**：对比旧版与迁移版的自检、导入、普通堆栈、星轨、RAW/DNG、保存、诊断日志及中断恢复。

## 当前限制

此工作环境没有 Android SDK/NDK、Gradle 安装和 Rust/Cargo 工具链，因此目前只能完成源码迁移与静态检查，不能宣称 Gradle/Kotlin/Java 构建、Rust 编译、APK 签名或真机测试已通过。需要在具备 JDK 17、Android SDK 35、Android NDK、Gradle 及 Rust `aarch64-linux-android` target 的机器上执行构建验证。
