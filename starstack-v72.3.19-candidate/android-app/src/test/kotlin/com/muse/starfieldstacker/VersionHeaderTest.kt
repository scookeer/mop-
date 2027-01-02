package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class VersionHeaderTest {
    @Test fun headerShowsAppVersionCodeAndMatchingCrate() {
        val lines = VersionHeader.versionLines("6.11.37-starstack-v68.34.0", 443, "6.11.37", "6.11.37")
        assertEquals(
            "应用版本: 6.11.37-starstack-v68.34.0 (versionCode 443)\n" +
                "引擎 crate: sfengine 6.11.37（与构建预期一致）",
            lines
        )
    }

    @Test fun headerFlagsCrateMismatch() {
        val lines = VersionHeader.versionLines("6.11.37-starstack-v68.34.0", 443, "6.11.36", "6.11.37")
        assertTrue(lines.contains("sfengine 6.11.36"))
        assertTrue(lines.contains("与构建预期 6.11.37 不一致"))
    }

    @Test fun headerMarksUnknownCrateWhenEngineSilent() {
        val lines = VersionHeader.versionLines("6.11.37-starstack-v68.34.0", 443, null, "6.11.37")
        assertTrue(lines.contains("引擎 crate: 未知（引擎未返回；构建预期 sfengine 6.11.37）"))
        val blank = VersionHeader.versionLines("x", 1, "  ", null)
        assertTrue(blank.contains("引擎 crate: 未知（引擎未返回）"))
    }

    @Test fun summaryGetsHeaderPrependedOnce() {
        val out = VersionHeader.withVersionHeader("成功对齐 40 张\n", "v", 443, "6.11.37", "6.11.37")
        assertTrue(out.startsWith("应用版本: v (versionCode 443)\n引擎 crate: sfengine 6.11.37"))
        assertTrue(out.endsWith("成功对齐 40 张\n"))
        // 幂等: 已带头不重复前置
        assertEquals(out, VersionHeader.withVersionHeader(out, "v", 443, "6.11.37", "6.11.37"))
        // 空 summary 只剩版本头
        assertTrue(VersionHeader.withVersionHeader("", "v", 443, null, "6.11.37").endsWith("\n"))
    }

    @Test fun parseEngineCrateVersionFromResultText() {
        val result = "engine_crate_version=6.11.37\ndiag_mode=off\nok=1\n"
        assertEquals("6.11.37", VersionHeader.parseEngineCrateVersion(result))
        assertNull(VersionHeader.parseEngineCrateVersion("ok=1\n"))
        assertNull(VersionHeader.parseEngineCrateVersion(null))
        assertNull(VersionHeader.parseEngineCrateVersion("engine_crate_version=\n"))
    }

    @Test fun diagFormatIsNotAppVersion() {
        // 旧标识保留为格式版本, 不得冒充应用版本
        assertEquals("v3.0.7-diag3", VersionHeader.DIAG_FORMAT)
    }
}
