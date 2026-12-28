package com.muse.starfieldstacker

import kotlin.math.exp
import kotlin.math.max
import kotlin.math.min

/**
 * 流星雨视频 / 星轨生长视频的纯逻辑时间线与逐帧合成 (可单测)。
 *
 * 流星: 干净底图 (去轨迹 alt 版) 上, 每条真实轨迹按真实帧序出现,
 * 亮头在 [DRAW_S] 内由尾到头画出 (方向未知时整条快速淡入),
 * 余迹按 exp(-age/TAU_S) 衰减消退, 不累积留痕。像素颜色取成品
 * 保留值与底图的线性插值, 保留源像素真实颜色, 不做灰度/染色。
 *
 * 星轨: 首帧底图上按逐像素增长帧号揭示最终成图, 结尾与成图逐像素
 * 一致并定格 [HOLD_S] 秒。
 */
object TrailVideoLogic {
    const val DRAW_S = 0.32
    const val TAU_S = 0.52
    const val HOLD_S = 2.0
    const val MIN_TOTAL_S = 15.0
    const val MAX_TOTAL_S = 30.0

    /** 一条轨迹在视频分辨率下的像素: idx/keep/alt 一一对应,
     *  along 为尾(0)→头(1) 沿轨比例; headKnown=false 时 along 无意义。 */
    class TrailPixels(
        val frame: Int,
        val craft: Boolean,
        val headKnown: Boolean,
        val idx: IntArray,
        val keep: IntArray,
        val alt: IntArray,
        val along: FloatArray
    )

    class MeteorSchedule(val starts: DoubleArray, val totalS: Double)

    /**
     * 按真实帧序排布事件时刻: 帧间隔映射 0.55 秒/帧并钳制空档
     * (0.45–1.6 秒), 总长钳制 15–30 秒 (拉伸/压缩间隔, 不足时
     * 结尾定格补齐)。frames 须为非飞行器轨迹的帧号 (任意序)。
     */
    fun scheduleMeteors(frames: List<Int>): MeteorSchedule {
        require(frames.isNotEmpty()) { "没有流星轨迹" }
        val sorted = frames.sorted()
        val starts = DoubleArray(sorted.size)
        var t = 0.6
        for (i in sorted.indices) {
            if (i > 0) {
                val gap = (sorted[i] - sorted[i - 1]).coerceAtLeast(0)
                t += (gap * 0.55).coerceIn(0.45, 1.6)
            }
            starts[i] = t
        }
        var total = t + DRAW_S + 2.0
        if (total > MAX_TOTAL_S) {
            val k = (MAX_TOTAL_S - 2.0 - DRAW_S) / max(t - 0.6, 0.001)
            for (i in starts.indices) starts[i] = 0.6 + (starts[i] - 0.6) * k
            total = MAX_TOTAL_S
        } else if (total < MIN_TOTAL_S) {
            val k = min((MIN_TOTAL_S - 2.0 - DRAW_S) / max(t, 0.001), 3.0)
            for (i in starts.indices) starts[i] *= k
            total = max(starts.last() + DRAW_S + 2.0, MIN_TOTAL_S)
        }
        return MeteorSchedule(starts, total)
    }

    /** 某像素在时刻 time 的权重 0..1。 */
    fun meteorWeight(start: Double, along: Float, headKnown: Boolean, time: Double): Double {
        val deposit = if (headKnown) start + along * DRAW_S else start
        val age = time - deposit
        if (age < 0.0) return 0.0
        val fadeIn = if (headKnown) 1.0 else min(1.0, age / 0.12)
        return fadeIn * exp(-age / TAU_S)
    }

    /**
     * 合成一帧: out = base, 再把活跃轨迹像素按权重向 keep 插值。
     * trails 与 starts 一一对应 (已按帧序排序); 重叠像素取先到者
     * 权重较大时覆盖 (逐像素比较当前权重, 用 weightBuf 记录)。
     */
    fun renderMeteorFrame(
        base: IntArray, trails: List<TrailPixels>, starts: DoubleArray,
        time: Double, out: IntArray, weightBuf: FloatArray
    ) {
        base.copyInto(out)
        weightBuf.fill(0f)
        for (ti in trails.indices) {
            val tr = trails[ti]
            val start = starts[ti]
            if (time < start || time > start + DRAW_S + 3.0) continue
            for (k in tr.idx.indices) {
                val wgt = meteorWeight(start, tr.along[k], tr.headKnown, time)
                if (wgt <= 0.003) continue
                val i = tr.idx[k]
                if (i < 0 || i >= out.size) continue
                if (wgt <= weightBuf[i]) continue
                weightBuf[i] = wgt.toFloat()
                out[i] = lerpArgb(tr.alt[k], tr.keep[k], wgt)
            }
        }
    }

    /** 星轨总时长: 每帧约 0.18 秒, 钳制 15–30 秒 (含结尾定格)。 */
    fun starTrailTotalS(frames: Int): Double =
        (frames * 0.18 + HOLD_S).coerceIn(MIN_TOTAL_S, MAX_TOTAL_S)

    /**
     * 合成星轨一帧: growth 为逐像素增长帧号 (视频分辨率),
     * 揭示阈值随时间线性推进, 2 帧宽平滑过渡; 结尾定格段
     * 阈值 = frames-1, 与最终成图逐像素一致。
     */
    fun renderStarTrailFrame(
        base: IntArray, final: IntArray, growth: IntArray,
        frames: Int, time: Double, totalS: Double, out: IntArray
    ) {
        val growS = max(totalS - HOLD_S, 0.001)
        val threshold = if (time >= growS) frames.toDouble()
            else (time / growS) * frames
        for (i in out.indices) {
            val g = growth[i]
            val a = ((threshold - g) / 2.0 + 0.5).coerceIn(0.0, 1.0)
            out[i] = if (a <= 0.0) base[i] else if (a >= 1.0) final[i]
                else lerpArgb(base[i], final[i], a)
        }
    }

    fun lerpArgb(a: Int, b: Int, t: Double): Int {
        val tt = t.coerceIn(0.0, 1.0)
        fun ch(shift: Int): Int {
            val av = (a shr shift) and 0xFF
            val bv = (b shr shift) and 0xFF
            return (av + (bv - av) * tt).toInt().coerceIn(0, 255)
        }
        return (0xFF shl 24) or (ch(16) shl 16) or (ch(8) shl 8) or ch(0)
    }

    /** 视频尺寸: 长边封顶 maxDim, 偶数边 (编码器要求)。 */
    fun videoDims(w: Int, h: Int, maxDim: Int = 1920): Pair<Int, Int> {
        val scale = min(1.0, maxDim.toDouble() / max(w, h))
        fun even(v: Double) = max(2, (v.toInt() / 2) * 2)
        return even(w * scale) to even(h * scale)
    }
}
