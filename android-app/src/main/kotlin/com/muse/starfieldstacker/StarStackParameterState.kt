package com.muse.starfieldstacker

/**
 * Immutable UI/processing parameter snapshot.
 * Compose owns edits; MainActivity converts this snapshot to NativeEngine.Options.
 * Integer choice values intentionally retain the existing engine/UI option ordering.
 *
 * v70 第①期: 幽灵参数 cubic/despeckle/star_round 已清状态 (见 PHASE1.md)。
 * despeckle/star_round 从未下发引擎; cubic 的引擎有效值由引擎按模式决定
 * (v70 策略 A: 深空档 lanczos3、地景/纯天空非深空档 bilinear, rust job.rs 分模式默认), 界面开关无法如实
 * 表达且关不掉深空档的引擎默认, 故不设开关、不再从旧快照恢复该键。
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

    /**
     * 恢复/持久化读回后的统一钳制: workflowId 归一化 (窄带 5 回退地景,
     * 不重编号)、horizon 钳 0..1、分段值钳到已知档位、未知键丢弃
     * (旧快照里的 cubic/despeckle/star_round 在此被清掉, 不再静默下发)、
     * 流星模式强制 meteor=true 与界面/Policy 口径一致 (下发值不变,
     * Policy 本就强制)。
     */
    fun sanitized(): StarStackParameterState {
        val workflow = PhotographyMode.fromWorkflowId(mode)
        val cleanOptions = defaultOptions.mapValues { (key, default) -> options[key] ?: default }
        val cleanChoices = defaultChoices.mapValues { (key, default) ->
            (choices[key] ?: default).coerceIn(choiceRanges[key] ?: 0..Int.MAX_VALUE)
        }
        return copy(
            mode = workflow.workflowId,
            horizon = if (horizon.isFinite()) horizon.coerceIn(0f, 1f) else 0.5f,
            options = if (workflow.requiresMeteorFusion) cleanOptions + ("meteor" to true) else cleanOptions,
            choices = cleanChoices
        )
    }

    /** 参数持久化编码 (SharedPreferences / Bundle 共用键名口径)。 */
    fun toPersistedValues(): Map<String, String> {
        val values = linkedMapOf(
            "mode_idx" to mode.toString(),
            "horizon" to horizon.toString(),
            "spcc_hint_ra" to spccHintRaText,
            "spcc_hint_dec" to spccHintDecText
        )
        options.forEach { (key, value) -> if (key in booleanKeys) values["option_$key"] = value.toString() }
        choices.forEach { (key, value) -> if (key in choiceKeys) values["choice_$key"] = value.toString() }
        return values
    }

    /**
     * 一键速度预设: 只批量设置已有选项, 不引入新的引擎参数。
     * 不触碰场景专属键 ground_denoise / meteor_enhance: 先场景后速度档时
     * 场景组合不被覆盖 (地景地面合成、流星仅弱加强保留); 需改这两键
     * 走场景预设或手动开关。
     */
    fun withPreset(preset: QuickPreset): StarStackParameterState = when (preset) {
        QuickPreset.FAST -> copy(
            options = options + mapOf(
                "gradient" to true, "meteor" to true, "purity" to true, "fast" to true,
                "quality_reject" to false, "quality_weight" to false,
                "normalize_bg" to false, "exposure_match" to false
            ),
            choices = choices + mapOf("chroma_nr" to 0, "tone" to 0, "milky_way" to 0, "trail_fade" to 0, "trail_gap_fill" to 0,
                "gradient_level" to 1, "denoise_level" to 0)
        )
        // 标准 = 原“恢复推荐设置”, 逐项保持不变
        QuickPreset.STANDARD -> copy(
            options = options + mapOf(
                "gradient" to true, "meteor" to true,
                "purity" to true,
                "quality_reject" to true, "quality_weight" to true,
                "normalize_bg" to true, "exposure_match" to false, "fast" to false
            ),
            choices = choices + mapOf("chroma_nr" to 0, "tone" to 0, "milky_way" to 0, "trail_fade" to 0, "trail_gap_fill" to 0,
                "gradient_level" to 1, "denoise_level" to 0)
        )
        // 细节优先 = 标准 + 加强彩噪抑制
        QuickPreset.DETAIL -> withPreset(QuickPreset.STANDARD).let {
            it.copy(choices = it.choices + mapOf("chroma_nr" to 1))
        }
    }

    /**
     * 一键场景预设 (深空/地景/流星): 只批量设置已有 mode/options/choices,
     * 不引入新引擎参数、不改默认值。布尔 18 + 分段 10 + mode 1;
     * 不触碰 horizon/spccHint/format/tl_ 与 trail_ 键。幂等。
     * AI 开关 (缩星/降噪) 不在正式树, 不入预设。
     * 应用后须 sanitized() + Policy, 冲突以 effective 为准 diag 明示。
     */
    fun withScenePreset(preset: ScenePreset): StarStackParameterState {
        val deep = preset == ScenePreset.DEEPSKY
        val land = preset == ScenePreset.LANDSCAPE
        val meteorScene = preset == ScenePreset.METEOR
        return copy(
            mode = preset.workflowId,
            options = options + mapOf(
                "gradient" to true, "meteor" to true, "purity" to true, "fast" to false,
                "ground_denoise" to land, "quality_reject" to true, "quality_weight" to true,
                // 判定: 只深空预设开, 地景/流星关; 全局默认关
                "normalize_bg" to deep, "exposure_match" to false, "hdr_bracket" to false,
                // 需暗场帧, 预设禁止静默开; spcc 需 hint; winsor variance default-off
                "dark_subtract" to false, "bias_subtract" to true, "calib_cfa" to true,
                "tone_deepsky" to deep, "spcc" to false, "reject_winsor" to false,
                "clip_chroma_guard" to true,
                // 深空候选 (合并判定待定), 须 diag 明示 effective
                "bg_extract" to deep
            ),
            choices = choices + mapOf(
                "meteor_enhance" to if (meteorScene) 1 else 0,
                "chroma_nr" to if (deep) 1 else 0,
                "gradient_level" to 1, "denoise_level" to 0, "tone" to 0, "milky_way" to 0,
                "partial_mode" to 0, "drizzle" to 0, "drizzle_pixfrac" to 1, "tiff_domain" to 0
            )
        )
    }

    companion object {
        val booleanKeys = setOf(
            "gradient", "meteor", "purity", "fast", "ground_denoise", "quality_reject",
            "quality_weight", "normalize_bg", "exposure_match", "hdr_bracket",
            "dark_subtract", "bias_subtract", "tone_deepsky", "spcc", "reject_winsor", "calib_cfa",
            // v70 第④期幽灵键定性: clip_chroma_guard 给开关 (见 defaultOptions 注)
            "clip_chroma_guard", "bg_extract", "star_shrink_nox", "ai_denoise", "screen_history",
            // 进阶延时摄影开关 (只在 workflowId=7 生效, 堆栈 Policy 不读):
            // 去闪烁/星点对齐/地面冻结, 默认全开, 开/关成片可对比。
            "tl_deflicker", "tl_align", "tl_ground_freeze"
        )
        val choiceKeys = setOf("milky_way", "format", "tone", "trail_fade", "trail_gap_fill", "chroma_nr", "gradient_level", "denoise_level", "partial_mode", "drizzle", "drizzle_pixfrac", "tl_fps", "tl_res", "tl_stride", "tiff_domain", "meteor_enhance")
        /** 各分段参数的合法档位范围, 与界面选项数一致; 恢复时钳制, 防旧快照越界。 */
        val choiceRanges = mapOf(
            "milky_way" to 0..2, "format" to 0..4, "tone" to 0..2,
            "trail_fade" to 0..3, "trail_gap_fill" to 0..3, "chroma_nr" to 0..1,
            "gradient_level" to 0..2, "denoise_level" to 0..2, "partial_mode" to 0..2,
            "drizzle" to 0..2, "drizzle_pixfrac" to 0..4,
            // 延时分段: 帧率 12/24/30、分辨率 720p/1080p/原图封顶、抽帧 1/2/3/5
            "tl_fps" to 0..2, "tl_res" to 0..2, "tl_stride" to 0..3,
            // TIFF 口径: 0 自动/1 线性/2 已成像 sRGB
            "tiff_domain" to 0..2,
            // 流星加强: 0关(默认)/1仅弱档/2全档, 与引擎 meteor_enhance 同口径
            "meteor_enhance" to 0..2
        )
        // v68.31: ground_denoise (地面时序合成) 默认开, 开关保留, 关回参考帧冻结
        val defaultOptions = mapOf(
            "gradient" to true, "meteor" to true, "purity" to true, "fast" to false,
            "ground_denoise" to true, "quality_reject" to false, "quality_weight" to false,
            "normalize_bg" to false, "exposure_match" to false, "hdr_bracket" to false, // 全局默认关 (引擎恒开靠明示文案, 关时成片不变)
            // v68.30 深空档: 主暗场相减默认关 (需暗场/偏置帧, 开而无帧引擎明确报错);
            // 深空调性默认开, 但仅纯天空 (深空) 模式生效 (Policy 门控), 地景默认不变。
            "dark_subtract" to false, "tone_deepsky" to true,
            // v68.32 SPCC opt-in 默认关; 基础星表包随 APK (Gaia DR3 G<=11)
            "spcc" to false,
            // v70 审计 B-07 Winsorized 拒绝: 默认关 (legacy 保锚,
            // 全量验证 M45 prom40 188->165 存疑), 高级选项显式开。
            "reject_winsor" to false,
            // v71 calib 修复轮后 CFA 拜耳域校准默认开 (用户拍板):
            // 仅在选了校准帧时实际触发 (MainActivity 门控), 无帧自动
            // 跳过不报错; 关回 legacy RGB 路径。旧存档已持久化的
            // false 保持用户原选择, 不强制迁移。
            "calib_cfa" to true,
            // calib 修复轮: 主偏置相减默认开 (CFA 恒减现行语义),
            // 可关 (偏置只扣平场/坏点); 旧存档无此键读回默认开。
            "bias_subtract" to true,
            // v70 第④期: clip_chroma_guard 原为幽灵键 (Policy 读 options 但
            // 状态里没有, 恒 true)。与 cubic 不同, 它关时 NativeEngine 真下发
            // clip_chroma_guard=0、引擎默认开, 开关能如实表达, 故给开关不清状态:
            // 默认开与此前恒开逐键一致 (对齐模式不写键走引擎默认; 星轨 Policy
            // 强制关、下发 =0, 亦与此前一致)。旧存档无此键读回默认开。
            "clip_chroma_guard" to true,
            // 背景提取默认关: 关时下发 bg_extract=0 钉死, 成片与 v72.2.1 一致
            "bg_extract" to false,
            // 缩星候选默认关: 关时下发 star_shrink_nox=0 钉死, 成片不变
            "star_shrink_nox" to false,
            // AI降噪候选默认关 (与缩星独立; 实验态二趟编排, 无包/失败 effective=0 明示)
            "ai_denoise" to false,
            // 筛片历史臂实验默认关: 关时不填充历史三键 (0/0/-1), 引擎历史臂不触发;
            // 系数 0.92/0.75 未真实标定, 开后 diag 明示 requested/effective/reason。
            "screen_history" to false,
            // 延时默认: 去闪烁/星点对齐/地面冻结全开 (进阶版口径);
            // 旧存档无此键读回默认开, 与新装一致。
            "tl_deflicker" to true, "tl_align" to true, "tl_ground_freeze" to true
        )
        val defaultChoices = mapOf(
            "milky_way" to 0, "format" to 0, "tone" to 0, "trail_fade" to 0, "trail_gap_fill" to 0, "chroma_nr" to 0,
            "gradient_level" to 1, "denoise_level" to 0, "partial_mode" to 0, // v68.24 默认轻档保细节; partial_mode 0平均/1冻参考/2中值
            // v68.45 深空 drizzle (实验, 默认关): 0关/1=1.5x/2=2x; pixfrac 档 0.6/0.7/0.8/0.9/1.0 默认 0.7 (索引1, 子集最优)
            "drizzle" to 0, "drizzle_pixfrac" to 1,
            // 延时默认: 24fps / 1080p / 不抽帧
            "tl_fps" to 1, "tl_res" to 1, "tl_stride" to 0, "tiff_domain" to 0,
            // 流星加强默认关: 旧存档无键读回 0, 关时成片与未加强逐字节一致
            "meteor_enhance" to 0
        )

        /**
         * 参数持久化读回: 缺键/坏值回默认, 未知键 (含已清的幽灵键) 忽略。
         * 旧版本从未写过这套键, 首次冷启动即全默认, 与旧行为一致。
         */
        fun fromPersistedValues(values: Map<String, String>): StarStackParameterState =
            StarStackParameterState(
                mode = values["mode_idx"]?.toIntOrNull() ?: 0,
                horizon = values["horizon"]?.toFloatOrNull() ?: 0.5f,
                options = defaultOptions.mapValues { (key, default) ->
                    values["option_$key"]?.toBooleanStrictOrNull() ?: default
                },
                choices = defaultChoices.mapValues { (key, default) ->
                    values["choice_$key"]?.toIntOrNull() ?: default
                },
                spccHintRaText = values["spcc_hint_ra"] ?: "",
                spccHintDecText = values["spcc_hint_dec"] ?: ""
            ).sanitized()
    }
}


/** 界面上的三档一键预设。 */
enum class QuickPreset(val label: String, val hint: String) {
    FAST("快速", "关闭帧质量分析，处理最快"),
    STANDARD("标准", "推荐设置：自动剔帧、加权、背景归一化"),
    DETAIL("细节优先", "标准 + 加强彩噪抑制")
}

/** 一键场景预设: 与速度档 QuickPreset 正交, 先场景后速度档。 */
enum class ScenePreset(val label: String, val hint: String, val workflowId: Int) {
    DEEPSKY("深空", "纯天空 + 深空调性 + 背景提取候选", 1),
    LANDSCAPE("地景", "地景堆栈 + 地面时序合成", 0),
    METEOR("流星", "流星摄影 + 弱流星加强", 3)
}
