package com.muse.starfieldstacker

import java.io.Closeable
import java.io.File
import java.io.RandomAccessFile
import java.nio.MappedByteBuffer
import java.nio.channels.FileChannel
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import kotlin.math.sqrt

/**
 * AI provider tile 流式路径 (副本, 未合并; 实验默认关):
 * 真机 OOM 原文 290,742,352B = 6024x4022x3x4 整帧
 * FloatArray。旧路径 readArgbRgb (bytes 97MB + rgb
 * 290MB) -> noxStarless out 290MB -> denoise normStats
 * copy/diffs/absDev + normalize/acc/wsum/denormalize
 * 多份整帧堆数组叠加, largeHeap 亦爆。
 * 本路径: 输入/中间 argb 文件 mmap 堆外只读 (页缓存,
 * 不占 Java 堆), nox 按 tile512/step256 中心裁切直写
 * starless 文件; denoise 统计直方图流式 (median/p99.9
 * 对 byte/255 量化值精确, diff MAD 直方图 bin 1e-5),
 * tile 羽化累积只留 576 行带 (w=6024 时 acc 41.6MB +
 * wsum 13.9MB), 逐行带落盘 denoised 文件。整帧堆
 * FloatArray 零分配; tile 缓冲复用。mmap finally 显式
 * unmap 释放, 不等 GC。数值口径: denoise 输入为
 * starless argb 量化值 (引擎消费同口径), 与旧 float
 * 直通差 <=0.5/255, diag sigma 以本路径为准。
 */
object AiStreamProvider {

    /** mmap argb 只读视图; close 显式 unmap。 */
    class MappedArgb(file: File, val w: Int, val h: Int) : Closeable {
        private val raf: RandomAccessFile
        private val buf: MappedByteBuffer
        init {
            val expect = w.toLong() * h.toLong() * 4L
            if (!file.isFile || file.length() != expect || w <= 0 || h <= 0)
                throw IllegalStateException("argb_unreadable")
            raf = RandomAccessFile(file, "r")
            buf = raf.channel.map(FileChannel.MapMode.READ_ONLY, 0, expect)
        }
        /** 通道字节 0..255; c=0 R,1 G,2 B (LE argb)。 */
        fun byteAt(x: Int, y: Int, c: Int): Int {
            val o = ((y.toLong() * w + x) * 4L + (2 - c)).toInt()
            return buf.get(o).toInt() and 0xff
        }
        fun rgbAt(x: Int, y: Int, c: Int): Float = byteAt(x, y, c) / 255f
        override fun close() {
            unmap(buf)
            raf.close()
        }
    }

    /** 显式释放 mmap (Unsafe.invokeCleaner; 失败退 GC)。 */
    fun unmap(buf: MappedByteBuffer) {
        try {
            val unsafeClass = Class.forName("sun.misc.Unsafe")
            val field = unsafeClass.getDeclaredField("theUnsafe")
            field.isAccessible = true
            val unsafe = field.get(null)
            unsafeClass.getMethod("invokeCleaner",
                java.nio.ByteBuffer::class.java).invoke(unsafe, buf)
        } catch (t: Throwable) {
            // Android/受限运行时无 Unsafe: 退回 GC 回收映射
        }
    }

    private fun reflect(idx: Int, length: Int): Int {
        if (length == 1) return 0
        var i = idx
        while (i < 0 || i >= length) {
            i = if (i < 0) -i else 2 * (length - 1) - i
        }
        return i
    }

    data class StreamResult(val tiles: Int, val wallMs: Long)

    /** nox 分离流式: argb 文件 -> starless argb 文件。 */
    fun noxToFile(
        input: File, output: File, w: Int, h: Int,
        runtime: AiChainProvider.AiInferenceRuntime
    ): StreamResult {
        val t0 = System.nanoTime()
        val tile = AiChainProvider.TILE
        val plane = tile * tile
        val inp = FloatArray(3 * plane)
        val row = ByteArray(NoxPack.STEP * 4)
        var tiles = 0
        MappedArgb(input, w, h).use { src ->
            RandomAccessFile(output, "rw").use { out ->
                out.setLength(w.toLong() * h.toLong() * 4L)
                var oy = 0
                while (oy < h) {
                    var ox = 0
                    while (ox < w) {
                        for (y in 0 until tile) {
                            val sy = reflect(oy - NoxPack.BORDER + y, h)
                            for (x in 0 until tile) {
                                val sx = reflect(ox - NoxPack.BORDER + x, w)
                                val i = y * tile + x
                                inp[i] = src.rgbAt(sx, sy, 0)
                                inp[plane + i] = src.rgbAt(sx, sy, 1)
                                inp[2 * plane + i] = src.rgbAt(sx, sy, 2)
                            }
                        }
                        val o = runtime.runNox(inp)
                        require(o.size == 3 * plane) { "nox_output_size" }
                        tiles++
                        val hh = min(NoxPack.STEP, h - oy)
                        val ww = min(NoxPack.STEP, w - ox)
                        for (y in 0 until hh) {
                            var n = 0
                            for (x in 0 until ww) {
                                val s = (y + NoxPack.BORDER) * tile +
                                    (x + NoxPack.BORDER)
                                row[n++] = enc(o[2 * plane + s])
                                row[n++] = enc(o[plane + s])
                                row[n++] = enc(o[s])
                                row[n++] = 0xff.toByte()
                            }
                            out.seek(((oy + y).toLong() * w + ox) * 4L)
                            out.write(row, 0, n)
                        }
                        ox += NoxPack.STEP
                    }
                    oy += NoxPack.STEP
                }
            }
        }
        return StreamResult(tiles, (System.nanoTime() - t0) / 1_000_000)
    }

    private fun enc(v: Float): Byte =
        ((v.coerceIn(0f, 1f) * 255f + 0.5f).toInt()).toByte()

    // ---- denoise 统计直方图流式 ----

    private fun valueAtRank(counts: LongArray, rank: Double): Float {
        // rank 为 0 基分数序; 值域 byte/255, 线性插值同 percentile 口径
        val lo = rank.toLong()
        val frac = (rank - lo).toFloat()
        fun kth(k: Long): Float {
            var acc = 0L
            for (v in counts.indices) {
                acc += counts[v]
                if (k < acc) return v / 255f
            }
            return 1f
        }
        val a = kth(lo)
        return if (frac == 0f) a else a * (1f - frac) + kth(lo + 1) * frac
    }

    private const val DIFF_BIN = 1e-5
    private const val DIFF_BINS = 1_200_001 // [-6,6]

    private fun histMedian(hist: LongArray, total: Long,
                           lo: Double): Double {
        if (total == 0L) return 0.0
        fun kth(k: Long): Double {
            var acc = 0L
            for (i in hist.indices) {
                acc += hist[i]
                if (k < acc) return lo + (i + 0.5) * DIFF_BIN
            }
            return lo + hist.size * DIFF_BIN
        }
        return if (total % 2L == 1L) kth(total / 2)
        else (kth(total / 2 - 1) + kth(total / 2)) / 2.0
    }

    /** starless argb -> NormStats (无整帧数组)。 */
    fun normStatsFile(starless: File, w: Int, h: Int):
            AiChainProvider.NormStats {
        MappedArgb(starless, w, h).use { src ->
            val counts = LongArray(256)
            for (y in 0 until h) for (x in 0 until w) {
                counts[src.byteAt(x, y, 0)]++
                counts[src.byteAt(x, y, 1)]++
                counts[src.byteAt(x, y, 2)]++
            }
            val n = w.toLong() * h.toLong() * 3L
            val med = valueAtRank(counts, (n - 1) / 2.0)
            val scale = valueAtRank(counts, 99.9 / 100.0 * (n - 1)) - med
            require(scale > 0f && scale.isFinite()) { "norm_scale_invalid" }
            fun lumaNorm(x: Int, y: Int): Float {
                val luma = 0.299f * src.rgbAt(x, y, 0) +
                    0.587f * src.rgbAt(x, y, 1) +
                    0.114f * src.rgbAt(x, y, 2)
                return ((luma - med) / scale).coerceIn(-1f, 5f)
            }
            val diffHist = LongArray(DIFF_BINS)
            var total = 0L
            for (y in 0 until h) {
                var prev = lumaNorm(0, y)
                for (x in 1 until w) {
                    val cur = lumaNorm(x, y)
                    val d = (cur - prev).toDouble()
                    val bin = ((d + 6.0) / DIFF_BIN).toInt()
                        .coerceIn(0, DIFF_BINS - 1)
                    diffHist[bin]++; total++
                    prev = cur
                }
            }
            val dMed = histMedian(diffHist, total, -6.0)
            val absHist = LongArray(DIFF_BINS)
            for (y in 0 until h) {
                var prev = lumaNorm(0, y)
                for (x in 1 until w) {
                    val cur = lumaNorm(x, y)
                    val ad = abs((cur - prev).toDouble() - dMed)
                    val bin = (ad / DIFF_BIN).toInt()
                        .coerceIn(0, DIFF_BINS - 1)
                    absHist[bin]++
                    prev = cur
                }
            }
            val mad = histMedian(absHist, total, 0.0)
            val raw = (mad / 0.6745 / sqrt(2.0) * 0.8).toFloat()
            val clipped = raw.coerceIn(AiChainProvider.SIGMA_MIN,
                AiChainProvider.SIGMA_MAX)
            val sigma = min(clipped, AiChainProvider.SIGMA_CAP)
            return AiChainProvider.NormStats(med, scale, raw, sigma,
                sigma != raw, sigmaCapHit = clipped > AiChainProvider.SIGMA_CAP)
        }
    }

    data class DenoiseStreamResult(
        val stats: AiChainProvider.NormStats,
        val tiles: Int, val wallMs: Long)

    /** denoise 流式: starless argb -> denoised argb, 行带累积。 */
    fun denoiseToFile(
        starless: File, output: File, w: Int, h: Int,
        runtime: AiChainProvider.AiInferenceRuntime
    ): DenoiseStreamResult {
        val t0 = System.nanoTime()
        val stats = normStatsFile(starless, w, h)
        val tile = AiChainProvider.TILE
        val overlap = AiChainProvider.DENOISE_OVERLAP
        val bandCap = min(h, tile + overlap)
        val acc = FloatArray(bandCap * w * 3)
        val wsum = FloatArray(bandCap * w)
        val normTile = FloatArray(tile * tile * 3)
        val row = ByteArray(w * 4)
        var tiles = 0
        var bandStart = 0
        MappedArgb(starless, w, h).use { src ->
            RandomAccessFile(output, "rw").use { out ->
                out.setLength(w.toLong() * h.toLong() * 4L)
                fun flush(upTo: Int) {
                    // 落盘 [bandStart, upTo) 并上移剩余行带
                    for (gy in bandStart until upTo) {
                        val by = gy - bandStart
                        var n = 0
                        for (x in 0 until w) {
                            val inv = 1f / max(wsum[by * w + x], 1e-6f)
                            val d = (by * w + x) * 3
                            row[n++] = enc(acc[d + 2] * inv *
                                stats.scale + stats.median)
                            row[n++] = enc(acc[d + 1] * inv *
                                stats.scale + stats.median)
                            row[n++] = enc(acc[d] * inv *
                                stats.scale + stats.median)
                            row[n++] = 0xff.toByte()
                        }
                        out.seek(gy.toLong() * w * 4L)
                        out.write(row)
                    }
                    val keep = bandCap - (upTo - bandStart)
                    if (keep > 0 && upTo < h) {
                        System.arraycopy(acc, (upTo - bandStart) * w * 3,
                            acc, 0, keep * w * 3)
                        System.arraycopy(wsum, (upTo - bandStart) * w,
                            wsum, 0, keep * w)
                    }
                    acc.fill(0f, keep * w * 3, acc.size)
                    wsum.fill(0f, keep * w, wsum.size)
                    bandStart = upTo
                }
                for (oy in AiChainProvider.tileOrigins(h)) {
                    if (oy > bandStart) flush(oy)
                    for (ox in AiChainProvider.tileOrigins(w)) {
                        for (y in 0 until tile) {
                            val sy = reflect(oy + y, h)
                            for (x in 0 until tile) {
                                val sx = reflect(ox + x, w)
                                val d = (y * tile + x) * 3
                                for (c in 0..2) normTile[d + c] =
                                    ((src.rgbAt(sx, sy, c) - stats.median) /
                                        stats.scale).coerceIn(-1f, 5f)
                            }
                        }
                        val outTile = AiChainProvider.unpackDenoiseTile(
                            runtime.runDenoise(AiChainProvider
                                .packDenoiseTile(normTile, stats.sigma)))
                        tiles++
                        for (y in 0 until tile) {
                            val gy = oy + y; if (gy >= h) break
                            val by = gy - bandStart
                            val wy = AiChainProvider.featherWeight(y, oy, h)
                            for (x in 0 until tile) {
                                val gx = ox + x; if (gx >= w) break
                                val wgt = wy * AiChainProvider
                                    .featherWeight(x, ox, w)
                                val s = (y * tile + x) * 3
                                val d = (by * w + gx) * 3
                                acc[d] += outTile[s] * wgt
                                acc[d + 1] += outTile[s + 1] * wgt
                                acc[d + 2] += outTile[s + 2] * wgt
                                wsum[by * w + gx] += wgt
                            }
                        }
                    }
                }
                flush(h)
            }
        }
        return DenoiseStreamResult(stats, tiles,
            (System.nanoTime() - t0) / 1_000_000)
    }
}
