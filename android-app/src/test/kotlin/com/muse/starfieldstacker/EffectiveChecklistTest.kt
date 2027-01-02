package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** 静默失效防线: 对账判定、危险参数、pack/video 三件套。 */
class EffectiveChecklistTest {

    private fun baseSpec() = mutableMapOf(
        "spcc_requested" to "0", "hdr" to "0", "calib_cfa" to "0",
        "calib_cfa_requested" to "0", "drizzle_scale" to "0.0",
        "meteor" to "1", "tiff_domain" to "auto", "reject_winsor" to "0",
        "trail_growth" to "0"
    )

    private fun baseResult() = mutableMapOf(
        "spcc_requested" to "0", "spcc_effective" to "0", "spcc_reason" to "",
        "hdr_requested" to "0", "hdr_effective" to "0", "hdr_reason" to "",
        "hdr_gain_min" to "1.0000", "hdr_gain_max" to "1.0000",
        "calib_effective" to "none", "calib_dark_frames" to "0",
        "calib_bias_frames" to "0", "calib_flat_frames" to "0",
        "calib_warning_count" to "0",
        "detect_path" to "gamma-proxy", "detect_requested" to "1",
        "detect_effective" to "1", "detect_stars_min" to "10", "detect_stars_max" to "20",
        "drizzle_requested" to "0", "drizzle_effective" to "0", "drizzle_reason" to "",
        "drizzle_scale" to "0.00", "drizzle_pixfrac" to "0.70",
        "meteor_requested" to "1", "meteor_effective" to "120", "meteor_reason" to "",
        "meteor_enhance_requested" to "0", "meteor_enhance_effective" to "0",
        "meteor_enhance_reason" to "", "meteor_enhance_planned" to "0",
        "meteor_enhance_applied_px" to "0",
        "meteor_changed" to "100", "weak_changed" to "20", "meteor_output_px" to "120", "weak_kept" to "3",
        "tiff_domain_requested" to "auto", "tiff_domain_effective" to "not_applicable",
        "tiff_domain_rule" to "not_tiff_input",
        "reject_effective" to "legacy", "reject_kept" to "100", "reject_rejected" to "5",
        "norm_bg_effective" to "1",
        "meteor_video_trails" to "4", "meteor_video_craft_excluded" to "1",
        "meteor_video_head_known" to "3", "growth_frames" to "0"
    )

    private fun entry(entries: List<EffectiveChecklist.Entry>, feature: String) =
        entries.first { it.feature == feature }

    @Test fun allOffTriplesComplete() {
        val entries = EffectiveChecklist.build(baseSpec(), baseResult())
        assertEquals(17, entries.size) // +流星加强一条 (批6); 彗星仅 job=comet 出条目 // +缩星/AI降噪两条 (批A) +深空档调性 tone_deepsky 一条 (deepsky-diag) +S1超峰实验一条 (s1-exceed, ncnn供给)
        assertEquals(1, entries.count { it.feature == "tone_deepsky" })
        entries.forEach {
            assertTrue(it.requested.isNotEmpty())
            assertTrue(it.effective.isNotEmpty())
            if (it.notEffective) assertTrue(it.reason.isNotEmpty())
        }
        assertEquals(0, EffectiveChecklist.notEffectiveCount(entries))
    }

    @Test fun spccNoCatalogAndNotSolved() {
        val spec = baseSpec().apply { this["spcc_requested"] = "1" }
        val noCat = baseResult().apply {
            this["spcc_requested"] = "1"; this["spcc_reason"] = "catalog_unavailable"
        }
        val e1 = entry(EffectiveChecklist.build(spec, noCat), "spcc")
        assertTrue(e1.notEffective); assertEquals("catalog_unavailable", e1.reason)
        val notSolved = baseResult().apply {
            this["spcc_requested"] = "1"; this["spcc_reason"] = "solve_failed"
        }
        val e2 = entry(EffectiveChecklist.build(spec, notSolved), "spcc")
        assertTrue(e2.notEffective); assertEquals("solve_failed", e2.reason)
        val ok = baseResult().apply {
            this["spcc_requested"] = "1"; this["spcc_effective"] = "1"
            this["spcc_label"] = "gaia-bprp-regression"
        }
        assertFalse(entry(EffectiveChecklist.build(spec, ok), "spcc").notEffective)
    }

    @Test fun hdrNoBracket() {
        val spec = baseSpec().apply { this["hdr"] = "1" }
        val res = baseResult().apply {
            this["hdr_requested"] = "1"; this["hdr_reason"] = "no_bracket"
        }
        val e = entry(EffectiveChecklist.build(spec, res), "hdr")
        assertTrue(e.notEffective); assertEquals("no_bracket", e.reason)
    }

    @Test fun calibNoFramesAndWithFrames() {
        val spec = baseSpec().apply { this["calib_cfa_requested"] = "1" }
        val e = entry(EffectiveChecklist.build(spec, baseResult()), "calib")
        assertTrue(e.notEffective); assertEquals("no_frames", e.reason)
        val res = baseResult().apply {
            this["calib_effective"] = "cfa"; this["calib_dark_frames"] = "10"
        }
        val spec2 = baseSpec().apply {
            this["calib_cfa_requested"] = "1"; this["calib_cfa"] = "1"
        }
        assertFalse(entry(EffectiveChecklist.build(spec2, res), "calib").notEffective)
    }

    @Test fun drizzleConflictAndEffective() {
        val spec = baseSpec().apply { this["drizzle_scale"] = "2.0" }
        val conflict = baseResult().apply {
            this["drizzle_requested"] = "1"; this["drizzle_reason"] = "conflict_hdr"
        }
        val e = entry(EffectiveChecklist.build(spec, conflict), "drizzle")
        assertTrue(e.notEffective); assertEquals("conflict_hdr", e.reason)
        val ok = baseResult().apply {
            this["drizzle_requested"] = "1"; this["drizzle_effective"] = "1"
            this["drizzle_scale"] = "2.00"
        }
        assertFalse(entry(EffectiveChecklist.build(spec, ok), "drizzle").notEffective)
    }

    @Test fun missingEngineKeyIsVersionMismatch() {
        val res = baseResult().apply { remove("spcc_effective"); remove("drizzle_effective") }
        val entries = EffectiveChecklist.build(baseSpec(), res)
        assertEquals("engine_version_mismatch", entry(entries, "spcc").reason)
        assertEquals("?", entry(entries, "drizzle").effective)
    }

    @Test fun normBgEngineDefaultDisclosed() {
        val e = entry(EffectiveChecklist.build(baseSpec(), baseResult()), "norm_bg")
        assertEquals("0", e.requested); assertEquals("1", e.effective)
        assertEquals("engine_default_always_on", e.reason)
    }

    @Test fun packFormatReconcile() {
        assertFalse(EffectiveChecklist.packEntry(FMT_TIFF, "tif", true).notEffective)
        assertFalse(EffectiveChecklist.packEntry(FMT_FITS, "fits", true, true).notEffective)
        // 批9: FITS 只有 lin16 时实际 fits16, 不得冒充 fits32
        val fits16 = EffectiveChecklist.packEntry(FMT_FITS, "fits", true, false)
        assertEquals("fits16", fits16.effective)
        assertEquals("missing_lin32", fits16.reason)
        // 批9: TIFF 只有浮点平面时 effective 带粒度, 文案明示非线性
        val tiffFloat = EffectiveChecklist.packEntry(FMT_TIFF, "tif", false, false, true)
        assertEquals("tiff16_float", tiffFloat.effective)
        assertEquals("float_planes", tiffFloat.reason)
        assertFalse(EffectiveChecklist.packEntry(FMT_PNG, "png", false).notEffective)
        val degraded = EffectiveChecklist.packEntry(FMT_FITS, "png", false)
        assertTrue(degraded.notEffective); assertEquals("no_linear_planes", degraded.reason)
        // PNG16 有 lin16 真 16 位; 无 lin16 实际 PNG8, effective 如实降级
        val png16Ok = EffectiveChecklist.packEntry(FMT_PNG16, "png", true)
        assertFalse(png16Ok.notEffective); assertEquals("png16", png16Ok.effective)
        assertEquals("", png16Ok.reason)
        val png16Down = EffectiveChecklist.packEntry(FMT_PNG16, "png", false)
        assertTrue(png16Down.notEffective); assertEquals("png16", png16Down.requested)
        assertEquals("png", png16Down.effective)
        assertEquals("missing_lin16", png16Down.reason)
        assertTrue(EffectiveChecklist.reasonLabel("missing_lin16").contains("PNG 8 位"))
        val failed = EffectiveChecklist.packEntry(FMT_TIFF, "", true)
        assertTrue(failed.notEffective); assertEquals("export_failed", failed.reason)
    }

    @Test fun exportPlanDowngradeLabels() {
        // 批9: 保存/分享共用计划, 降级文案必须明示, 不静默
        val fitsDown = EffectiveChecklist.exportPlan(FMT_FITS, false, false, false)
        assertEquals(FMT_PNG, fitsDown.writeFmt); assertEquals("png", fitsDown.effective)
        assertEquals("no_linear_planes", fitsDown.reason)
        assertTrue(fitsDown.label.contains("FITS 已降级"))
        val fits32 = EffectiveChecklist.exportPlan(FMT_FITS, true, true, false)
        assertEquals("fits32", fits32.effective); assertEquals("", fits32.reason)
        val tiffNone = EffectiveChecklist.exportPlan(FMT_TIFF, false, false, false)
        assertEquals("0", tiffNone.effective)
        assertEquals("no_linear_planes", tiffNone.reason)
        val png16Down = EffectiveChecklist.exportPlan(FMT_PNG16, false, false, false)
        assertTrue(png16Down.label.contains("已降级"))
    }

    @Test fun videoEntryTriples() {
        val ok = EffectiveChecklist.videoEntry(true, true, "", "trails=4")
        assertEquals("1", ok.effective); assertEquals("", ok.reason)
        val bad = EffectiveChecklist.videoEntry(false, false, "insufficient_frames", "")
        assertTrue(bad.notEffective); assertEquals("insufficient_frames", bad.reason)
    }

    @Test fun dangerItemsRedYellowAndReset() {
        val dangerous = StarStackParameterState()
            .withBoolean("bias_subtract", false)
            .withBoolean("dark_subtract", true)
            .withBoolean("reject_winsor", true)
            .withBoolean("purity", false)
            .withChoice("drizzle", 2).withChoice("drizzle_pixfrac", 4)
            .withChoice("gradient_level", 2).withChoice("tiff_domain", 1)
            .withChoice("format", FMT_FITS)
        val items = EffectiveChecklist.dangerItems(dangerous, 0, 0, 0, 0f, true)
        val labels = items.joinToString { it.label }
        assertTrue(labels.contains("主偏置")); assertTrue(labels.contains("CFA"))
        assertTrue(labels.contains("主暗场")); assertTrue(labels.contains("drizzle"))
        assertTrue(labels.contains("手动蒙版权重")); assertTrue(labels.contains("Winsorized"))
        assertTrue(items.any { it.level == "red" } && items.any { it.level == "yellow" })
        // 默认状态 + 有校准帧 + 无蒙版: 无危险项 (calib_cfa 默认开但有帧)
        assertTrue(EffectiveChecklist.dangerItems(
            StarStackParameterState(), 10, 10, 10, null, false).isEmpty())
        // 一键恢复默认后危险项清零 (有帧口径)
        val reset = EffectiveChecklist.resetDefaults(dangerous)
        assertEquals(StarStackParameterState.defaultOptions, reset.options)
        assertEquals(StarStackParameterState.defaultChoices, reset.choices)
        assertTrue(EffectiveChecklist.dangerItems(reset, 10, 10, 10, null, false).isEmpty())
        // 批8: gradient 强档只在档位真施加时警告
        val gradStrong = StarStackParameterState().withChoice("gradient_level", 2)
        assertFalse(EffectiveChecklist.dangerItems(gradStrong, 10, 10, 10, null, false)
            .any { it.label.contains("去光污染强档") }) // 默认地景档位未施加
        val skyStrong = gradStrong.copy(mode = PhotographyMode.SKY.workflowId)
            .withBoolean("tone_deepsky", false)
        assertTrue(EffectiveChecklist.dangerItems(skyStrong, 10, 10, 10, null, false)
            .any { it.label.contains("去光污染强档") })
        assertTrue(EffectiveChecklist.maskWeightBlocksStart(0f, true))
        assertFalse(EffectiveChecklist.maskWeightBlocksStart(0.5f, true))
        assertFalse(EffectiveChecklist.maskWeightBlocksStart(0f, false))
    }

    @Test fun renderTextAndJsonContainTriples() {
        val entries = EffectiveChecklist.build(baseSpec(), baseResult())
        val text = EffectiveChecklist.renderText(entries)
        assertTrue(text.contains("生效对账"))
        assertTrue(EffectiveChecklist.diagLines(entries).contains("spcc_requested=0"))
        assertTrue(EffectiveChecklist.renderJson(entries).contains("\"feature\":\"spcc\""))
        assertTrue(EffectiveChecklist.barText(entries).contains("未生效 0 项"))
    }

    @Test fun meteorEffectiveIsRealCountAndDefaultsUnified() {
        val e = entry(EffectiveChecklist.build(baseSpec(), baseResult()), "meteor")
        assertEquals("120", e.effective); assertFalse(e.notEffective)
        // 零输出: 未生效 + 原因枚举
        val zero = baseResult().apply {
            this["meteor_effective"] = "0"; this["meteor_reason"] = "no_meteor_output"
            this["meteor_changed"] = "0"; this["weak_changed"] = "0"
        }
        val ez = entry(EffectiveChecklist.build(baseSpec(), zero), "meteor")
        assertTrue(ez.notEffective); assertEquals("no_meteor_output", ez.reason)
        // spec/result 都缺 meteor 键: 两行默认统一为开
        val spec = baseSpec().apply { remove("meteor") }
        val res = baseResult().apply { remove("meteor_requested") }
        val entries = EffectiveChecklist.build(spec, res)
        assertEquals("1", entry(entries, "meteor").requested)
        assertEquals("1", entry(entries, "meteor_video").requested)
    }

    @Test fun calibFramesPresentNotAppliedReason() {
        val spec = baseSpec().apply { this["calib_cfa_requested"] = "1" }
        val res = baseResult().apply {
            this["calib_dark_frames"] = "5"; this["calib_bias_frames"] = "5"
            this["calib_reason"] = "frames_present_not_applied"
        }
        val e = entry(EffectiveChecklist.build(spec, res), "calib")
        assertTrue(e.notEffective)
        assertEquals("frames_present_not_applied", e.reason)
    }

    @Test fun cometEntryAndFailureReason() {
        val spec = baseSpec().apply { this["job"] = "comet"; this["comet_adaptive"] = "0" }
        val ok = baseResult().apply {
            this["comet_requested"] = "1"; this["comet_effective"] = "1"
            this["comet_reason"] = ""; this["comet_center"] = "10.0,20.0"
            this["comet_velocity"] = "1.0,0.5"; this["comet_adaptive_effective"] = "0"
        }
        val entries = EffectiveChecklist.build(spec, ok)
        assertEquals(18, entries.size) // 17 + 彗星一条
        assertFalse(entry(entries, "comet").notEffective)
        val bad = baseResult().apply {
            this["comet_requested"] = "1"; this["comet_effective"] = "0"
            this["comet_reason"] = "insufficient_frames"
        }
        val e = entry(EffectiveChecklist.build(spec, bad), "comet")
        assertTrue(e.notEffective); assertEquals("insufficient_frames", e.reason)
    }

    @Test fun intentClearedExplicit() {
        val spec = baseSpec().apply {
            this["drizzle_requested_scale"] = "2.0"; this["meteor_enhance_requested"] = "2"
        }
        val res = baseResult().apply {
            this["drizzle_requested"] = "1"; this["drizzle_reason"] = "mode_not_deepsky"
            this["meteor_enhance_requested"] = "2"; this["meteor_enhance_effective"] = "0"
            this["meteor_enhance_reason"] = "mode_not_meteor_fusion"
        }
        val entries = EffectiveChecklist.build(spec, res)
        assertEquals("mode_not_deepsky", entry(entries, "drizzle").reason)
        assertEquals("mode_not_meteor_fusion", entry(entries, "meteor_enhance").reason)
        assertFalse(entry(entries, "drizzle").notEffective)
        assertFalse(entry(entries, "meteor_enhance").notEffective)
    }
}
