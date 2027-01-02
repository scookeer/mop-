package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test

/** 标准 ORT 降噪单开接线: 默认关、文件下发键空、阶段判定。 */
class OrtDenoiseWireTest {

    @Test fun optionsDefaultOffAndNoFiles() {
        val o = NativeEngine.Options()
        assertFalse(o.aiDenoise)
        assertFalse(o.starShrinkNox)
        assertEquals("", o.aiDenoiseDenoisedFile)
        assertEquals("", o.starShrinkStarlessFile)
        assertEquals(0f, o.aiDenoiseSigma, 0f)
    }

    @Test fun denoiseOnlyStagePlan() {
        // 降噪单开 + 运行时就绪 + 非景观: 可进推理 (编排下发
        // 未落地时引擎 no_model/no_starless 明示, 不在此假装)
        val plan = AiChainProvider.stagePlan(
            denoiseOn = true, shrinkOn = false,
            noxStatus = null, runtimeAvailable = true)
        assertEquals("", plan.denoiseReason)
        assertEquals("", plan.shrinkReason)
        // 运行时不可用: inference_failed 明示
        val noRt = AiChainProvider.stagePlan(
            denoiseOn = true, shrinkOn = false,
            noxStatus = null, runtimeAvailable = false)
        assertEquals("inference_failed", noRt.denoiseReason)
        // 景观门控优先
        val land = AiChainProvider.stagePlan(
            denoiseOn = true, shrinkOn = false,
            noxStatus = null, runtimeAvailable = true,
            landscape = true)
        assertEquals("scene_landscape", land.denoiseReason)
    }

    @Test fun standardOrtIncrementCaliber() {
        // AAR 1.32.0 落盘实测 (旧 26.61MB 估算已证伪)
        assertEquals(59_335_382L, OrtAiRuntime.AAR_BYTES)
        assertEquals(36_429_976L, OrtAiRuntime.ARM64_SO_BYTES)
        assertEquals(15_935_527L,
            OrtAiRuntime.APK_INCREMENT_COMPRESSED_SO)
        assertEquals(38_589_990L,
            OrtAiRuntime.APK_INCREMENT_STORED_SO)
        assertEquals(OrtAiRuntime.APK_INCREMENT_STORED_SO,
            OrtAiRuntime.APK_INCREMENT_EST)
        assertEquals(2_194_382L, AiChainProvider.DENOISE_BYTES)
    }
}
