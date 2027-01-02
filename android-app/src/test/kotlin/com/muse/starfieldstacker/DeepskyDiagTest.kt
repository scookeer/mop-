package com.muse.starfieldstacker

import org.junit.Assert.*
import org.junit.Test

class DeepskyDiagTest {
    @Test fun deepskyEntryAiSwitchesNotZeroedByAligned() {
        val base = StarStackParameterState()
        val deep = StackModeEntry.applyTo(StackModeEntry.DEEPSKY, base)
            .withBoolean("ai_denoise", true).withBoolean("star_shrink_nox", true)
            .withBoolean("star_shrink_s1exceed", true)
        val eff = PhotographyWorkflowPolicy.resolve(deep)
        // AI/noX 开关已砍恒 false; 深空 tone 与 S1 实验档不被 aligned 清零
        assertTrue(eff.toneDeepsky); assertFalse(eff.aiDenoise); assertFalse(eff.starShrinkNox)
        assertTrue(eff.starShrinkS1Exceed)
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
