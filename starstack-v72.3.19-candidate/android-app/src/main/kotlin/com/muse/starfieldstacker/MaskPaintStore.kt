package com.muse.starfieldstacker

import java.io.File
import kotlin.math.roundToInt

/**
 * 手动涂抹蒙版的当前内容与落盘文件（放在 filesDir，中断任务恢复时仍可读到）。
 *
 * format=1（旧版）：长边 256 格网格，0 未涂 / 1 天空 / 2 地景。
 * format=2（像素级）：与涂抹底图同分辨率的 i8 带符号 alpha 平面，
 * +1..+127 天空 alpha、-1..-127 地景 alpha、0 未涂；画笔硬度/羽化/
 * 强度直接写进 alpha。引擎 spec 以 mask_paint_format 区分，旧文件
 * 恢复后打开编辑器时迁移到像素平面（最近邻放大，满 alpha），
 * 保存后即为 format=2。部分冻结选区复用同一文件与格式。
 */
class MaskPaintStore {
    var cells: ByteArray? = null
        private set
    var width = 0
        private set
    var height = 0
        private set
    var file: File? = null
        private set
    /** 1=旧网格，2=像素级带符号 alpha 平面。 */
    var format = 1
        private set
    /** 手动融合权重 0..1（1=手动优先于 AI/DP/motion）。 */
    var weight = 1f
        private set

    fun clear() {
        cells = null
        width = 0
        height = 0
        file = null
        format = 1
        weight = 1f
    }

    /** 从已保存的文件恢复；文件缺失或大小不符则视为没有涂抹。 */
    fun load(path: String, w: Int, h: Int, fmt: Int = 1, wgt: Float = 1f) {
        clear()
        if (path.isEmpty() || w <= 0 || h <= 0) return
        val f = File(path)
        if (!f.isFile || f.length() != w.toLong() * h) return
        cells = try { f.readBytes() } catch (_: java.io.IOException) { return }
        width = w
        height = h
        file = f
        format = if (fmt == 2) 2 else 1
        weight = if (wgt.isFinite()) wgt.coerceIn(0f, 1f) else 1f
    }

    /** 保存一份像素级涂抹结果；全部未涂等同于清除。 */
    fun set(filesDir: File, w: Int, h: Int, data: ByteArray, wgt: Float = 1f) {
        if (w <= 0 || h <= 0 || data.size != w * h || data.all { it == 0.toByte() }) {
            clear()
            return
        }
        filesDir.listFiles { f -> f.name.startsWith(PREFIX) }?.forEach { it.delete() }
        val target = File(filesDir, PREFIX + System.currentTimeMillis() + "-f2.u8")
        target.writeBytes(data)
        cells = data.copyOf()
        width = w
        height = h
        file = target
        format = 2
        weight = if (wgt.isFinite()) wgt.coerceIn(0f, 1f) else 1f
    }

    /**
     * 把已存涂抹迁移/重采样到目标像素平面（底图分辨率）。
     * 旧网格 1→+127、2→-127 最近邻；像素平面尺寸变化时双线性
     * 重采样带符号 alpha（天空/地景分开，避免交界抵消）。
     * 无涂抹返回 null。
     */
    fun migrateToPlane(pw: Int, ph: Int): ByteArray? {
        val src = cells ?: return null
        if (pw <= 0 || ph <= 0 || width <= 0 || height <= 0) return null
        if (format == 2 && width == pw && height == ph) return src.copyOf()
        val out = ByteArray(pw * ph)
        for (y in 0 until ph) {
            val fy = ((y + 0.5f) / ph * height - 0.5f).coerceIn(0f, (height - 1).toFloat())
            val yi = fy.toInt()
            val yj = minOf(yi + 1, height - 1)
            val ty = fy - yi
            for (x in 0 until pw) {
                val fx = ((x + 0.5f) / pw * width - 0.5f).coerceIn(0f, (width - 1).toFloat())
                val xi = fx.toInt()
                val xj = minOf(xi + 1, width - 1)
                val tx = fx - xi
                var sky = 0f
                var ground = 0f
                val corners = arrayOf(
                    src[yi * width + xi] to (1f - tx) * (1f - ty),
                    src[yi * width + xj] to tx * (1f - ty),
                    src[yj * width + xi] to (1f - tx) * ty,
                    src[yj * width + xj] to tx * ty
                )
                for ((c, wt) in corners) {
                    if (format == 2) {
                        val v = c.toFloat()
                        if (v > 0f) sky += v * wt else ground += -v * wt
                    } else when (c) {
                        1.toByte() -> sky += 127f * wt
                        2.toByte() -> ground += 127f * wt
                    }
                }
                val v = if (sky >= ground) sky else -ground
                out[y * pw + x] = v.roundToInt().coerceIn(-127, 127).toByte()
            }
        }
        return out
    }

    companion object {
        private const val PREFIX = "mask-paint-"

        /** 像素级平面大小 = 涂抹底图分辨率（一像素一格）。 */
        fun planeFor(w: Int, h: Int): Pair<Int, Int> = maxOf(1, w) to maxOf(1, h)

        /** 旧版网格大小（长边 256 格），仅供旧文件识别/迁移参考。 */
        fun gridFor(w: Int, h: Int): Pair<Int, Int> {
            val long = 256
            return if (w >= h) long to maxOf(1, long * h / maxOf(1, w))
            else maxOf(1, long * w / maxOf(1, h)) to long
        }
    }
}
