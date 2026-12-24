package com.muse.starfieldstacker

import org.junit.Assert.*
import org.junit.Test

class PhotographyModeTest {
    @Test fun existingWorkflowIdsRemainStable() {
        assertEquals(NativeEngine.MODE_LANDSCAPE, PhotographyMode.fromWorkflowId(0).engineMode)
        assertEquals(NativeEngine.MODE_SKY, PhotographyMode.fromWorkflowId(1).engineMode)
        assertEquals(NativeEngine.MODE_TRAILS, PhotographyMode.fromWorkflowId(2).engineMode)
    }

    @Test fun meteorWorkflowHasDedicatedEngineModeAndRequiresMeteorFusion() {
        val mode = PhotographyMode.fromWorkflowId(3)
        assertTrue(mode.available)
        assertEquals(NativeEngine.MODE_METEOR, mode.engineMode)
        assertTrue(mode.requiresMeteorFusion)
    }

    @Test fun panoramaIsSelectableAsIndependentWorkflow() {
        // 全景管线已接入: 六个可选模式之一, 点按走独立流程 (无单一引擎模式)。
        val panorama = PhotographyMode.PANORAMA
        assertTrue(panorama.available)
        assertNull(panorama.engineMode)
        assertTrue(PhotographyMode.selectable.contains(panorama))
        assertEquals(PhotographyMode.PANORAMA, PhotographyMode.fromWorkflowId(4))
    }

    @Test fun unknownOrUnavailableWorkflowFallsBackSafely() {
        assertEquals(PhotographyMode.LANDSCAPE, PhotographyMode.fromWorkflowId(999))
        // 窄带入口已移除: 旧 workflowId=5 不可用, 回退地景。
        assertEquals(PhotographyMode.LANDSCAPE, PhotographyMode.fromWorkflowId(5))
    }

    @Test fun selectableModesAreExactlySixWithoutNarrowband() {
        assertEquals(listOf(0, 1, 2, 3, 4, 6),
            PhotographyMode.selectable.map { it.workflowId })
        assertFalse(PhotographyMode.selectable.contains(PhotographyMode.NARROWBAND))
    }

    @Test fun modeCapabilitiesAreScopedToTheirWorkflow() {
        assertTrue(PhotographyMode.LANDSCAPE.usesHorizonMask)
        assertTrue(PhotographyMode.LANDSCAPE.supportsGroundDenoise)
        assertFalse(PhotographyMode.SKY.usesHorizonMask)
        assertTrue(PhotographyMode.METEOR.supportsMeteorFusion)
        assertFalse(PhotographyMode.TRAILS.supportsMeteorFusion)
        assertTrue(PhotographyMode.TRAILS.supportsTrailFade)
        assertFalse(PhotographyMode.SKY.supportsTrailFade)
        assertFalse(PhotographyMode.TRAILS.supportsRawFrameQuality)
    }

    @Test fun oldTaskSnapshotsRemainReadable() {
        assertEquals(PhotographyMode.SKY,
            PhotographyMode.fromPersisted(null, NativeEngine.MODE_SKY))
        assertEquals(PhotographyMode.TRAILS,
            PhotographyMode.fromPersisted(null, NativeEngine.MODE_TRAILS))
        assertEquals(PhotographyMode.METEOR,
            PhotographyMode.fromPersisted(3, NativeEngine.MODE_METEOR))
        assertEquals(PhotographyMode.METEOR,
            PhotographyMode.fromPersisted(null, NativeEngine.MODE_METEOR))
    }

    @Test fun narrowbandEntryRemovedCometKept() {
        // 枚举占位保留 (ID 不复用), 但不可选; 旧快照 workflowId=5
        // 经 fromWorkflowId/fromPersisted 一律回退地景, 不按窄带跑。
        assertFalse(PhotographyMode.NARROWBAND.available)
        assertEquals(5, PhotographyMode.NARROWBAND.workflowId)
        assertEquals(PhotographyMode.LANDSCAPE, PhotographyMode.fromWorkflowId(5))
        assertEquals(PhotographyMode.LANDSCAPE,
            PhotographyMode.fromPersisted(5, NativeEngine.MODE_SKY))
        // 彗星保留且 ID 不重编号。
        val comet = PhotographyMode.fromWorkflowId(6)
        assertEquals(PhotographyMode.COMET, comet)
        assertTrue(comet.available)
        assertEquals(NativeEngine.MODE_SKY, comet.engineMode)
        assertFalse(comet.usesHorizonMask)
        assertEquals(PhotographyMode.COMET,
            PhotographyMode.fromPersisted(6, NativeEngine.MODE_SKY))
    }
}
