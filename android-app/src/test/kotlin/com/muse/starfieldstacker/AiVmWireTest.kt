package com.muse.starfieldstacker

import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

class AiVmWireTest {
    private fun src() = NativeEngine.Options().apply {
        aiDenoise = true; starShrinkNox = true; mode = 1
        aiDenoiseProviderReason = "no_model"
        starShrinkProviderReason = "no_model_pack"
        screenHistoryScore = 0.92; threads = 3
    }

    @Test fun pass1OffSameParams() {
        val p1 = AiVmWire.pass1Options(src())
        assertFalse(p1.aiDenoise); assertFalse(p1.starShrinkNox)
        assertEquals("", p1.aiDenoiseDenoisedFile)
        assertEquals(1, p1.mode); assertEquals(3, p1.threads)
        assertEquals(0.92, p1.screenHistoryScore, 1e-9)
    }

    @Test fun pass2FilesSigmaReasonsCleared() {
        val f = AiTwoPassOrchestrator.ProviderFiles(
            "/s.argb", "/d.argb", 0.16773f, 0.06f, true, 18, 12000)
        val p2 = AiVmWire.pass2Options(src(), f)
        assertTrue(p2.aiDenoise); assertTrue(p2.starShrinkNox)
        assertEquals("/s.argb", p2.starShrinkStarlessFile)
        assertEquals("/d.argb", p2.aiDenoiseDenoisedFile)
        assertEquals(0.06f, p2.aiDenoiseSigma, 1e-6f)
        assertTrue(p2.aiDenoiseSigmaCapHit)
        assertEquals("", p2.aiDenoiseProviderReason)
        assertEquals("", p2.starShrinkProviderReason)
    }

    @Test fun readArgbRoundTripAndBadSize() {
        val dir = createTempDir("aivm")
        val rgb = floatArrayOf(1f, 0f, 0.5f, 0f, 1f, 0f)
        val f = File(dir, "x.argb")
        AiChainProvider.writeArgbFile(rgb, 2, 1, f)
        val back = AiVmWire.readArgbRgb(f, 2, 1)
        assertEquals(1f, back[0], 1e-6f)
        assertEquals(128f / 255f, back[2], 1e-6f)
        assertEquals(1f, back[4], 1e-6f)
        try { AiVmWire.readArgbRgb(f, 3, 1); fail("size") }
        catch (e: IllegalStateException) {
            assertEquals("argb_unreadable", e.message) }
    }

    @Test fun providerShrinkOnlyNoDenoise() {
        val dir = createTempDir("aivm2")
        val fake = object : AiChainProvider.AiInferenceRuntime {
            override val name = "fake"
            override fun runDenoise(i: ShortArray): ShortArray =
                throw AssertionError("denoise must not run")
            override fun runNox(i: FloatArray): FloatArray =
                FloatArray(i.size) { 0.25f }
        }
        val rgb = FloatArray(64 * 64 * 3) { 0.5f }
        val f = AiVmWire.providerFiles(fake, rgb, 64, 64, dir, false)
        assertEquals("", f.denoisedFile)
        assertEquals(0f, f.sigmaUsed, 1e-6f)
        assertTrue(File(f.starlessFile).length() == 64L * 64 * 4)
        assertTrue(f.tiles >= 1)
    }
}
