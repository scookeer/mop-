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
