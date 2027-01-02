package com.muse.starfieldstacker

import org.junit.Assert.*
import org.junit.Test

class DeepskyDiagTest {
    @Test fun deepskyEntryAiSwitchesNotZeroedByAligned() {
        val base = StarStackParameterState()
        val deep = StackModeEntry.applyTo(StackModeEntry.DEEPSKY, base)
            .withBoolean("ai_denoise", true).withBoolean("star_shrink_nox", true)
        val eff = PhotographyWorkflowPolicy.resolve(deep)
        assertTrue(eff.toneDeepsky); assertTrue(eff.aiDenoise); assertTrue(eff.starShrinkNox)
    }
    @Test fun landscapeToneZeroedWithExplicitReason() {
        val spec = mapOf("mode" to "0", "tone_deepsky" to "0", "tone_deepsky_requested" to "1")
        val e = EffectiveChecklist.build(spec, emptyMap()).first { it.feature == "tone_deepsky" }
        assertEquals("1", e.requested); assertEquals("0", e.effective)
        assertEquals("mode_not_deepsky", e.reason); assertFalse(e.notEffective)
        assertTrue(EffectiveChecklist.reasonLabel(e.reason).contains("深空"))
    }
    @Test fun skyToneOnEffectiveNoReason() {
        val spec = mapOf("mode" to "1", "tone_deepsky" to "1", "tone_deepsky_requested" to "1")
        val e = EffectiveChecklist.build(spec, emptyMap()).first { it.feature == "tone_deepsky" }
        assertEquals("1", e.effective); assertEquals("", e.reason)
    }
    @Test fun skyToneOffRequestedZero() {
        val spec = mapOf("mode" to "1", "tone_deepsky" to "0", "tone_deepsky_requested" to "0")
        val e = EffectiveChecklist.build(spec, emptyMap()).first { it.feature == "tone_deepsky" }
        assertEquals("0", e.requested); assertEquals("", e.reason)
    }
}
