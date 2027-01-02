plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

// 版本单一来源: crate 版只写在 rust/Cargo.toml [package] version（文件内首个
// 行首 version=），此处解析后拼入 versionName 并注入
// BuildConfig.ENGINE_CRATE_VERSION（构建预期值，与引擎自报的实际值对账）。
// app 版与 versionCode 只在此处维护，发版时同步 bump；diag/summary 版本头
// 读 BuildConfig，不再手写版本号。解析失败直接让构建报错，不静默漂移。
val crateVersion = Regex("""(?m)^version\s*=\s*"([^"]+)"""")
    .find(rootProject.file("rust/Cargo.toml").readText())?.groupValues?.get(1)
    ?: error("rust/Cargo.toml 未找到 [package] version")
val appVersion = "72.3.20"

android {
    namespace = "com.muse.starfieldstacker"
    compileSdk = 35
    // 可复现构建: 用 -PndkVersion=<已安装的 NDK 版本> 固定 NDK (不传则沿用 AGP 默认)
    (project.findProperty("ndkVersion") as String?)?.let { ndkVersion = it }

    defaultConfig {
        applicationId = "com.muse.starfieldstacker"
        minSdk = 26
        targetSdk = 34 // Keep current platform behavior during the migration.
        versionCode = 474
        versionName = "$crateVersion-starstack-v$appVersion"
        buildConfigField("String", "ENGINE_CRATE_VERSION", "\"$crateVersion\"")
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        // 引擎 native 仅 arm64 构建; 限定 ABI 防 ORT AAR 四 ABI
        // .so 全量入包 (实测 AAR 59,335,382B, arm64 .so
        // 未压缩 36,429,976B)。代价: x86 模拟器不可装。
        ndk { abiFilters += "arm64-v8a" }
    }

    buildFeatures { compose = true; buildConfig = true }

    // 发布签名: 仅当环境变量齐全时启用, 密钥不进仓库。缺省时 release 包改用 debug 密钥签名（仅供自测安装；未签名的 APK 会被系统安装器拒绝，报 packageInfo is null）。
    val ksPath = System.getenv("STARSTACK_KEYSTORE")
    val ksPass = System.getenv("STARSTACK_KEYSTORE_PASSWORD")
    val ksAlias = System.getenv("STARSTACK_KEY_ALIAS")
    val ksKeyPass = System.getenv("STARSTACK_KEY_PASSWORD")
    val hasSigning = !ksPath.isNullOrBlank() && !ksPass.isNullOrBlank() &&
        !ksAlias.isNullOrBlank() && !ksKeyPass.isNullOrBlank()
    signingConfigs {
        // v72.3.1 固定 debug 签名: keystore 随源码入仓 (debug 密钥公开
        // 无安全问题, 口令为 Android 惯例 android/androiddebugkey)。
        // 此前 CI 每版临时生成 debug 密钥, 签名各异无法覆盖升级,
        // 用户须卸载丢设置。固定后后续版本可覆盖升级; 本版与
        // v72.3.0 签名仍不同, 升级需卸载一次, 之后稳定。正式发布
        // 签名仍走环境变量 release 配置, 不受影响。
        getByName("debug") {
            // CI 急修: keystore 不在源码包内时 (候选包凭据排除)
            // 不指向缺失文件, 否则 packageDebug 因 signing config
            // 文件不存在失败; 文件在仓时保持固定 debug 签名不变,
            // 缺失时回退 AGP 默认 debug 签名 (签名连续性以仓内
            // keystore 为准, 此回退仅保构建不挂)。
            val debugKs = file("starstack-debug.keystore")
            if (debugKs.exists()) {
                storeFile = debugKs
                storePassword = "android"
                keyAlias = "androiddebugkey"
                keyPassword = "android"
            }
        }
        if (hasSigning) {
            create("release") {
                storeFile = file(ksPath!!)
                storePassword = ksPass
                keyAlias = ksAlias
                keyPassword = ksKeyPass
            }
        }
    }

    buildTypes {
        release {
            // R8 默认关闭: 在真机验证 keep 规则前不改变现有发布行为。
            // 开启方式: gradle -PenableR8=true assembleRelease (规则见 proguard-rules.pro)。
            isMinifyEnabled = project.hasProperty("enableR8")
            isShrinkResources = false
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            signingConfig = signingConfigs.getByName(if (hasSigning) "release" else "debug")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }


    sourceSets["main"].jniLibs.srcDir(layout.buildDirectory.dir("generated/jniLibs"))
    // AI 二期化 (合并列车副本): ORT 运行时与 AI asset 不入包。
    // OrtAiRuntime.kt / OrtDenoiseWireTest.kt 已移出 sourceSet
    // 至 android-app/branch-retained/ (分支保留, 不参与编译;
    // 不再依赖 java.exclude 对 kotlin 目录的排除语义, 该语义
    // 在 CI 上不可靠时未解析 ai.onnxruntime 引用直接挂
    // compileDebugKotlin)。回滚=移回原路径+恢复 ORT 依赖。
    // assets/ai/** 同步排除打包。
    sourceSets["main"].assets.exclude("ai/**")

    packaging {
        jniLibs { useLegacyPackaging = true }
    }
}

dependencies {
    implementation("androidx.activity:activity:1.9.3")
    implementation("androidx.activity:activity-compose:1.9.3")
    implementation(platform("androidx.compose:compose-bom:2024.12.01"))
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-tooling-preview")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.foundation:foundation")
    implementation("androidx.compose.runtime:runtime")
    debugImplementation("androidx.compose.ui:ui-tooling")
    implementation("androidx.lifecycle:lifecycle-viewmodel-ktx:2.8.7")
    // AI 链标准 ORT 运行时 (实验默认关): AAR 1.32.0 已落盘
    // 实测 59,335,382B 四 ABI sha256 8e8dbb41..ad628,
    // abiFilters 只取 arm64; asset 二进制不入 patch, 按
    // assets/ai/denoise_fp16.onnx 路径/哈希落位 (NOTICE/
    // provenance 同目录)。AAR manifest 带 INTERNET+
    // telemetry provider, 已在 AndroidManifest merger 移除,
    // 不恢复联网权限。denoise license 缺失仍为分发硬门;
    // custom build 为后续体积档。
    // AI 二期化: ORT 依赖已移除 (原 1.32.0, arm64 .so deflate
    // 13,775,513B); 二期可选包连运行时一起下发时恢复此行。
    // implementation("com.microsoft.onnxruntime:onnxruntime-android:1.32.0")

    testImplementation("junit:junit:4.13.2")
}

// Build the existing Rust engine as a separate native artifact. The Java JNI
// facade remains unchanged in this migration foundation.
val buildRustArm64 by tasks.registering(Exec::class) {
    val rustDir = rootProject.file("rust")
    val outputDir = layout.buildDirectory.dir("generated/jniLibs/arm64-v8a").get().asFile
    val ndkDir = android.ndkDirectory
    inputs.dir(rustDir.resolve("src"))
    inputs.dir(rustDir.resolve("native"))
    inputs.file(rustDir.resolve("Cargo.toml"))
    inputs.file(rustDir.resolve("build.rs"))
    inputs.dir(rootProject.file("third_party/libraw"))
    inputs.file(rootProject.file("scripts/build_rust_android.sh"))
    inputs.file(rootProject.file("scripts/build_sfraw_android.sh"))
    outputs.file(outputDir.resolve("libsfengine.so"))
    outputs.file(outputDir.resolve("libsfraw.so"))
    doFirst { outputDir.mkdirs() }
    commandLine(
        "bash",
        rootProject.file("scripts/build_rust_android.sh").absolutePath,
        rustDir.absolutePath,
        ndkDir.absolutePath,
        outputDir.absolutePath
    )
}

tasks.named("preBuild").configure { dependsOn(buildRustArm64) }
// v68.22: AI skyseg (libskyseg_ncnn.so) 纳入默认构建。此前须手动跑
// scripts/build_skyseg_ncnn_android.sh, 默认包不含 .so, AI 静默回退 DP。
// 现在与 Rust 引擎一样挂 preBuild, assembleDebug/Release 自动产出并
// 打进 generated/jniLibs。脚本首次运行下载 ncnn 20241226 android 包
// 到 third_party/ncnn-android-cache (需网络), 之后复用缓存。
// 可用 -PskipSkyseg=true 跳过 (无网络/纯 DP 包), 跳过时 AI 回退 DP。
val buildSkysegArm64 by tasks.registering(Exec::class) {
    val outputDir = layout.buildDirectory.dir("generated/jniLibs/arm64-v8a").get().asFile
    val ndkDir = android.ndkDirectory
    inputs.dir(layout.projectDirectory.dir("src/main/cpp"))
    inputs.file(rootProject.file("scripts/build_skyseg_ncnn_android.sh"))
    outputs.file(outputDir.resolve("libskyseg_ncnn.so"))
    onlyIf { !project.hasProperty("skipSkyseg") }
    doFirst { outputDir.mkdirs() }
    commandLine(
        "bash",
        rootProject.file("scripts/build_skyseg_ncnn_android.sh").absolutePath,
        ndkDir.absolutePath,
        outputDir.absolutePath
    )
}

tasks.named("preBuild").configure { dependsOn(buildSkysegArm64) }
