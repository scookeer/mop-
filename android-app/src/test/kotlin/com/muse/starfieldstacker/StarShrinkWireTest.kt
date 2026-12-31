package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** 缩星候选 UI 接线: 默认关、模式门控、持久化往返。翼收益未保留, 验收线未定。 */
class StarShrinkWireTest {

    @Test fun defaultsOffAndLegacyArchiveStaysOff() {
        assertEquals(false, StarStackParameterState.defaultOptions["star_shrink_nox"])
        val legacy = StarStackParameterState.fromPersistedValues(mapOf("mode_idx" to "1"))
        assertFalse(legacy.options["star_shrink_nox"]!!)
        assertFalse(PhotographyWorkflowPolicy.resolve(legacy).starShrinkNox)
    }

    @Test fun onStatePersists() {
        val on = StarStackParameterState(mode = 1).withBoolean("star_shrink_nox", true)
        val restored = StarStackParameterState.fromPersistedValues(on.toPersistedValues())
        assertTrue(restored.options["star_shrink_nox"]!!)
        assertTrue(PhotographyWorkflowPolicy.resolve(restored).starShrinkNox)
    }

    @Test fun trailsModeForcesOffButKeepsPreference() {
        val trails = StarStackParameterState(
            mode = PhotographyMode.TRAILS.workflowId,
            options = StarStackParameterState.defaultOptions + ("star_shrink_nox" to true))
        assertFalse(PhotographyWorkflowPolicy.resolve(trails).starShrinkNox)
        assertTrue(trails.options["star_shrink_nox"]!!)
    }
}
