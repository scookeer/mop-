package com.muse.starfieldstacker

import java.io.File
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import kotlin.math.sqrt

/**
 * AI 链 App provider (副本, 未合并; runtime 未验):
 * - denoise fp16 内置 assets/ai/denoise_fp16.onnx (2.19MB),
 *   输入 [1,4,512,512] fp16, 输出 [1,3,512,512] fp16;
 *   norm=(x-median)/(p99.9-median) clip[-1,5] 全局标量主臂,
 *   ch4=sigma 归一域原值, sigma=diff MAD/0.6745/sqrt2*0.8
 *   clip[0.02,0.3] 后 sigma 输入钳 0.06 (门控: M45 sigma
 *   0.168 过强 changed89.4%->31.8%, 其余组不触发; diag
 *   sigma_raw/sigma_used/cap_hit/alpha=1 恒报); 景观场景
 *   降噪关 (镇安 lap 反升, reason=scene_landscape 明示);
 *   tile512/overlap64 (step448, 重叠区羽化混合)。
 * - nox fp16 可选包 109MB 走 NoxPack (manifest/sha256/原子
 *   落盘, 无包 reason=no_model_pack), 输入显示域 0..1 原值,
 *   tile512/step256/border128 中心裁切 (冻结口径)。
 * - 两开关默认关; 关时不查包/不读模型/不推理。任一阶段
 *   失败只降级该阶段 (reason 明示, 像素不动), 另一阶段照常。
 * - 运行时: 标准 ORT 接线见 OrtAiRuntime (副本, CPU EP
 *   默认/XNNPACK opt-in/NNAPI 不加, session 串行驻留);
 *   魅族真机未验; 二趟编排已硬接 (AiTwoPassOrchestrator
 *   + StackViewModel.stackWithAi), 失败 effective=0
 *   reason 明示降级, 不假装生效。UnavailableAiRuntime
 *   保留为降级
 *   占位。本文件纯逻辑 (sigma/归一/tiling/fp16/混合)
 *   不依赖 Android, 可定向单测 (fake runtime)。
 * - denoise 模型许可/署名未随材料提供, 内置分发前须补齐。
 */
object AiChainProvider {
    const val DENOISE_ASSET = "ai/denoise_fp16.onnx"
    const val DENOISE_BYTES = 2_194_382L
    const val DENOISE_MD5 = "bd8939fc98fcef412b5f6ec0f492c281"
    const val DENOISE_SHA256 =
        "d546969d600d6928e2096e7308180bf6fcce7ff9a21ebd6b972498faca3efff4"
    const val TILE = 512
    const val DENOISE_OVERLAP = 64
    const val SIGMA_MIN = 0.02f
    const val SIGMA_MAX = 0.3f
    /** sigma 输入钳 (门控接线, 实验默认关内生效)。 */
    const val SIGMA_CAP = 0.06f
    const val DENOISE_ALPHA = 1.0f

    /** 推理运行时抽象: 输入/输出均为单 tile 张量。 */
    interface AiInferenceRuntime {
        val name: String
        /** denoise: 输入 fp16 bits [4,512,512], 输出 fp16 bits [3,512,512]。 */
        fun runDenoise(inputFp16: ShortArray): ShortArray
        /** nox: 输入 fp32 [3,512,512] 0..1, 输出 fp32 [3,512,512]。 */
        fun runNox(input: FloatArray): FloatArray
    }

    /** 运行时未落地占位: 明确失败, 由阶段降级明示。 */
    object UnavailableAiRuntime : AiInferenceRuntime {
        override val name = "none"
        override fun runDenoise(inputFp16: ShortArray): ShortArray =
            throw IllegalStateException("runtime_unavailable")
        override fun runNox(input: FloatArray): FloatArray =
            throw IllegalStateException("runtime_unavailable")
    }

    data class StagePlan(
        val denoiseReason: String,   // "" = 可进推理
        val shrinkReason: String     // "" = 可进推理
    )

    /**
     * 阶段降级判定 (独立): denoise 内置模型恒在, 无运行时 ->
     * inference_failed; shrink 无可选包 -> NoxPack reason
     * (no_model_pack 等), 包就绪但无运行时 -> inference_failed。
     * 开关关的阶段 reason 为空且不查包 (调用方只对开的阶段用)。
     */
    fun stagePlan(
        denoiseOn: Boolean, shrinkOn: Boolean,
        noxStatus: NoxPack.Status?, runtimeAvailable: Boolean,
        landscape: Boolean = false
    ): StagePlan {
        val denoiseReason = when {
            !denoiseOn -> ""
            landscape -> "scene_landscape"
            !runtimeAvailable -> "inference_failed"
            else -> ""
        }
        val shrinkReason = when {
            !shrinkOn -> ""
            noxStatus == null -> "no_model_pack"
            noxStatus.state != NoxPack.State.READY -> noxStatus.engineReason
            !runtimeAvailable -> "inference_failed"
            else -> ""
        }
        return StagePlan(denoiseReason, shrinkReason)
    }

    fun verifyDenoiseModelFile(f: File): Boolean =
        f.isFile && f.length() == DENOISE_BYTES &&
            NoxPack.sha256Hex(f) == DENOISE_SHA256

    // ---- 统计口径 (与主机 dual.py 一致) ----

    fun median(sorted: FloatArray): Float {
        val n = sorted.size
        return if (n % 2 == 1) sorted[n / 2]
        else (sorted[n / 2 - 1] + sorted[n / 2]) / 2f
    }

    /** numpy percentile 线性插值口径。 */
    fun percentile(sorted: FloatArray, pct: Double): Float {
        if (sorted.size == 1) return sorted[0]
        val rank = pct / 100.0 * (sorted.size - 1)
        val lo = rank.toInt()
        val frac = (rank - lo).toFloat()
        return if (lo + 1 >= sorted.size) sorted[lo]
        else sorted[lo] * (1f - frac) + sorted[lo + 1] * frac
    }

    data class NormStats(val median: Float, val scale: Float,
                         val sigmaRaw: Float, val sigma: Float,
                         val sigmaClipped: Boolean,
                         val sigmaCapHit: Boolean = false) {
        /** diag 恒报: sigma_raw/sigma_used/cap_hit/alpha。 */
        fun diag(): String = "sigma_raw=%.6f sigma_used=%.6f cap_hit=%d alpha=%.2f"
            .format(sigmaRaw, sigma, if (sigmaCapHit) 1 else 0, DENOISE_ALPHA)
    }

    /** 全局标量归一统计 + sigma (starless RGB 交错 0..1)。 */
    fun normStats(starlessRgb: FloatArray, w: Int, h: Int): NormStats {
        val sorted = starlessRgb.copyOf().also { it.sort() }
        val med = median(sorted)
        val scale = percentile(sorted, 99.9) - med
        require(scale > 0f && scale.isFinite()) { "norm_scale_invalid" }
        // 归一 luma 水平差 MAD
        val diffs = FloatArray(max(0, (w - 1) * h))
        var k = 0
        for (y in 0 until h) {
            var prev = lumaNorm(starlessRgb, y * w, med, scale)
            for (x in 1 until w) {
                val cur = lumaNorm(starlessRgb, y * w + x, med, scale)
                diffs[k++] = cur - prev
                prev = cur
            }
        }
        val dSorted = diffs.copyOf().also { it.sort() }
        val dMed = median(dSorted)
        val absDev = FloatArray(diffs.size) { abs(diffs[it] - dMed) }
            .also { it.sort() }
        val mad = median(absDev)
        val raw = (mad / 0.6745 / sqrt(2.0) * 0.8).toFloat()
        val clipped = raw.coerceIn(SIGMA_MIN, SIGMA_MAX)
        val sigma = min(clipped, SIGMA_CAP)
        return NormStats(med, scale, raw, sigma, sigma != raw,
            sigmaCapHit = clipped > SIGMA_CAP)
    }

    private fun lumaNorm(rgb: FloatArray, px: Int, med: Float, scale: Float): Float {
        val i = px * 3
        val luma = 0.299f * rgb[i] + 0.587f * rgb[i + 1] + 0.114f * rgb[i + 2]
        return ((luma - med) / scale).coerceIn(-1f, 5f)
    }

    fun normalize(rgb: FloatArray, stats: NormStats): FloatArray =
        FloatArray(rgb.size) {
            ((rgb[it] - stats.median) / stats.scale).coerceIn(-1f, 5f)
        }

    fun denormalize(norm: FloatArray, stats: NormStats): FloatArray =
        FloatArray(norm.size) {
            (norm[it] * stats.scale + stats.median).coerceIn(0f, 1f)
        }

    // ---- tiling ----

    /** tile512/overlap64 原点: step448, 末 tile 贴边钳制。 */
    fun tileOrigins(length: Int, tile: Int = TILE,
                    overlap: Int = DENOISE_OVERLAP): List<Int> {
        if (length <= tile) return listOf(0)
        val step = tile - overlap
        val out = ArrayList<Int>()
        var o = 0
        while (o + tile < length) { out += o; o += step }
        val last = length - tile
        if (out.lastOrNull() != last) out += last
        return out
    }

    /** 重叠羽化权重 (一维): 图像边缘不衰减, tile 内边缘 overlap 内线性。 */
    fun featherWeight(posInTile: Int, origin: Int, length: Int,
                      tile: Int = TILE, overlap: Int = DENOISE_OVERLAP): Float {
        var wgt = 1f
        if (origin > 0 && posInTile < overlap)
            wgt = min(wgt, (posInTile + 0.5f) / overlap)
        if (origin + tile < length && posInTile >= tile - overlap)
            wgt = min(wgt, (tile - posInTile - 0.5f) / overlap)
        return max(wgt, 1e-4f)
    }

    private fun reflect(idx: Int, length: Int): Int {
        if (length == 1) return 0
        var i = idx
        while (i < 0 || i >= length) {
            i = if (i < 0) -i else 2 * (length - 1) - i
        }
        return i
    }

    /** 提取 tile (越界反射填充), 输出 RGB 交错 tile*tile*3。 */
    fun extractTile(rgb: FloatArray, w: Int, h: Int,
                    ox: Int, oy: Int, tile: Int = TILE): FloatArray {
        val out = FloatArray(tile * tile * 3)
        for (y in 0 until tile) {
            val sy = reflect(oy + y, h)
            for (x in 0 until tile) {
                val sx = reflect(ox + x, w)
                val s = (sy * w + sx) * 3
                val d = (y * tile + x) * 3
                out[d] = rgb[s]; out[d + 1] = rgb[s + 1]; out[d + 2] = rgb[s + 2]
            }
        }
        return out
    }

    // ---- fp16 ----

    fun floatToFp16Bits(v: Float): Short {
        val bits = v.toRawBits()
        val sign = (bits ushr 16) and 0x8000
        var exp = ((bits ushr 23) and 0xff) - 112
        var frac = bits and 0x7fffff
        if (exp >= 31) return (sign or 0x7c00).toShort() // inf/nan -> inf
        if (exp <= 0) {
            if (exp < -10) return sign.toShort()
            frac = frac or 0x800000
            val shift = 14 - exp
            var half = frac ushr shift
            if ((frac ushr (shift - 1)) and 1 == 1 &&
                (half and 1 == 1 || (frac and ((1 shl (shift - 1)) - 1)) != 0)) half++
            return (sign or half).toShort()
        }
        if (frac and 0x1000 != 0 && (frac and 0x1fff) != 0x1000) {
            frac += 0x2000
            if (frac and 0x800000 != 0) { frac = 0; exp++ }
        }
        return (sign or (exp shl 10) or (frac ushr 13)).toShort()
    }

    fun fp16BitsToFloat(h: Short): Float {
        val bits = h.toInt() and 0xffff
        val sign = (bits and 0x8000) shl 16
        val exp = (bits ushr 10) and 0x1f
        var frac = bits and 0x3ff
        val out = when {
            exp == 0 -> {
                if (frac == 0) sign
                else {
                    var e = -14
                    while (frac and 0x400 == 0) { frac = frac shl 1; e-- }
                    frac = frac and 0x3ff
                    sign or ((e + 127) shl 23) or (frac shl 13)
                }
            }
            exp == 31 -> sign or 0x7f800000 or (frac shl 13)
            else -> sign or ((exp - 15 + 127) shl 23) or (frac shl 13)
        }
        return Float.fromBits(out)
    }

    /** denoise tile 打包: 归一 RGB 交错 -> fp16 [4,512,512], ch4=sigma 原值。 */
    fun packDenoiseTile(normTileRgb: FloatArray, sigma: Float): ShortArray {
        val plane = TILE * TILE
        val out = ShortArray(4 * plane)
        for (i in 0 until plane) {
            out[i] = floatToFp16Bits(normTileRgb[i * 3])
            out[plane + i] = floatToFp16Bits(normTileRgb[i * 3 + 1])
            out[2 * plane + i] = floatToFp16Bits(normTileRgb[i * 3 + 2])
        }
        val s = floatToFp16Bits(sigma)
        for (i in 0 until plane) out[3 * plane + i] = s
        return out
    }

    fun unpackDenoiseTile(fp16: ShortArray): FloatArray {
        val plane = TILE * TILE
        require(fp16.size == 3 * plane) { "denoise_output_size" }
        val out = FloatArray(3 * plane)
        for (i in 0 until plane) {
            out[i * 3] = fp16BitsToFloat(fp16[i])
            out[i * 3 + 1] = fp16BitsToFloat(fp16[plane + i])
            out[i * 3 + 2] = fp16BitsToFloat(fp16[2 * plane + i])
        }
        return out
    }

    // ---- provider 推理编排 (runtime 接入后生效; 失败抛异常由调用方阶段降级) ----

    data class DenoiseResult(val denoisedRgb: FloatArray, val stats: NormStats,
                             val tiles: Int, val wallMs: Long)

    fun denoiseStarless(starlessRgb: FloatArray, w: Int, h: Int,
                        runtime: AiInferenceRuntime): DenoiseResult {
        val t0 = System.nanoTime()
        val stats = normStats(starlessRgb, w, h)
        val norm = normalize(starlessRgb, stats)
        val acc = FloatArray(w * h * 3)
        val wsum = FloatArray(w * h)
        var tiles = 0
        for (oy in tileOrigins(h)) for (ox in tileOrigins(w)) {
            val tile = extractTile(norm, w, h, ox, oy)
            val outTile = unpackDenoiseTile(
                runtime.runDenoise(packDenoiseTile(tile, stats.sigma)))
            tiles++
            for (y in 0 until TILE) {
                val gy = oy + y; if (gy >= h) break
                val wy = featherWeight(y, oy, h)
                for (x in 0 until TILE) {
                    val gx = ox + x; if (gx >= w) break
                    val wgt = wy * featherWeight(x, ox, w)
                    val s = (y * TILE + x) * 3
                    val d = (gy * w + gx) * 3
                    acc[d] += outTile[s] * wgt
                    acc[d + 1] += outTile[s + 1] * wgt
                    acc[d + 2] += outTile[s + 2] * wgt
                    wsum[gy * w + gx] += wgt
                }
            }
        }
        for (i in 0 until w * h) {
            val inv = 1f / max(wsum[i], 1e-6f)
            acc[i * 3] *= inv; acc[i * 3 + 1] *= inv; acc[i * 3 + 2] *= inv
        }
        return DenoiseResult(denormalize(acc, stats), stats, tiles,
            (System.nanoTime() - t0) / 1_000_000)
    }

    data class NoxResult(val starlessRgb: FloatArray, val tiles: Int,
                         val wallMs: Long)

    /** nox 分离: tile512/step256/border128 中心裁切 (冻结口径)。 */
    fun noxStarless(rgb: FloatArray, w: Int, h: Int,
                    runtime: AiInferenceRuntime): NoxResult {
        val t0 = System.nanoTime()
        val out = FloatArray(w * h * 3)
        var tiles = 0
        var oy = 0
        while (oy < h) {
            var ox = 0
            while (ox < w) {
                // tile 原点含 border: 提取区 [ox-128, ox+384)
                val tile = extractTile(rgb, w, h, ox - NoxPack.BORDER,
                    oy - NoxPack.BORDER)
                val plane = TILE * TILE
                val inp = FloatArray(3 * plane)
                for (i in 0 until plane) {
                    inp[i] = tile[i * 3]
                    inp[plane + i] = tile[i * 3 + 1]
                    inp[2 * plane + i] = tile[i * 3 + 2]
                }
                val o = runtime.runNox(inp)
                require(o.size == 3 * plane) { "nox_output_size" }
                tiles++
                val hh = min(NoxPack.STEP, h - oy)
                val ww = min(NoxPack.STEP, w - ox)
                for (y in 0 until hh) for (x in 0 until ww) {
                    val s = (y + NoxPack.BORDER) * TILE + (x + NoxPack.BORDER)
                    val d = ((oy + y) * w + ox + x) * 3
                    out[d] = o[s].coerceIn(0f, 1f)
                    out[d + 1] = o[plane + s].coerceIn(0f, 1f)
                    out[d + 2] = o[2 * plane + s].coerceIn(0f, 1f)
                }
                ox += NoxPack.STEP
            }
            oy += NoxPack.STEP
        }
        return NoxResult(out, tiles, (System.nanoTime() - t0) / 1_000_000)
    }

    /** RGB 0..1 -> LE i32 argb 文件 (引擎 starless/denoised 下发口径)。 */
    fun writeArgbFile(rgb: FloatArray, w: Int, h: Int, dst: File) {
        dst.outputStream().buffered().use { os ->
            val buf = ByteArray(4 * 8192)
            var n = 0
            for (i in 0 until w * h) {
                val r = (rgb[i * 3].coerceIn(0f, 1f) * 255f + 0.5f).toInt()
                val g = (rgb[i * 3 + 1].coerceIn(0f, 1f) * 255f + 0.5f).toInt()
                val b = (rgb[i * 3 + 2].coerceIn(0f, 1f) * 255f + 0.5f).toInt()
                val argb = (0xff shl 24) or (r shl 16) or (g shl 8) or b
                buf[n++] = argb.toByte()
                buf[n++] = (argb ushr 8).toByte()
                buf[n++] = (argb ushr 16).toByte()
                buf[n++] = (argb ushr 24).toByte()
                if (n == buf.size) { os.write(buf); n = 0 }
            }
            if (n > 0) os.write(buf, 0, n)
        }
    }
}
