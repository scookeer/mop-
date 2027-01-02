package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class NcnnStarlessWireTest {
    @Test fun tileStartsEdgeHugging() {
        assertEquals(listOf(0), NcnnStarlessProvider.tileStarts(512))
        assertEquals(listOf(0, 448, 512), NcnnStarlessProvider.tileStarts(1024))
        assertEquals(listOf(0), NcnnStarlessProvider.tileStarts(100))
        val s = NcnnStarlessProvider.tileStarts(6024)
        assertEquals(6024 - 512, s.last())
        assertTrue(s.zipWithNext().all { (a, b) -> b - a in 1..448 })
    }

    @Test fun rampFrozenCaliber() {
        val mid = NcnnStarlessProvider.ramp(448, 1024)
        assertEquals(0.5f / 64, mid[0], 1e-6f)
        assertEquals(1f, mid[64], 1e-6f)
        assertEquals(0.5f / 64, mid[511], 1e-6f)
        val first = NcnnStarlessProvider.ramp(0, 1024)
        assertEquals(1f, first[0], 1e-6f)
        val last = NcnnStarlessProvider.ramp(512, 1024)
        assertEquals(1f, last[511], 1e-6f)
    }

    @Test fun assetSizesPinned() {
        assertEquals(6573L, NcnnStarlessProvider.PARAM_BYTES)
        assertEquals(1843348L, NcnnStarlessProvider.BIN_BYTES)
        assertEquals(512, NcnnStarlessProvider.TILE)
        assertEquals(64, NcnnStarlessProvider.OVERLAP)
    }

    @Test fun s1FallbackAmendAndDiag() {
        val entry = EffectiveChecklist.Entry(
            "star_shrink_s1exceed", "缩星S1超峰(实验)", "0", "0", "", "")
        val amended = AiVmWire.amendFallbackChecklist(
            listOf(entry), false, false, "no_model_pack", s1On = true)
        assertEquals("1", amended[0].requested)
        assertEquals("0", amended[0].effective)
        assertEquals("no_model_pack", amended[0].reason)
        val lines = AiVmWire.fallbackDiagLines(
            false, false, "inference_failed", s1On = true)
        assertTrue(lines.contains("s1exceed_requested=1"))
        assertTrue(lines.contains("s1exceed_reason=inference_failed"))
        assertTrue(lines.contains("changed=0.000%"))
        assertTrue(lines.contains("provider=ncnn_full25_fp16"))
        for (k in listOf("any_changed=0.000%", "r_changed=0.000%",
            "g_changed=0.000%", "b_changed=0.000%",
            "rgb_signed_mean_dn=0.000/0.000/0.000",
            "channel_def=any_rgb_gt1dn_per_pixel_total"))
            assertTrue(lines.contains(k))
    }

    @Test fun pass1ClearsS1() {
        val src = NativeEngine.Options().apply {
            starShrinkS1Exceed = true; s1ExceedProvider = "ncnn_full25_fp16" }
        assertEquals(false, AiVmWire.pass1Options(src).starShrinkS1Exceed)
        assertEquals("", AiVmWire.pass1Options(src).s1ExceedProvider)
    }

    @Test fun pass2CarriesProvider() {
        val src = NativeEngine.Options().apply { starShrinkS1Exceed = true }
        val files = AiTwoPassOrchestrator.ProviderFiles(
            "/tmp/s.argb", "", 0f, 0f, false, 1, 1L,
            provider = "ncnn_full25_fp16")
        assertEquals("ncnn_full25_fp16",
            AiVmWire.pass2Options(src, files).s1ExceedProvider)
    }
}
