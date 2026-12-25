package com.muse.starfieldstacker

import org.junit.Assert.*
import org.junit.Test

class PhotographyWorkflowPolicyTest {
    @Test fun landscapeOnlyReceivesGroundDenoiseAndHorizon() {
        val state = StarStackParameterState(
            mode = PhotographyMode.LANDSCAPE.workflowId,
            horizon = 0.82f,
            options = StarStackParameterState.defaultOptions + ("ground_denoise" to true)
        )
        val effective = PhotographyWorkflowPolicy.resolve(state)
        assertTrue(effective.groundDenoise)
        assertEquals(0.82f, effective.horizon, 0.0001f)
        assertEquals(0, effective.trailFade)
    }

    @Test fun skyModeDoesNotLeakLandscapeOrTrailSettings() {
        val state = StarStackParameterState(
            mode = PhotographyMode.SKY.workflowId,
            horizon = 0.91f,
            options = StarStackParameterState.defaultOptions + mapOf(
                "ground_denoise" to true,
                "quality_reject" to true,
                "quality_weight" to true,
                "normalize_bg" to true,
                "exposure_match" to true
            ),
            choices = StarStackParameterState.defaultChoices + ("trail_fade" to 3)
        )
        val effective = PhotographyWorkflowPolicy.resolve(state)
        assertFalse(effective.groundDenoise)
        assertEquals(0.5f, effective.horizon, 0.0001f)
        assertTrue(effective.qualityReject)
        assertTrue(effective.qualityWeight)
        assertTrue(effective.normalizeBg)
        assertTrue(effective.exposureMatch)
        assertEquals(0, effective.trailFade)
    }

    @Test fun meteorModeAlwaysEnablesMeteorFusion() {
        val state = StarStackParameterState(
            mode = PhotographyMode.METEOR.workflowId,
            options = StarStackParameterState.defaultOptions + ("meteor" to false)
        )
        assertTrue(PhotographyWorkflowPolicy.resolve(state).meteor)
    }

    @Test fun trailsOnlyReceivesTrailFadeAndNoAlignedFrameOptions() {
        val state = StarStackParameterState(
            mode = PhotographyMode.TRAILS.workflowId,
            options = StarStackParameterState.defaultOptions + mapOf(
                "meteor" to true,
                "quality_reject" to true,
                "quality_weight" to true,
                "normalize_bg" to true,
                "exposure_match" to true,
                "ground_denoise" to true
            ),
            choices = StarStackParameterState.defaultChoices + ("trail_fade" to 2)
        )
        val effective = PhotographyWorkflowPolicy.resolve(state)
        // The native flag also enables fixed-pattern suppression in trails.
        assertTrue(effective.meteor)
        assertFalse(effective.groundDenoise)
        assertFalse(effective.qualityReject)
        assertFalse(effective.qualityWeight)
        assertFalse(effective.normalizeBg)
        assertFalse(effective.exposureMatch)
        assertEquals(2, effective.trailFade)
    }

    @Test fun switchingModesDoesNotMutateSavedPreferences() {
        val state = StarStackParameterState(
            mode = PhotographyMode.TRAILS.workflowId,
            options = StarStackParameterState.defaultOptions + ("ground_denoise" to true)
        )
        PhotographyWorkflowPolicy.resolve(state)
        assertTrue(state.options["ground_denoise"] == true)
    }

    @Test fun deepskyToneDefaultsOnInSkyModeOnlyAndDarkSubtractDefaultsOff() {
        val sky = PhotographyWorkflowPolicy.resolve(
            StarStackParameterState(mode = PhotographyMode.SKY.workflowId))
        assertTrue(sky.toneDeepsky)
        assertFalse(sky.darkSubtract)
        // 用户在深空模式关掉深空档后保留关; 开主暗场相减只在该模式生效
        val skyOff = PhotographyWorkflowPolicy.resolve(StarStackParameterState(
            mode = PhotographyMode.SKY.workflowId,
            options = StarStackParameterState.defaultOptions + mapOf(
                "tone_deepsky" to false, "dark_subtract" to true)))
        assertFalse(skyOff.toneDeepsky)
        assertTrue(skyOff.darkSubtract)
        // 地景默认不变: 即使偏好里两项都开, 有效值一律关
        val landscape = PhotographyWorkflowPolicy.resolve(StarStackParameterState(
            mode = PhotographyMode.LANDSCAPE.workflowId,
            options = StarStackParameterState.defaultOptions + mapOf(
                "tone_deepsky" to true, "dark_subtract" to true)))
        assertFalse(landscape.toneDeepsky)
        assertFalse(landscape.darkSubtract)
    }

    @Test fun clipChromaGuardSwitchIsTruthful() {
        // v70 第④期幽灵键给开关: 默认开与此前恒开一致 (对齐模式)
        val landscape = PhotographyWorkflowPolicy.resolve(
            StarStackParameterState(mode = PhotographyMode.LANDSCAPE.workflowId))
        assertTrue(landscape.clipChromaGuard)
        // 用户关掉后有效值真关 (NativeEngine 下发 clip_chroma_guard=0)
        val off = PhotographyWorkflowPolicy.resolve(StarStackParameterState(
            mode = PhotographyMode.LANDSCAPE.workflowId,
            options = StarStackParameterState.defaultOptions + ("clip_chroma_guard" to false)))
        assertFalse(off.clipChromaGuard)
        // 星轨 Policy 强制关 (与给开关前下发 =0 一致), 开关不在星轨显示
        val trails = PhotographyWorkflowPolicy.resolve(
            StarStackParameterState(mode = PhotographyMode.TRAILS.workflowId))
        assertFalse(trails.clipChromaGuard)
        assertTrue(StarStackParameterState.booleanKeys.contains("clip_chroma_guard"))
        assertEquals(true, StarStackParameterState.defaultOptions["clip_chroma_guard"])
    }

    @Test fun calibCfaDefaultsOnAlignedModesOnly() {
        // v71 用户拍板: CFA 有校准帧时默认开 (无帧门控在 MainActivity);
        // Policy 层对齐模式默认开, 用户关后保留, 非对齐模式一律关。
        assertEquals(true, StarStackParameterState.defaultOptions["calib_cfa"])
        val landscape = PhotographyWorkflowPolicy.resolve(
            StarStackParameterState(mode = PhotographyMode.LANDSCAPE.workflowId))
        assertTrue(landscape.calibCfa)
        val off = PhotographyWorkflowPolicy.resolve(StarStackParameterState(
            mode = PhotographyMode.LANDSCAPE.workflowId,
            options = StarStackParameterState.defaultOptions + ("calib_cfa" to false)))
        assertFalse(off.calibCfa)
        val trails = PhotographyWorkflowPolicy.resolve(
            StarStackParameterState(mode = PhotographyMode.TRAILS.workflowId))
        assertFalse(trails.calibCfa)
    }

    @Test fun drizzleDefaultsOffAndOnlySkyModeScales() {
        val sky = PhotographyWorkflowPolicy.resolve(
            StarStackParameterState(mode = PhotographyMode.SKY.workflowId))
        assertEquals(0f, sky.drizzleScale, 0.0001f)
        assertEquals(0.7f, sky.drizzlePixfrac, 0.0001f)
        val sky2x = PhotographyWorkflowPolicy.resolve(StarStackParameterState(
            mode = PhotographyMode.SKY.workflowId,
            choices = StarStackParameterState.defaultChoices + mapOf(
                "drizzle" to 2, "drizzle_pixfrac" to 3)))
        assertEquals(2.0f, sky2x.drizzleScale, 0.0001f)
        assertEquals(0.9f, sky2x.drizzlePixfrac, 0.0001f)
        val sky15 = PhotographyWorkflowPolicy.resolve(StarStackParameterState(
            mode = PhotographyMode.SKY.workflowId,
            choices = StarStackParameterState.defaultChoices + ("drizzle" to 1)))
        assertEquals(1.5f, sky15.drizzleScale, 0.0001f)
        // 地景即使偏好开 drizzle, 有效值一律关 (引擎亦明确报错兜底)
        val landscape = PhotographyWorkflowPolicy.resolve(StarStackParameterState(
            mode = PhotographyMode.LANDSCAPE.workflowId,
            choices = StarStackParameterState.defaultChoices + ("drizzle" to 2)))
        assertEquals(0f, landscape.drizzleScale, 0.0001f)
    }
}
