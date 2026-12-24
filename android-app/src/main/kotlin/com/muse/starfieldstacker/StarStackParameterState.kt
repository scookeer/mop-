package com.muse.starfieldstacker

/**
 * Immutable UI/processing parameter snapshot.
 * Compose owns edits; MainActivity converts this snapshot to NativeEngine.Options.
 * Integer choice values intentionally retain the existing engine/UI option ordering.
 */
data class StarStackParameterState(
    val mode: Int = 0,
    val horizon: Float = 0.5f,
    val options: Map<String, Boolean> = defaultOptions,
    val choices: Map<String, Int> = defaultChoices,
    /** SPCC 目标中心 hint 原文 (度或时分秒, SpccPack 解析); 空=未填。 */
    val spccHintRaText: String = "",
    val spccHintDecText: String = ""
) {
    fun withSpccHint(ra: String, dec: String): StarStackParameterState =
        copy(spccHintRaText = ra, spccHintDecText = dec)
    fun withBoolean(key: String, value: Boolean): StarStackParameterState =
        if (key in booleanKeys) copy(options = options + (key to value)) else this

    fun withChoice(key: String, value: Int): StarStackParameterState =
        if (key in choiceKeys) copy(choices = choices + (key to value.coerceAtLeast(0))) else this

    /** 一键预设: 只批量设置已有选项, 不引入新的引擎参数。 */
    fun withPreset(preset: QuickPreset): StarStackParameterState = when (preset) {
        QuickPreset.FAST -> copy(
            options = options + mapOf(
                "gradient" to true, "meteor" to true, "purity" to true, "fast" to true,
                "ground_denoise" to false, "quality_reject" to false, "quality_weight" to false,
                "normalize_bg" to false, "exposure_match" to false, "despeckle" to false,
                "star_round" to false, "cubic" to false
            ),
            choices = choices + mapOf("chroma_nr" to 0, "tone" to 0, "milky_way" to 0, "trail_fade" to 0, "trail_gap_fill" to 0,
                "gradient_level" to 1, "denoise_level" to 0)
        )
        // 标准 = 原“恢复推荐设置”, 逐项保持不变
        QuickPreset.STANDARD -> copy(
            options = options + mapOf(
                "ground_denoise" to true, "gradient" to true, "meteor" to true, // v68.33 地面时序合成默认开
                "purity" to true, "cubic" to false, "despeckle" to false,
                "quality_reject" to true, "quality_weight" to true,
                "normalize_bg" to true, "exposure_match" to false, "star_round" to false, "fast" to false
            ),
            choices = choices + mapOf("chroma_nr" to 0, "tone" to 0, "milky_way" to 0, "trail_fade" to 0, "trail_gap_fill" to 0,
                "gradient_level" to 1, "denoise_level" to 0)
        )
        // 细节优先 = 标准 + 加强彩噪抑制
        QuickPreset.DETAIL -> withPreset(QuickPreset.STANDARD).let {
            it.copy(choices = it.choices + mapOf("chroma_nr" to 1))
        }
    }

    companion object {
        val booleanKeys = setOf(
            "gradient", "meteor", "purity", "fast", "ground_denoise", "quality_reject",
            "quality_weight", "normalize_bg", "exposure_match", "despeckle", "star_round", "cubic", "hdr_bracket",
            "dark_subtract", "tone_deepsky", "spcc"
        )
        val choiceKeys = setOf("milky_way", "format", "tone", "trail_fade", "trail_gap_fill", "chroma_nr", "gradient_level", "denoise_level", "partial_mode", "drizzle", "drizzle_pixfrac")
        // v68.31: ground_denoise (地面时序合成) 默认开, 开关保留, 关回参考帧冻结
        val defaultOptions = mapOf(
            "gradient" to true, "meteor" to true, "purity" to true, "fast" to false,
            "ground_denoise" to true, "quality_reject" to false, "quality_weight" to false,
            "normalize_bg" to false, "exposure_match" to false, "despeckle" to false, "star_round" to false, "cubic" to false, "hdr_bracket" to false,
            // v68.30 深空档: 主暗场相减默认关 (需暗场/偏置帧, 开而无帧引擎明确报错);
            // 深空调性默认开, 但仅纯天空 (深空) 模式生效 (Policy 门控), 地景默认不变。
            "dark_subtract" to false, "tone_deepsky" to true,
            // v68.32 SPCC opt-in 默认关; 基础星表包随 APK (Gaia DR3 G<=11)
            "spcc" to false
        )
        val defaultChoices = mapOf(
            "milky_way" to 0, "format" to 0, "tone" to 0, "trail_fade" to 0, "trail_gap_fill" to 0, "chroma_nr" to 0,
            "gradient_level" to 1, "denoise_level" to 0, "partial_mode" to 0, // v68.24 默认轻档保细节; partial_mode 0平均/1冻参考/2中值
            // v68.45 深空 drizzle (实验, 默认关): 0关/1=1.5x/2=2x; pixfrac 档 0.6/0.7/0.8/0.9/1.0 默认 0.7 (索引1, 子集最优)
            "drizzle" to 0, "drizzle_pixfrac" to 1
        )
    }
}


/** 界面上的三档一键预设。 */
enum class QuickPreset(val label: String, val hint: String) {
    FAST("快速", "关闭帧质量分析，处理最快"),
    STANDARD("标准", "推荐设置：自动剔帧、加权、背景归一化"),
    DETAIL("细节优先", "标准 + 加强彩噪抑制")
}
