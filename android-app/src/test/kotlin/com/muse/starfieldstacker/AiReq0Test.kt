package com.muse.starfieldstacker
import org.junit.Assert.*
import org.junit.Test
class AiReq0Test {
    @Test fun pass1ChecklistRequested0Repro() {
        val spec = mapOf("ai_denoise" to "0", "star_shrink_nox" to "0")
        val result = mapOf("ai_denoise_requested" to "0", "ai_denoise_effective" to "0",
            "star_shrink_requested" to "0", "star_shrink_effective" to "0")
        val list = EffectiveChecklist.build(spec, result)
        assertEquals("0", list.first { it.feature == "ai_denoise" }.requested)
    }
    @Test fun amendFallbackRequested1Reason() {
        val spec = mapOf("ai_denoise" to "0", "star_shrink_nox" to "0")
        val result = mapOf("ai_denoise_requested" to "0", "ai_denoise_effective" to "0",
            "star_shrink_requested" to "0", "star_shrink_effective" to "0")
        val amended = AiVmWire.amendFallbackChecklist(
            EffectiveChecklist.build(spec, result), true, true, "no_model_pack")
        val d = amended.first { it.feature == "ai_denoise" }
        val s = amended.first { it.feature == "star_shrink_nox" }
        assertEquals("1", d.requested); assertEquals("0", d.effective)
        assertEquals("no_model_pack", d.reason); assertTrue(d.notEffective)
        assertEquals("1", s.requested); assertEquals("no_model_pack", s.reason)
        val lines = AiVmWire.fallbackDiagLines(true, true, "no_model_pack")
        assertTrue(lines.contains("ai_denoise_requested=1"))
        assertTrue(lines.contains("star_shrink_reason=no_model_pack"))
    }
    @Test fun amendOffUntouched() {
        val spec = mapOf("ai_denoise" to "0", "star_shrink_nox" to "0")
        val result = mapOf("ai_denoise_requested" to "0", "ai_denoise_effective" to "0",
            "star_shrink_requested" to "0", "star_shrink_effective" to "0")
        val amended = AiVmWire.amendFallbackChecklist(
            EffectiveChecklist.build(spec, result), false, false, "x")
        assertEquals("0", amended.first { it.feature == "ai_denoise" }.requested)
        assertEquals("", AiVmWire.fallbackDiagLines(false, false, "x"))
    }
    @Test fun fallbackCorrectionSyncsSummaryAndDiagBlock() {
        // 复现真机路径: 首趟 diag/summary 首段已冻结 req0,
        // amend 内存清单后 diag 仍 0; 修正块须 supersede。
        val spec = mapOf("ai_denoise" to "0", "star_shrink_nox" to "0")
        val result = mapOf("ai_denoise_requested" to "0", "ai_denoise_effective" to "0",
            "star_shrink_requested" to "0", "star_shrink_effective" to "0")
        val pass1 = EffectiveChecklist.build(spec, result)
        val pass1Diag = EffectiveChecklist.diagLines(pass1)
        assertTrue(pass1Diag.contains("ai_denoise_requested=0"))
        val amended = AiVmWire.amendFallbackChecklist(pass1, true, true, "no_model_pack")
        val block = AiVmWire.fallbackCorrectionBlock(amended, true, true, "no_model_pack")
        assertTrue(block.contains("supersedes=pass1_checklist"))
        assertTrue(block.contains("ai_denoise_requested=1"))
        assertTrue(block.contains("ai_denoise_reason=no_model_pack"))
        assertTrue(block.contains("effective_checklist_b64="))
        val summary = AiVmWire.amendFallbackSummary(
            EffectiveChecklist.renderText(pass1), amended, true, true, "no_model_pack")
        assertTrue(summary.startsWith("[AI回退修正清单"))
        assertTrue(summary.contains("请求=1 生效=0 原因=no_model_pack"))
    }
}
