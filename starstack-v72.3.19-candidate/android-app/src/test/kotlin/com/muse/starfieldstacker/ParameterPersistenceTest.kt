package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** v70 第①期: 参数持久化编解码、旧快照兼容与幽灵参数清理。 */
class ParameterPersistenceTest {

    @Test fun roundTripKeepsModeOptionsChoicesAndSpccHint() {
        val original = StarStackParameterState(mode = 1, horizon = 0.62f)
            .withBoolean("spcc", true)
            .withBoolean("gradient", false)
            .withChoice("format", 3)
            .withChoice("drizzle", 2)
            .withSpccHint("05:35:17", "-05:23:28")
        val restored = StarStackParameterState.fromPersistedValues(original.toPersistedValues())
        assertEquals(original.mode, restored.mode)
        assertEquals(original.horizon, restored.horizon)
        assertEquals(original.options, restored.options)
        assertEquals(original.choices, restored.choices)
        assertEquals("05:35:17", restored.spccHintRaText)
        assertEquals("-05:23:28", restored.spccHintDecText)
    }

    @Test fun emptyPersistedValuesFallBackToDefaults() {
        val restored = StarStackParameterState.fromPersistedValues(emptyMap())
        assertEquals(StarStackParameterState(), restored)
    }

    @Test fun legacyGhostKeysAreDroppedNotDispatched() {
        // 旧快照/旧存档里的幽灵键: 读回后不存在于状态, 无从下发
        val restored = StarStackParameterState.fromPersistedValues(
            mapOf(
                "mode_idx" to "1",
                "option_cubic" to "true",
                "option_despeckle" to "true",
                "option_star_round" to "true"
            )
        )
        assertFalse(restored.options.containsKey("cubic"))
        assertFalse(restored.options.containsKey("despeckle"))
        assertFalse(restored.options.containsKey("star_round"))
        assertFalse(StarStackParameterState.booleanKeys.contains("cubic"))
    }

    @Test fun panoramaModeAndClipGuardPersist() {
        // 全景 mode=4 持久化往返 (冷启动继续上次全景); clip 开关关态保留
        val original = StarStackParameterState(mode = 4)
            .withBoolean("clip_chroma_guard", false)
        val restored = StarStackParameterState.fromPersistedValues(original.toPersistedValues())
        assertEquals(4, restored.mode)
        assertEquals(false, restored.options["clip_chroma_guard"])
        // 旧存档无 clip 键: 默认开, 与此前恒开一致
        val legacy = StarStackParameterState.fromPersistedValues(mapOf("mode_idx" to "0"))
        assertEquals(true, legacy.options["clip_chroma_guard"])
    }

    @Test fun narrowbandWorkflowIdFallsBackWithoutRenumbering() {
        val restored = StarStackParameterState.fromPersistedValues(mapOf("mode_idx" to "5"))
        assertEquals(PhotographyMode.LANDSCAPE.workflowId, restored.mode)
        assertEquals(6, PhotographyMode.COMET.workflowId)
    }

    @Test fun outOfRangeAndMalformedValuesAreClampedOrDefaulted() {
        val restored = StarStackParameterState.fromPersistedValues(
            mapOf(
                "mode_idx" to "3",
                "horizon" to "7.5",
                "option_meteor" to "false",
                "option_gradient" to "not-a-bool",
                "choice_format" to "99",
                "choice_drizzle_pixfrac" to "-2"
            )
        )
        assertEquals(1f, restored.horizon)
        // 流星模式强制开启, 与界面/Policy 口径一致
        assertTrue(restored.options["meteor"]!!)
        assertEquals(StarStackParameterState.defaultOptions["gradient"], restored.options["gradient"])
        assertEquals(4, restored.choices["format"])
        assertEquals(0, restored.choices["drizzle_pixfrac"])
    }
}
