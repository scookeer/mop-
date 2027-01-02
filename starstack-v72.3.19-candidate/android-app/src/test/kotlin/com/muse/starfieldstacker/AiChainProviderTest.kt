package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import kotlin.math.abs

/** AI链 provider 纯逻辑: sigma/tiling/fp16/阶段降级/fake runtime。 */
class AiChainProviderTest {

    @Test fun denoiseAssetContract() {
        assertEquals(2_194_382L, AiChainProvider.DENOISE_BYTES)
        assertEquals("bd8939fc98fcef412b5f6ec0f492c281",
            AiChainProvider.DENOISE_MD5)
        assertEquals(512, AiChainProvider.TILE)
        assertEquals(64, AiChainProvider.DENOISE_OVERLAP)
    }

    @Test fun tileOriginsOverlap64() {
        assertEquals(listOf(0), AiChainProvider.tileOrigins(512))
        assertEquals(listOf(0, 448), AiChainProvider.tileOrigins(960))
        assertEquals(listOf(0, 448, 896), AiChainProvider.tileOrigins(1408))
        // 末 tile 贴边钳制, 重叠 >=64
        val o = AiChainProvider.tileOrigins(1024)
        assertEquals(listOf(0, 448, 512), o)
    }

    @Test fun sigmaMadClipAndNorm() {
        // 常量图: diff=0 -> sigma 触下限 clip
        val flat = FloatArray(64 * 64 * 3) { 0.3f }
        // scale 需 >0: 加一亮像素抬 p99.9
        for (i in 0 until 60) flat[i] = 1f // >0.1% 亮尾抬 p99.9
        val st = AiChainProvider.normStats(flat, 64, 64)
        assertEquals(0.02f, st.sigma, 1e-6f)
        assertTrue(st.sigmaClipped)
        // 棋盘噪声: sigma 应在 clip 区间内且 > 下限
        val noisy = FloatArray(128 * 128 * 3)
        for (y in 0 until 128) for (x in 0 until 128) {
            val v = if ((x + y) % 2 == 0) 0.30f else 0.34f
            val i = (y * 128 + x) * 3
            noisy[i] = v; noisy[i + 1] = v; noisy[i + 2] = v
        }
        for (i in 0 until 200) noisy[i] = 1f
        val st2 = AiChainProvider.normStats(noisy, 128, 128)
        assertTrue(st2.sigma in 0.02f..0.3f)
        assertTrue(st2.sigma > 0.02f)
        // 归一 clip [-1,5]
        val norm = AiChainProvider.normalize(
            floatArrayOf(-1f, 0.3f, 10f), st)
        assertEquals(-1f, norm[0], 1e-6f)
        assertEquals(5f, norm[2], 1e-6f)
    }

    @Test fun fp16RoundTrip() {
        for (v in floatArrayOf(0f, 0.02f, 0.16625f, 0.3f, 1f, -1f, 5f)) {
            val back = AiChainProvider.fp16BitsToFloat(
                AiChainProvider.floatToFp16Bits(v))
            assertTrue("$v -> $back", abs(back - v) < 0.01f)
        }
        // sigma 通道原值打包
        val packed = AiChainProvider.packDenoiseTile(
            FloatArray(512 * 512 * 3), 0.16625f)
        assertEquals(4 * 512 * 512, packed.size)
        val s = AiChainProvider.fp16BitsToFloat(packed[3 * 512 * 512])
        assertTrue(abs(s - 0.16625f) < 0.001f)
    }

    @Test fun stageDegradeIndependent() {
        // 双开 + 无包 + 无运行时: 两阶段各自 reason
        val plan = AiChainProvider.stagePlan(true, true,
            NoxPack.Status(NoxPack.State.NO_PACK), false)
        assertEquals("inference_failed", plan.denoiseReason)
        assertEquals("no_model_pack", plan.shrinkReason)
        // 包就绪 + 无运行时: shrink inference_failed
        val plan2 = AiChainProvider.stagePlan(false, true,
            NoxPack.Status(NoxPack.State.READY), false)
        assertEquals("inference_failed", plan2.shrinkReason)
        // 运行时就绪: 两阶段可进推理
        val plan3 = AiChainProvider.stagePlan(true, true,
            NoxPack.Status(NoxPack.State.READY), true)
        assertEquals("", plan3.denoiseReason)
        assertEquals("", plan3.shrinkReason)
    }

    @Test fun fakeRuntimeDenoiseIdentity() {
        // fake runtime: 原样回 RGB 三通道 (验 tiling/混合/逆变换)
        val fake = object : AiChainProvider.AiInferenceRuntime {
            override val name = "fake"
            override fun runDenoise(inputFp16: ShortArray): ShortArray =
                inputFp16.copyOfRange(0, 3 * 512 * 512)
            override fun runNox(input: FloatArray): FloatArray = input
        }
        val w = 700; val h = 600
        val rgb = FloatArray(w * h * 3)
        for (i in rgb.indices) rgb[i] = 0.25f + 0.1f * ((i % 97) / 97f)
        val res = AiChainProvider.denoiseStarless(rgb, w, h, fake)
        assertTrue(res.tiles >= 4)
        var maxDiff = 0f
        for (i in rgb.indices)
            maxDiff = maxOf(maxDiff, abs(res.denoisedRgb[i] - rgb[i]))
        // fp16 量化 + 羽化混合后应近恒等
        assertTrue("maxDiff=$maxDiff", maxDiff < 0.01f)
        val nox = AiChainProvider.noxStarless(rgb, w, h, fake)
        var maxDiff2 = 0f
        for (i in rgb.indices)
            maxDiff2 = maxOf(maxDiff2, abs(nox.starlessRgb[i] - rgb[i]))
        assertTrue("nox maxDiff=$maxDiff2", maxDiff2 < 1e-5f)
    }

    @Test fun sigmaCapAndLandscapeGate() {
        // 强棋盘噪声 sigma 原始 >0.06 -> 输入钳 0.06 cap_hit
        val noisy = FloatArray(128 * 128 * 3)
        for (y in 0 until 128) for (x in 0 until 128) {
            val v = if ((x + y) % 2 == 0) 0.2f else 0.8f
            val i = (y * 128 + x) * 3
            noisy[i] = v; noisy[i + 1] = v; noisy[i + 2] = v
        }
        val st = AiChainProvider.normStats(noisy, 128, 128)
        assertTrue("raw=${st.sigmaRaw}", st.sigmaRaw > 0.06f)
        assertEquals(0.06f, st.sigma, 1e-6f)
        assertTrue(st.sigmaCapHit)
        assertTrue(st.diag().contains("cap_hit=1"))
        assertTrue(st.diag().contains("alpha=1.00"))
        // 常量图 sigma 下限不触发钳
        val flat = AiChainProvider.normStats(FloatArray(64 * 64 * 3) { 0.5f + (it % 3) * 0.001f }, 64, 64)
        assertEquals(0.02f, flat.sigma, 1e-6f)
        assertTrue(!flat.sigmaCapHit)
        // 景观场景门控关优先于运行时缺失; 非景观不变
        val land = AiChainProvider.stagePlan(true, false, null, true, landscape = true)
        assertEquals("scene_landscape", land.denoiseReason)
        val sky = AiChainProvider.stagePlan(true, false, null, true, landscape = false)
        assertEquals("", sky.denoiseReason)
        val off = AiChainProvider.stagePlan(false, false, null, false, landscape = true)
        assertEquals("", off.denoiseReason)
    }
}
