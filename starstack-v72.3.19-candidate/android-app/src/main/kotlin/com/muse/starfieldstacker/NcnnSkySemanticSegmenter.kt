package com.muse.starfieldstacker

import android.content.Context
import android.graphics.Bitmap
import java.io.File

/**
 * R52 NCNN-backed sky semantic segmenter using the bundled U2NetP FP16 model:
 *   - `assets/skysegsmall_sim-opt-fp16.param` (29 KB)
 *   - `assets/skysegsmall_sim-opt-fp16.bin`   (2.2 MB)
 *
 * Gracefully degrades to [isAvailable] == false when `libskyseg_ncnn.so` is not
 * packaged in the APK, keeping the hybrid Rust pipeline (DP + Motion + Guided Filter)
 * running without crashes.
 */
class NcnnSkySemanticSegmenter(
    private val context: Context,
    private val useVulkan: Boolean = false,
) : SkySemanticSegmenter {

    companion object {
        const val PARAM_ASSET = "skysegsmall_sim-opt-fp16.param"
        const val BIN_ASSET = "skysegsmall_sim-opt-fp16.bin"
        private const val INFER_MAX_SIDE = 512

        private val libLoaded: Boolean by lazy {
            try {
                System.loadLibrary("skyseg_ncnn")
                true
            } catch (_: UnsatisfiedLinkError) {
                false
            }
        }
    }

    override val isAvailable: Boolean
        get() = libLoaded && ensureModelFiles() != null

    private fun ensureModelFiles(): Pair<File, File>? {
        return try {
            val dir = File(context.filesDir, "skyseg_ncnn").apply { mkdirs() }
            val paramFile = File(dir, PARAM_ASSET)
            val binFile = File(dir, BIN_ASSET)
            if (!paramFile.exists() || paramFile.length() == 0L) {
                context.assets.open(PARAM_ASSET).use { input ->
                    paramFile.outputStream().use { output -> input.copyTo(output) }
                }
            }
            if (!binFile.exists() || binFile.length() == 0L) {
                context.assets.open(BIN_ASSET).use { input ->
                    binFile.outputStream().use { output -> input.copyTo(output) }
                }
            }
            paramFile to binFile
        } catch (_: Exception) {
            null
        }
    }

    override fun segmentSky(frame: Bitmap): SemanticSkyPrior? {
        if (!libLoaded) return null
        val (paramFile, binFile) = ensureModelFiles() ?: return null
        if (frame.width <= 0 || frame.height <= 0) return null

        val scale = minOf(
            1f,
            INFER_MAX_SIDE.toFloat() / maxOf(frame.width, frame.height).toFloat()
        )
        val tw = maxOf(1, (frame.width * scale).toInt())
        val th = maxOf(1, (frame.height * scale).toInt())
        val scaled = if (tw != frame.width || th != frame.height) {
            Bitmap.createScaledBitmap(frame, tw, th, true)
        } else {
            frame
        }
        val argb = IntArray(tw * th)
        scaled.getPixels(argb, 0, tw, 0, 0, tw, th)
        if (scaled !== frame) {
            scaled.recycle()
        }

        val raw = try {
            nativeSegmentSky(paramFile.absolutePath, binFile.absolutePath, argb, tw, th, useVulkan)
        } catch (_: Throwable) {
            null
        } ?: return null

        if (raw.size < 3) return null
        val outW = raw[0].toInt()
        val outH = raw[1].toInt()
        if (outW <= 0 || outH <= 0 || raw.size != outW * outH + 2) return null
        val probs = raw.copyOfRange(2, raw.size)
        return SemanticSkyPrior(outW, outH, probs)
    }

    private external fun nativeSegmentSky(
        paramPath: String,
        binPath: String,
        argb: IntArray,
        width: Int,
        height: Int,
        useVulkan: Boolean,
    ): FloatArray?
}
