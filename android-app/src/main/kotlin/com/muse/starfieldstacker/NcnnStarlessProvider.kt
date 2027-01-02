package com.muse.starfieldstacker

import android.content.Context
import java.io.File
import java.io.RandomAccessFile
import kotlin.math.pow

/**
 * full25 starless ncnn 实验档 provider (副本, 未合并; 默认关):
 * 复用 skyseg 同一 ncnn 运行时 libskyseg_ncnn.so, 模型
 * assets/ncnn/full25_ncnn_fp16.param (6,573B) +
 * full25_ncnn_fp16.bin (1,843,348B, 二进制资产单独交付不入 patch)。
 * 冻结口径 tile512/overlap64/power1.45 (与宿主同门一致):
 * x=(rgb/255)^(1/1.45), 输出 clip[0,1]^1.45*255, 线性 ramp 拼接。
 * 失败抛带 reason 键的 IllegalStateException, 调用方回退首趟
 * 像素不动并明示, 不静默。已知副作用: 密星组弱星尾
 * 组合臂弱星尾 <0.9 占比 NGC 0.26%/SmallTree 2.37% (宿主五组), 开关说明明示。
 */
object NcnnStarlessProvider {
    const val PARAM_ASSET = "ncnn/full25_ncnn_fp16.param"
    const val BIN_ASSET = "ncnn/full25_ncnn_fp16.bin"
    const val PARAM_BYTES = 6573L
    const val BIN_BYTES = 1843348L
    const val TILE = 512
    const val OVERLAP = 64
    const val POWER = 1.45

    private val libLoaded: Boolean by lazy {
        try { System.loadLibrary("skyseg_ncnn"); true }
        catch (_: UnsatisfiedLinkError) { false }
    }

    /** edge-hugging tile 起点 (冻结 entry 口径): stride=tile-overlap,
     *  末块贴边; 尺寸<=tile 时单块 0 (调用方补边到 tile)。 */
    fun tileStarts(n: Int, tile: Int = TILE, overlap: Int = OVERLAP): List<Int> {
        if (n <= tile) return listOf(0)
        val stride = tile - overlap
        val starts = mutableListOf<Int>()
        var s = 0
        while (s + tile < n) { starts += s; s += stride }
        val last = n - tile
        if (starts.lastOrNull() != last) starts += last
        return starts
    }

    /** 线性 ramp 权重 (冻结口径): 非贴边侧 overlap 区 (i+0.5)/overlap。 */
    fun ramp(start: Int, n: Int, tile: Int = TILE, overlap: Int = OVERLAP): FloatArray {
        val w = FloatArray(tile) { 1f }
        if (start > 0) for (i in 0 until overlap)
            w[i] = minOf(w[i], (i + 0.5f) / overlap)
        if (start + tile < n) for (i in 0 until overlap)
            w[tile - 1 - i] = minOf(w[tile - 1 - i], (i + 0.5f) / overlap)
        return w
    }

    private fun ensureModelFiles(context: Context): Pair<File, File> {
        val dir = File(context.filesDir, "ncnn_full25").apply { mkdirs() }
        fun extract(asset: String, bytes: Long): File {
            val f = File(dir, File(asset).name)
            if (!f.exists() || f.length() != bytes) {
                try {
                    context.assets.open(asset).use { input ->
                        f.outputStream().use { input.copyTo(it) }
                    }
                } catch (t: Throwable) {
                    throw IllegalStateException("no_model_pack", t)
                }
            }
            if (f.length() != bytes) throw IllegalStateException("no_model_pack")
            return f
        }
        return extract(PARAM_ASSET, PARAM_BYTES) to extract(BIN_ASSET, BIN_BYTES)
    }

    data class Result(val starlessFile: String, val tiles: Int, val wallMs: Long)

    /**
     * 成品 argb 文件 (LE i32, w*h) -> starless argb 文件同格式。
     * 行带累积 (带高 tile), 整帧堆数组零分配; 尺寸小于 tile
     * 的边复制补边推理后只取有效区。
     */
    fun starlessToFile(
        context: Context, argbFile: File, w: Int, h: Int, dir: File,
        isCancelled: () -> Boolean = { false }
    ): Result {
        if (!libLoaded) throw IllegalStateException("inference_failed")
        if (w <= 0 || h <= 0 || !argbFile.exists() ||
            argbFile.length() < w.toLong() * h * 4)
            throw IllegalStateException("argb_unreadable")
        val (param, bin) = ensureModelFiles(context)
        val t0 = System.nanoTime()
        val outFile = File(dir, "ai_starless_ncnn.argb")
        val xs = tileStarts(w); val ys = tileStarts(h)
        var tiles = 0
        RandomAccessFile(argbFile, "r").use { src ->
            RandomAccessFile(outFile, "rw").use { dst ->
                dst.setLength(w.toLong() * h * 4)
                // 行带累积: acc RGB float + 权重, 带高 TILE
                val acc = FloatArray(w * TILE * 3)
                val wsum = FloatArray(w * TILE)
                var bandY = 0
                val rowBuf = ByteArray(w * 4)
                for ((yi, y0) in ys.withIndex()) {
                    // 刷出 [bandY, y0) 行并上移累积带
                    if (y0 > bandY) {
                        flushBand(dst, acc, wsum, w, bandY, y0 - bandY)
                        val shift = y0 - bandY
                        System.arraycopy(acc, shift * w * 3, acc, 0,
                            (TILE - shift) * w * 3)
                        System.arraycopy(wsum, shift * w, wsum, 0,
                            (TILE - shift) * w)
                        acc.fill(0f, (TILE - shift) * w * 3)
                        wsum.fill(0f, (TILE - shift) * w)
                        bandY = y0
                    }
                    val wy = ramp(y0, h)
                    for (x0 in xs) {
                        if (isCancelled()) throw IllegalStateException("cancelled")
                        val input = FloatArray(3 * TILE * TILE)
                        for (ty in 0 until TILE) {
                            val sy = minOf(y0 + ty, h - 1)
                            src.seek(sy.toLong() * w * 4)
                            src.readFully(rowBuf)
                            for (tx in 0 until TILE) {
                                val sx = minOf(x0 + tx, w - 1)
                                val o = sx * 4
                                // LE i32 argb: B,G,R,A
                                val b = rowBuf[o].toInt() and 0xFF
                                val g = rowBuf[o + 1].toInt() and 0xFF
                                val r = rowBuf[o + 2].toInt() and 0xFF
                                val i = ty * TILE + tx
                                input[i] = (r / 255.0).pow(1.0 / POWER).toFloat()
                                input[TILE * TILE + i] =
                                    (g / 255.0).pow(1.0 / POWER).toFloat()
                                input[2 * TILE * TILE + i] =
                                    (b / 255.0).pow(1.0 / POWER).toFloat()
                            }
                        }
                        val out = try {
                            nativeStarlessTile(param.absolutePath,
                                bin.absolutePath, input)
                        } catch (t: Throwable) {
                            throw IllegalStateException("inference_failed", t)
                        } ?: throw IllegalStateException("inference_failed")
                        if (out.size != 3 * TILE * TILE)
                            throw IllegalStateException("inference_failed")
                        tiles++
                        val wx = ramp(x0, w)
                        val validW = minOf(TILE, w - x0)
                        val validH = minOf(TILE, h - y0)
                        for (ty in 0 until validH) {
                            val bandRow = (y0 + ty - bandY) * w
                            for (tx in 0 until validW) {
                                val weight = wy[ty] * wx[tx]
                                val i = ty * TILE + tx
                                val a = (bandRow + x0 + tx) * 3
                                for (c in 0 until 3) {
                                    val v = out[c * TILE * TILE + i]
                                        .coerceIn(0f, 1f).toDouble()
                                    acc[a + c] += (255.0 * v.pow(POWER)).toFloat() * weight
                                }
                                wsum[bandRow + x0 + tx] += weight
                            }
                        }
                    }
                    if (yi == ys.lastIndex) {
                        flushBand(dst, acc, wsum, w, bandY, h - bandY)
                    }
                }
            }
        }
        return Result(outFile.absolutePath, tiles,
            (System.nanoTime() - t0) / 1_000_000)
    }

    private fun flushBand(
        dst: RandomAccessFile, acc: FloatArray, wsum: FloatArray,
        w: Int, bandY: Int, rows: Int
    ) {
        val buf = ByteArray(w * 4)
        for (r in 0 until rows) {
            for (x in 0 until w) {
                val ws = wsum[r * w + x]
                val a = (r * w + x) * 3
                fun ch(c: Int): Int =
                    if (ws > 0f) (acc[a + c] / ws).toInt().coerceIn(0, 255) else 0
                val o = x * 4
                buf[o] = ch(2).toByte(); buf[o + 1] = ch(1).toByte()
                buf[o + 2] = ch(0).toByte(); buf[o + 3] = 0xFF.toByte()
            }
            dst.seek((bandY + r).toLong() * w * 4)
            dst.write(buf)
        }
    }

    private external fun nativeStarlessTile(
        paramPath: String, binPath: String, inputChw: FloatArray
    ): FloatArray?
}
