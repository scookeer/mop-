package com.muse.starfieldstacker

/**
 * 静默失效防线: 单一 Kotlin 判定层 (v73 副本)。
 *
 * 判定放 Kotlin 而非引擎的理由: 引擎 result 已恒写多数
 * requested/effective 原始键 (spcc/hdr/calib/detect/reject),
 * 缺的是统一消费与明示; 引擎侧只补恒写三件套缺口
 * (drizzle/meteor/detect/hdr_reason/spcc_reason/tiff 非 TIFF
 * 路径/video 计数恒写), 判定/渲染集中在此一层, UI、summary
 * 首段、diag 三处共用同一份清单, 不会出现三处口径漂移。
 * pack_format 属 Kotlin 导出选择, 也在此层对账。
 *
 * 约定: requested/effective 恒有值; effective != requested 时
 * reason 必填枚举码; 引擎三件套缺键 => effective="?" +
 * reason=engine_version_mismatch, 不再用缺席表 0。
 */
object EffectiveChecklist {

    data class Entry(
        val feature: String,
        val label: String,
        val requested: String,
        val effective: String,
        val reason: String = "",
        val detail: String = ""
    ) {
        /** 请求了却没生效 (含缺键不明)。未请求不算未生效。 */
        val notEffective: Boolean
            get() = if (feature == "meteor") {
                // effective 是真实输出计数: 请求且计数为 0 才未生效
                requested == "1" && (effective.toLongOrNull() ?: 0L) == 0L
            } else {
                requested != "0" && requested.isNotEmpty() && effective != requested &&
                    reason != "auto_rule" && reason != "not_applicable" &&
                    reason != "mode_not_deepsky" && reason != "mode_not_meteor_fusion"
            }
    }

    data class DangerItem(val level: String, val label: String, val detail: String)

    fun reasonLabel(reason: String): String = when (reason) {
        "" -> ""
        "no_frames" -> "未选校准帧"
        "no_catalog", "catalog_unavailable" -> "星表包不可用"
        "missing_hint" -> "未填目标中心 RA/Dec"
        "invalid_hint" -> "目标中心 RA/Dec 无效"
        "not_solved", "solve_failed" -> "星图未解出"
        "rendered_input" -> "已成像输入不做此处理"
        "no_bracket" -> "未检出曝光包围（同曝光）"
        "conflict_disabled" -> "与冲突项同开被关"
        "auto_rule" -> "自动判定规则"
        "not_applicable" -> "非 TIFF 输入，不适用"
        "mode_not_deepsky" -> "非纯天空/深空模式，不适用（已明示清零）"
        "mode_not_meteor_fusion" -> "非流星融合模式，流星加强不适用（已明示清零）"
        "no_trusted_trails" -> "无可信流星轨迹，未加强"
        "locate_failed", "comet_failed" -> "彗核定位/双栈合成失败"
        "bad_hint" -> "彗核手动坐标格式无效"
        "engine_default_always_on" -> "引擎默认恒开（界面关不掉，已明示）"
        "engine_version_mismatch" -> "引擎结果缺三件套键，版本不匹配"
        "not_run" -> "任务未跑到此步（早期失败）"
        "no_trails" -> "无可用流星轨迹"
        "insufficient_frames" -> "帧数不足"
        "no_growth_data" -> "无星轨生长数据"
        "no_linear_planes" -> "无 16 位线性平面，降级产出"
        "missing_lin16" -> "无 16 位线性平面（lin16），已降级为 PNG 8 位"
        "conflict_disp16" -> "与 16 位导出冲突，AI 未生效（启动前已明示）"
        "export_failed" -> "导出失败"
        "spec_off" -> "界面已关"
        "no_meteor_output" -> "流星融合零输出"
        "conflict_hdr" -> "与 HDR 包围冲突未生效"
        "conflict_partial" -> "与部分冻结冲突未生效"
        "not_applied" -> "请求未应用"
        "frames_present_not_applied" -> "校准帧在场但未应用"
        "cfa_not_applied_legacy_fallback" -> "CFA 未应用，回退 legacy 路径"
        "purity_off" -> "纯净降噪已关，σ 截断不执行"
        "deepsky_glow_skipped" -> "深空档跳过天光减除，强度档未施加"
        "landscape_level_not_applied" -> "地景线性梯度去除不消费强度档"
        "gradient_off" -> "去光污染已关"
        "sky_flatten_off" -> "天空拉平已关"
        "coarse_only" -> "轻档只做粗网格拉平"
        "legacy_spec_key" -> "旧键 interp_cubic 指定（主机兼容）"
        "drizzle_kernel_replaces_warp" -> "drizzle 核替代重采样核"
        else -> reason
    }

    private fun missing(feature: String, label: String, requested: String, key: String) =
        Entry(feature, label, requested, "?", "engine_version_mismatch", "缺键 $key")

    /**
     * 由 spec 键表 + 引擎 result 键表组装对账清单。
     * spec 为 NativeEngine 实际下发的键 (恒写口径), result 为引擎回读。
     */
    fun build(spec: Map<String, String>, result: Map<String, String>): List<Entry> {
        val out = ArrayList<Entry>()
        fun req(key: String, def: String = "0") = spec[key] ?: def

        // SPCC
        run {
            val requested = result["spcc_requested"] ?: req("spcc_requested")
            val eff = result["spcc_effective"]
            if (eff == null) out += missing("spcc", "SPCC 星色校准", requested, "spcc_effective")
            else {
                val reason = result["spcc_reason"] ?: result["spcc_unavailable_reason"] ?: ""
                out += Entry(
                    "spcc", "SPCC 星色校准", requested, eff,
                    if (requested == "1" && eff != "1") reason.ifEmpty { "not_solved" } else "",
                    result["spcc_label"] ?: ""
                )
            }
        }
        // HDR
        run {
            val requested = result["hdr_requested"] ?: req("hdr")
            val eff = result["hdr_effective"]
            if (eff == null) out += missing("hdr", "HDR 包围合成", requested, "hdr_effective")
            else out += Entry(
                "hdr", "HDR 包围合成", requested, eff,
                if (requested == "1" && eff != "1")
                    (result["hdr_reason"] ?: "").ifEmpty { "no_bracket" } else "",
                "增益 ${result["hdr_gain_min"] ?: "?"}..${result["hdr_gain_max"] ?: "?"}"
            )
        }
        // 校准 (CFA/legacy/无帧): requested 以界面意图键为准
        run {
            val counts = listOf("calib_dark_frames", "calib_bias_frames", "calib_flat_frames")
                .sumOf { result[it]?.toIntOrNull() ?: 0 }
            val uiRequested = req("calib_cfa_requested", req("calib_cfa"))
            val path = result["calib_effective"] ?: result["calib_path"]
            if (path == null) out += missing("calib", "校准帧", uiRequested, "calib_effective")
            else {
                val eff = if (path == "none") "0" else "1"
                val requested = if (uiRequested == "1" || counts > 0) "1" else "0"
                out += Entry(
                    "calib", "校准帧", requested, eff,
                    when {
                        requested == "1" && eff != "1" ->
                            (result["calib_reason"] ?: "").ifEmpty {
                                if (counts > 0) "frames_present_not_applied" else "no_frames"
                            }
                        // CFA 请求落 legacy: eff=1 但原因须明示回退
                        !(result["calib_reason"] ?: "").isEmpty() &&
                            result["calib_reason"] == "cfa_not_applied_legacy_fallback" ->
                            "cfa_not_applied_legacy_fallback"
                        else -> ""
                    },
                    "路径 $path · 暗/偏/平 ${result["calib_dark_frames"] ?: "?"}/" +
                        "${result["calib_bias_frames"] ?: "?"}/${result["calib_flat_frames"] ?: "?"} · " +
                        "警告 ${result["calib_warning_count"] ?: "?"}"
                )
            }
        }
        // 检测路径
        run {
            val path = result["detect_path"]
            val requested = result["detect_requested"] ?: "1"
            if (path == null) out += missing("detect", "星点检测", requested, "detect_path")
            else out += Entry(
                "detect", "星点检测", requested,
                result["detect_effective"] ?: if (path == "unknown") "0" else "1",
                // 批13: 透传引擎 detect_reason (失败 not_run),
                // 不硬编码误报版本不匹配
                if (path == "unknown")
                    (result["detect_reason"] ?: "").ifEmpty { "engine_version_mismatch" }
                else "",
                "路径 $path · 星数 ${result["detect_stars_min"] ?: "?"}..${result["detect_stars_max"] ?: "?"}"
            )
        }
        // drizzle
        run {
            val scale = spec["drizzle_scale"]?.toFloatOrNull() ?: 0f
            val intent = spec["drizzle_requested_scale"]?.toFloatOrNull() ?: scale
            val requested = result["drizzle_requested"] ?: if (scale > 1f || intent > 1f) "1" else "0"
            val eff = result["drizzle_effective"]
            if (eff == null) out += missing("drizzle", "drizzle 超分辨率", requested, "drizzle_effective")
            else out += Entry(
                "drizzle", "drizzle 超分辨率", requested, eff,
                if (requested == "1" && eff != "1")
                    (result["drizzle_reason"] ?: "").ifEmpty {
                        if (scale <= 1f && intent > 1f) "mode_not_deepsky" else "not_applied"
                    } else "",
                "scale ${result["drizzle_scale"] ?: "0"} · pixfrac ${result["drizzle_pixfrac"] ?: "-"}"
            )
        }
        // 流星融合 (只读对账, 不动守卫/加强逻辑)
        run {
            // 流星默认开: diag/summary 两行统一默认 "1",
            // 与引擎 spec.get_bool("meteor", true) 同口径
            val requested = result["meteor_requested"] ?: req("meteor", "1")
            val eff = result["meteor_effective"]
            if (eff == null) out += missing("meteor", "流星融合", requested, "meteor_effective")
            else out += Entry(
                "meteor", "流星融合", requested, eff,
                if (requested == "1" && (eff.toLongOrNull() ?: 0L) == 0L)
                    (result["meteor_reason"] ?: "").ifEmpty { "no_meteor_output" } else "",
                "注入 ${result["meteor_changed"] ?: "?"}px · 弱信号保留 ${result["weak_kept"] ?: "?"} 段"
            )
        }
        // 彗星双栈 (仅 job=comet 出条目; 三件套引擎恒写)
        if (spec["job"] == "comet" || result.containsKey("comet_requested")) {
            val requested = result["comet_requested"] ?: "1"
            val eff = result["comet_effective"]
            if (eff == null) out += missing("comet", "彗星双栈", requested, "comet_effective")
            else out += Entry(
                "comet", "彗星双栈", requested, eff,
                if (requested == "1" && eff != "1")
                    (result["comet_reason"] ?: "").ifEmpty { "comet_failed" } else "",
                "中心 ${result["comet_center"] ?: "-"} · 速度 ${result["comet_velocity"] ?: "-"} · " +
                    "亮度门 ${result["comet_adaptive_effective"] ?: spec["comet_adaptive"] ?: "?"}"
            )
        }
        // 流星加强 (结构化三件套; 意图清零明示)
        run {
            val requested = result["meteor_enhance_requested"]
                ?: req("meteor_enhance_requested", req("meteor_enhance"))
            val eff = result["meteor_enhance_effective"]
            if (eff == null) out += missing("meteor_enhance", "流星加强", requested, "meteor_enhance_effective")
            else out += Entry(
                "meteor_enhance", "流星加强", requested, eff,
                if (requested != "0" && eff == "0")
                    (result["meteor_enhance_reason"] ?: "").ifEmpty { "no_trusted_trails" } else "",
                "规划 ${result["meteor_enhance_planned"] ?: "?"} 条 · 加强像素 " +
                    "${result["meteor_enhance_applied_px"] ?: "?"}"
            )
        }
        // 背景提取 (默认关, requested/effective 引擎同口径)
        run {
            val requested = result["bg_extract_requested"] ?: req("bg_extract", "0")
            val eff = result["bg_extract_effective"]
            if (eff == null) out += missing("bg_extract", "背景梯度提取", requested, "bg_extract_effective")
            else out += Entry(
                "bg_extract", "背景梯度提取", requested, eff,
                if (requested == "1" && eff != "1") "not_applied" else "",
                result["bg_extract_diag"] ?: ""
            )
        }
        // 缩星候选 (默认关, requested/effective/reason 引擎同口径)
        run {
            val requested = result["star_shrink_requested"] ?: req("star_shrink_nox", "0")
            val eff = result["star_shrink_effective"]
            if (eff == null) out += missing("star_shrink_nox", "缩星(noX候选)", requested, "star_shrink_effective")
            else out += Entry(
                "star_shrink_nox", "缩星(noX候选)", requested, eff,
                if (requested == "1" && eff != "1") (result["star_shrink_reason"] ?: "").ifEmpty { "no_starless" } else "",
                result["star_shrink_diag"] ?: ""
            )
        }
        // S1超峰实验档 (默认关; ncnn full25 starless 供给,
        // 无资产/失败 eff0 明示 reason)
        run {
            val requested = result["s1exceed_requested"] ?: req("star_shrink_s1exceed", "0")
            val eff = result["s1exceed_effective"]
            if (eff == null) out += missing("star_shrink_s1exceed", "缩星S1超峰(实验)", requested, "s1exceed_effective")
            else out += Entry(
                "star_shrink_s1exceed", "缩星S1超峰(实验)", requested, eff,
                if (requested == "1" && eff != "1") (result["s1exceed_reason"] ?: "").ifEmpty { "no_model_pack" } else "",
                result["s1exceed_diag"] ?: ""
            )
        }
        // AI降噪候选 (默认关; 实验态二趟编排, 无包/失败 reason 明示)
        run {
            val requested = result["ai_denoise_requested"] ?: req("ai_denoise", "0")
            val eff = result["ai_denoise_effective"]
            if (eff == null) out += missing("ai_denoise", "AI降噪(mi li候选)", requested, "ai_denoise_effective")
            else out += Entry(
                "ai_denoise", "AI降噪(mi li候选)", requested, eff,
                if (requested == "1" && eff != "1") (result["ai_denoise_reason"] ?: "").ifEmpty { "no_model" } else "",
                (result["ai_denoise_diag"] ?: "") + " " + (result["ai_chain_diag"] ?: "")
            )
        }
        // 深空档调性: Policy 仅纯天空放行, 其余 aligned 模式
        // (地景/流星/彗星) 与非对齐模式一律清零; 此前 diag 无
        // 条目无 reason 静默清零, 现恒写对账明示。
        run {
            val requested = req("tone_deepsky_requested", req("tone_deepsky"))
            val eff = result["tone_deepsky_effective"] ?: req("tone_deepsky")
            out += Entry(
                "tone_deepsky", "深空档调性", requested, eff,
                if (requested == "1" && eff != "1") "mode_not_deepsky" else "",
                "mode ${spec["mode"] ?: "?"}"
            )
        }
        // TIFF 口径 (非 TIFF 输入引擎恒写 not_applicable)
        run {
            val requested = result["tiff_domain_requested"] ?: req("tiff_domain", "auto")
            val eff = result["tiff_domain_effective"]
            if (eff == null) out += missing("tiff_domain", "TIFF 输入口径", requested, "tiff_domain_effective")
            else out += Entry(
                "tiff_domain", "TIFF 输入口径", requested, eff,
                when {
                    eff == "not_applicable" -> "not_applicable"
                    requested == "auto" -> "auto_rule"
                    requested != eff -> "auto_rule"
                    else -> ""
                },
                "规则 ${result["tiff_domain_rule"] ?: "-"}"
            )
        }
        // 离群拒绝
        run {
            val requested = req("reject_winsor")
            val effPath = result["reject_effective"]
            if (effPath == null) out += missing("reject", "Winsorized 拒绝", requested, "reject_effective")
            else {
                val eff = if (effPath == "winsorized") "1" else "0"
                out += Entry(
                    "reject", "Winsorized 拒绝", requested, eff,
                    if (requested == "1" && eff != "1") "conflict_disabled" else "",
                    "路径 $effPath · 保留 ${result["reject_kept"] ?: "?"} · 拒绝 ${result["reject_rejected"] ?: "?"}"
                )
            }
        }
        // 逐帧背景归一化: 引擎默认恒开, 界面关时明示不静默 (不改默认保锚)
        run {
            val requested = req("norm_bg")
            val eff = result["norm_bg_effective"] ?: "1"
            out += Entry(
                "norm_bg", "逐帧背景归一化", requested, eff,
                if (requested == "0" && eff == "1") "engine_default_always_on" else "",
                "引擎默认恒开"
            )
        }
        // 流星雨视频数据 (craft_excluded/head_known 纳入对账)
        // requested 与流星融合行同源同默认 (引擎 meteor_requested,
        // 缺键默认开), 两行口径统一
        run {
            val requested = result["meteor_requested"] ?: req("meteor", "1")
            val trails = result["meteor_video_trails"]?.toIntOrNull()
            if (trails == null) out += missing("meteor_video", "流星雨视频数据", requested, "meteor_video_trails")
            else out += Entry(
                "meteor_video", "流星雨视频数据", requested,
                if (trails > 0) "1" else "0",
                if (requested == "1" && trails == 0) "no_trails" else "",
                "流星 $trails 条 · 飞行器排除 ${result["meteor_video_craft_excluded"] ?: "?"} 条 · " +
                    "头向已知 ${result["meteor_video_head_known"] ?: "?"} 条"
            )
        }
        // 星轨视频数据
        run {
            val requested = req("trail_growth")
            val frames = result["growth_frames"]?.toIntOrNull()
            if (frames == null) out += missing("startrail_video", "星轨视频数据", requested, "growth_frames")
            else out += Entry(
                "startrail_video", "星轨视频数据", requested,
                if (frames >= 10) "1" else "0",
                when {
                    requested == "1" && frames == 0 -> "no_growth_data"
                    requested == "1" && frames < 10 -> "insufficient_frames"
                    else -> ""
                },
                "生长帧 $frames"
            )
        }
        return out
    }

    fun effectiveCount(entries: List<Entry>): Int =
        entries.count {
            if (it.feature == "meteor") it.requested == "1" &&
                (it.effective.toLongOrNull() ?: 0L) > 0L
            else it.requested != "0" && it.effective == it.requested
        }

    fun notEffectiveCount(entries: List<Entry>): Int = entries.count { it.notEffective }

    /** 结果页对账条文案。 */
    fun barText(entries: List<Entry>): String =
        "已生效 ${effectiveCount(entries)} 项 · 未生效 ${notEffectiveCount(entries)} 项（点开看原因）"

    /** summary 首段 / diag 共用文本表。 */
    fun renderText(entries: List<Entry>): String {
        val sb = StringBuilder()
        sb.append("生效对账: ").append(barText(entries)).append('\n')
        for (e in entries) {
            sb.append("  ").append(e.label)
                .append(" 请求=").append(e.requested)
                .append(" 生效=").append(e.effective)
            if (e.reason.isNotEmpty()) {
                sb.append(" 原因=").append(e.reason)
                val lbl = reasonLabel(e.reason)
                if (lbl.isNotEmpty() && lbl != e.reason) sb.append("（").append(lbl).append("）")
            }
            if (e.detail.isNotEmpty()) sb.append(" · ").append(e.detail)
            sb.append('\n')
        }
        return sb.toString()
    }

    /** effective_checklist_b64 的 JSON 原文 (Kotlin 只渲染不判定已在此层判定)。 */
    fun renderJson(entries: List<Entry>): String {
        fun esc(s: String) = s.replace("\\", "\\\\").replace("\"", "\\\"")
            .replace("\n", "\\n")
        val sb = StringBuilder("[")
        entries.forEachIndexed { i, e ->
            if (i > 0) sb.append(',')
            sb.append("{\"feature\":\"").append(esc(e.feature))
                .append("\",\"label\":\"").append(esc(e.label))
                .append("\",\"requested\":\"").append(esc(e.requested))
                .append("\",\"effective\":\"").append(esc(e.effective))
                .append("\",\"reason\":\"").append(esc(e.reason))
                .append("\",\"detail\":\"").append(esc(e.detail)).append("\"}")
        }
        return sb.append(']').toString()
    }

    fun diagLines(entries: List<Entry>): String {
        val sb = StringBuilder()
        for (e in entries) {
            sb.append(e.feature).append("_requested=").append(e.requested).append('\n')
            sb.append(e.feature).append("_effective=").append(e.effective).append('\n')
            sb.append(e.feature).append("_reason=").append(e.reason).append('\n')
        }
        return sb.toString()
    }

    // ---------- 打包格式对账 (Kotlin 导出层) ----------

    fun formatName(fmt: Int): String = when (fmt) {
        FMT_PNG -> "png"; FMT_TIFF -> "tiff"; FMT_PNG16 -> "png16"
        FMT_FITS -> "fits"; else -> "jpg"
    }

    /** 导出计划: 选格式+现有平面 -> 实际写出格式/位深/降级原因/用户文案。
     *  保存与分享共用同一口径, 降级不得只落 diag、文案必须明示 (批9)。 */
    data class ExportPlan(
        val writeFmt: Int, val requested: String, val effective: String,
        val reason: String, val label: String, val ext: String
    )

    fun exportPlan(
        requestedFmt: Int, hasLin16: Boolean, hasLin32: Boolean, hasFloat: Boolean
    ): ExportPlan {
        val requested = formatName(requestedFmt)
        return when (requestedFmt) {
            FMT_PNG -> ExportPlan(FMT_PNG, requested, "png", "", "PNG（无损）", ".png")
            FMT_TIFF -> when {
                hasLin16 -> ExportPlan(FMT_TIFF, requested, "tiff16", "",
                    "TIFF 16 位（线性）", ".tif")
                hasFloat -> ExportPlan(FMT_TIFF, requested, "tiff16_float",
                    "float_planes", "TIFF 16 位（浮点平面，非线性）", ".tif")
                else -> ExportPlan(FMT_TIFF, requested, "0", "no_linear_planes",
                    "TIFF（无线性/浮点平面，无法导出）", ".tif")
            }
            FMT_PNG16 -> if (hasLin16)
                ExportPlan(FMT_PNG16, requested, "png16", "", "PNG 16 位（成品）", ".png")
            else ExportPlan(FMT_PNG16, requested, "png", "missing_lin16",
                "PNG 8 位（无 lin16，16 位已降级）", ".png")
            FMT_FITS -> when {
                hasLin32 -> ExportPlan(FMT_FITS, requested, "fits32", "",
                    "FITS 32 位浮点（线性）", ".fits")
                hasLin16 -> ExportPlan(FMT_FITS, requested, "fits16", "missing_lin32",
                    "FITS 16 位（线性，无 32 位平面）", ".fits")
                else -> ExportPlan(FMT_PNG, requested, "png", "no_linear_planes",
                    "PNG 8 位（无线性平面，FITS 已降级）", ".png")
            }
            else -> ExportPlan(FMT_JPG, requested, "jpg", "", "JPG", ".jpg")
        }
    }

    /**
     * 选格式 -> 实际产出清单对账。produced 为实际写出的主文件
     * 扩展名 (小写无点); 空 = 未产出。effective 带位深粒度
     * (tiff16/tiff16_float/png16/fits32/fits16), 不得按 requested
     * 映射掩盖降级 (批4/批9)。
     */
    fun packEntry(
        requestedFmt: Int, producedExt: String, hasLinearPlanes: Boolean,
        hasLin32: Boolean = false, hasFloat: Boolean = false
    ): Entry {
        val plan = exportPlan(requestedFmt, hasLinearPlanes, hasLin32, hasFloat)
        // 批9: 无降级时 requested 用粒度名 (tiff16/fits32), 与 effective 同口径,
        // 不因粒度改名误报未生效; 有降级时 requested 保留原格式名对账
        val requested = if (plan.reason.isEmpty()) plan.effective else formatName(requestedFmt)
        val produced = producedExt.lowercase()
        val effective = when {
            produced.isEmpty() -> "0"
            produced == plan.ext.removePrefix(".") ||
                (produced == "tiff" && plan.ext == ".tif") ||
                (produced == "jpeg" && plan.ext == ".jpg") -> plan.effective
            produced == "png" -> "png"
            produced == "tif" || produced == "tiff" -> "tiff"
            produced == "fits" || produced == "fit" -> "fits"
            produced == "jpg" || produced == "jpeg" -> "jpg"
            else -> produced
        }
        val reason = when {
            effective == "0" -> "export_failed"
            effective == plan.effective -> plan.reason
            else -> "export_failed"
        }
        val detail = "主文件 .$producedExt（${plan.label}）"
        return Entry("pack_format", "打包格式", requested, effective, reason, detail)
    }

    /** 视频生成对账行 (diag/summary 共用三件套)。 */
    fun videoEntry(meteor: Boolean, effective: Boolean, reason: String, detail: String): Entry =
        Entry(
            if (meteor) "meteor_video_gen" else "startrail_video_gen",
            if (meteor) "流星雨视频生成" else "星轨视频生成",
            "1", if (effective) "1" else "0",
            if (effective) "" else reason.ifEmpty { "export_failed" }, detail
        )

    // ---------- 危险参数摘要 ----------

    /**
     * 只列与出厂默认不同且危险的项。calibCounts=(暗,偏,平);
     * maskWeight/hasPaint 为手动蒙版权重 (无蒙版传 null/false)。
     */
    fun dangerItems(
        state: StarStackParameterState,
        calibDark: Int, calibBias: Int, calibFlat: Int,
        maskWeight: Float?, hasPaint: Boolean
    ): List<DangerItem> {
        val o = state.options
        val c = state.choices
        val out = ArrayList<DangerItem>()
        val calibTotal = calibDark + calibBias + calibFlat
        // 红色必列
        if (o["bias_subtract"] == false)
            out += DangerItem("red", "主偏置相减已关", "偏置只扣平场/坏点，亮场不减偏置（默认开）")
        if (o["calib_cfa"] == true && calibTotal == 0)
            out += DangerItem("red", "CFA 校准开但无校准帧", "本趟不会做校准；选暗/偏/平帧或关掉")
        if (o["dark_subtract"] == true && calibDark == 0)
            out += DangerItem("red", "主暗场相减开但无暗场", "开跑会明确报错；选暗场帧或关掉")
        val drizzle = c["drizzle"] ?: 0
        if (drizzle > 0) {
            val pix = c["drizzle_pixfrac"] ?: 1
            out += DangerItem(
                "red", "drizzle ${if (drizzle == 1) "1.5×" else "2×"} 已开（实验）",
                "内存/耗时大增" + if (pix == 0 || pix == 4) "；pixfrac 在极值档" else ""
            )
        }
        if (hasPaint && maskWeight != null && maskWeight <= 0.01f)
            out += DangerItem("red", "手动蒙版权重 ${"%.0f".format(maskWeight * 100)}%",
                "涂抹几乎不生效；开跑前会拦截确认")
        // 黄色
        if (o["reject_winsor"] == true)
            out += DangerItem("yellow", "Winsorized 拒绝已开", "实验口径（默认关，弱星保留存疑）")
        if (o["purity"] == false)
            out += DangerItem("yellow", "纯净天空已关", "彩噪/频闪保护减弱（默认开）")
        if (o["meteor"] == false)
            out += DangerItem("yellow", "流星融合已关", "流星/轨迹不保留（默认开）")
        // 强档只在档位真施加时警告 (批8): 去光污染关/地景/深空
        // 档位未施加, 不误报危险。
        if ((c["gradient_level"] ?: 1) == 2 && o["gradient"] == true &&
            state.mode != PhotographyMode.LANDSCAPE.workflowId &&
            !(state.mode == PhotographyMode.SKY.workflowId &&
                (o["tone_deepsky"] ?: true)))
            out += DangerItem("yellow", "去光污染强档", "可能吃暗弱星云（默认标准档）")
        if ((c["denoise_level"] ?: 0) == 2)
            out += DangerItem("yellow", "降噪强档", "可能抹弱星细节（默认轻档）")
        if ((c["tiff_domain"] ?: 0) != 0)
            out += DangerItem("yellow", "TIFF 口径非自动",
                "当前${if (c["tiff_domain"] == 1) "强制线性" else "强制已成像 sRGB"}（默认自动判定）")
        if ((c["format"] ?: 0) == FMT_FITS)
            out += DangerItem("yellow", "输出格式 FITS", "含 FITS32 线性快照，体积大（默认 JPG）")
        if (o["spcc"] == true)
            out += DangerItem("yellow", "SPCC 已开（实验）", "需填目标中心 RA/Dec，解不出会明示未生效")
        if (o["hdr_bracket"] == true && drizzle > 0)
            out += DangerItem("red", "drizzle 与 HDR 冲突", "不能同开，开跑会明确报错；关掉其一")
        if ((c["partial_mode"] ?: 0) > 0 && drizzle > 0)
            out += DangerItem("red", "drizzle 与部分冻结冲突", "不能同开，开跑会明确报错；关掉其一")
        return out
    }

    /** 一键恢复默认: options/choices 回出厂默认，模式/地平线/hint 保留。 */
    fun resetDefaults(state: StarStackParameterState): StarStackParameterState =
        state.copy(
            options = StarStackParameterState.defaultOptions,
            choices = StarStackParameterState.defaultChoices
        ).sanitized()

    /** 权重 0% 开跑拦截判定。 */
    fun maskWeightBlocksStart(maskWeight: Float?, hasPaint: Boolean): Boolean =
        hasPaint && maskWeight != null && maskWeight <= 0.01f
}
