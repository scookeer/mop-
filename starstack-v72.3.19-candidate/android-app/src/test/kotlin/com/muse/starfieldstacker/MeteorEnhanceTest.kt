package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Test

/** 流星加强 UI 接线: 默认关、档位钳制、模式门控、持久化往返。 */
class MeteorEnhanceTest {

    @Test fun defaultsOffAndLegacyArchiveStaysOff() {
        assertEquals(0, StarStackParameterState.defaultChoices["meteor_enhance"])
        val legacy = StarStackParameterState.fromPersistedValues(mapOf("mode_idx" to "3"))
        assertEquals(0, legacy.choices["meteor_enhance"])
        assertEquals(0, PhotographyWorkflowPolicy.resolve(legacy).meteorEnhance)
    }

    @Test fun levelsPersistAndClamp() {
        val original = StarStackParameterState(mode = 3).withChoice("meteor_enhance", 2)
        val restored = StarStackParameterState.fromPersistedValues(original.toPersistedValues())
        assertEquals(2, restored.choices["meteor_enhance"])
        val clamped = StarStackParameterState.fromPersistedValues(
            mapOf("mode_idx" to "3", "choice_meteor_enhance" to "99"))
        assertEquals(2, clamped.choices["meteor_enhance"])
    }

    @Test fun meteorModePassesLevelThrough() {
        val state = StarStackParameterState(mode = PhotographyMode.METEOR.workflowId)
            .withChoice("meteor_enhance", 1)
        assertEquals(1, PhotographyWorkflowPolicy.resolve(state).meteorEnhance)
    }

    @Test fun meteorFusionOffOrUnsupportedModeForcesOff() {
        val fusionOff = StarStackParameterState(
            mode = PhotographyMode.LANDSCAPE.workflowId,
            options = StarStackParameterState.defaultOptions + ("meteor" to false),
            choices = StarStackParameterState.defaultChoices + ("meteor_enhance" to 2))
        assertEquals(0, PhotographyWorkflowPolicy.resolve(fusionOff).meteorEnhance)
        val trails = StarStackParameterState(
            mode = PhotographyMode.TRAILS.workflowId,
            choices = StarStackParameterState.defaultChoices + ("meteor_enhance" to 2))
        assertEquals(0, PhotographyWorkflowPolicy.resolve(trails).meteorEnhance)
        // 偏好不被 Policy 静默清掉, 切回流星模式仍在
        assertEquals(2, trails.choices["meteor_enhance"])
    }

    @Test fun speedPresetsKeepEnhanceSceneKey() {
        // 速度档不覆盖场景专属键: 流星场景的加强档位在切速度档后保留
        val on = StarStackParameterState(mode = 3).withChoice("meteor_enhance", 2)
        assertEquals(2, on.withPreset(QuickPreset.FAST).choices["meteor_enhance"])
        assertEquals(2, on.withPreset(QuickPreset.STANDARD).choices["meteor_enhance"])
        assertEquals(2, on.withPreset(QuickPreset.DETAIL).choices["meteor_enhance"])
    }
}
