package com.muse.starfieldstacker

import android.graphics.Bitmap
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * R51 Hybrid Sky-Mask Semantic Prior contract (Step 2).
 *
 * Plug in any quantized on-device night-sky segmentation model (e.g. TFLite or
 * ONNX Runtime) by implementing [segmentSky] and passing its output file to
 * Rust `job_mask_render` via:
 *   - `semantic_mask_file`: little-endian float32 `[width * height]` in `0f..1f`
 *   - `semantic_mask_w`
 *   - `semantic_mask_h`
 *   - `semantic_weight` (optional, default `0.35`, v68.28 全链统一)
 *
 * Rust fuses this semantic prior with:
 *   - Layer 1: DP global optimal horizon seam (`skymask::dp_ridge_curve_from_lum`)
 *   - Layer 2: Multi-frame temporal motion consistency (`linear::masks::refine_mask_with_motion_s`)
 *   - Layer 3: Edge-preserving Guided Filter (`skymask::guided_filter_mask`)
 */
data class SemanticSkyPrior(
    val width: Int,
    val height: Int,
    val probabilities: FloatArray,
) {
    /** Writes probabilities as little-endian float32 binary for Rust consumption. */
    fun writeLittleEndianTo(target: File) {
        require(width > 0 && height > 0) { "Invalid semantic prior size: ${width}x${height}" }
        require(probabilities.size == width * height) {
            "Probability array length ${probabilities.size} does not match ${width * height}"
        }
        val buf = ByteBuffer.allocate(probabilities.size * 4).order(ByteOrder.LITTLE_ENDIAN)
        for (v in probabilities) {
            val clamped = if (v.isFinite()) v.coerceIn(0f, 1f) else 0.5f
            buf.putFloat(clamped)
        }
        target.writeBytes(buf.array())
    }
}

interface SkySemanticSegmenter {
    val isAvailable: Boolean
    fun segmentSky(frame: Bitmap): SemanticSkyPrior?
}

/**
 * Default zero-dependency fallback used when no model weights are bundled.
 * Keeps APK builds green while Layer 1 (DP) + Layer 2 (Motion) + Layer 3 (Guided Filter)
 * run fully natively in Rust.
 */
object NoOpSkySemanticSegmenter : SkySemanticSegmenter {
    override val isAvailable: Boolean = false
    override fun segmentSky(frame: Bitmap): SemanticSkyPrior? = null
}
