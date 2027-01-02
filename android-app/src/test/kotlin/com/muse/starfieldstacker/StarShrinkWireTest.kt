package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** noX 缩星开关已砍 (AI二期): 旧键忽略/effective 恒 false; S1 实验档默认关持久化。 */
class StarShrinkWireTest {

    @Test fun defaultsOffAndLegacyArchiveStaysOff() {
        assertEquals(null, StarStackParameterState.defaultOptions["star_shrink_nox"])
        assertEquals(false, StarStackParameterState.defaultOptions["star_shrink_s1exceed"])
        val legacy = StarStackParameterState.fromPersistedValues(
            mapOf("mode_idx" to "1", "star_shrink_nox" to "1"))
        assertEquals(null, legacy.options["star_shrink_nox"])
        assertFalse(PhotographyWorkflowPolicy.resolve(legacy).starShrinkNox)
    }

    @Test fun onStatePersists() {
        val on = StarStackParameterState(mode = 1).withBoolean("star_shrink_s1exceed", true)
        val restored = StarStackParameterState.fromPersistedValues(on.toPersistedValues())
        assertTrue(restored.options["star_shrink_s1exceed"]!!)
        assertTrue(PhotographyWorkflowPolicy.resolve(restored).starShrinkS1Exceed)
        assertFalse(PhotographyWorkflowPolicy.resolve(restored).starShrinkNox)
    }

    @Test fun trailsModeForcesOffButKeepsPreference() {
        val trails = StarStackParameterState(
            mode = PhotographyMode.TRAILS.workflowId,
            options = StarStackParameterState.defaultOptions + ("star_shrink_nox" to true))
        assertFalse(PhotographyWorkflowPolicy.resolve(trails).starShrinkNox)
        assertTrue(trails.options["star_shrink_nox"]!!)
    }
}
