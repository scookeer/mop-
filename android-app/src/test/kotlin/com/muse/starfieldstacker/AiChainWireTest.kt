package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** AI二期砍键后口径: star_shrink_nox/ai_denoise 开关已砍 (cut-ort),
 *  旧存档键忽略、withBoolean 不生效、effective 恒 false; S1 实验档独立。 */
class AiChainWireTest {

    @Test fun bothDefaultOffAndIndependent() {
        // 砍键: 默认表无此二键, 旧存档键读回忽略
        assertEquals(null, StarStackParameterState.defaultOptions["ai_denoise"])
        assertEquals(null, StarStackParameterState.defaultOptions["star_shrink_nox"])
        val legacy = StarStackParameterState.fromPersistedValues(
            mapOf("mode_idx" to "1", "ai_denoise" to "1", "star_shrink_nox" to "1"))
        assertFalse(PhotographyWorkflowPolicy.resolve(legacy).aiDenoise)
        assertFalse(PhotographyWorkflowPolicy.resolve(legacy).starShrinkNox)
        val tried = StarStackParameterState(mode = 1)
            .withBoolean("ai_denoise", true).withBoolean("star_shrink_nox", true)
        val eff = PhotographyWorkflowPolicy.resolve(tried)
        assertFalse(eff.aiDenoise); assertFalse(eff.starShrinkNox)
    }

    @Test fun onStatePersists() {
        // 旧键不持久化; S1 实验档开关持久化往返
        val on = StarStackParameterState(mode = 1)
            .withBoolean("ai_denoise", true).withBoolean("star_shrink_s1exceed", true)
        val restored = StarStackParameterState.fromPersistedValues(on.toPersistedValues())
        assertEquals(null, restored.options["ai_denoise"])
        assertTrue(restored.options["star_shrink_s1exceed"]!!)
        assertTrue(PhotographyWorkflowPolicy.resolve(restored).starShrinkS1Exceed)
    }

    @Test fun trailsModeForcesOffButKeepsPreference() {
        val trails = StarStackParameterState(
            mode = PhotographyMode.TRAILS.workflowId,
            options = StarStackParameterState.defaultOptions +
                ("ai_denoise" to true) + ("star_shrink_nox" to true))
        val eff = PhotographyWorkflowPolicy.resolve(trails)
        assertFalse(eff.aiDenoise); assertFalse(eff.starShrinkNox)
        assertTrue(trails.options["ai_denoise"]!!)
    }
}
