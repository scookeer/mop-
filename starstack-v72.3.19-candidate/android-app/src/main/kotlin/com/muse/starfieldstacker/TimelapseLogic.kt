package com.muse.starfieldstacker

import java.util.Locale
import kotlin.math.abs
import kotlin.math.atan2
import kotlin.math.cos
import kotlin.math.exp
import kotlin.math.hypot
import kotlin.math.ln
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import kotlin.math.sin

/**
 * 进阶延时摄影纯逻辑 (可单测, 无 Android 依赖): 参数口径、去闪烁增益、
 * 星点检测/三角形匹配/轨迹平滑、画布与诊断文案。
 *
 * 与主机镜像 host/timelapse_mirror.py 同算法同参数 (验收数字互相对照),
 * 改参数须两边同步:
 * - 去闪烁 (LRTimelapse Visual Deflicker 口径): 在对齐+地面冻结
 *   合成后的最终画布上测视觉亮度 (不用检测小图天空均值), log 域
 *   滚动均值窗 21 作目标曲线 (不用中值, 消除中值切换台阶),
 *   增益钳制 [0.8, 1.25], 应用后重测模型曲线多遍迭代 (3 遍,
 *   每遍阻尼 0.8); 原始帧间亮度差均值 <0.15 死区增益全 1 不动
 *   (本来平稳的序列不被增益弄闪, 镇安实测旧算法 0.292 台阶根因)。
 * - 星点检测: 检测图长边 <=640; DoG(原图-半径4盒式模糊) >
 *   max(10, 5*MAD) 且灰度 > 全图 中位+15, 3x3 局部极大, 5x5 质心,
 *   6px 抑制半径, 最多 250 颗; 有天空蒙版时只取蒙版内星点。
 * - 星点匹配: 最亮 28 颗三角形边比不变量 (桶宽 0.02) 候选 + 内点
 *   评分 (3px) + 刚体 (尺度固定=1, 同机位同焦距) IRLS Huber 精修;
 *   内点 >=8 且残差中位 <=2px 才接受, 失败返回 null 由调用方明示
 *   计数 (不静默假装对齐)。尺度自由度会把拟合噪声耦合进
 *   theta/tx 逐帧跳变 (镇安实测画面抽动根因), 故精修禁尺度。
 * - 固定星表跟踪精修: 初估轨迹平滑后, 以参考帧最亮 150 颗为固定
 *   集, 按平滑轨迹预测位置在各帧 DoG 图 7x7 窗质心跟踪, 刚体
 *   IRLS (Huber 0.7) 重拟合; 跟踪集逐帧不变, 消除内点集变化跳变。
 * - 轨迹平滑: 变换参数 (tx,ty,theta,logScale) 5 窗中值 + 5 窗均值;
 *   校正变换 W = smooth(T)^-1 o T, 只去掉机位抖动、保留星空自然
 *   运动 (不把星空锁死在参考帧), 再对 W 的 (中心位移,theta) 做
 *   3 窗中值去单帧尖峰。
 *
 * 引擎接口说明: 现有 NativeEngine 不暴露逐帧星点/对齐变换 (只有堆栈
 * 成片与 summary), 故星点检测/匹配为 Kotlin 等价实现; 地景蒙版复用
 * 引擎 maskModel/maskRender (天空=1) 与 AI semantic 先验链, 与地景
 * 堆栈同一蒙版口径。rust 引擎零改动; 若合并时要引擎级逐帧变换,
 * 需新增 job=align_transforms 之类接口 (见 REPORT 未验/待补)。
 */

/** 延时参数快照: 从 StarStackParameterState 的 tl_* 键解析。 */
data class TimelapseParams(
    val fps: Int = 24,
    /** 0=720p 1=1080p 2=原图短边封顶 1440 (短边口径, 不放大)。 */
    val resTier: Int = 1,
    /** 抽帧间隔: 每 stride 张取 1 张。 */
    val stride: Int = 1,
    val deflicker: Boolean = true,
    val align: Boolean = true,
    val groundFreeze: Boolean = true
)

object TimelapseRules {
    const val MIN_FRAMES = 4
    const val MAX_FRAMES = 600
    val FPS_OPTIONS = listOf(12, 24, 30)
    val STRIDE_OPTIONS = listOf(1, 2, 3, 5)
    val RES_LABELS = listOf("720p", "1080p", "原图封顶")
    /** 原图档短边封顶 (内存/编码器口径, 参数页明示)。 */
    const val ORIG_SHORT_CAP = 1440

    fun paramsFrom(state: StarStackParameterState): TimelapseParams = TimelapseParams(
        fps = FPS_OPTIONS[(state.choices["tl_fps"] ?: 1).coerceIn(FPS_OPTIONS.indices)],
        resTier = (state.choices["tl_res"] ?: 1).coerceIn(RES_LABELS.indices),
        stride = STRIDE_OPTIONS[(state.choices["tl_stride"] ?: 0).coerceIn(STRIDE_OPTIONS.indices)],
        deflicker = state.options["tl_deflicker"] ?: true,
        align = state.options["tl_align"] ?: true,
        groundFreeze = state.options["tl_ground_freeze"] ?: true
    )

    /**
     * v71 AI 先验缓存键: 参考帧 uri + 内容标识 (文件大小+mtime,
     * 残留审计第1项; provider 拿不到时为 -1) + 画布尺寸。
     * 同 uri 文件被替换 (大小/mtime 变) 不得误命中旧先验。
     */
    fun priorKey(uri: String, sizeBytes: Long, modifiedMs: Long, canvasW: Int, canvasH: Int): String =
        "$uri|$sizeBytes|$modifiedMs|${canvasW}x$canvasH"

    /**
     * v71 AI 先验缓存命中判定 (同进程连跑回归): 同键且有缓存先验
     * 才复用, 避免同进程第二次 ncnn 推理 (真机延时连跑第二趟
     * 必崩点)。空键永不命中。
     */
    fun priorCacheHit(key: String, lastKey: String?, hasPrior: Boolean): Boolean =
        key.isNotEmpty() && key == lastKey && hasPrior

    /**
     * 档位钳制明示: 持久化 choices 越界 (旧版残留/损坏) 时 paramsFrom
     * 会钳到最近档, 此处列出被钳的键与原值→生效值, 调用方记 diag,
     * 不静默改档。无钳制返回空列表。
     */
    fun clampedChoices(state: StarStackParameterState): List<String> {
        val out = ArrayList<String>()
        fun check(key: String, def: Int, options: List<Int>) {
            val raw = state.choices[key] ?: return
            val eff = raw.coerceIn(options.indices)
            if (eff != raw) out += "$key=$raw→${options[eff]}(档$eff)"
        }
        check("tl_fps", 1, FPS_OPTIONS)
        check("tl_res", 1, RES_LABELS.indices.toList())
        check("tl_stride", 0, STRIDE_OPTIONS)
        return out
    }

    /** 抽帧后输出帧数 (下标 0, stride, 2*stride, ...)。 */
    fun outputCount(selectedCount: Int, stride: Int): Int =
        if (selectedCount <= 0) 0 else (selectedCount - 1) / max(1, stride) + 1

    fun durationSeconds(selectedCount: Int, params: TimelapseParams): Double =
        outputCount(selectedCount, params.stride).toDouble() / params.fps

    /** 不能开始的原因; 可开始时 null。界面据此禁用并明示, 不静默。 */
    fun startBlockReason(selectedCount: Int, params: TimelapseParams): String? = when {
        selectedCount < MIN_FRAMES ->
            "延时摄影至少需要 $MIN_FRAMES 张照片（当前 $selectedCount 张）"
        selectedCount > MAX_FRAMES ->
            "延时摄影最多 $MAX_FRAMES 张照片（当前 $selectedCount 张），" +
                "请删掉多余的或分段合成（逐帧流式处理仍有帧数上限）"
        outputCount(selectedCount, params.stride) < 2 ->
            "抽帧间隔 ${params.stride} 后只剩 ${outputCount(selectedCount, params.stride)} 帧，" +
                "请减小抽帧间隔"
        else -> null
    }

    /** 危险值红警 (参数页行内显示); 无警告时空列表。 */
    fun warnings(selectedCount: Int, params: TimelapseParams): List<String> {
        val out = ArrayList<String>()
        if (selectedCount > 0) {
            val dur = durationSeconds(selectedCount, params)
            if (dur < 1.0) {
                out += String.format(
                    Locale.US,
                    "预计时长只有 %.2f 秒（%d 帧 ÷ %d fps），成片一闪而过；" +
                        "降低帧率或减小抽帧间隔可拉长",
                    dur, outputCount(selectedCount, params.stride), params.fps
                )
            }
            if (params.stride > 1 && selectedCount >= MIN_FRAMES &&
                outputCount(selectedCount, params.stride) < MIN_FRAMES
            ) {
                out += "抽帧后只剩 ${outputCount(selectedCount, params.stride)} 帧，" +
                    "星点对齐与去闪烁样本太少，结果不可靠"
            }
        }
        if (!params.align && params.groundFreeze) {
            out += "星点对齐已关、地面冻结开：机位抖动时天空会晃而地面不动，" +
                "地平线处可能出现相对错动"
        }
        if (params.resTier == 2) {
            out += "原图档短边封顶 $ORIG_SHORT_CAP px：逐帧解码与编码更慢、" +
                "文件更大，低内存机型可能失败（失败会明示原因）"
        }
        return out
    }

    /**
     * 输出画布: 基准帧宽高比, 短边按档位封顶 (720/1080/1440), 不放大,
     * 宽高取偶数 (H.264 要求)。横竖混组逐帧 cover 裁切进同一画布。
     */
    fun canvasSize(baseW: Int, baseH: Int, resTier: Int): Pair<Int, Int> {
        val shortTarget = when (resTier) {
            0 -> 720
            2 -> ORIG_SHORT_CAP
            else -> 1080
        }
        val short = min(baseW, baseH).coerceAtLeast(1)
        val scale = min(1.0, shortTarget.toDouble() / short)
        val w = max(2, (baseW * scale).roundToInt() / 2 * 2)
        val h = max(2, (baseH * scale).roundToInt() / 2 * 2)
        return w to h
    }

    /**
     * cover 裁切矩形: 源图等比放大盖满画布后居中裁切。
     * 返回 (缩放后宽, 缩放后高, 左上偏移 x, 左上偏移 y), 偏移可为负。
     */
    fun fitCover(srcW: Int, srcH: Int, canvasW: Int, canvasH: Int): IntArray {
        val scale = max(
            canvasW.toDouble() / max(1, srcW),
            canvasH.toDouble() / max(1, srcH)
        )
        val sw = max(canvasW, (srcW * scale).roundToInt())
        val sh = max(canvasH, (srcH * scale).roundToInt())
        return intArrayOf(sw, sh, (canvasW - sw) / 2, (canvasH - sh) / 2)
    }

    /** 宽高比与画布差 >1% 视为混组裁切帧 (诊断计数口径)。 */
    fun isCroppedFrame(srcW: Int, srcH: Int, canvasW: Int, canvasH: Int): Boolean {
        if (srcW <= 0 || srcH <= 0) return false
        val srcAspect = srcW.toDouble() / srcH
        val canvasAspect = canvasW.toDouble() / canvasH
        return abs(srcAspect - canvasAspect) / canvasAspect > 0.01
    }
}

/**
 * 去闪烁增益 (LRTimelapse Visual Deflicker 口径, 钳制范围明示于参数页)。
 *
 * 输入为合成后最终画布的逐帧视觉亮度 (全帧 luma 均值, 0-255),
 * 不是检测小图天空均值: 旧口径测量与成片亮度不一致 + 中值窗目标
 * 台阶, 把本来平稳的镇安序列弄出 0.292 帧间台阶 (原序列 0.096)。
 * 目标曲线为 log 亮度滚动均值窗 [WINDOW]; 多遍迭代: 每遍按当前
 * 增益模型重算亮度曲线再修正, 阻尼 [DAMPING]。原始帧间差均值
 * < [DEAD_ZONE_DIFF] 时死区不动 (增益全 1, applied=false 明示)。
 *
 * 增益只作用于天空层 (地面冻结层不随增益呼吸), 故求解需天空层
 * 对最终画布亮度的贡献 skyContribution (增益=1 时的可见天空亮度
 * 贡献, 全帧均值口径): 模型亮度 = (brightness - sky) + sky*gain。
 * 无地面冻结时 sky == brightness, 退化为整帧增益。
 */
object Deflicker {
    const val GAIN_MIN = 0.8
    const val GAIN_MAX = 1.25
    /** log 域目标曲线滚动均值窗 (帧)。 */
    const val WINDOW = 21
    /** 多遍迭代遍数与每遍阻尼。 */
    const val PASSES = 3
    const val DAMPING = 0.8
    /** 死区: 原始帧间亮度差均值 (0-255) 低于此值不校正。 */
    const val DEAD_ZONE_DIFF = 0.15

    class Result(
        val gains: DoubleArray,
        /** true=实际校正; false=关/死区未校正 (增益全 1)。 */
        val applied: Boolean,
        /** 最终画布帧间亮度差均值: 校正前 / 模型校正后 (0-255)。 */
        val diffBefore: Double,
        val diffAfter: Double
    )

    fun solve(
        brightness: DoubleArray,
        skyContribution: DoubleArray,
        enabled: Boolean
    ): Result {
        val n = brightness.size
        val ones = DoubleArray(n) { 1.0 }
        if (n < 2) return Result(ones, false, 0.0, 0.0)
        val diffBefore = meanAbsDiff(brightness)
        if (!enabled || diffBefore < DEAD_ZONE_DIFF) {
            return Result(ones, false, diffBefore, diffBefore)
        }
        // 地面等固定贡献 (不随增益变); sky 缺失/异常时按整帧处理
        val fixed = DoubleArray(n) {
            val sky = skyContribution.getOrElse(it) { brightness[it] }
            (brightness[it] - sky).coerceAtLeast(0.0)
        }
        val sky = DoubleArray(n) { max(brightness[it] - fixed[it], 0.0) }
        val logGain = DoubleArray(n)
        repeat(PASSES) {
            val current = DoubleArray(n) {
                fixed[it] + sky[it] * exp(logGain[it])
            }
            val logTarget = rollingMean(
                DoubleArray(n) { ln(max(current[it], 1e-6)) }, WINDOW
            )
            for (i in 0 until n) {
                // 亮度 log 差换算为增益 log 差: dlnB = (sky*gain/B) dlnGain
                val gain = exp(logGain[i])
                val skyNow = sky[i] * gain
                if (skyNow <= 1e-9) continue
                val dLogB = logTarget[i] - ln(max(current[i], 1e-6))
                val step = DAMPING * dLogB * current[i] / skyNow
                logGain[i] = (logGain[i] + step)
                    .coerceIn(ln(GAIN_MIN), ln(GAIN_MAX))
            }
        }
        val gains = DoubleArray(n) { exp(logGain[it]).coerceIn(GAIN_MIN, GAIN_MAX) }
        val after = DoubleArray(n) { fixed[it] + sky[it] * gains[it] }
        return Result(gains, true, diffBefore, meanAbsDiff(after))
    }

    /** 整帧增益口径 (无地面冻结/单测): sky 贡献 = 全帧亮度。 */
    fun gains(luma: DoubleArray, enabled: Boolean): DoubleArray =
        solve(luma, luma, enabled).gains

    fun meanAbsDiff(values: DoubleArray): Double {
        if (values.size < 2) return 0.0
        var sum = 0.0
        for (i in 1 until values.size) sum += abs(values[i] - values[i - 1])
        return sum / (values.size - 1)
    }

    fun rollingMedian(x: DoubleArray, w: Int): DoubleArray {
        val half = w / 2
        return DoubleArray(x.size) { i ->
            val slice = x.copyOfRange(max(0, i - half), min(x.size, i + half + 1))
            slice.sort()
            val m = slice.size / 2
            if (slice.size % 2 == 1) slice[m] else (slice[m - 1] + slice[m]) / 2.0
        }
    }

    fun rollingMean(x: DoubleArray, w: Int): DoubleArray {
        val half = w / 2
        return DoubleArray(x.size) { i ->
            val from = max(0, i - half)
            val to = min(x.size, i + half + 1)
            var sum = 0.0
            for (k in from until to) sum += x[k]
            sum / (to - from)
        }
    }
}

/** 星点 (检测图坐标, flux 为 DoG 5x5 权重和)。 */
data class StarPoint(val x: Double, val y: Double, val flux: Double)

/** 相似变换: x' = a*x - b*y + tx ; y' = b*x + a*y + ty。 */
data class Similarity(
    val a: Double = 1.0,
    val b: Double = 0.0,
    val tx: Double = 0.0,
    val ty: Double = 0.0
) {
    val scale: Double get() = hypot(a, b)
    val theta: Double get() = atan2(b, a)

    fun applyX(x: Double, y: Double): Double = a * x - b * y + tx
    fun applyY(x: Double, y: Double): Double = b * x + a * y + ty

    fun inverse(): Similarity {
        val d = a * a + b * b
        val ia = a / d
        val ib = -b / d
        return Similarity(ia, ib, -(ia * tx - ib * ty), -(ib * tx + ia * ty))
    }

    /** this o other (先 other 后 this)。 */
    fun compose(other: Similarity): Similarity = Similarity(
        a * other.a - b * other.b,
        b * other.a + a * other.b,
        a * other.tx - b * other.ty + tx,
        b * other.tx + a * other.ty + ty
    )

    fun params(): DoubleArray =
        doubleArrayOf(tx, ty, theta, ln(max(scale, 1e-9)))

    companion object {
        val IDENTITY = Similarity()

        fun fromParams(p: DoubleArray): Similarity {
            val s = exp(p[3])
            return Similarity(s * cos(p[2]), s * sin(p[2]), p[0], p[1])
        }

        /** 两对点定相似变换 p->q; 退化返回 null。 */
        fun fromTwoPairs(
            p1: StarPoint, p2: StarPoint, q1: StarPoint, q2: StarPoint
        ): Similarity? {
            val dpx = p2.x - p1.x
            val dpy = p2.y - p1.y
            val dqx = q2.x - q1.x
            val dqy = q2.y - q1.y
            val den = dpx * dpx + dpy * dpy
            if (den < 1e-9) return null
            val a = (dpx * dqx + dpy * dqy) / den
            val b = (dpx * dqy - dpy * dqx) / den
            return Similarity(
                a, b,
                q1.x - (a * p1.x - b * p1.y),
                q1.y - (b * p1.x + a * p1.y)
            )
        }
    }
}

/** 星点检测 (纯函数): gray 为 0..255 灰度行优先, skyMask 天空=1 可空。 */
object StarDetect {
    const val MAX_DIM = 640
    const val MAX_STARS = 250

    fun detect(gray: FloatArray, w: Int, h: Int, skyMask: FloatArray?): List<StarPoint> {
        if (w < 16 || h < 16 || gray.size < w * h) return emptyList()
        val blur = boxBlur(gray, w, h, 4)
        val dog = FloatArray(w * h) { gray[it] - blur[it] }
        val med = median(gray)
        val dogMed = median(dog)
        val mad = median(FloatArray(dog.size) { abs(dog[it] - dogMed) }) * 1.4826f
        val thr = max(10f, 5f * mad)
        val cand = ArrayList<StarPoint>()
        for (y in 4 until h - 4) {
            for (x in 4 until w - 4) {
                val idx = y * w + x
                val v = dog[idx]
                if (v <= thr || gray[idx] <= med + 15f) continue
                if (skyMask != null && skyMask[idx] < 0.5f) continue
                var isMax = true
                for (dy in -1..1) {
                    for (dx in -1..1) {
                        if (dx == 0 && dy == 0) continue
                        if (dog[(y + dy) * w + x + dx] > v) { isMax = false; break }
                    }
                    if (!isMax) break
                }
                if (!isMax) continue
                var sum = 0.0
                var sx = 0.0
                var sy = 0.0
                for (dy in -2..2) {
                    for (dx in -2..2) {
                        val weight = max(0f, dog[(y + dy) * w + x + dx]).toDouble()
                        sum += weight
                        sx += weight * (x + dx)
                        sy += weight * (y + dy)
                    }
                }
                if (sum > 0) cand += StarPoint(sx / sum, sy / sum, sum)
            }
        }
        cand.sortWith(compareByDescending<StarPoint> { it.flux }
            .thenBy { it.x }.thenBy { it.y })
        val kept = ArrayList<StarPoint>()
        for (c in cand) {
            var suppressed = false
            for (k in kept) {
                val dx = c.x - k.x
                val dy = c.y - k.y
                if (dx * dx + dy * dy < 36.0) { suppressed = true; break }
            }
            if (!suppressed) {
                kept += c
                if (kept.size >= MAX_STARS) break
            }
        }
        return kept
    }

    /** 积分图盒式模糊 (边缘钳制)。internal: 跟踪精修复用 DoG。 */
    internal fun boxBlur(gray: FloatArray, w: Int, h: Int, r: Int): FloatArray {
        val pw = w + 2 * r
        val ph = h + 2 * r
        val integral = DoubleArray((pw + 1) * (ph + 1))
        for (y in 0 until ph) {
            val sy = (y - r).coerceIn(0, h - 1)
            var rowSum = 0.0
            for (x in 0 until pw) {
                val sx = (x - r).coerceIn(0, w - 1)
                rowSum += gray[sy * w + sx]
                integral[(y + 1) * (pw + 1) + x + 1] =
                    integral[y * (pw + 1) + x + 1] + rowSum
            }
        }
        val k = 2 * r + 1
        val out = FloatArray(w * h)
        for (y in 0 until h) {
            for (x in 0 until w) {
                val x0 = x
                val y0 = y
                val x1 = x + k
                val y1 = y + k
                val sum = integral[y1 * (pw + 1) + x1] - integral[y0 * (pw + 1) + x1] -
                    integral[y1 * (pw + 1) + x0] + integral[y0 * (pw + 1) + x0]
                out[y * w + x] = (sum / (k * k)).toFloat()
            }
        }
        return out
    }

    private fun median(values: FloatArray): Float {
        val sorted = values.copyOf()
        sorted.sort()
        val m = sorted.size / 2
        return if (sorted.size % 2 == 1) sorted[m]
        else (sorted[m - 1] + sorted[m]) / 2f
    }
}

/** 星点匹配与轨迹平滑 (纯函数)。 */
object StarAlign {
    const val TRIANGLE_STARS = 28
    const val INLIER_PX = 3.0
    const val MIN_INLIERS = 8
    const val MAX_RESIDUAL_MEDIAN = 2.0

    data class Match(
        val transform: Similarity,
        val inliers: Int,
        val residualMedianPx: Double
    )

    private class Triangle(val r1: Double, val r2: Double, val verts: List<StarPoint>)

    private fun triangles(stars: List<StarPoint>): List<Triangle> {
        val pts = stars.take(TRIANGLE_STARS)
        val out = ArrayList<Triangle>()
        for (i in pts.indices) {
            for (j in i + 1 until pts.size) {
                for (k in j + 1 until pts.size) {
                    val tri = listOf(pts[i], pts[j], pts[k])
                    val opp = DoubleArray(3) { m ->
                        val p = tri[(m + 1) % 3]
                        val q = tri[(m + 2) % 3]
                        hypot(p.x - q.x, p.y - q.y)
                    }
                    val order = (0..2).sortedBy { opp[it] }
                    val s = order.map { opp[it] }
                    if (s[2] < 20.0 || s[0] / s[2] < 0.15) continue
                    val verts = order.map { tri[it] }
                    val area2 = abs(
                        (verts[1].x - verts[0].x) * (verts[2].y - verts[0].y) -
                            (verts[2].x - verts[0].x) * (verts[1].y - verts[0].y)
                    )
                    if (area2 < 0.02 * s[2] * s[2]) continue
                    out += Triangle(s[0] / s[2], s[1] / s[2], verts)
                }
            }
        }
        return out
    }

    /**
     * 刚体变换 (尺度固定=1) IRLS Huber 精修 src->dst。
     * 同机位同焦距序列尺度真值为 1; 放开尺度时拟合噪声耦合进
     * theta/tx 逐帧跳变, 校正变换 W 把噪声注入画面 (抽动)。
     */
    internal fun euclideanIrls(
        src: List<StarPoint>,
        dst: List<StarPoint>,
        iters: Int = 5,
        huber: Double = 1.0
    ): Similarity? {
        val n = src.size
        if (n < 2 || dst.size != n) return null
        val weights = DoubleArray(n) { 1.0 }
        var result: Similarity? = null
        repeat(iters + 1) {
            val wSum = weights.sum()
            if (wSum < 1e-9) return null
            var msx = 0.0
            var msy = 0.0
            var mdx = 0.0
            var mdy = 0.0
            for (i in 0 until n) {
                msx += weights[i] * src[i].x
                msy += weights[i] * src[i].y
                mdx += weights[i] * dst[i].x
                mdy += weights[i] * dst[i].y
            }
            msx /= wSum; msy /= wSum; mdx /= wSum; mdy /= wSum
            var numA = 0.0
            var numB = 0.0
            var den = 0.0
            for (i in 0 until n) {
                val ux = src[i].x - msx
                val uy = src[i].y - msy
                val vx = dst[i].x - mdx
                val vy = dst[i].y - mdy
                numA += weights[i] * (ux * vx + uy * vy)
                numB += weights[i] * (ux * vy - uy * vx)
                den += weights[i] * (ux * ux + uy * uy)
            }
            if (den < 1e-9) return null
            var a = numA / den
            var b = numB / den
            val s = hypot(a, b)
            if (s < 1e-9) return null
            a /= s; b /= s
            val t = Similarity(a, b, mdx - (a * msx - b * msy), mdy - (b * msx + a * msy))
            result = t
            for (i in 0 until n) {
                val r = hypot(
                    t.applyX(src[i].x, src[i].y) - dst[i].x,
                    t.applyY(src[i].x, src[i].y) - dst[i].y
                )
                weights[i] = 1.0 / max(1.0, r / huber)
            }
        }
        return result
    }

    /**
     * 固定参考星表跟踪精修: 按预测变换 inverse 定位参考星在当前帧的
     * 位置, 7x7 DoG 质心跟踪后刚体 IRLS 重拟合。跟踪集逐帧不变,
     * 消除初估内点集逐帧变化带来的变换跳变。跟踪 <8 颗或残差中位
     * >2px 返回 null, 调用方回退初估并明示计数。
     */
    fun trackRefine(
        gray: FloatArray,
        w: Int,
        h: Int,
        refStars: List<StarPoint>,
        predicted: Similarity
    ): Match? {
        if (w < 16 || h < 16 || gray.size < w * h) return null
        val blur = StarDetect.boxBlur(gray, w, h, 4)
        val inv = predicted.inverse()
        val src = ArrayList<StarPoint>()
        val dst = ArrayList<StarPoint>()
        val half = 3
        for (ref in refStars.take(150)) {
            val px = inv.applyX(ref.x, ref.y)
            val py = inv.applyY(ref.x, ref.y)
            val cx = px.roundToInt()
            val cy = py.roundToInt()
            if (cx - half < 0 || cy - half < 0 ||
                cx + half + 1 > w || cy + half + 1 > h
            ) continue
            var sum = 0.0
            var sx = 0.0
            var sy = 0.0
            var peak = 0f
            for (dy in -half..half) {
                for (dx in -half..half) {
                    val idx = (cy + dy) * w + cx + dx
                    val dog = gray[idx] - blur[idx]
                    if (dog > peak) peak = dog
                    val weight = max(0f, dog).toDouble()
                    sum += weight
                    sx += weight * (cx + dx)
                    sy += weight * (cy + dy)
                }
            }
            if (sum <= 0 || peak < 8f) continue
            src += StarPoint(sx / sum, sy / sum, sum)
            dst += ref
        }
        if (src.size < MIN_INLIERS) return null
        val t = euclideanIrls(src, dst, iters = 5, huber = 0.7) ?: return null
        val residuals = src.indices.map { i ->
            hypot(
                t.applyX(src[i].x, src[i].y) - dst[i].x,
                t.applyY(src[i].x, src[i].y) - dst[i].y
            )
        }
        val med = medianDouble(residuals)
        if (med > MAX_RESIDUAL_MEDIAN) return null
        return Match(t, src.size, med)
    }

    /** 内点匹配对与残差 (frame 变换后最近 ref <= INLIER_PX, ref 不复用)。 */
    private fun score(
        transform: Similarity,
        frameStars: List<StarPoint>,
        refStars: List<StarPoint>
    ): Pair<List<Pair<StarPoint, StarPoint>>, List<Double>> {
        val cell = 4.0
        val grid = HashMap<Long, MutableList<Int>>()
        for ((idx, s) in refStars.withIndex()) {
            val key = ((s.x / cell).toInt().toLong() shl 32) or
                ((s.y / cell).toInt().toLong() and 0xFFFFFFFFL)
            grid.getOrPut(key) { ArrayList() } += idx
        }
        val pairs = ArrayList<Pair<StarPoint, StarPoint>>()
        val residuals = ArrayList<Double>()
        val used = HashSet<Int>()
        for (s in frameStars.take(120)) {
            val qx = transform.applyX(s.x, s.y)
            val qy = transform.applyY(s.x, s.y)
            var best = -1
            var bestD = INLIER_PX
            val cx = (qx / cell).toInt()
            val cy = (qy / cell).toInt()
            for (gx in cx - 1..cx + 1) {
                for (gy in cy - 1..cy + 1) {
                    val key = (gx.toLong() shl 32) or (gy.toLong() and 0xFFFFFFFFL)
                    for (idx in grid[key].orEmpty()) {
                        val r = refStars[idx]
                        val d = hypot(qx - r.x, qy - r.y)
                        if (d <= bestD) { best = idx; bestD = d }
                    }
                }
            }
            if (best >= 0 && used.add(best)) {
                pairs += s to refStars[best]
                residuals += bestD
            }
        }
        return pairs to residuals
    }

    /**
     * frame -> ref 相似变换。失败返回 null: 调用方明示失败帧数并以
     * 轨迹插值校正, 不静默假装该帧已对齐。
     */
    fun match(
        refStars: List<StarPoint>,
        frameStars: List<StarPoint>,
        w: Int,
        h: Int
    ): Match? {
        if (refStars.size < MIN_INLIERS || frameStars.size < MIN_INLIERS) return null
        val buckets = HashMap<Long, MutableList<Triangle>>()
        for (t in triangles(refStars)) {
            val key = ((t.r1 / 0.02).roundToInt().toLong() shl 32) or
                ((t.r2 / 0.02).roundToInt().toLong() and 0xFFFFFFFFL)
            buckets.getOrPut(key) { ArrayList() } += t
        }
        val candidates = ArrayList<Pair<Double, Similarity>>()
        for (t in triangles(frameStars)) {
            val bx = (t.r1 / 0.02).roundToInt()
            val by = (t.r2 / 0.02).roundToInt()
            for (dx in -1..1) {
                for (dy in -1..1) {
                    val key = ((bx + dx).toLong() shl 32) or
                        ((by + dy).toLong() and 0xFFFFFFFFL)
                    for (rt in buckets[key].orEmpty()) {
                        val err = abs(t.r1 - rt.r1) + abs(t.r2 - rt.r2)
                        if (err > 0.03) continue
                        val cand = Similarity.fromTwoPairs(
                            t.verts[0], t.verts[2], rt.verts[0], rt.verts[2]
                        ) ?: continue
                        if (cand.scale !in 0.9..1.1) continue
                        val qx = cand.applyX(t.verts[1].x, t.verts[1].y)
                        val qy = cand.applyY(t.verts[1].x, t.verts[1].y)
                        if (hypot(qx - rt.verts[1].x, qy - rt.verts[1].y) > INLIER_PX) {
                            continue
                        }
                        candidates += err to cand
                    }
                }
            }
        }
        candidates.sortBy { it.first }
        var best: Match? = null
        val seen = ArrayList<Similarity>()
        for ((_, cand) in candidates.take(400)) {
            if (seen.any {
                    abs(it.tx - cand.tx) < 1 && abs(it.ty - cand.ty) < 1 &&
                        abs(it.theta - cand.theta) < 0.002
                }
            ) continue
            seen += cand
            var refined = cand
            var scored = score(refined, frameStars, refStars)
            if (scored.first.size < MIN_INLIERS) continue
            repeat(2) {
                val u = euclideanIrls(
                    scored.first.map { it.first }, scored.first.map { it.second },
                    iters = 5, huber = 1.0
                ) ?: return@repeat
                refined = u
                scored = score(refined, frameStars, refStars)
            }
            if (scored.first.size < MIN_INLIERS || scored.second.isEmpty()) continue
            val med = medianDouble(scored.second)
            val current = Match(refined, scored.first.size, med)
            val prev = best
            if (prev == null || current.inliers > prev.inliers ||
                (current.inliers == prev.inliers &&
                    current.residualMedianPx < prev.residualMedianPx)
            ) best = current
        }
        val result = best ?: return null
        val t = result.transform
        if (result.inliers < MIN_INLIERS ||
            result.residualMedianPx > MAX_RESIDUAL_MEDIAN ||
            t.scale !in 0.9..1.1 ||
            abs(Math.toDegrees(t.theta)) > 20.0 ||
            hypot(t.tx, t.ty) > 0.35 * max(w, h)
        ) return null
        return result
    }

    /**
     * 轨迹平滑: 无效帧参数线性插值 (端点取最近有效), 再逐参数
     * 5 窗中值 + 5 窗均值。全部无效时返回全单位变换 (调用方明示)。
     */
    fun smoothTrajectory(
        transforms: List<Similarity>,
        valid: List<Boolean>
    ): List<Similarity> {
        val n = transforms.size
        if (n == 0) return emptyList()
        val validIdx = transforms.indices.filter { valid.getOrElse(it) { false } }
        if (validIdx.isEmpty()) return List(n) { Similarity.IDENTITY }
        val params = Array(4) { DoubleArray(n) }
        for (i in validIdx) {
            val p = transforms[i].params()
            for (c in 0..3) params[c][i] = p[c]
        }
        for (c in 0..3) {
            for (i in 0 until n) {
                if (valid.getOrElse(i) { false }) continue
                val before = validIdx.lastOrNull { it < i }
                val after = validIdx.firstOrNull { it > i }
                params[c][i] = when {
                    before == null -> params[c][after!!]
                    after == null -> params[c][before]
                    else -> {
                        val f = (i - before).toDouble() / (after - before)
                        params[c][before] * (1 - f) + params[c][after] * f
                    }
                }
            }
            params[c] = Deflicker.rollingMean(Deflicker.rollingMedian(params[c], 5), 5)
        }
        return List(n) { i ->
            Similarity.fromParams(DoubleArray(4) { c -> params[c][i] })
        }
    }

    /** 只去抖动的校正变换 W = smooth(T)^-1 o T (保留星空自然运动)。 */
    fun correction(raw: Similarity, smoothed: Similarity): Similarity =
        smoothed.inverse().compose(raw)

    /**
     * 校正变换 3 窗中值去单帧尖峰 (中心位移+theta 参数化, 尺度=1)。
     * 真机位抖动在帧间隔尺度上不相关, 中值只去孤立尖峰 (估计野值),
     * 不抹连续抖动校正; 绕中心参数化避免 tx/ty 与 theta 耦合。
     */
    fun smoothCorrections(
        corrections: List<Similarity>,
        w: Int,
        h: Int
    ): List<Similarity> {
        val n = corrections.size
        if (n < 3) return corrections
        val cx = w / 2.0
        val cy = h / 2.0
        val params = Array(3) { DoubleArray(n) }
        for (i in 0 until n) {
            val c = corrections[i]
            params[0][i] = c.applyX(cx, cy) - cx
            params[1][i] = c.applyY(cx, cy) - cy
            params[2][i] = c.theta
        }
        for (j in 0..2) params[j] = Deflicker.rollingMedian(params[j], 3)
        return List(n) { i ->
            val theta = params[2][i]
            val a = cos(theta)
            val b = sin(theta)
            Similarity(
                a, b,
                cx + params[0][i] - (a * cx - b * cy),
                cy + params[1][i] - (b * cx + a * cy)
            )
        }
    }

    private fun medianDouble(values: List<Double>): Double {
        val sorted = values.sorted()
        val m = sorted.size / 2
        return if (sorted.size % 2 == 1) sorted[m]
        else (sorted[m - 1] + sorted[m]) / 2.0
    }
}

/** 延时进度阶段 (与全景阶段清单同呈现口径, 状态由 VM 直接投影)。 */
enum class TimelapseStage(val title: String, val subtitle: String) {
    READ("读取序列", "逐帧解码 · EXIF 方向 · 亮度统计"),
    MASK("地景蒙版", "引擎蒙版 · AI 先验 · 手动涂抹"),
    ALIGN("星点对齐", "检测星点 · 相对参考帧变换 · 轨迹平滑"),
    DEFLICKER("去闪烁与地面合成", "最终画布测光 · log 均值窗 21 多遍迭代 · 地面时序截尾均值"),
    ENCODE("编码视频", "逐帧合成 · MediaCodec 硬编 MP4")
}

/** 延时诊断摘要组装 (结果页/历史共用; 增益曲线与对齐数字如实写入)。 */
object TimelapseDiag {
    fun summary(
        params: TimelapseParams,
        selectedCount: Int,
        outputFrames: Int,
        canvasW: Int,
        canvasH: Int,
        decodeFailed: Int,
        croppedFrames: Int,
        alignRequested: Boolean,
        alignFailed: Int,
        alignResidualMedianPx: Double?,
        jitterBeforePx: Double?,
        correctionChangePx: Double?,
        groundRequested: Boolean,
        groundApplied: Boolean,
        groundNote: String,
        gains: DoubleArray,
        deflickerApplied: Boolean = false,
        lumaDiffBefore: Double?,
        lumaDiffAfter: Double?,
        fileBytes: Long,
        elapsedSeconds: Double
    ): String {
        val sb = StringBuilder()
        sb.append(
            String.format(
                Locale.US, "延时摄影: %d 帧 → %d×%d · %d fps · %.2fs\n",
                outputFrames, canvasW, canvasH, params.fps,
                outputFrames.toDouble() / params.fps
            )
        )
        sb.append(
            "选图 $selectedCount 张 · 抽帧间隔 ${params.stride} · " +
                "分辨率档 ${TimelapseRules.RES_LABELS[params.resTier]}" +
                "（短边封顶 ${when (params.resTier) {
                    0 -> 720; 2 -> TimelapseRules.ORIG_SHORT_CAP; else -> 1080
                }} px）\n"
        )
        if (decodeFailed > 0) {
            sb.append("解码失败跳过 $decodeFailed 帧（成片帧数已相应减少）\n")
        }
        if (croppedFrames > 0) {
            sb.append("横竖/宽高比混组裁切 $croppedFrames 帧（按基准帧画布 cover 裁切）\n")
        }
        if (alignRequested) {
            sb.append(
                "星点对齐: 开（相对序列中段参考帧，轨迹平滑只去抖动）" +
                    (alignResidualMedianPx?.let {
                        String.format(Locale.US, " · 匹配残差中位 %.2f px（检测图口径）", it)
                    } ?: "") +
                    (if (alignFailed > 0) " · $alignFailed 帧匹配失败以轨迹插值校正" else "") +
                    "\n"
            )
            if (jitterBeforePx != null && correctionChangePx != null) {
                sb.append(
                    String.format(
                        Locale.US,
                        "轨迹抖动 %.3f px · 校正变换帧间变化均值 %.3f px" +
                            "（检测图口径，越小画面越稳）\n",
                        jitterBeforePx, correctionChangePx
                    )
                )
            }
        } else {
            sb.append("星点对齐: 关（机位抖动原样保留）\n")
        }
        sb.append(
            when {
                !groundRequested -> "地面冻结: 关（地面随每帧原样）\n"
                groundApplied -> "地面冻结: 开（$groundNote）\n"
                else -> "地面冻结: 请求开但未生效（$groundNote）\n"
            }
        )
        if (params.deflicker && gains.isNotEmpty()) {
            if (deflickerApplied) {
                sb.append(
                    String.format(
                        Locale.US,
                        "去闪烁: 开（最终画布视觉亮度 · log 均值窗 %d · %d 遍迭代，" +
                            "增益钳制 %.2f–%.2f）· 增益范围 %.3f–%.3f\n",
                        Deflicker.WINDOW, Deflicker.PASSES,
                        Deflicker.GAIN_MIN, Deflicker.GAIN_MAX,
                        gains.min(), gains.max()
                    )
                )
            } else {
                sb.append(
                    String.format(
                        Locale.US,
                        "去闪烁: 开但未校正（曝光平稳，原始帧间亮度差 %.3f < 死区 %.2f，" +
                            "增益全 1）\n",
                        lumaDiffBefore ?: 0.0, Deflicker.DEAD_ZONE_DIFF
                    )
                )
            }
            if (lumaDiffBefore != null && lumaDiffAfter != null) {
                sb.append(
                    String.format(
                        Locale.US,
                        "最终画布帧间亮度差均值: 校正前 %.3f → 校正后 %.3f（0–255 口径）\n",
                        lumaDiffBefore, lumaDiffAfter
                    )
                )
            }
            sb.append("增益曲线: ")
            sb.append(gains.joinToString(",") { String.format(Locale.US, "%.3f", it) })
            sb.append("\n")
        } else {
            sb.append("去闪烁: 关（曝光跳变原样保留）\n")
        }
        sb.append(
            String.format(
                Locale.US, "文件 %.2f MB · 总计 %.1fs",
                fileBytes / 1048576.0, elapsedSeconds
            )
        )
        return sb.toString()
    }
}

/** 延时预览尺寸 (批12): 参考帧解码失败时旧版按全画布建空白图,
 *  大画布可 OOM 把已编码成片整趟判失败; 预览恒封顶长边。 */
object TimelapsePreview {
    fun dims(canvasW: Int, canvasH: Int, maxDim: Int = 720): Pair<Int, Int> {
        val w = canvasW.coerceAtLeast(1); val h = canvasH.coerceAtLeast(1)
        val scale = minOf(1.0, maxDim.toDouble() / maxOf(w, h))
        return maxOf(1, (w * scale).toInt()) to maxOf(1, (h * scale).toInt())
    }
}
