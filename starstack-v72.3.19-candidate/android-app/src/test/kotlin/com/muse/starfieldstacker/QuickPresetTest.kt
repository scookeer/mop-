package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class QuickPresetTest {
    private val base = StarStackParameterState()

    @Test fun standardMatchesLegacyRecommendedSettings() {
        val s = base.withPreset(QuickPreset.STANDARD)
        assertEquals(base.options["ground_denoise"], s.options["ground_denoise"]) // 速度档不触碰场景键, 保留原值 (默认开)
        assertEquals(true, s.options["quality_reject"])
        assertEquals(true, s.options["quality_weight"])
        assertEquals(true, s.options["normalize_bg"])
        // v70 第①期: 幽灵参数已清状态, 预设不再携带
        assertFalse(s.options.containsKey("despeckle"))
        assertFalse(s.options.containsKey("star_round"))
        assertFalse(s.options.containsKey("cubic"))
        assertEquals(false, s.options["fast"])
        assertEquals(0, s.choices["chroma_nr"])
    }

    @Test fun fastSkipsFrameQualityAnalysis() {
        val s = base.withPreset(QuickPreset.FAST)
        assertEquals(true, s.options["fast"])
        assertEquals(false, s.options["quality_reject"])
        assertEquals(false, s.options["quality_weight"])
        assertEquals(false, s.options["normalize_bg"])
    }

    @Test fun detailIsStandardPlusLightChromaNoiseReduction() {
        val d = base.withPreset(QuickPreset.DETAIL)
        val s = base.withPreset(QuickPreset.STANDARD)
        assertEquals(s.options, d.options)
        assertEquals(1, d.choices["chroma_nr"])
        assertFalse(d.options.containsKey("star_round"))
    }

    @Test fun presetsKeepModeHorizonAndUnrelatedChoices() {
        val custom = base.copy(mode = 2, horizon = 0.7f).withChoice("format", 3)
        for (p in QuickPreset.values()) {
            val r = custom.withPreset(p)
            assertEquals(2, r.mode)
            assertEquals(0.7f, r.horizon)
            assertEquals(3, r.choices["format"])
            assertTrue(r.options.keys.containsAll(StarStackParameterState.booleanKeys))
        }
    }
}
