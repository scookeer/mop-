package com.muse.starfieldstacker

import java.util.Locale
import kotlin.math.roundToLong

/**
 * v70 第③期进度/结果/历史逻辑 (纯函数, 可单测)。
 *
 * 阶段清单只按现有引擎进度回调文案映射 (rust/src/progress.rs 的阶段前缀 +
 * job.rs 的校准/彗星前缀), 不新增引擎通道: 映射不到的阶段明示「等待中」,
 * 本次从未触发的阶段在完成后明示「本次未进行」(如纯天空无地面合成),
 * 不假装跑过。ETA 只由总进度千分比与已用时粗估并给区间, 数据不足时
 * 返回 null, 界面明示「估算中」。
 */
enum class StackStage(val title: String, val subtitle: String) {
    DETECT("检测", "解码 · 校准准备 · 星点检测"),
    ALIGN("对齐", "星点配准与帧验收"),
    ACCUMULATE("天空累积", "叠加 · σ 截断 · 流星融合"),
    GROUND("地面合成", "冻结地面 · 选区时序合成"),
    POST("后期写出", "去光污染 · 调性 · 降噪 · 自检写出")
}

enum class StageStatus { DONE, CURRENT, WAITING, NOT_RUN, INTERRUPTED }

object ProgressStages {
    /**
     * 进度文案 -> 阶段下标; -1 = 映射不到 (如「开始处理…」准备段)。
     * 彗星双栈文案带 "[标签] " 前缀, 先剥掉再匹配。
     * 「正在处理暗场…」是校准帧准备, 归检测段 (副标题已明示含校准准备)。
     * 去光污染在引擎里排在地面合成之前, 故阶段可能先后交替出现,
     * 状态由「已访集合 + 当前阶段」如实呈现, 不强行单调。
     */
    fun stageIndexOf(progressText: String): Int {
        var text = cleanProgressText(progressText).trim()
        if (text.startsWith("[")) {
            val close = text.indexOf(']')
            if (close in 1..24) text = text.substring(close + 1).trim()
        }
        return when {
            text.startsWith("正在检测") || text.startsWith("正在渲染") ||
                text.startsWith("正在处理") -> StackStage.DETECT.ordinal
            text.startsWith("正在对齐") -> StackStage.ALIGN.ordinal
            text.startsWith("正在累加") || text.startsWith("正在做 sigma") ||
                text.startsWith("正在融合流星") -> StackStage.ACCUMULATE.ordinal
            text.startsWith("正在合成冻结") || text.startsWith("正在做选区") ->
                StackStage.GROUND.ordinal
            text.startsWith("正在去除光污染") || text.startsWith("正在拉平") ||
                text.startsWith("正在增强") || text.startsWith("正在做彩噪") ||
                text.startsWith("正在做降噪") || text.startsWith("正在做最终调色") ||
                text.startsWith("正在做质量自检") -> StackStage.POST.ordinal
            else -> -1
        }
    }

    /**
     * 五阶段状态: visited = 本趟进度回调实际到过的阶段, current = 最近一次
     * 映射到的阶段 (-1 无), terminal = null 运行中 / true 成功 / false 失败或取消。
     */
    fun statuses(visited: Set<Int>, current: Int, terminal: Boolean?): List<StageStatus> =
        StackStage.entries.indices.map { index ->
            when {
                terminal == null && index == current -> StageStatus.CURRENT
                terminal == false && index == current -> StageStatus.INTERRUPTED
                index in visited -> StageStatus.DONE
                terminal != null -> StageStatus.NOT_RUN
                else -> StageStatus.WAITING
            }
        }

    /** 去掉管线追加的「 · 已用 m:ss」尾巴, 供阶段映射与日志去重。 */
    fun cleanProgressText(text: String): String =
        text.substringBefore(" · 已用 ").trim()

    /** 从进度文案解析帧计数: 「第 x / y 张」或「已对齐 x/y」; 无则 null 不假装。 */
    fun frameCounterOf(progressText: String): Pair<Int, Int>? {
        val text = cleanProgressText(progressText)
        val patterns = listOf(
            Regex("""第\s*(\d+)\s*/\s*(\d+)\s*张"""),
            Regex("""已对齐\s*(\d+)\s*/\s*(\d+)""")
        )
        for (pattern in patterns) {
            val match = pattern.find(text) ?: continue
            val done = match.groupValues[1].toIntOrNull() ?: continue
            val total = match.groupValues[2].toIntOrNull() ?: continue
            if (total > 0 && done in 0..total) return done to total
        }
        return null
    }

    fun formatDuration(seconds: Long): String {
        val s = seconds.coerceAtLeast(0L)
        val h = s / 3600
        val m = (s % 3600) / 60
        val sec = s % 60
        return if (h > 0) String.format(Locale.US, "%d:%02d:%02d", h, m, sec)
        else String.format(Locale.US, "%d:%02d", m, sec)
    }

    /**
     * ETA 区间文案; 进度太低 (<5%) 或已用太短 (<10s) 时返回 null (估算中)。
     * 总进度是引擎按阶段耗时权重换算的千分比, 非线性, 故给宽区间并标注粗估。
     */
    fun etaText(elapsedSeconds: Long, progressFraction: Float): String? {
        if (elapsedSeconds < 10L) return null
        val p = progressFraction.toDouble()
        if (p < 0.05 || p >= 1.0) return null
        val eta = elapsedSeconds * (1.0 - p) / p
        if (!eta.isFinite() || eta <= 0.0) return null
        val low = (eta * 0.7).roundToLong().coerceAtLeast(1L)
        val high = (eta * 1.4).roundToLong().coerceAtLeast(low + 1L)
        return "预计还需 ${formatDuration(low)}～${formatDuration(high)}（粗估）"
    }
}

/** 从引擎 summary 解析的诊断摘要字段; 解析不到为 null, 界面明示未记录不编造。 */
data class SummaryFacts(
    val validFrames: Int? = null,
    val totalFrames: Int? = null,
    val skippedFrames: Int? = null,
    val residualPx: Double? = null,
    val outputSize: String? = null,
    val totalSeconds: Double? = null,
    val modeLine: String? = null
)

object SummaryFactsParser {
    fun parse(summary: String): SummaryFacts {
        if (summary.isBlank()) return SummaryFacts()
        fun intOf(pattern: String): Int? =
            Regex(pattern).find(summary)?.groupValues?.get(1)?.toIntOrNull()
        fun doubleOf(pattern: String): Double? =
            Regex(pattern).find(summary)?.groupValues?.get(1)?.toDoubleOrNull()
        val sizeMatch = Regex("""(\d+)\s*张\s*·\s*(\d+×\d+)""").find(summary)
        return SummaryFacts(
            validFrames = intOf("""成功对齐\s*(\d+)\s*张"""),
            totalFrames = sizeMatch?.groupValues?.get(1)?.toIntOrNull()
                ?: intOf("""线性堆栈:\s*(\d+)\s*张"""),
            skippedFrames = intOf("""跳过\s*(\d+)\s*张"""),
            residualPx = doubleOf("""对齐中位残差:\s*([0-9]+(?:\.[0-9]+)?)\s*px"""),
            outputSize = sizeMatch?.groupValues?.get(2),
            totalSeconds = doubleOf("""总计\s*([0-9]+(?:\.[0-9]+)?)s"""),
            modeLine = Regex("""(?m)^模式:\s*(.+)$""").find(summary)
                ?.groupValues?.get(1)?.trim()?.takeIf { it.isNotEmpty() }
        )
    }

    /** 有效帧文案: 有效/总张数 (跳过明示); 只有总张数时不冒充有效帧。 */
    fun validFramesText(facts: SummaryFacts): String? {
        val valid = facts.validFrames
        val total = facts.totalFrames
        return when {
            valid != null && total != null ->
                "$valid / $total 张" +
                    (facts.skippedFrames?.takeIf { it > 0 }?.let { "（跳过 $it 张）" } ?: "")
            valid != null -> "$valid 张"
            total != null -> "共 $total 张（有效帧未记录）"
            else -> null
        }
    }

    fun residualText(facts: SummaryFacts): String? =
        facts.residualPx?.let { String.format(Locale.US, "中位 %.2f px", it) }

    fun totalTimeText(facts: SummaryFacts): String? =
        facts.totalSeconds?.let { String.format(Locale.US, "总计 %.1fs", it) }
}

/** 全景 summary 解析 (引擎 job=pano 原文): 张数/输出尺寸/裁黑边/估计焦距/匹配链接数。 */
data class PanoSummaryFacts(
    val frames: Int? = null,
    val outputSize: String? = null,
    val cropped: Boolean = false,
    val focalPx: Double? = null,
    val linkCount: Int = 0
)

object PanoSummaryParser {
    fun parse(summary: String): PanoSummaryFacts {
        if (summary.isBlank()) return PanoSummaryFacts()
        val head = Regex("""全景拼接:\s*(\d+)\s*张\s*→\s*(\d+×\d+)(\s*\(已裁掉黑边\))?""")
            .find(summary)
        return PanoSummaryFacts(
            frames = head?.groupValues?.get(1)?.toIntOrNull(),
            outputSize = head?.groupValues?.get(2),
            cropped = head?.groupValues?.get(3)?.isNotBlank() == true,
            focalPx = Regex("""估计焦距:\s*([0-9]+(?:\.[0-9]+)?)\s*px""")
                .find(summary)?.groupValues?.get(1)?.toDoubleOrNull(),
            linkCount = Regex("""第\s*\d+\s*张\s*↔\s*第\s*\d+\s*张:""")
                .findAll(summary).count()
        )
    }

    fun isPanoSummary(summary: String): Boolean = summary.contains("全景拼接:")

    fun framesText(facts: PanoSummaryFacts): String? =
        facts.frames?.let { "$it 张拼接" }

    fun focalText(facts: PanoSummaryFacts): String? =
        facts.focalPx?.let { String.format(Locale.US, "估计焦距 %.0f px", it) }
}

/** 历史卡片字段口径: 模式/张数/残差; 旧记录无模式字段时从 summary 模式行回退, 再无则明示未记录。 */
object HistoryCardFacts {
    fun modeTitle(workflowId: Int, toneDeepsky: Boolean, summary: String): String {
        if (workflowId >= 0) {
            val mode = PhotographyMode.fromWorkflowId(workflowId)
            // 纯天空与深空同 workflowId=1, 按 tone_deepsky 档位区分 (与②期入口口径一致)
            return if (mode == PhotographyMode.SKY && toneDeepsky) "深空堆栈" else mode.title
        }
        return SummaryFactsParser.parse(summary).modeLine ?: "模式未记录（旧记录）"
    }

    fun countText(summary: String): String? {
        // 延时摘要首行「延时摄影: N 帧 → W×H · F fps · Ts」
        Regex("""延时摄影:\s*(\d+)\s*帧""").find(summary)?.let {
            return "${it.groupValues[1]} 帧延时"
        }
        if (PanoSummaryParser.isPanoSummary(summary)) {
            return PanoSummaryParser.framesText(PanoSummaryParser.parse(summary))
        }
        val facts = SummaryFactsParser.parse(summary)
        return SummaryFactsParser.validFramesText(facts)
    }

    fun residualText(summary: String): String? =
        SummaryFactsParser.residualText(SummaryFactsParser.parse(summary))

    /**
     * 卡片第二行细节 (带标签全文): 堆栈显残差、全景显估计焦距,
     * 不把焦距冒充残差; 解析不到为 null, 界面明示未记录。
     */
    fun detailText(summary: String): String? =
        if (summary.contains("延时摄影:")) {
            // 延时细节行显对齐残差 (无对齐时显时长口径), 不冒充堆栈残差
            Regex("""匹配残差中位\s*([0-9]+(?:\.[0-9]+)?)\s*px""").find(summary)?.let {
                "对齐残差中位 ${it.groupValues[1]} px"
            } ?: Regex("""·\s*(\d+)\s*fps\s*·\s*([0-9]+(?:\.[0-9]+)?)s""")
                .find(summary)?.let { "${it.groupValues[1]} fps · ${it.groupValues[2]}s" }
        } else if (PanoSummaryParser.isPanoSummary(summary)) {
            PanoSummaryParser.focalText(PanoSummaryParser.parse(summary))
        } else {
            residualText(summary)?.let { "残差 $it" }
        }
}
