package com.muse.starfieldstacker

import java.util.Locale

/**
 * 筛片历史基线填充方（纯逻辑）：把近 3 次同键成功趟的引擎筛片 diag
 * 聚合成 spec 三键真实值，供引擎 screen_dual 历史臂消费：
 * - screen_history_score: 近 3 趟同键「趟分数」的中位数（0=无历史，禁用历史臂）
 * - screen_history_sample: 参与聚合的帧样本总数（keep 帧计，见下）
 * - screen_history_age:    最近一趟同键 diag 距今秒数（-1=无历史）
 *
 * 同键口径：workflowId + toneDeepsky（深空/纯天空同 workflowId=1 靠
 * tone 区分；其余模式 tone 恒 false 不影响）。不同场景分数不可比，
 * 混键聚合会把地景基线喂给深空，故严格同键、宁缺毋滥。
 *
 * 趟分数口径：一趟 frame_score 中 action=keep 帧 total 的中位数
 * （keep 为空时退全帧 total 中位数）；total 非有限/<=0 的帧不计。
 * 中位数抗单帧离群；只取 keep 避免坏帧把历史基线拖低后反过来
 * 放行坏帧（历史臂 downweight=0.85*history、exclude=0.64*history）。
 *
 * 存储口径：每行 "key|timestampMs|runScore|sample"，最多保留最近
 * [MAX_ENTRIES] 条（全键合计，写入方截断）；解析坏行跳过不崩。
 * 本文件不碰 Android API，SharedPreferences 读写在调用方。
 */
object ScreenHistoryLogic {

    const val MAX_ENTRIES = 20
    const val MAX_RUNS = 3

    data class Entry(
        val key: String,
        val timestampMs: Long,
        val runScore: Double,
        val sample: Int
    )

    /** 填充结果；无同键历史时 score=0/sample=0/ageSec=-1 明示，不编造。 */
    data class Fill(
        val score: Double,
        val sample: Int,
        val ageSec: Long,
        val runs: Int
    ) {
        val hasHistory: Boolean get() = runs > 0 && score > 0.0
    }

    val NO_HISTORY = Fill(0.0, 0, -1L, 0)

    fun keyFor(workflowId: Int, toneDeepsky: Boolean): String =
        "wf$workflowId" + if (toneDeepsky) "_tone" else ""

    /**
     * 一趟 diag -> 趟分数与样本数；无可用帧返回 null（该趟不入历史）。
     * frameScoreRaw/frameActionRaw 为引擎 diag 原文（ScreenLogic 同口径）。
     */
    fun runScore(frameScoreRaw: String?, frameActionRaw: String?): Pair<Double, Int>? {
        val frames = ScreenLogic.parse(frameScoreRaw, frameActionRaw, null)
        fun totals(list: List<FrameScreenInfo>): List<Double> = list
            .mapNotNull { it.score?.total }
            .filter { it.isFinite() && it > 0.0 }
        val keep = totals(frames.filter { it.action == ScreenAction.KEEP })
        val used = if (keep.isNotEmpty()) keep else totals(frames)
        if (used.isEmpty()) return null
        return median(used) to used.size
    }

    /** 近 [MAX_RUNS] 次同键聚合；未来时间戳/坏分数条目不计。 */
    fun aggregate(entries: List<Entry>, key: String, nowMs: Long): Fill {
        val same = entries
            .filter {
                it.key == key && it.timestampMs in 1..nowMs &&
                    it.runScore.isFinite() && it.runScore > 0.0 && it.sample > 0
            }
            .sortedByDescending { it.timestampMs }
            .take(MAX_RUNS)
        if (same.isEmpty()) return NO_HISTORY
        return Fill(
            score = median(same.map { it.runScore }),
            sample = same.sumOf { it.sample },
            ageSec = (nowMs - same.first().timestampMs) / 1000L,
            runs = same.size
        )
    }

    /** 追加一趟并截断到最近 [MAX_ENTRIES] 条（按时间降序存）。 */
    fun append(entries: List<Entry>, entry: Entry): List<Entry> =
        (listOf(entry) + entries)
            .filter { it.key.isNotBlank() && it.timestampMs > 0L }
            .sortedByDescending { it.timestampMs }
            .take(MAX_ENTRIES)

    fun serialize(entries: List<Entry>): String = entries.joinToString("\n") {
        "%s|%d|%.6f|%d".format(Locale.US, it.key, it.timestampMs, it.runScore, it.sample)
    }

    fun parse(raw: String?): List<Entry> {
        if (raw.isNullOrBlank()) return emptyList()
        return raw.lineSequence().mapNotNull { line ->
            val p = line.trim().split('|')
            if (p.size != 4) return@mapNotNull null
            val ts = p[1].toLongOrNull() ?: return@mapNotNull null
            val score = p[2].toDoubleOrNull() ?: return@mapNotNull null
            val sample = p[3].toIntOrNull() ?: return@mapNotNull null
            if (p[0].isBlank() || ts <= 0L || !score.isFinite() || score <= 0.0 || sample <= 0) {
                null
            } else {
                Entry(p[0], ts, score, sample)
            }
        }.toList()
    }

    private fun median(values: List<Double>): Double {
        val s = values.sorted()
        val mid = s.size / 2
        return if (s.size % 2 == 1) s[mid] else (s[mid - 1] + s[mid]) / 2.0
    }
}
