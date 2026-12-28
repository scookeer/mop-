package com.muse.starfieldstacker

import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.MediaMuxer
import java.io.File
import java.io.IOException

/**
 * 通用逐帧 H.264 编码 (流星雨/星轨视频共用): 字节缓冲
 * YUV420Flexible + 显式 PTS, 与延时摄影 encodeVideo 同口径。
 * frameProvider(frameIndex, pixels) 把 ARGB 帧填入 pixels。
 * 取消/失败明示抛 IOException, 失败删半成品文件。
 */
object VideoEncode {
    fun encode(
        outFile: File, w: Int, h: Int, fps: Int, frameCount: Int,
        cancelled: () -> Boolean,
        onProgress: (done: Int, total: Int) -> Unit,
        frameProvider: (index: Int, pixels: IntArray) -> Unit
    ): Int {
        require(w % 2 == 0 && h % 2 == 0 && w > 0 && h > 0) { "视频尺寸须为偶数" }
        require(frameCount > 0) { "没有可编码的帧" }
        val mime = MediaFormat.MIMETYPE_VIDEO_AVC
        val format = MediaFormat.createVideoFormat(mime, w, h).apply {
            setInteger(
                MediaFormat.KEY_COLOR_FORMAT,
                MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible
            )
            val bitrate = (w.toLong() * h * fps * 0.12)
                .toLong().coerceIn(2_000_000L, 20_000_000L)
            setInteger(MediaFormat.KEY_BIT_RATE, bitrate.toInt())
            setInteger(MediaFormat.KEY_FRAME_RATE, fps)
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2)
        }
        val codec = try {
            MediaCodec.createEncoderByType(mime)
        } catch (t: Throwable) {
            throw IOException("编码器不可用：本机没有可用的 H.264 硬件编码器（$t）")
        }
        var muxer: MediaMuxer? = null
        try {
            try {
                codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            } catch (t: Throwable) {
                throw IOException(
                    "编码器配置失败（${w}×${h} @${fps}fps）：本机编码器可能不支持该分辨率（$t）"
                )
            }
            codec.start()
            muxer = MediaMuxer(
                outFile.absolutePath, MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4
            )
            var trackIndex = -1
            var muxerStarted = false
            val bufferInfo = MediaCodec.BufferInfo()

            fun checkCancelled() {
                if (cancelled()) throw IOException("已取消生成视频")
            }

            fun drain(endOfStream: Boolean) {
                val deadlineMs = System.currentTimeMillis() + 15_000L
                while (true) {
                    val index = codec.dequeueOutputBuffer(
                        bufferInfo, if (endOfStream) 10_000L else 0L
                    )
                    when {
                        index == MediaCodec.INFO_TRY_AGAIN_LATER -> {
                            if (!endOfStream || cancelled()) return
                            if (System.currentTimeMillis() > deadlineMs) {
                                throw IOException("编码器收尾超时（15 秒无输出），已停止生成")
                            }
                        }
                        index == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                            if (muxerStarted) throw IOException("编码器输出格式重复变更")
                            trackIndex = muxer!!.addTrack(codec.outputFormat)
                            muxer!!.start()
                            muxerStarted = true
                        }
                        index >= 0 -> {
                            val buffer = codec.getOutputBuffer(index)
                                ?: throw IOException("编码器输出缓冲为空")
                            if (bufferInfo.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) {
                                bufferInfo.size = 0
                            }
                            if (bufferInfo.size > 0) {
                                if (!muxerStarted) {
                                    throw IOException("编码器在格式就绪前输出数据")
                                }
                                buffer.position(bufferInfo.offset)
                                buffer.limit(bufferInfo.offset + bufferInfo.size)
                                muxer!!.writeSampleData(trackIndex, buffer, bufferInfo)
                            }
                            codec.releaseOutputBuffer(index, false)
                            if (bufferInfo.flags and
                                MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0
                            ) return
                        }
                    }
                }
            }

            val pixels = IntArray(w * h)
            var encoded = 0
            for (i in 0 until frameCount) {
                checkCancelled()
                frameProvider(i, pixels)
                var inputIndex = codec.dequeueInputBuffer(10_000L)
                while (inputIndex < 0) {
                    checkCancelled()
                    drain(false)
                    inputIndex = codec.dequeueInputBuffer(10_000L)
                }
                val image = codec.getInputImage(inputIndex)
                    ?: throw IOException("编码器输入缓冲不可用（本机编码器异常）")
                fillYuv420(image, pixels, w, h)
                val ptsUs = encoded.toLong() * 1_000_000L / fps
                codec.queueInputBuffer(inputIndex, 0, w * h * 3 / 2, ptsUs, 0)
                encoded++
                onProgress(i + 1, frameCount)
                drain(false)
            }
            var eosIndex = codec.dequeueInputBuffer(10_000L)
            while (eosIndex < 0) {
                checkCancelled()
                drain(false)
                eosIndex = codec.dequeueInputBuffer(10_000L)
            }
            codec.queueInputBuffer(
                eosIndex, 0, 0,
                encoded.toLong() * 1_000_000L / fps,
                MediaCodec.BUFFER_FLAG_END_OF_STREAM
            )
            drain(true)
            if (!muxerStarted) throw IOException("编码器没有输出任何数据（本机编码器异常）")
            if (!outFile.isFile || outFile.length() == 0L) {
                throw IOException("编码完成但文件为空（存储空间可能不足）")
            }
            return encoded
        } catch (t: Throwable) {
            try { outFile.delete() } catch (_: Throwable) {}
            throw t
        } finally {
            try { codec.stop() } catch (_: Throwable) {}
            try { codec.release() } catch (_: Throwable) {}
            try { muxer?.stop() } catch (_: Throwable) {}
            try { muxer?.release() } catch (_: Throwable) {}
        }
    }

    /** ARGB -> YUV420 (BT.601 有限范围), 与延时摄影同实现。 */
    private fun fillYuv420(image: android.media.Image, pixels: IntArray, w: Int, h: Int) {
        val planes = image.planes
        if (planes.size < 3) throw IOException("编码器输入平面异常（${planes.size} 平面）")
        val yPlane = planes[0]
        val uPlane = planes[1]
        val vPlane = planes[2]
        val yBuf = yPlane.buffer
        val uBuf = uPlane.buffer
        val vBuf = vPlane.buffer
        for (y in 0 until h) {
            val rowBase = y * w
            val outBase = y * yPlane.rowStride
            for (x in 0 until w) {
                val p = pixels[rowBase + x]
                val r = (p shr 16) and 0xFF
                val g = (p shr 8) and 0xFF
                val b = p and 0xFF
                val yy = ((66 * r + 129 * g + 25 * b + 128) shr 8) + 16
                yBuf.put(outBase + x * yPlane.pixelStride, yy.coerceIn(0, 255).toByte())
            }
        }
        var cy = 0
        while (cy < h / 2) {
            var cx = 0
            while (cx < w / 2) {
                var rSum = 0; var gSum = 0; var bSum = 0
                for (dy in 0..1) for (dx in 0..1) {
                    val p = pixels[(cy * 2 + dy) * w + cx * 2 + dx]
                    rSum += (p shr 16) and 0xFF
                    gSum += (p shr 8) and 0xFF
                    bSum += p and 0xFF
                }
                val r = rSum / 4; val g = gSum / 4; val b = bSum / 4
                val u = ((-38 * r - 74 * g + 112 * b + 128) shr 8) + 128
                val v = ((112 * r - 94 * g - 18 * b + 128) shr 8) + 128
                uBuf.put(cy * uPlane.rowStride + cx * uPlane.pixelStride,
                    u.coerceIn(0, 255).toByte())
                vBuf.put(cy * vPlane.rowStride + cx * vPlane.pixelStride,
                    v.coerceIn(0, 255).toByte())
                cx++
            }
            cy++
        }
    }
}
