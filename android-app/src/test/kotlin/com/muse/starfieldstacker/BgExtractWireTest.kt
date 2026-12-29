package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** 背景提取 UI 接线: 默认关、模式门控、持久化往返。缩星未合并, 无开关。 */
class BgExtractWireTest {

    @Test fun defaultsOffAndLegacyArchiveStaysOff() {
        assertEquals(false, StarStackParameterState.defaultOptions["bg_extract"])
        val legacy = StarStackParameterState.fromPersistedValues(mapOf("mode_idx" to "1"))
        assertFalse(legacy.options["bg_extract"]!!)
        assertFalse(PhotographyWorkflowPolicy.resolve(legacy).bgExtract)
    }

    @Test fun onStatePersists() {
        val on = StarStackParameterState(mode = 1).withBoolean("bg_extract", true)
        val restored = StarStackParameterState.fromPersistedValues(on.toPersistedValues())
        assertTrue(restored.options["bg_extract"]!!)
        assertTrue(PhotographyWorkflowPolicy.resolve(restored).bgExtract)
    }

    @Test fun trailsModeForcesOffButKeepsPreference() {
        val trails = StarStackParameterState(
            mode = PhotographyMode.TRAILS.workflowId,
            options = StarStackParameterState.defaultOptions + ("bg_extract" to true))
        assertFalse(PhotographyWorkflowPolicy.resolve(trails).bgExtract)
        assertTrue(trails.options["bg_extract"]!!)
    }
}
