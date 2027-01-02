package com.muse.starfieldstacker

/**
 * Resolves UI preferences into a mode-safe set of engine options.
 * Preferences remain untouched when users switch modes; only the effective
 * options sent to the native engine are scoped to the selected workflow.
 */
internal data class EffectivePhotographyOptions(
    val groundDenoise: Boolean,
    val meteor: Boolean,
    val qualityReject: Boolean,
    val qualityWeight: Boolean,
    val normalizeBg: Boolean,
    val exposureMatch: Boolean,
    val hdrBracket: Boolean,
    val partialMode: Int,
    val trailFade: Int,
    val trailGapFill: Int,
    /** 流星加强档位 (0关默认/1仅弱档/2全档); 仅流星融合模式且流星保留开时生效。 */
    val meteorEnhance: Int,
    /** 加强意图档 (Policy 清零前偏好, diag 对账用)。 */
    val meteorEnhanceRequested: Int,
    val clipChromaGuard: Boolean,
    val darkSubtract: Boolean,
    val toneDeepsky: Boolean,
    val spcc: Boolean,
    /** Winsorized 离群拒绝 (默认关=legacy); 星点对齐模式生效。 */
    val rejectWinsor: Boolean,
    /** CFA 拜耳域校准 (默认开, 有校准帧才触发; 关=legacy RGB 路径)。 */
    val calibCfa: Boolean,
    /** 主偏置相减 (默认开=CFA 恒减; 关=偏置只扣平场/坏点)。 */
    val biasSubtract: Boolean,
    /** 深空 drizzle 倍数 (0=关, 1.5/2.0); 仅深空模式生效。 */
    val drizzleScale: Float,
    /** drizzle 意图倍数 (清零前偏好)。 */
    val drizzleRequestedScale: Float,
    /** drizzle drop 边长 pixfrac (0.6..1.0)。 */
    val drizzlePixfrac: Float,
    /** 背景提取 (默认关); 星点对齐模式生效。 */
    val bgExtract: Boolean,
    /** 缩星候选 (默认关); 星点对齐模式生效。 */
    val starShrinkNox: Boolean,
    /** AI降噪候选 (默认关, 与缩星独立); 星点对齐模式生效。 */
    val aiDenoise: Boolean,
    /** S1超峰实验档 (默认关); 星点对齐模式生效。 */
    val starShrinkS1Exceed: Boolean,
    val horizon: Float
)

internal object PhotographyWorkflowPolicy {
    fun resolve(state: StarStackParameterState): EffectivePhotographyOptions {
        val mode = PhotographyMode.fromWorkflowId(state.mode)
        val options = state.options
        val choices = state.choices
        val aligned = mode == PhotographyMode.LANDSCAPE ||
            mode == PhotographyMode.SKY || mode == PhotographyMode.METEOR ||
            mode == PhotographyMode.COMET

        return EffectivePhotographyOptions(
            // v68.31 地面时序合成地景默认开 (偏好缺省视为开, 用户关后保留; 仅地景模式)
            groundDenoise = mode.supportsGroundDenoise && (options["ground_denoise"] ?: true),
            // The native flag also gates fixed-pattern suppression in trails.
            // Keep the user's engine preference for non-meteor modes, while the
            // dedicated meteor workflow always forces preservation on.
            meteor = mode.requiresMeteorFusion || (options["meteor"] ?: false),
            qualityReject = aligned && (options["quality_reject"] ?: false),
            qualityWeight = aligned && (options["quality_weight"] ?: false),
            normalizeBg = aligned && (options["normalize_bg"] ?: false),
            exposureMatch = aligned && (options["exposure_match"] ?: false),
            hdrBracket = aligned && (options["hdr_bracket"] ?: false),
            partialMode = if (aligned) (choices["partial_mode"] ?: 0).coerceIn(0, 2) else 0,
            trailFade = if (mode.supportsTrailFade) (choices["trail_fade"] ?: 0).coerceIn(0, 3) else 0,
            trailGapFill = if (mode.supportsTrailFade) (choices["trail_gap_fill"] ?: 0).coerceIn(0, 3) else 0,
            // 流星加强只作用可信轨迹 (引擎置信门); 流星保留关/非融合模式强制 0,
            // 偏好原样保留不静默清, diag requested/effective 由引擎同口径回。
            meteorEnhance = if (mode.supportsMeteorFusion &&
                (mode.requiresMeteorFusion || (options["meteor"] ?: false)))
                (choices["meteor_enhance"] ?: 0).coerceIn(0, 2) else 0,
            meteorEnhanceRequested = (choices["meteor_enhance"] ?: 0).coerceIn(0, 2),
            clipChromaGuard = aligned && (options["clip_chroma_guard"] ?: true),
            // v68.30 深空档只在纯天空 (深空) 模式生效: 深空调性该模式默认开
            // (偏好缺省视为开, 用户关掉后保留), 主暗场相减默认关;
            // 地景等其它模式一律关, 默认行为不变。
            darkSubtract = mode.supportsDeepsky && (options["dark_subtract"] ?: false),
            toneDeepsky = mode.supportsDeepsky && (options["tone_deepsky"] ?: true),
            // SPCC 只在纯天空 (深空) 模式生效 (广角地景盲解不承诺)
            spcc = mode.supportsDeepsky && (options["spcc"] ?: false),
            rejectWinsor = aligned && (options["reject_winsor"] ?: false),
            calibCfa = aligned && (options["calib_cfa"] ?: true),
            biasSubtract = aligned && (options["bias_subtract"] ?: true),
            // v68.45 drizzle 只在纯天空 (深空) 模式生效, 默认关;
            // 与部分冻结/HDR 同开时引擎明确报错 (界面同区提示)。
            drizzleScale = if (mode.supportsDeepsky) {
                when ((choices["drizzle"] ?: 0).coerceIn(0, 2)) {
                    1 -> 1.5f
                    2 -> 2.0f
                    else -> 0f
                }
            } else 0f,
            drizzleRequestedScale = when ((choices["drizzle"] ?: 0).coerceIn(0, 2)) {
                1 -> 1.5f; 2 -> 2.0f; else -> 0f
            },
            drizzlePixfrac = listOf(0.6f, 0.7f, 0.8f, 0.9f, 1.0f)[
                (choices["drizzle_pixfrac"] ?: 1).coerceIn(0, 4)
            ],
            bgExtract = aligned && (options["bg_extract"] ?: false),
            starShrinkNox = aligned && (options["star_shrink_nox"] ?: false),
            aiDenoise = aligned && (options["ai_denoise"] ?: false),
            starShrinkS1Exceed = aligned && (options["star_shrink_s1exceed"] ?: false),
            horizon = if (mode.usesHorizonMask) state.horizon.coerceIn(0f, 1f) else 0.5f
        )
    }
}
