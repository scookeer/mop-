星野堆栈 全 Kotlin 线 —— v34 对应源码包
================================================


本包 = 用户 FINAL 原样源码（astro_review）
+ v320-source-fixes.patch
+ v320-threadfix.patch
+ AndroidManifest.xml 补一行 <uses-sdk>
除以上三项外，与 FINAL 原样逐文件一致，未做任何其他改动。


本包源码即真机在用成品 starfield-v320-sdkfix.apk 的对应源码：
- 成品 versionCode 34 / versionName 3.2.0-kotlin-full-sdkfix；
- Kotlin 侧 11 个.kt 与 v31/v34 打包副本（build-fix3 ktsrc）逐文件一致；
- Rust 侧 lib.rs 含 abort.store 参数顺序的已修复版，与打包编译.so 的副本一致；
-.so 在历次打包中逐字节未变，引擎数值与 Java 版 v3.1.7 等值（66 帧产物 PNG md5 相同）。


本工程 android-app/build.gradle.kts 中仍为 FINAL 原样的
versionCode = 26 / versionName = "3.2.0-kotlin-full"，未回写。
成品的 34 与 -sdkfix 后缀是手工打包时在打包清单上设定的，不在工程配置里。


清单中新增的一行：
<uses-sdk android:minSdkVersion="26" android:targetSdkVersion="34" />
这是 v34 相对 v31 的唯一额外改动，也是「点击选项不显形、滚动才刷新」
卡顿的根因修复：此前手工打包的清单缺此行，系统按 targetSdk 未声明的
远古应用套用兼容出帧策略，单帧被攒住不呈现。
在 Gradle 工程中，此行与 build.gradle.kts 里既有的 minSdk = 26 /
targetSdk = 34 声明并存无冲突（合并时以 build.gradle 为准）；
但手工打包（绕过 Gradle 清单合并）时则必需，缺之即复现上述卡顿。
