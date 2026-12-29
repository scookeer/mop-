package com.muse.starfieldstacker

import java.util.Locale
import kotlin.math.abs

/**
 * 筛片（逐帧评分）纯逻辑：解析引擎 diag、生成一键排除/撤销名单、中文文案。
 *
 * 引擎 diag 约定（分号分隔逐帧条目，idx 为引擎帧序，参考帧恒为 0）：
 * - frame_score:    "idx:total,stars,sharp,bg,noise,trail,cloud;..."
 * - frame_action:   "idx:keep|downweight|exclude;..."
 * - exclude_reason: "idx:none|cloud|trail|defocus|overexposure|noise|
 *                    gradient|star_loss|manual|protected;..."
 *                    分不清时带 _approximate 后缀 (如 cloud_approximate)
 * 另有 score_baseline / screen_counts / screen_undo 三个 diag 键为原文透传
 * 展示（格式由引擎定，本层不猜测解析）。
 *
 * 解析口径：空/缺键返回空表（旧引擎无筛片数据时界面不假装有标记）；
 * 坏条目（无冒号、idx 非数字或为负）跳过；同 idx 重复出现时后者覆盖前者；
 * 分数字段缺失/非数字记 NaN，界面显示「—」不编造数值；未知 action/reason
 * 保留为 UNKNOWN 且原始 reason code 不丢（未来引擎新增枚举时可对账）。
 */

/** 引擎对一帧的筛片动作建议。UNKNOWN = diag 缺失或出现未知枚举值。 */
enum class ScreenAction { KEEP, DOWNWEIGHT, EXCLUDE, UNKNOWN }

/** 排除/降权原因枚举，code 与引擎 exclude_reason 原文一一对应。 */
enum class ExcludeReason(val code: String, val labelZh: String) {
    NONE("none", "无异常"),
    CLOUD("cloud", "云遮"),
    TRAIL("trail", "拖线/抖动"),
    DEFOCUS("defocus", "失焦"),
    OVEREXPOSURE("overexposure", "过曝"),
    NOISE("noise", "噪声过高"),
    GRADIENT("gradient", "背景梯度异常"),
    STAR_LOSS("star_loss", "星点丢失"),
    MANUAL("manual", "手动排除"),
    PROTECTED("protected", "受保护（流星帧免疫）"),
    UNKNOWN("unknown", "未知原因");

    companion object {
        fun fromCode(code: String?): ExcludeReason {
            val normalized = code?.trim()?.lowercase(Locale.ROOT).orEmpty()
                .removeSuffix("_approximate")
            return entries.firstOrNull { it.code == normalized } ?: UNKNOWN
        }

        /** 引擎标 approximate: 原因分不清, 界面须明示近似不冒充确定。 */
        fun isApproximate(code: String?): Boolean =
            code?.trim()?.lowercase(Locale.ROOT)?.endsWith("_approximate") == true
    }
}

/** 一帧的七项评分；缺失/坏字段为 NaN。量纲由引擎定，本层只透传展示。 */
data class FrameScore(
    val idx: Int,
    val total: Double,
    val stars: Double,
    val sharp: Double,
    val bg: Double,
    val noise: Double,
    val trail: Double,
    val cloud: Double
)

/** 一帧的筛片结论（评分 + 动作 + 原因合并后的一行）。 */
data class FrameScreenInfo(
    val idx: Int,
    val score: FrameScore? = null,
    val action: ScreenAction = ScreenAction.UNKNOWN,
    val reason: ExcludeReason = ExcludeReason.UNKNOWN,
    /** exclude_reason 原始 code；diag 无此帧条目时为空串。 */
    val reasonCode: String = "",
    /** 原因是否近似归因 (引擎 _approximate 后缀)。 */
    val reasonApproximate: Boolean = false
) {
    /** 参考帧恒为引擎帧序 0，永不进入一键排除名单。 */
    val isReference: Boolean get() = idx == 0

    /** reason=protected 的帧免疫排除（流星帧），即使 action 误标 exclude。 */
    val isProtected: Boolean get() = reason == ExcludeReason.PROTECTED

    val isExclude: Boolean get() = action == ScreenAction.EXCLUDE
    val isDownweight: Boolean get() = action == ScreenAction.DOWNWEIGHT

    /** 坏帧标记 = 建议排除或降权（结果页区块展示口径）。 */
    val isBad: Boolean get() = isExclude || isDownweight
}

object ScreenLogic {

    /** 合并三键 diag 为逐帧结论列表，按 idx 升序；三键皆空返回空表。 */
    fun parse(
        frameScoreRaw: String?,
        frameActionRaw: String?,
        excludeReasonRaw: String?
    ): List<FrameScreenInfo> {
        val scores = parseFrameScores(frameScoreRaw)
        val actions = parseFrameActions(frameActionRaw)
        val reasons = parseReasonEntries(excludeReasonRaw)
        val indices = (scores.keys + actions.keys + reasons.keys).sorted()
        return indices.map { idx ->
            val reasonEntry = reasons[idx]
            FrameScreenInfo(
                idx = idx,
                score = scores[idx],
                action = actions[idx] ?: ScreenAction.UNKNOWN,
                reason = reasonEntry?.first ?: ExcludeReason.UNKNOWN,
                reasonCode = reasonEntry?.second ?: "",
                reasonApproximate = ExcludeReason.isApproximate(reasonEntry?.second)
            )
        }
    }

    /** 从完整 diag kv 表解析（键名与引擎约定一致）。 */
    fun parseDiag(diag: Map<String, String>): List<FrameScreenInfo> =
        parse(diag["frame_score"], diag["frame_action"], diag["exclude_reason"])

    fun parseFrameScores(raw: String?): Map<Int, FrameScore> {
        val out = LinkedHashMap<Int, FrameScore>()
        for ((idx, value) in entries(raw)) {
            if (value.isBlank()) continue
            val fields = value.split(',').map { it.trim().toDoubleOrNull() ?: Double.NaN }
            fun field(i: Int): Double = fields.getOrNull(i) ?: Double.NaN
            out[idx] = FrameScore(
                idx = idx,
                total = field(0), stars = field(1), sharp = field(2),
                bg = field(3), noise = field(4), trail = field(5), cloud = field(6)
            )
        }
        return out
    }

    fun parseFrameActions(raw: String?): Map<Int, ScreenAction> {
        val out = LinkedHashMap<Int, ScreenAction>()
        for ((idx, value) in entries(raw)) {
            out[idx] = when (value.trim().lowercase(Locale.ROOT)) {
                "keep" -> ScreenAction.KEEP
                "downweight" -> ScreenAction.DOWNWEIGHT
                "exclude" -> ScreenAction.EXCLUDE
                else -> ScreenAction.UNKNOWN
            }
        }
        return out
    }

    fun parseExcludeReasons(raw: String?): Map<Int, ExcludeReason> =
        parseReasonEntries(raw).mapValues { it.value.first }

    /** 坏帧（建议排除 + 降权），保持 idx 升序。 */
    fun badFrames(frames: List<FrameScreenInfo>): List<FrameScreenInfo> =
        frames.filter { it.isBad }.sortedBy { it.idx }

    /**
     * 一键排除名单：action=exclude 的帧 idx。
     * 参考帧（idx=0）与受保护帧（reason=protected 或 [protectedIdx] 命中，
     * 如流星轨迹所在帧）永不入名单，即使引擎误标 exclude。
     */
    fun oneClickExcludeList(
        frames: List<FrameScreenInfo>,
        protectedIdx: Collection<Int> = emptyList()
    ): List<Int> {
        val protect = protectedIdx.toSet()
        return frames
            .filter { it.isExclude && !it.isReference && !it.isProtected && it.idx !in protect }
            .map { it.idx }
            .distinct()
            .sorted()
    }

    /** 降权名单（展示/对账用；实际降权由引擎 screen_apply 应用）。 */
    fun downweightList(
        frames: List<FrameScreenInfo>,
        protectedIdx: Collection<Int> = emptyList()
    ): List<Int> {
        val protect = protectedIdx.toSet()
        return frames
            .filter { it.isDownweight && !it.isReference && !it.isProtected && it.idx !in protect }
            .map { it.idx }
            .distinct()
            .sorted()
    }

    /**
     * 受保护名单（spec screen_protect）：reason=protected 的帧并入调用方
     * 额外保护的帧（如流星轨迹所在帧）。参考帧不剔除，发送无害且口径完整。
     */
    fun protectedList(
        frames: List<FrameScreenInfo>,
        extraProtectedIdx: Collection<Int> = emptyList()
    ): List<Int> = normalizedIndexList(
        frames.filter { it.isProtected }.map { it.idx } + extraProtectedIdx
    )

    /**
     * 撤销名单（spec screen_undo）：把当前已排除名单整体撤销。
     * 不剔除参考帧——若它曾被手动排除，撤销须能把它恢复。
     */
    fun undoList(excludedIdx: Collection<Int>): List<Int> =
        normalizedIndexList(excludedIdx)

    /** 撤销名单的另一口径：撤销本趟全部一键排除标记（同 [oneClickExcludeList]）。 */
    fun undoList(
        frames: List<FrameScreenInfo>,
        protectedIdx: Collection<Int> = emptyList()
    ): List<Int> = oneClickExcludeList(frames, protectedIdx)

    /** 撤销后剩余的排除名单。 */
    fun remainingAfterUndo(currentExclude: Collection<Int>, undo: Collection<Int>): List<Int> {
        val undoSet = undo.toSet()
        return normalizedIndexList(currentExclude).filter { it !in undoSet }
    }

    /** 名单规范化：去负数、去重、升序。 */
    fun normalizedIndexList(indices: Collection<Int>): List<Int> =
        indices.filter { it >= 0 }.distinct().sorted()

    /**
     * 排除名单规范化（spec 下发前的最后一道防线）：参考帧 0 与受保护帧
     * 即使被调用方误填也不下发。
     */
    fun normalizedExcludeList(
        excludeIdx: Collection<Int>,
        protectedIdx: Collection<Int> = emptyList()
    ): List<Int> {
        val protect = protectedIdx.toSet()
        return excludeIdx.filter { it > 0 && it !in protect }.distinct().sorted()
    }

    /** 名单 -> spec 值 "idx,idx"（已规范化；空名单返回空串，调用方据此不写键）。 */
    fun formatIndexList(indices: Collection<Int>): String =
        normalizedIndexList(indices).joinToString(",")

    /** spec/diag 名单原文 -> idx 列表（逗号分隔，容忍分号与空格，坏项跳过）。 */
    fun parseIndexList(raw: String?): List<Int> {
        if (raw.isNullOrBlank()) return emptyList()
        return normalizedIndexList(
            raw.replace(';', ',').split(',').mapNotNull { it.trim().toIntOrNull() }
        )
    }

    fun actionLabel(action: ScreenAction): String = when (action) {
        ScreenAction.KEEP -> "保留"
        ScreenAction.DOWNWEIGHT -> "降权"
        ScreenAction.EXCLUDE -> "建议排除"
        ScreenAction.UNKNOWN -> "未标记"
    }

    fun reasonLabel(reason: ExcludeReason): String = reason.labelZh

    /** 原始 code 的中文文案；未知 code 明示原文，空 code 明示未记录。 */
    fun reasonLabel(code: String?): String {
        val normalized = code?.trim()?.lowercase(Locale.ROOT).orEmpty()
        if (normalized.isEmpty()) return "原因未记录"
        val reason = ExcludeReason.fromCode(normalized)
        return if (reason == ExcludeReason.UNKNOWN) "未知原因（$normalized）" else reason.labelZh
    }

    /** 评分展示：整数不带小数，非整数一位小数，无效值显示「—」。 */
    fun formatScore(value: Double): String {
        if (!value.isFinite()) return "—"
        return if (abs(value) < 1e15 && abs(value - value.toLong().toDouble()) < 1e-9) {
            value.toLong().toString()
        } else {
            String.format(Locale.US, "%.1f", value)
        }
    }

    /** 结果页坏帧一行文案，如「第 4 张（引擎帧序 #3）· 建议排除 · 云遮 · 总分 42」。 */
    fun frameLine(frame: FrameScreenInfo): String = buildString {
        append("第 ${frame.idx + 1} 张（引擎帧序 #${frame.idx}）")
        if (frame.isReference) append(" · 参考帧")
        append(" · ").append(actionLabel(frame.action))
        append(" · ").append(
            if (frame.reasonCode.isNotEmpty()) reasonLabel(frame.reasonCode)
            else reasonLabel(frame.reason)
        )
        val total = frame.score?.total
        if (total != null && total.isFinite()) append(" · 总分 ").append(formatScore(total))
    }

    /** 筛片计数一行文案；无数据返回空串（界面据此不展示，不编造）。 */
    fun countsText(frames: List<FrameScreenInfo>): String {
        if (frames.isEmpty()) return ""
        val keep = frames.count { it.action == ScreenAction.KEEP }
        val downweight = frames.count { it.isDownweight }
        val exclude = frames.count { it.isExclude }
        val unknown = frames.size - keep - downweight - exclude
        return buildString {
            append("共 ${frames.size} 张：保留 $keep · 降权 $downweight · 建议排除 $exclude")
            if (unknown > 0) append(" · 未标记 $unknown")
        }
    }

    /** "idx:value;idx:value" -> 条目表；坏条目跳过，同 idx 后者覆盖。 */
    private fun entries(raw: String?): List<Pair<Int, String>> {
        if (raw.isNullOrBlank()) return emptyList()
        return raw.split(';').mapNotNull { entry ->
            val text = entry.trim()
            if (text.isEmpty()) return@mapNotNull null
            val sep = text.indexOf(':')
            if (sep <= 0) return@mapNotNull null
            val idx = text.substring(0, sep).trim().toIntOrNull() ?: return@mapNotNull null
            if (idx < 0) return@mapNotNull null
            idx to text.substring(sep + 1).trim()
        }
    }

    private fun parseReasonEntries(raw: String?): Map<Int, Pair<ExcludeReason, String>> {
        val out = LinkedHashMap<Int, Pair<ExcludeReason, String>>()
        for ((idx, value) in entries(raw)) {
            val code = value.trim().lowercase(Locale.ROOT)
            out[idx] = ExcludeReason.fromCode(code) to code
        }
        return out
    }
}
