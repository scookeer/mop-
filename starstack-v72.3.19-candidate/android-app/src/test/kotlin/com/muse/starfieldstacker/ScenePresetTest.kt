package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ScenePresetTest {
    private val base = StarStackParameterState()

    @Test fun deepskyCombination() {
        val s = base.withScenePreset(ScenePreset.DEEPSKY).sanitized()
        assertEquals(1, s.mode)
        assertEquals(true, s.options["tone_deepsky"])
        assertEquals(true, s.options["bg_extract"])
        assertEquals(false, s.options["ground_denoise"])
        assertEquals(1, s.choices["chroma_nr"])
        assertEquals(0, s.choices["meteor_enhance"])
    }

    @Test fun landscapeCombination() {
        val s = base.withScenePreset(ScenePreset.LANDSCAPE).sanitized()
        assertEquals(0, s.mode)
        assertEquals(true, s.options["ground_denoise"])
        assertEquals(false, s.options["tone_deepsky"])
        assertEquals(false, s.options["bg_extract"])
        assertEquals(0, s.choices["chroma_nr"])
    }

    @Test fun meteorCombination() {
        val s = base.withScenePreset(ScenePreset.METEOR).sanitized()
        assertEquals(3, s.mode)
        assertEquals(true, s.options["meteor"])
        assertEquals(1, s.choices["meteor_enhance"])
        assertEquals(false, s.options["ground_denoise"])
    }

    @Test fun commonKeysAndIdempotentAndUntouched() {
        val custom = base.copy(horizon = 0.7f, spccHintRaText = "12h")
            .withChoice("format", 3).withChoice("tl_fps", 2)
            .withBoolean("tl_deflicker", false)
        for (p in ScenePreset.values()) {
            val s = custom.withScenePreset(p)
            assertEquals(s, s.withScenePreset(p))
            assertEquals(0.7f, s.horizon)
            assertEquals("12h", s.spccHintRaText)
            assertEquals(3, s.choices["format"])
            assertEquals(2, s.choices["tl_fps"])
            assertEquals(false, s.options["tl_deflicker"])
            assertEquals(p == ScenePreset.DEEPSKY, s.options["normalize_bg"])
            assertEquals(true, s.options["quality_reject"])
            assertEquals(false, s.options["dark_subtract"])
            assertEquals(false, s.options["hdr_bracket"])
            assertEquals(false, s.options["spcc"])
            assertEquals(false, s.options["reject_winsor"])
            assertEquals(1, s.choices["gradient_level"])
            assertEquals(0, s.choices["drizzle"])
            // AI二期: star_shrink_nox/ai_denoise 键已砍, 预设不复活
            assertEquals(null, s.options["star_shrink_nox"])
            assertEquals(null, s.options["ai_denoise"])
            assertTrue(s.options.keys.containsAll(StarStackParameterState.booleanKeys))
        }
    }

    @Test fun speedPresetAfterSceneKeepsSceneKeys() {
        for (q in QuickPreset.values()) {
            val land = base.withScenePreset(ScenePreset.LANDSCAPE).withPreset(q)
            assertEquals(true, land.options["ground_denoise"])
            val met = base.withScenePreset(ScenePreset.METEOR).withPreset(q)
            assertEquals(1, met.choices["meteor_enhance"])
            assertEquals(false, met.options["ground_denoise"])
            val deep = base.withScenePreset(ScenePreset.DEEPSKY).withPreset(q)
            assertEquals(false, deep.options["ground_denoise"])
            assertEquals(0, deep.choices["meteor_enhance"])
        }
    }

    @Test fun defaultsUnchanged() {
        assertEquals(0, base.mode)
        assertEquals(false, base.options["bg_extract"])
        assertEquals(false, base.options["normalize_bg"])
        assertEquals(0, base.choices["meteor_enhance"])
    }
}
