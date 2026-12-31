package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

class AiTwoPassOrchestratorTest {
    private val ready = AiChainProvider.StagePlan("", "")
    private val files = AiTwoPassOrchestrator.ProviderFiles(
        "starless.argb", "denoised.argb", 0.16773f, 0.06f,
        true, 12, 3456)

    @Test fun offSinglePassNoProvider() {
        var providerCalls = 0
        val o = AiTwoPassOrchestrator.execute(false, false, ready,
            pass1 = { "anchor" },
            provider = { providerCalls++; files },
            pass2 = { "second" })
        assertEquals("anchor", o.result)
        assertEquals(1, o.passes)
        assertEquals(0, providerCalls)
        assertEquals("off", o.reason)
    }

    @Test fun onReadyTwoPasses() {
        val o = AiTwoPassOrchestrator.execute(true, false, ready,
            pass1 = { "first" }, provider = { files },
            pass2 = { f -> "second:${f.denoisedFile}" })
        assertEquals("second:denoised.argb", o.result)
        assertEquals(2, o.passes)
        assertTrue(o.providerEffective)
        assertTrue(o.diag.contains("cap_hit=1"))
    }

    @Test fun blockedSinglePassReason() {
        val plan = AiChainProvider.StagePlan("scene_landscape", "")
        val o = AiTwoPassOrchestrator.execute(true, false, plan,
            pass1 = { "first" }, provider = { files },
            pass2 = { "second" })
        assertEquals("first", o.result)
        assertEquals(1, o.passes)
        assertEquals("scene_landscape", o.reason)
    }

    @Test fun providerFailureFallsBack() {
        val o = AiTwoPassOrchestrator.execute(true, true, ready,
            pass1 = { "first" },
            provider = { throw IllegalStateException("no_model_pack") },
            pass2 = { "second" })
        assertEquals("first", o.result)
        assertEquals("no_model_pack", o.reason)
        assertTrue(!o.providerEffective)
    }

    @Test fun secondPassFailureFallsBack() {
        val o = AiTwoPassOrchestrator.execute(true, false, ready,
            pass1 = { "first" }, provider = { files },
            pass2 = { throw IllegalStateException("engine boom") })
        assertEquals("first", o.result)
        assertEquals("second_pass_failed", o.reason)
    }

    @Test fun providerStageErrorDiagKeepsOriginal() {
        val boom = RuntimeException(
            "Could not find an implementation for Conv(17) node")
        val o = AiTwoPassOrchestrator.execute(true, true, ready,
            pass1 = { "first" },
            provider = { throw AiTwoPassOrchestrator
                .StageException("nox_session_create", boom) },
            pass2 = { "second" })
        assertEquals("first", o.result)
        assertEquals("inference_failed", o.reason)
        assertEquals("nox_session_create", o.errorStage)
        assertEquals("java.lang.RuntimeException", o.errorClass)
        assertTrue(o.diag.contains(
            "ai_error_stage=nox_session_create"))
        assertTrue(o.diag.contains(
            "ai_error_message=Could not find an implementation"))
        assertTrue(o.diag.contains("ai_error_message_b64="))
        val lines = AiVmWire.fallbackDiagLines(true, true, o.reason,
            o.errorStage, o.errorClass, o.errorMessage)
        assertTrue(lines.contains("star_shrink_reason=inference_failed"))
        assertTrue(lines.contains("ai_error_stage=nox_session_create"))
    }

    @Test fun providerOomErrorFallsBackToPass1() {
        // 首趟回退捕 Error: provider OOM (290742352B
        // 整帧分配原文口径) 不上抛, 回首趟 eff0 明示。
        val o = AiTwoPassOrchestrator.execute(true, true, ready,
            pass1 = { "first" },
            provider = { throw AiTwoPassOrchestrator.StageException(
                "provider", OutOfMemoryError(
                    "Failed to allocate a 290742352 byte " +
                        "allocation")) },
            pass2 = { "second" })
        assertEquals("first", o.result)
        assertEquals(1, o.passes)
        assertEquals("out_of_memory", o.reason)
        assertEquals("java.lang.OutOfMemoryError", o.errorClass)
        assertTrue(o.diag.contains("290742352"))
        assertTrue(!o.providerEffective)
    }

    @Test fun cancellationRethrows() {
        try {
            AiTwoPassOrchestrator.execute(true, false, ready,
                isCancelled = { true },
                pass1 = { "first" },
                provider = { throw IllegalStateException("cancelled") },
                pass2 = { "second" })
            fail("expected cancellation")
        } catch (e: IllegalStateException) {
            assertEquals("cancelled", e.message)
        }
    }
}
