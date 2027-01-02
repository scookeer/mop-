package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** AI双开串联接线: 两开关独立默认关、模式门控、持久化往返。
 *  mi li 材料缺失, 降噪 effective=0 no_model 由引擎明示。 */
class AiChainWireTest {

    @Test fun bothDefaultOffAndIndependent() {
        assertEquals(false, StarStackParameterState.defaultOptions["ai_denoise"])
        assertEquals(false, StarStackParameterState.defaultOptions["star_shrink_nox"])
        val legacy = StarStackParameterState.fromPersistedValues(mapOf("mode_idx" to "1"))
        assertFalse(PhotographyWorkflowPolicy.resolve(legacy).aiDenoise)
        val denoiseOnly = StarStackParameterState(mode = 1).withBoolean("ai_denoise", true)
        val eff = PhotographyWorkflowPolicy.resolve(denoiseOnly)
        assertTrue(eff.aiDenoise); assertFalse(eff.starShrinkNox)
        val both = denoiseOnly.withBoolean("star_shrink_nox", true)
        val eff2 = PhotographyWorkflowPolicy.resolve(both)
        assertTrue(eff2.aiDenoise); assertTrue(eff2.starShrinkNox)
    }

    @Test fun onStatePersists() {
        val on = StarStackParameterState(mode = 1)
            .withBoolean("ai_denoise", true).withBoolean("star_shrink_nox", true)
        val restored = StarStackParameterState.fromPersistedValues(on.toPersistedValues())
        assertTrue(restored.options["ai_denoise"]!!)
        assertTrue(PhotographyWorkflowPolicy.resolve(restored).aiDenoise)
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
