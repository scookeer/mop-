package com.muse.starfieldstacker

import java.io.File
import java.io.IOException
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import java.nio.ByteOrder
import kotlin.math.max
import kotlin.math.min
import kotlin.math.sqrt

/**
 * 流星雨视频 / 星轨生长视频生成: 读引擎产物 (轨迹补丁 / 增长帧号),
 * 在视频分辨率下逐帧合成并编码 MP4。不重跑堆栈。
 * 大图只采样视频分辨率需要的行, 不全载原图 (512MB 堆口径)。
 */
object TrailVideoGenerator {
    const val FPS = 30

    class Outcome(val file: File, val diag: String)

    private class RawTrail(
        val frame: Int, val p0x: Float, val p0y: Float,
        val p1x: Float, val p1y: Float, val head: Int,
        val idx: IntArray, val keep: IntArray, val alt: IntArray
    )

    private fun parsePatch(file: File): Triple<Int, Int, List<RawTrail>> {
        val bytes = file.readBytes()
        val buf = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN)
        if (bytes.size < 24) throw IOException("轨迹补丁不完整")
        val magic = String(bytes, 0, 5, Charsets.US_ASCII)
        val v2 = when (magic) {
            "SFTR2" -> true
            "SFTR1" -> false
            else -> throw IOException("轨迹补丁格式不支持（$magic）")
        }
        buf.position(8)
        val w = buf.int; val h = buf.int
        val count = buf.int; val has16 = buf.int != 0
        val rec = if (has16) 36 else 12
        val trails = ArrayList<RawTrail>(count)
        for (t in 0 until count) {
            var frame = -1; var p0x = 0f; var p0y = 0f
            var p1x = 0f; var p1y = 0f; var head = -1
            if (v2) {
                frame = buf.int
                p0x = buf.float; p0y = buf.float; p1x = buf.float; p1y = buf.float
                buf.float // head_ratio
                head = buf.int
            }
            val n = buf.int
            if (n < 0 || buf.remaining() < n.toLong() * rec) {
                throw IOException("轨迹补丁不完整（第 ${t + 1} 条）")
            }
            val idx = IntArray(n); val keep = IntArray(n); val alt = IntArray(n)
            for (k in 0 until n) {
                idx[k] = buf.int; keep[k] = buf.int; alt[k] = buf.int
                if (has16) buf.position(buf.position() + 24)
            }
            trails.add(RawTrail(frame, p0x, p0y, p1x, p1y, head, idx, keep, alt))
        }
        return Triple(w, h, trails)
    }

    /** 从 ARGB 平面文件采样到视频分辨率 (最近邻, 只读需要的行)。 */
    private fun sampleArgb(file: File, w: Int, h: Int, vw: Int, vh: Int): IntArray {
        val out = IntArray(vw * vh)
        RandomAccessFile(file, "r").use { raf ->
            val row = ByteArray(w * 4)
            val bb = ByteBuffer.wrap(row).order(ByteOrder.LITTLE_ENDIAN)
            var lastY = -1
            for (vy in 0 until vh) {
                val sy = ((vy + 0.5) * h / vh).toInt().coerceIn(0, h - 1)
                if (sy != lastY) {
                    raf.seek(sy.toLong() * w * 4)
                    raf.readFully(row)
                    lastY = sy
                }
                for (vx in 0 until vw) {
                    val sx = ((vx + 0.5) * w / vw).toInt().coerceIn(0, w - 1)
                    out[vy * vw + vx] = bb.getInt(sx * 4)
                }
            }
        }
        return out
    }

    private fun sampleGrowth(file: File, w: Int, h: Int, vw: Int, vh: Int): IntArray {
        val out = IntArray(vw * vh)
        RandomAccessFile(file, "r").use { raf ->
            val row = ByteArray(w * 2)
            val bb = ByteBuffer.wrap(row).order(ByteOrder.LITTLE_ENDIAN)
            var lastY = -1
            for (vy in 0 until vh) {
                val sy = ((vy + 0.5) * h / vh).toInt().coerceIn(0, h - 1)
                if (sy != lastY) {
                    raf.seek(sy.toLong() * w * 2)
                    raf.readFully(row)
                    lastY = sy
                }
                for (vx in 0 until vw) {
                    val sx = ((vx + 0.5) * w / vw).toInt().coerceIn(0, w - 1)
                    out[vy * vw + vx] = bb.getShort(sx * 2).toInt() and 0xFFFF
                }
            }
        }
        return out
    }

    /**
     * 流星雨视频。trailsMeta 与补丁轨迹一一对应 (craft 分类在清单里);
     * 飞行器默认排除。无可用流星时抛错明示, 不生成空视频。
     */
    fun generateMeteorVideo(
        result: NativeEngine.Result, outFile: File,
        cancelled: () -> Boolean,
        onProgress: (done: Int, total: Int) -> Unit
    ): Outcome {
        val patchPath = result.trailPatch
            ?: throw IOException("本次结果没有轨迹数据，无法生成流星雨视频（需流星模式且检出轨迹）")
        val argbPath = result.argbFile
            ?: throw IOException("本次结果缺少成品图数据，无法生成流星雨视频")
        val (w, h, raw) = parsePatch(File(patchPath))
        if (raw.size != result.trails.size) {
            throw IOException("轨迹补丁与清单条数不一致（${raw.size} vs ${result.trails.size}）")
        }
        val usable = raw.indices.filter { !result.trails[it].craft }
        if (usable.isEmpty()) {
            throw IOException(
                "没有可用的流星轨迹（共 ${raw.size} 条，均为疑似飞机/卫星已排除）；" +
                    "短弱流星低于轨迹长度门（0.12×短边）只进静态融合、不进视频"
            )
        }
        val (vw, vh) = TrailVideoLogic.videoDims(w, h)
        // 干净底图: 成品采样后, 全部轨迹像素位置换成去轨迹值
        val base = sampleArgb(File(argbPath), w, h, vw, vh)
        val sxScale = vw.toDouble() / w
        val syScale = vh.toDouble() / h
        fun mapIdx(i: Int): Int {
            val x = i % w; val y = i / w
            val vx = min(vw - 1, (x * sxScale).toInt())
            val vy = min(vh - 1, (y * syScale).toInt())
            return vy * vw + vx
        }
        for (tr in raw) {
            for (k in tr.idx.indices) base[mapIdx(tr.idx[k])] = tr.alt[k]
        }
        // 可用轨迹按帧序 (帧号缺失的旧补丁按清单序)
        val ordered = usable.sortedBy { if (raw[it].frame >= 0) raw[it].frame else it }
        val trails = ordered.map { ti ->
            val tr = raw[ti]
            val seen = HashMap<Int, Int>()
            for (k in tr.idx.indices) {
                val vi = mapIdx(tr.idx[k])
                if (!seen.containsKey(vi)) seen[vi] = k
            }
            val keys = seen.keys.toIntArray()
            val dx = tr.p1x - tr.p0x; val dy = tr.p1y - tr.p0y
            val len = max(sqrt(dx * dx + dy * dy), 1f)
            val along = FloatArray(keys.size)
            for (j in keys.indices) {
                val src = tr.idx[seen[keys[j]]!!]
                val px = (src % w).toFloat(); val py = (src / w).toFloat()
                var t = ((px - tr.p0x) * dx + (py - tr.p0y) * dy) / (len * len)
                t = t.coerceIn(0f, 1f)
                along[j] = if (tr.head == 0) 1f - t else t
            }
            TrailVideoLogic.TrailPixels(
                frame = if (tr.frame >= 0) tr.frame else ti,
                craft = false,
                headKnown = tr.head >= 0,
                idx = keys,
                keep = IntArray(keys.size) { tr.keep[seen[keys[it]]!!] },
                alt = IntArray(keys.size) { base[keys[it]] },
                along = along
            )
        }
        val schedule = TrailVideoLogic.scheduleMeteors(trails.map { it.frame })
        val frameCount = max(1, (schedule.totalS * FPS).toInt())
        val weightBuf = FloatArray(vw * vh)
        val encoded = VideoEncode.encode(
            outFile, vw, vh, FPS, frameCount, cancelled, onProgress
        ) { i, pixels ->
            TrailVideoLogic.renderMeteorFrame(
                base, trails, schedule.starts, i.toDouble() / FPS, pixels, weightBuf
            )
        }
        val headKnown = trails.count { it.headKnown }
        val diag = "meteor_video_requested=1 meteor_video_effective=1 " +
            "meteor_video_trails=${trails.size} " +
            "meteor_video_craft_excluded=${raw.size - trails.size} " +
            "meteor_video_head_known=$headKnown " +
            "meteor_video_head_unknown=${trails.size - headKnown} " +
            "meteor_video_size=${vw}x$vh meteor_video_fps=$FPS " +
            "meteor_video_seconds=${"%.1f".format(schedule.totalS)} " +
            "meteor_video_frames=$encoded"
        return Outcome(outFile, diag)
    }

    /** 星轨生长视频。帧数 <10 明确提示不生成。 */
    fun generateStarTrailVideo(
        result: NativeEngine.Result, outFile: File,
        cancelled: () -> Boolean,
        onProgress: (done: Int, total: Int) -> Unit
    ): Outcome {
        val frames = result.growthFrames
        if (frames in 1..9) {
            throw IOException("星轨帧数太少（$frames 帧），生长视频至少需要 10 帧")
        }
        val growthPath = result.growthFile
            ?: throw IOException("本次结果没有星轨生长数据（需星轨模式新跑一趟）")
        val basePath = result.growthBaseFile
            ?: throw IOException("本次结果缺少首帧底图数据")
        val argbPath = result.argbFile
            ?: throw IOException("本次结果缺少成品图数据")
        val w = result.w; val h = result.h
        if (w <= 0 || h <= 0) throw IOException("结果尺寸无效")
        val (vw, vh) = TrailVideoLogic.videoDims(w, h)
        val base = sampleArgb(File(basePath), w, h, vw, vh)
        val final = sampleArgb(File(argbPath), w, h, vw, vh)
        val growth = sampleGrowth(File(growthPath), w, h, vw, vh)
        val totalS = TrailVideoLogic.starTrailTotalS(frames)
        val frameCount = max(1, (totalS * FPS).toInt())
        val encoded = VideoEncode.encode(
            outFile, vw, vh, FPS, frameCount, cancelled, onProgress
        ) { i, pixels ->
            TrailVideoLogic.renderStarTrailFrame(
                base, final, growth, frames, i.toDouble() / FPS, totalS, pixels
            )
        }
        val diag = "startrail_video_requested=1 startrail_video_effective=1 " +
            "startrail_video_frames_in=$frames " +
            "startrail_video_size=${vw}x$vh startrail_video_fps=$FPS " +
            "startrail_video_seconds=${"%.1f".format(totalS)} " +
            "startrail_video_frames=$encoded"
        return Outcome(outFile, diag)
    }
}
