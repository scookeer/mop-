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
        threads = 3
    }

    @Test fun pass1OffSameParams() {
        val p1 = AiVmWire.pass1Options(src())
        assertFalse(p1.aiDenoise); assertFalse(p1.starShrinkNox)
        assertEquals("", p1.aiDenoiseDenoisedFile)
        assertEquals(1, p1.mode); assertEquals(3, p1.threads)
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

    @Test fun streamBadSizeAndShrinkOnly() {
        val dir = createTempDir("aivm")
        val rgb = FloatArray(64 * 64 * 3) { 0.5f }
        val f = File(dir, "x.argb")
        AiChainProvider.writeArgbFile(rgb, 64, 64, f)
        try {
            AiStreamProvider.MappedArgb(f, 65, 64).close()
            fail("size")
        } catch (e: IllegalStateException) {
            assertEquals("argb_unreadable", e.message) }
        val fake = object : AiChainProvider.AiInferenceRuntime {
            override val name = "fake"
            override fun runDenoise(i: ShortArray): ShortArray =
                throw AssertionError("denoise must not run")
            override fun runNox(i: FloatArray): FloatArray =
                FloatArray(i.size) { 0.25f }
        }
        val out = AiVmWire.providerFiles(fake, f, 64, 64, dir, false)
        assertEquals("", out.denoisedFile)
        assertEquals(0f, out.sigmaUsed, 1e-6f)
        assertTrue(File(out.starlessFile).length() == 64L * 64 * 4)
        assertTrue(out.tiles >= 1)
        // starless 全 0.25 -> argb 64
        val bytes = File(out.starlessFile).readBytes()
        assertTrue(bytes.all { it == 64.toByte() ||
            it == 0xff.toByte() })
    }

    @Test fun streamMatchesWholeFrameSmall() {
        // 流式 vs 旧整帧: nox identity + denoise identity,
        // 600x700 跨 tile/行带边界, argb 逐字节同。
        val dir = createTempDir("aivm3")
        val w = 600; val h = 700
        val rgb = FloatArray(w * h * 3) { i ->
            ((i * 37) % 251) / 255f }
        val f = File(dir, "in.argb")
        AiChainProvider.writeArgbFile(rgb, w, h, f)
        val fake = object : AiChainProvider.AiInferenceRuntime {
            override val name = "fake"
            override fun runDenoise(i: ShortArray): ShortArray =
                i.copyOf(3 * 512 * 512)
            override fun runNox(i: FloatArray): FloatArray = i
        }
        val out = AiVmWire.providerFiles(fake, f, w, h, dir, true)
        val starless = File(out.starlessFile).readBytes()
        assertTrue(starless.contentEquals(f.readBytes()))
        val denoised = File(out.denoisedFile).readBytes()
        var maxDiff = 0
        for (i in denoised.indices) {
            val d = kotlin.math.abs(
                (denoised[i].toInt() and 0xff) -
                    (starless[i].toInt() and 0xff))
            if (d > maxDiff) maxDiff = d
        }
        // fp16 归一往返 + 羽化: identity 应近原值
        assertTrue("maxDiff=$maxDiff", maxDiff <= 2)
        assertTrue(out.sigmaUsed > 0f)
    }
}
