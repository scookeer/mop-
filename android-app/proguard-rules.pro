# Rust 引擎经 JNI 按名字回调/导出, 这些符号一旦被 R8 改名或裁剪就会运行时崩溃。
# 开启 R8 (-PenableR8=true) 前后都必须在真机跑一次完整堆栈 + 取消 + 诊断分享。

# native 方法 (Java_com_muse_starfieldstacker_NativeEngine_runJob 等) 与其所在类
-keepclasseswithmembernames class * { native <methods>; }
-keep class com.muse.starfieldstacker.NativeEngine { *; }
# Rust 侧通过 GetMethodID("onProgress", "(IILjava/lang/String;)Z") 回调
-keep class com.muse.starfieldstacker.NativeEngine$ProgressCallback { *; }
-keep class com.muse.starfieldstacker.NativeEngine$* { *; }
# ORT Java API 经 JNI 回调 native, R8 开启时保留 (真机验)
-keep class ai.onnxruntime.** { *; }
# 清单里按类名引用的组件
-keep class com.muse.starfieldstacker.StackService { *; }
-keep class com.muse.starfieldstacker.DiagFileProvider { *; }
-keep class com.muse.starfieldstacker.MainActivity { *; }
