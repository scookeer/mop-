package com.muse.starfieldstacker

/**
 * diag / summary 版本头（纯函数，无 Android 依赖，可主机单测）。
 *
 * 版本单一来源，禁止在此手写版本号：
 * - 应用版本名 / versionCode：build.gradle.kts defaultConfig → BuildConfig
 *   （versionName 中的 crate 段由 gradle 解析 rust/Cargo.toml 拼入）；
 * - 引擎 crate（实际）：引擎 result 的 engine_crate_version 键，
 *   Rust 侧 env!("CARGO_PKG_VERSION")，证明实际加载的 .so 版本；
 * - 引擎 crate（构建预期）：BuildConfig.ENGINE_CRATE_VERSION，
 *   gradle 解析 rust/Cargo.toml 注入。与实际不一致说明 .so 未随源码重编。
 */
object VersionHeader {
    /** 诊断文本格式标识，仅表示 diag 文本格式，不是应用版本。 */
    const val DIAG_FORMAT = "v3.0.7-diag3"

    /** 两行版本头（无尾随换行）。engineCrateVersion 为引擎自报的实际值，可空。 */
    fun versionLines(
        appVersionName: String,
        versionCode: Int,
        engineCrateVersion: String?,
        expectedCrateVersion: String?
    ): String {
        val actual = engineCrateVersion?.trim()?.takeIf { it.isNotEmpty() }
        val expected = expectedCrateVersion?.trim()?.takeIf { it.isNotEmpty() }
        val crateLine = when {
            actual != null && expected != null && actual == expected ->
                "引擎 crate: sfengine $actual（与构建预期一致）"
            actual != null && expected != null ->
                "引擎 crate: sfengine $actual（⚠ 与构建预期 $expected 不一致，.so 可能未随源码重编）"
            actual != null ->
                "引擎 crate: sfengine $actual"
            expected != null ->
                "引擎 crate: 未知（引擎未返回；构建预期 sfengine $expected）"
            else ->
                "引擎 crate: 未知（引擎未返回）"
        }
        return "应用版本: $appVersionName (versionCode $versionCode)\n$crateLine"
    }

    /** 给 summary 前置版本头；已带版本头时原样返回，防重复前置。 */
    fun withVersionHeader(
        summary: String,
        appVersionName: String,
        versionCode: Int,
        engineCrateVersion: String?,
        expectedCrateVersion: String?
    ): String {
        if (summary.startsWith("应用版本: ")) return summary
        val header = versionLines(appVersionName, versionCode, engineCrateVersion, expectedCrateVersion)
        return if (summary.isEmpty()) header + "\n" else header + "\n" + summary
    }

    /** 从引擎 result 全文（key=value 逐行）提取 engine_crate_version，无则 null。 */
    fun parseEngineCrateVersion(resultText: String?): String? {
        if (resultText.isNullOrEmpty()) return null
        for (line in resultText.lineSequence()) {
            if (line.startsWith("engine_crate_version=")) {
                return line.substringAfter('=').trim().takeIf { it.isNotEmpty() }
            }
        }
        return null
    }
}
