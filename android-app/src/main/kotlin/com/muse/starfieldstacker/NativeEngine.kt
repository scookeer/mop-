package com.muse.starfieldstacker

import android.net.Uri
import android.util.Base64
import android.os.Process
import java.io.File
import java.io.IOException
import java.nio.charset.StandardCharsets
import java.nio.file.Files
import java.util.LinkedHashMap
import java.util.concurrent.atomic.AtomicInteger

/**
 * Rust 原生引擎的 Kotlin JNI 外壳。
 *
 * JNI 入口仍以 NativeEngine.runJob 的静态 native 方法导出，保持 Rust
 * 侧符号不变。任务协议仍为 key=value + frame=kind:path，像素数据继续
 * 通过文件交换，不跨 JNI 传递大数组。
 */
/** True only for frame/calibration staging files that are not used by the active job. */
internal fun isOrphanFrameInputFile(file: File, activeInputPaths: Set<String>): Boolean {
    val name = file.name
    val isFrameInput = (name.startsWith("frame") || name.startsWith("calib_")) &&
        (name.endsWith(".src") || name.endsWith(".argb") ||
            name.endsWith(".src.part") || name.endsWith(".argb.part"))
    if (!isFrameInput) return false
    val key = try { file.canonicalPath } catch (_: Throwable) { file.absolutePath }
    return key !in activeInputPaths
}

class NativeEngine {
    companion object {
        const val MODE_LANDSCAPE = 0
        const val MODE_SKY = 1
        const val MODE_TRAILS = 2
        const val MODE_METEOR = 3

        const val ENHANCE_OFF = 0
        const val ENHANCE_NATURAL = 1
        const val ENHANCE_STRONG = 2

        const val MW_OFF = 0
        const val MW_STANDARD = 1
        const val MW_STRONG = 2

        @Volatile private var loadState: Int = 0 // 0=未试 1=已加载 2=失败
        @Volatile private var loadError: String? = null
        private val jobSeq = AtomicInteger(0)
        private val lastResultTextLocal = ThreadLocal<String?>()

        /** 返回 null 表示已加载；否则返回可直接展示给用户的失败原因。 */
        @JvmStatic
        @Synchronized
        fun ensureLoaded(): String? {
            if (loadState == 0) {
                try {
                    // 相机 RAW 直读库先加载 (libsfengine.so 依赖它)
                    try {
                        System.loadLibrary("sfraw")
                    } catch (_: Throwable) {
                    }
                    System.loadLibrary("sfengine")
                    loadState = 1
                } catch (t: Throwable) {
                    loadState = 2
                    loadError = "原生引擎库加载失败：$t。可能是这台设备的内存页大小或系统版本与引擎库不兼容，请把手机型号反馈给开发者。"
                }
            }
            return if (loadState == 1) null else loadError
        }

        // 名称、静态性和参数顺序必须与 rust/src/lib.rs 中的 JNI 符号一致。
        @JvmStatic
        private external fun runJob(
            specPath: String,
            resultPath: String,
            cb: ProgressCallback?
        ): Int

        @JvmStatic
        fun lastResultText(): String? = lastResultTextLocal.get()

        /** 写 spec 文件、执行 native 任务、解析 result 文件为 kv 表。 */
        @JvmStatic
        @Throws(IOException::class)
        fun runJobSpec(
            workDir: File,
            specBody: String,
            cb: ProgressCallback?
        ): Map<String, String> {
            val loadErr = ensureLoaded()
            if (loadErr != null) throw IOException(loadErr)
            if (!workDir.exists() && !workDir.mkdirs()) {
                throw IOException("无法创建工作目录")
            }

            val id = jobSeq.incrementAndGet()
            lastResultTextLocal.remove()
            val spec = File(workDir, "job$id.spec")
            val result = File(workDir, "job$id.result")
            try {
                // 先删除同名旧结果，避免误解析上次进程留下的文件。
                result.delete()
                Files.write(spec.toPath(), specBody.toByteArray(StandardCharsets.UTF_8))

                var jobName = specBody
                val nl = jobName.indexOf('\n')
                if (nl > 0) jobName = jobName.substring(0, nl)
                CrashLog.mark("native runJob 调用前 $jobName")
                val jobStartMs = System.currentTimeMillis()
                val rc = try {
                    runJob(spec.absolutePath, result.absolutePath, cb)
                } catch (t: Throwable) {
                    throw IOException("原生引擎调用失败：$t。请把手机型号与这段提示反馈给开发者。")
                }
                CrashLog.mark("native runJob 返回 rc=$rc $jobName")

                val staleResult = result.exists() && result.lastModified() < jobStartMs - 1000
                val kv = LinkedHashMap<String, String>()
                if (result.exists() && !staleResult) {
                    try {
                        lastResultTextLocal.set(
                            String(Files.readAllBytes(result.toPath()), StandardCharsets.UTF_8)
                        )
                    } catch (_: Throwable) {
                        // 诊断文本读取失败不影响主结果解析。
                    }
                    for (line in Files.readAllLines(result.toPath(), StandardCharsets.UTF_8)) {
                        val eq = line.indexOf('=')
                        if (eq > 0) kv[line.substring(0, eq)] = line.substring(eq + 1)
                    }
                }

                if (staleResult) {
                    throw IOException("引擎结果文件已过期（疑似上一趟残留），已按失败处理，请重试。")
                }
                if (kv["ok"] != "1") {
                    val err = decodeB64(kv["error_b64"])
                    throw IOException(if (err.isNullOrEmpty()) "引擎执行失败 (rc=$rc)" else err)
                }
                return kv
            } finally {
                // 无论 spec 写入、JNI、结果解析还是取消路径如何退出，都回收协议文件。
                // 引擎产物使用 result<时间戳>_* 命名，不受此处 job$id 清理影响。
                try { spec.delete() } catch (_: Throwable) { }
                try { result.delete() } catch (_: Throwable) { }
            }
        }

        @JvmStatic
        fun decodeB64(s: String?): String? {
            if (s == null) return null
            return try {
                String(Base64.decode(s, Base64.DEFAULT), StandardCharsets.UTF_8)
            } catch (_: Exception) {
                null
            }
        }

        @JvmStatic
        fun encodeB64(s: String): String =
            Base64.encodeToString(s.toByteArray(StandardCharsets.UTF_8), Base64.NO_WRAP)

        /** 帧探测结果: kind = "dng" | "raw" (相机 RAW 直读) | "none" (JPG/PNG)。 */
        class ProbeInfo(
            @JvmField val supported: Boolean,
            @JvmField val displayW: Int,
            @JvmField val displayH: Int,
            @JvmField val kind: String,
            @JvmField val reason: String
        )

        /** 探测每帧: DNG 原生 / 相机 RAW 直读 / 预览图分类, 不支持的 RAW 带原因。 */
        @JvmStatic
        @Throws(IOException::class)
        fun probe(workDir: File, files: List<File>, kinds: List<String> = emptyList()): Array<ProbeInfo> {
            val sb = StringBuilder("job=probe\n")
            for (i in files.indices) {
                val ext = files[i].extension.lowercase()
                val kind = kinds.getOrNull(i)?.lowercase()
                    ?: when (ext) {
                        "fits", "fit", "fts" -> "fits"
                        "tif", "tiff" -> "tiff"
                        else -> "dng"
                    }
                sb.append("frame=").append(kind).append(':').append(files[i].absolutePath).append('\n')
            }
            val kv = runJobSpec(workDir, sb.toString(), null)
            val probes = kv["probes"] ?: ""
            val out = Array(files.size) { ProbeInfo(false, 0, 0, "none", "") }
            if (probes.isNotEmpty()) {
                val parts = probes.split(';')
                for (i in 0 until minOf(parts.size, out.size)) {
                    val fields = parts[i].split(',')
                    if (fields.size >= 3) {
                        out[i] = ProbeInfo(
                            fields[0] == "1",
                            fields[1].toIntOrNull() ?: 0,
                            fields[2].toIntOrNull() ?: 0,
                            fields.getOrNull(4) ?: "none",
                            decodeB64(fields.getOrNull(3)) ?: ""
                        )
                    }
                }
            }
            return out
        }

        /** DNG / 相机 RAW 渲染预览 (蒙版底图): 返回 (宽, 高), ARGB 写 outFile。 */
        @JvmStatic
        @Throws(IOException::class)
        fun renderPreview(workDir: File, file: File, maxDim: Int, outFile: File): Pair<Int, Int> {
            val spec = "job=render_preview\n" +
                "file=${file.absolutePath}\n" +
                "max_dim=$maxDim\n" +
                "out_file=${outFile.absolutePath}\n"
            val kv = runJobSpec(workDir, spec, null)
            val w = kv["width"]?.toIntOrNull() ?: 0
            val h = kv["height"]?.toIntOrNull() ?: 0
            if (w <= 0 || h <= 0) throw IOException("预览渲染尺寸无效")
            return w to h
        }

        /**
         * TIFF 口径预览: 引擎按口径解码到线性域再做显示编码,
         * 返回 (宽, 高, 判定说明)。切换口径时亮度即时变化。
         */
        @JvmStatic
        @Throws(IOException::class)
        fun renderTiffPreview(
            workDir: File, file: File, maxDim: Int, outFile: File, domain: Int
        ): Triple<Int, Int, String> {
            val spec = "job=render_preview\n" +
                "kind=tiff\n" +
                "file=${file.absolutePath}\n" +
                "max_dim=$maxDim\n" +
                "tiff_domain=${when (domain.coerceIn(0, 2)) { 1 -> "linear"; 2 -> "srgb"; else -> "auto" }}\n" +
                "out_file=${outFile.absolutePath}\n"
            val kv = runJobSpec(workDir, spec, null)
            val w = kv["width"]?.toIntOrNull() ?: 0
            val h = kv["height"]?.toIntOrNull() ?: 0
            if (w <= 0 || h <= 0) throw IOException("TIFF 预览渲染尺寸无效")
            return Triple(w, h, kv["input_format"] ?: "")
        }

        /** 执行堆栈（engine = linear 或 8bit）。 */
        @JvmStatic
        @Throws(IOException::class)
        fun stack(
            workDir: File,
            engine: String,
            frames: List<FrameRef>,
            o: Options,
            width: Int,
            height: Int,
            cb: ProgressCallback?
        ): Result {
            val jobStartMs = System.currentTimeMillis()
            // 本次输入帧已由 StackViewModel 在调用 stack() 前准备完成，必须先登记
            // 活跃输入，再清理异常退出遗留文件；否则旧逻辑会把本次 frame*.src
            // 一并删除，Rust 随后只能得到 ENOENT。
            val activeInputs = LinkedHashSet<String>()
            for (frame in frames) activeInputs.add(pathKey(frame.file))
            for (file in o.calibDark) activeInputs.add(pathKey(file))
            for (file in o.calibBias) activeInputs.add(pathKey(file))
            for (file in o.calibFlat) activeInputs.add(pathKey(file))
            cleanOrphanedWorkFiles(workDir, activeInputs)
            cleanOldProducts(workDir)
            val sb = StringBuilder()
            sb.append("job=").append(o.jobKind).append('\n')
            if (o.jobKind == "comet") {
                if (o.cometAuto) sb.append("comet_auto=1\n")
                if (o.cometRadius > 0f) sb.append("comet_radius=").append(o.cometRadius).append('\n')
                if (o.cometAdaptive) sb.append("comet_adaptive=1\n")
            }
            if (o.jobKind == "sho" && o.shoPalette.isNotEmpty()) {
                sb.append("sho_palette=").append(o.shoPalette).append('\n')
            }
            if (o.checkpointTaskId >= 0L && o.checkpointSourceFingerprint.matches(Regex("[0-9a-f]{64}"))) {
                sb.append("checkpoint_task_id=").append(o.checkpointTaskId).append('\n')
                sb.append("checkpoint_source_fingerprint=").append(o.checkpointSourceFingerprint).append('\n')
                sb.append("checkpoint_request_fingerprint=").append(o.checkpointRequestFingerprint).append('\n')
                sb.append("checkpoint_dir=").append(o.checkpointDir.absolutePath).append('\n')
            }
            sb.append("engine=").append(engine).append('\n')
            sb.append("mode=").append(o.mode).append('\n')
            sb.append("ground_denoise=").append(if (o.groundDenoise) 1 else 0).append('\n')
            sb.append("remove_gradient=").append(if (o.removeGradient) 1 else 0).append('\n')
            sb.append("meteor=").append(if (o.meteor) 1 else 0).append('\n')
            sb.append("purity=").append(if (o.purity) 1 else 0).append('\n')
            sb.append("enhance=").append(o.enhanceMode).append('\n')
            sb.append("mw=").append(o.mwEnhance).append('\n')
            sb.append("sky_flatten=").append(if (o.skyFlatten) 1 else 0).append('\n')
            sb.append("export_float=").append(if (o.exportFloat) 1 else 0).append('\n')
            if (o.exportFits32) sb.append("export_fits32=1\n")
            // dark_subtract 恒写 0/1 (残留审计第1项): 与 tone_deepsky/
            // reject_winsor/calib_cfa/bias_subtract 同族, 关时写 0 钉死,
            // 防同进程上一趟 env/默认值残留串扰。
            sb.append("dark_subtract=").append(if (o.darkSubtract) 1 else 0).append('\n')
            // tone_deepsky 在 Rust 侧经环境变量 SF_TONE_DEEPSKY 生效
            // (进程内残留): 关时也必须显式写 0 钉死, 只写 1 会让
            // 上一趟纯天空的深空调性串到后续地景/关开关的趟次,
            // 强行停止应用才恢复。与 ground_denoise 等同口径恒写 0/1。
            sb.append("tone_deepsky=").append(if (o.toneDeepsky) 1 else 0).append('\n')
            // reject_winsor 同理恒写 0/1: Rust 侧经 SF_REJECT_MODE
            // 环境变量生效, 关时写 0 钉死防同进程上一趟残留。
            sb.append("reject_winsor=").append(if (o.rejectWinsor) 1 else 0).append('\n')
            // calib_cfa 恒写 0/1 (默认开有帧触发; 0=legacy/无帧跳过)
            sb.append("calib_cfa=").append(if (o.calibCfa) 1 else 0).append('\n')
            // bias_subtract 恒写 0/1 (引擎默认开; 关时写 0 钉死,
            // 防同进程上一趟残留口径混淆)
            sb.append("bias_subtract=").append(if (o.biasSubtract) 1 else 0).append('\n')
            if (o.drizzleScale > 1f) {
                sb.append("drizzle_scale=").append(o.drizzleScale).append('\n')
                sb.append("drizzle_pixfrac=").append(o.drizzlePixfrac.coerceIn(0.3f, 1f)).append('\n')
            }
            // SPCC 请求状态必须进 spec/diag: requested 与 effective
            // 分开记录, 未启用带原因码, 不再静默无痕。
            if (o.spccRequested || o.spcc) {
                sb.append("spcc_requested=1\n")
                if (o.spcc && o.spccCatalogFile.isNotEmpty() && File(o.spccCatalogFile).isFile &&
                    o.spccHintRaDeg.isFinite() && o.spccHintDecDeg.isFinite()) {
                    sb.append("spcc=1\n")
                    sb.append("spcc_catalog=").append(o.spccCatalogFile).append('\n')
                    sb.append("spcc_hint_ra=").append(o.spccHintRaDeg).append('\n')
                    sb.append("spcc_hint_dec=").append(o.spccHintDecDeg).append('\n')
                } else {
                    val reason = o.spccUnavailableReason.ifEmpty { "catalog_unavailable" }
                    sb.append("spcc_unavailable=").append(reason).append('\n')
                }
            }
            sb.append("horizon_offset=").append(o.horizonOffsetFrac).append('\n')
            if (o.semanticMaskFile.isNotEmpty() && o.semanticMaskW > 0 && o.semanticMaskH > 0 && File(o.semanticMaskFile).isFile) {
                sb.append("semantic_mask_file=").append(o.semanticMaskFile).append('\n')
                sb.append("semantic_mask_w=").append(o.semanticMaskW).append('\n')
                sb.append("semantic_mask_h=").append(o.semanticMaskH).append('\n')
                sb.append("semantic_weight=").append(o.semanticWeight).append('\n')
            }
            if (o.maskPaintFile.isNotEmpty() && File(o.maskPaintFile).isFile) {
                sb.append("mask_paint_file=").append(o.maskPaintFile).append('\n')
                sb.append("mask_paint_w=").append(o.maskPaintW).append('\n')
                sb.append("mask_paint_h=").append(o.maskPaintH).append('\n')
                sb.append("mask_paint_format=").append(o.maskPaintFormat).append('\n')
                sb.append("mask_paint_weight=").append(o.maskPaintWeight).append('\n')
            }
            if (o.threads > 0) sb.append("threads=").append(o.threads).append('\n')
            if (o.threadsDecode > 0) sb.append("threads_decode=").append(o.threadsDecode).append('\n')
            if (o.interpCubic) sb.append("interp_cubic=1\n")
            if (o.chromaNr > 0) sb.append("chroma_nr=").append(o.chromaNr.coerceIn(0, 3)).append('\n')
            if (o.qualityReject) sb.append("q_reject=1\n")
            if (o.qualityWeight) sb.append("q_weight=1\n")
            if (o.normalizeBg) sb.append("norm_bg=1\n")
            if (o.exposureMatch) sb.append("exposure_match=1\n")
            if (o.hdrBracket) sb.append("hdr=1\n")
            if (o.partialMode > 0) {
                sb.append("partial_mode=").append(o.partialMode.coerceIn(1, 2)).append('\n')
                if (o.partialMaskFile.isNotEmpty() && File(o.partialMaskFile).isFile) {
                    sb.append("partial_mask_file=").append(o.partialMaskFile).append('\n')
                    sb.append("partial_mask_w=").append(o.partialMaskW).append('\n')
                    sb.append("partial_mask_h=").append(o.partialMaskH).append('\n')
                    sb.append("partial_mask_format=").append(o.partialMaskFormat).append('\n')
                    sb.append("partial_mask_weight=").append(o.partialMaskWeight).append('\n')
                }
            }
            // TIFF 口径恒写 (防连跑残留/缺键猜): 0 auto/1 linear/2 srgb,
            // 引擎 diag 回 requested/effective/rule 对账。
            sb.append("tiff_domain=").append(
                when (o.tiffDomain.coerceIn(0, 2)) { 1 -> "linear"; 2 -> "srgb"; else -> "auto" }
            ).append('\n')
            sb.append("gradient_level=").append(o.gradientLevel.coerceIn(0, 2)).append('\n')
            sb.append("denoise_level=").append(o.denoiseLevel.coerceIn(0, 2)).append('\n')
            if (o.fastMode) sb.append("fast=1\n")
            if (o.trailFade > 0) sb.append("trail_fade=").append(o.trailFade).append('\n')
            // 星轨生长数据恒写 0/1 (防连跑残留): 星轨模式开, 其余关
            sb.append("trail_growth=").append(if (o.trailGrowth) 1 else 0).append('\n')
            if (o.trailGapFill > 0) sb.append("trail_gap_fill=").append(o.trailGapFill.coerceIn(0, 3)).append('\n')
            if (!o.clipChromaGuard) sb.append("clip_chroma_guard=0\n")
            for (c in o.excludeCircles) {
                sb.append(String.format(java.util.Locale.US, "excl_disc=%.5f,%.5f,%.5f\n", c[0], c[1], c[2]))
            }
            if (o.excludeCircles.isNotEmpty() && o.excludeAspect > 0f) {
                sb.append(String.format(java.util.Locale.US, "excl_aspect=%.5f\n", o.excludeAspect))
            }
            if (width > 0 && height > 0) {
                sb.append("width=").append(width).append('\n')
                sb.append("height=").append(height).append('\n')
            }
            sb.append("temp_dir=").append(workDir.absolutePath).append('\n')
            val prefix = File(workDir, "result${System.currentTimeMillis()}_${jobSeq.incrementAndGet()}").absolutePath
            sb.append("out_prefix=").append(prefix).append('\n')
            o.displayNames?.let { names ->
                val nb = StringBuilder()
                for (i in names.indices) {
                    if (i > 0) nb.append(',')
                    nb.append(encodeB64(names[i]))
                }
                sb.append("names_b64=").append(nb).append('\n')
            }
            for (f in o.calibDark) sb.append("calib_dark=").append(f.absolutePath).append('\n')
            for (f in o.calibBias) sb.append("calib_bias=").append(f.absolutePath).append('\n')
            for (f in o.calibFlat) sb.append("calib_flat=").append(f.absolutePath).append('\n')
            for (fr in frames) {
                sb.append("frame=").append(fr.kind).append(':')
                    .append(fr.file.absolutePath).append('\n')
            }

            val specBody = sb.toString()
            val kv = try {
                runJobSpec(workDir, specBody, cb)
            } catch (e: IOException) {
                DiagDump.writeStackDiag(specBody, frames, o.displayNames, lastResultText(), e.message ?: e.toString())
                throw e
            }
            DiagDump.writeStackDiag(specBody, frames, o.displayNames, lastResultText(), null)

            val r = Result()
            r.jobStartMs = jobStartMs
            r.w = parseInt(kv["w"])
            r.h = parseInt(kv["h"])
            r.summary = DiagDump.withVersionHeader(decodeB64(kv["summary_b64"]) ?: "", kv["engine_crate_version"])
            r.checkpointIdentity = kv["checkpoint_identity"]
            r.checkpointIdentity?.let { CrashLog.mark("native 检查点身份已确认：$it") }
            r.selfcheckJson = decodeB64(kv["selfcheck_b64"])
            r.argbFile = kv["argb_file"]
            r.lin16R = kv["lin16r"]
            r.lin16G = kv["lin16g"]
            r.lin16B = kv["lin16b"]
            r.lin32R = kv["lin32r"]
            r.lin32G = kv["lin32g"]
            r.lin32B = kv["lin32b"]
            r.disp16R = kv["disp16r"]
            r.disp16G = kv["disp16g"]
            r.disp16B = kv["disp16b"]
            r.floatR = kv["fr"]
            r.floatG = kv["fg"]
            r.floatB = kv["fb"]
            r.linearPipeline = true
            r.trailPatch = kv["trail_patch"]
            r.trails = parseTrails(decodeB64(kv["trails_b64"]))
            r.growthFile = kv["growth_file"]
            r.growthBaseFile = kv["growth_base_file"]
            r.growthFrames = parseInt(kv["growth_frames"])
            r.validFrames = parseInt(kv["valid"])
            r.skippedFrames = parseInt(kv["skipped"])
            r.skippedReasons = decodeB64(kv["skipped_reasons_b64"]) ?: ""
            r.checkpointUnavailable = decodeB64(kv["checkpoint_unavailable_b64"]) ?: ""
            collectTemp(r, r.argbFile)
            collectTemp(r, r.trailPatch)
            collectTemp(r, r.growthFile)
            collectTemp(r, r.growthBaseFile)
            collectTemp(r, r.lin16R)
            collectTemp(r, r.lin16G)
            collectTemp(r, r.lin16B)
            collectTemp(r, r.lin32R)
            collectTemp(r, r.lin32G)
            collectTemp(r, r.lin32B)
            collectTemp(r, r.disp16R)
            collectTemp(r, r.disp16G)
            collectTemp(r, r.disp16B)
            collectTemp(r, r.floatR)
            collectTemp(r, r.floatG)
            collectTemp(r, r.floatB)
            collectTemp(r, kv["weakmask_file"])
            collectTemp(r, kv["model_file"])
            // v68.29 合并补齐 (SHO/彗星报告残留): 子栈中间产物
            // (<prefix>_grp{s,h,o,c}.* / <prefix>_star.* / <prefix>_comet.*)
            // 不在 result 键内, 按 out_prefix 前缀扫描回收, 防真机留临时文件。
            if (o.jobKind == "sho" || o.jobKind == "comet") {
                val base = File(prefix).name
                workDir.listFiles()?.forEach { f ->
                    if (f.isFile && (f.name.startsWith(base + "_grp") ||
                            f.name.startsWith(base + "_star.") ||
                            f.name.startsWith(base + "_comet."))) {
                        r.tempFiles.add(f)
                    }
                }
            }
            return r
        }

        private fun collectTemp(r: Result, path: String?) {
            if (!path.isNullOrEmpty()) r.tempFiles.add(File(path))
        }

        /**
         * 回收上次进程异常退出后遗留的工作文件。
         * 只在启动一趟新 stack 前调用，此时 StackViewModel 的全局任务闸已阻止
         * 同进程并发堆栈；输入暂存文件、DNG 解码缓存和 job 协议文件均可安全回收。
         * BandStore 文件带创建进程 PID，只回收非当前进程的文件，避免误删当前任务文件。
         */
        private fun pathKey(file: File): String = try {
            file.canonicalPath
        } catch (_: Throwable) {
            file.absolutePath
        }

        private fun cleanOrphanedWorkFiles(workDir: File, activeInputs: Set<String>) {
            try {
                val files = workDir.listFiles() ?: return
                val currentPid = Process.myPid()
                var removed = 0
                for (f in files) {
                    if (!f.isFile) continue
                    val name = f.name
                    val isFrameInput = (name.startsWith("frame") || name.startsWith("calib_")) &&
                        (name.endsWith(".src") || name.endsWith(".argb") ||
            name.endsWith(".src.part") || name.endsWith(".argb.part"))
                    val isDngCache = name.startsWith("sfbayer_") &&
                        (name.endsWith(".u16") || name.endsWith(".part"))
                    val isJobProtocol = name.startsWith("job") &&
                        (name.endsWith(".spec") || name.endsWith(".result"))
                    val isForeignBandStore = if (name.startsWith("starfield_band_") && name.endsWith(".tmp")) {
                        val pieces = name.removeSuffix(".tmp").split('_')
                        pieces.size >= 5 && pieces[pieces.size - 2].toIntOrNull()?.let { it != currentPid } == true
                    } else false
                    // 输入帧若属于当前任务，绝不能当作上次崩溃遗留文件删除。
                    val isActiveInput = isFrameInput && !isOrphanFrameInputFile(f, activeInputs)
                    if (((isFrameInput && !isActiveInput) || isDngCache || isJobProtocol || isForeignBandStore) &&
                        try { f.delete() } catch (_: Throwable) { false }) {
                        removed++
                    }
                }
                if (removed > 0) CrashLog.mark("新堆栈前回收异常退出遗留工作文件 $removed 个")
            } catch (_: Throwable) {
                // 恢复清理是尽力而为，不阻止用户启动新任务。
            }
        }

        /** 删除 workDir 内历史 stack 物化产物，清理失败不拦截本次堆栈。 */
        private fun cleanOldProducts(workDir: File) {
            try {
                val files = workDir.listFiles() ?: return
                var n = 0
                for (f in files) {
                    if (f.isFile && f.name.startsWith("result") && f.delete()) n++
                }
                if (n > 0) CrashLog.mark("stack 前清理历史产物 $n 个")
            } catch (_: Throwable) {
                // 清理失败只记录为非致命问题。
            }
        }

        private fun parseInt(s: String?): Int = s?.trim()?.toIntOrNull() ?: 0

        /** 蒙版模型估计：grayFile 为 f32 LE 亮度（0..255 口径）。 */
        @JvmStatic
        @Throws(IOException::class)
        fun maskModel(workDir: File, grayFile: File, w: Int, h: Int, modelFile: File): Map<String, String> {
            val spec = "job=mask_model\n" +
                "gray_file=${grayFile.absolutePath}\n" +
                "width=$w\nheight=$h\n" +
                "model_file=${modelFile.absolutePath}\n"
            return runJobSpec(workDir, spec, null)
        }

        /**
         * 全景拼接：ARGB 文件 (文件, 宽, 高) 与 DNG/相机 RAW 文件 (引擎渲染
         * 到长边 maxDim) 可混合输入，返回结果 kv 表。
         */
        @JvmStatic
        @Throws(IOException::class)
        fun pano(
            workDir: File, images: List<Triple<File, Int, Int>>, outPrefix: File, cb: ProgressCallback?,
            rawFiles: List<File> = emptyList(), maxDim: Int = 4096
        ): Map<String, String> {
            val spec = StringBuilder("job=pano\n")
            for (f in rawFiles) {
                spec.append("image_raw=").append(f.absolutePath).append('\n')
            }
            if (rawFiles.isNotEmpty()) spec.append("pano_max_dim=").append(maxDim).append('\n')
            for ((file, w, h) in images) {
                spec.append("image=").append(w).append(',').append(h).append(',').append(file.absolutePath).append('\n')
            }
            spec.append("out_prefix=").append(outPrefix.absolutePath).append('\n')
            return runJobSpec(workDir, spec.toString(), cb)
        }

        /** 蒙版渲染：输出 f32 LE 蒙版文件。 */
        @JvmStatic
        @Throws(IOException::class)
        fun maskRender(
            workDir: File, modelFile: File, baseArgbFile: File,
            w: Int, h: Int, offsetPx: Int, maskFile: File,
            paintFile: File? = null, paintW: Int = 0, paintH: Int = 0,
            paintFormat: Int = 1, paintWeight: Float = 1f,
            semanticFile: File? = null, semanticW: Int = 0, semanticH: Int = 0,
            semanticWeight: Float = 0.35f // v68.28: 全链统一 0.35 (旧 0.55)
        ) {
            val spec = "job=mask_render\n" +
                "model_file=${modelFile.absolutePath}\n" +
                "base_argb_file=${baseArgbFile.absolutePath}\n" +
                "width=$w\nheight=$h\n" +
                "offset_px=$offsetPx\n" +
                "mask_file=${maskFile.absolutePath}\n" +
                (if (paintFile != null) "mask_paint_file=${paintFile.absolutePath}\n" +
                    "mask_paint_w=$paintW\nmask_paint_h=$paintH\n" +
                    "mask_paint_format=$paintFormat\nmask_paint_weight=$paintWeight\n" else "") +
                (if (semanticFile != null && semanticW > 0 && semanticH > 0)
                    "semantic_mask_file=${semanticFile.absolutePath}\n" +
                    "semantic_mask_w=$semanticW\nsemantic_mask_h=$semanticH\n" +
                    "semantic_weight=$semanticWeight\n" else "")
            runJobSpec(workDir, spec, null)
        }

        private fun parseTrails(text: String?): List<Trail> {
            if (text.isNullOrBlank()) return emptyList()
            return text.split('\n').mapNotNull { line ->
                val p = line.split('\t')
                val index = p.getOrNull(0)?.toIntOrNull()
                if (p.size < 5 || index == null) null
                else Trail(
                    index, p[1] == "1", p[2], p[3].toIntOrNull() ?: 0, p[4],
                    frame = p.getOrNull(5)?.toIntOrNull() ?: -1,
                    p0x = p.getOrNull(6)?.toFloatOrNull() ?: 0f,
                    p0y = p.getOrNull(7)?.toFloatOrNull() ?: 0f,
                    p1x = p.getOrNull(8)?.toFloatOrNull() ?: 0f,
                    p1y = p.getOrNull(9)?.toFloatOrNull() ?: 0f,
                    head = p.getOrNull(10)?.toIntOrNull() ?: -1,
                    headRatio = p.getOrNull(11)?.toFloatOrNull() ?: 1f
                )
            }
        }

        /**
         * 按清单去掉/恢复轨迹：`off` 是要去掉的轨迹序号。引擎直接改写成品文件
         * (argb 与 16 位平面)，可反复调用，空集合即恢复原样。
         */
        @JvmStatic
        @Throws(IOException::class)
        fun toggleTrails(workDir: File, r: Result, off: Set<Int>) {
            val patch = r.trailPatch ?: throw IOException("本次结果没有轨迹数据")
            val spec = StringBuilder("job=trail_toggle\n")
                .append("patch=").append(patch).append('\n')
                .append("off=").append(off.sorted().joinToString(",")).append('\n')
                .append("argb=").append(r.argbFile).append('\n')
            listOf(
                "lin16r" to r.lin16R, "lin16g" to r.lin16G, "lin16b" to r.lin16B,
                "disp16r" to r.disp16R, "disp16g" to r.disp16G, "disp16b" to r.disp16B
            ).forEach { (key, path) -> if (path != null) spec.append(key).append('=').append(path).append('\n') }
            runJobSpec(workDir, spec.toString(), null)
            r.trailsOff = off.toSet()
        }

        /** 16 位导出（lin16 三平面文件 -> PNG16/TIFF16）。 */
        @JvmStatic
        @Throws(IOException::class)
        fun export16(workDir: File, png: Boolean, r: Result, outFile: File) {
            // PNG 用调性后的成品平面, TIFF 保持线性
            val disp = png && r.disp16R != null && r.disp16G != null && r.disp16B != null
            val planes = if (disp) {
                "lin16r=${r.disp16R}\nlin16g=${r.disp16G}\nlin16b=${r.disp16B}\nlinear=0\n"
            } else {
                "lin16r=${r.lin16R}\nlin16g=${r.lin16G}\nlin16b=${r.lin16B}\n"
            }
            val spec = "job=${if (png) "export_png16" else "export_tiff16"}\n" +
                "width=${r.w}\nheight=${r.h}\n" +
                planes +
                "out_file=${outFile.absolutePath}\n"
            runJobSpec(workDir, spec, null)
        }

        /** 线性 FITS 导出（供 Siril/PixInsight）：有 lin32 平面时写
         * 32 位浮点 (无量化/钳顶)，否则回退 16 位。 */
        @JvmStatic
        @Throws(IOException::class)
        fun exportFits(workDir: File, r: Result, outFile: File) {
            val spec = if (r.lin32R != null && r.lin32G != null && r.lin32B != null) {
                "job=export_fits32\n" +
                    "width=${r.w}\nheight=${r.h}\n" +
                    "lin32r=${r.lin32R}\nlin32g=${r.lin32G}\nlin32b=${r.lin32B}\n" +
                    "out_file=${outFile.absolutePath}\n"
            } else {
                "job=export_fits16\n" +
                    "width=${r.w}\nheight=${r.h}\n" +
                    "lin16r=${r.lin16R}\nlin16g=${r.lin16G}\nlin16b=${r.lin16B}\n" +
                    "out_file=${outFile.absolutePath}\n"
            }
            runJobSpec(workDir, spec, null)
        }

        /** 8 位管线浮点导出（float 三平面文件 -> TIFF16）。 */
        @JvmStatic
        @Throws(IOException::class)
        fun exportTiffFloat(workDir: File, r: Result, outFile: File) {
            val spec = "job=export_tiff16_float\n" +
                "width=${r.w}\nheight=${r.h}\n" +
                "fr=${r.floatR}\nfg=${r.floatG}\nfb=${r.floatB}\n" +
                "out_file=${outFile.absolutePath}\n"
            runJobSpec(workDir, spec, null)
        }
    }

    interface ProgressCallback {
        /**
         * 进度回调。返回 false 表示用户请求取消（V6.1）：引擎在下一个
         * 进度检查点中断本次任务，以 ok=0 + cancelled=1 的标准 result 返回。
         */
        fun onProgress(done: Int, total: Int, text: String): Boolean
    }

    class Options {
        /** App workflow ID; deliberately not part of the native key=value protocol. */
        @JvmField var workflowMode: Int = PhotographyMode.LANDSCAPE.workflowId
        @JvmField var mode: Int = MODE_LANDSCAPE
        @JvmField var groundDenoise: Boolean = true // v68.33 默认开
        @JvmField var removeGradient: Boolean = true
        @JvmField var meteor: Boolean = true
        @JvmField var purity: Boolean = true
        @JvmField var enhanceMode: Int = ENHANCE_NATURAL
        @JvmField var mwEnhance: Int = MW_STANDARD
        @JvmField var skyFlatten: Boolean = true
        @JvmField var exportFloat: Boolean = false
        /** 32 位浮点线性快照 (FITS32 导出); 默认关。 */
        @JvmField var exportFits32: Boolean = false
        /** 深空主暗场全量相减 (需暗场/偏置帧); 默认关 = 旧语义只修坏点。 */
        @JvmField var darkSubtract: Boolean = false
        /** 深空调性档 (弱星云拉伸); Options 默认关, 纯天空模式由 Policy 默认开。 */
        @JvmField var toneDeepsky: Boolean = false
        /** Winsorized 离群拒绝 (高级选项, 默认关=legacy 保锚)。 */
        @JvmField var rejectWinsor: Boolean = false
        /** CFA 拜耳域校准 (界面默认开, MainActivity 有帧才置 true)。 */
        @JvmField var calibCfa: Boolean = false
        /** 主偏置相减 (默认开; 关=偏置只扣平场/坏点不减亮场)。 */
        @JvmField var biasSubtract: Boolean = true
        /** 深空 drizzle 倍数 (0=关, 1.5/2.0) 与 pixfrac; 仅纯天空模式由 Policy 放行。 */
        @JvmField var drizzleScale: Float = 0f
        @JvmField var drizzlePixfrac: Float = 0.7f
        /** SPCC 星色校准 (Gaia BP-RP 回归, opt-in 默认关): 需星表包文件 + hint。 */
        @JvmField var spcc: Boolean = false
        /** 用户已开启 SPCC (与 spcc=实际下发引擎分开, diag 对账)。 */
        @JvmField var spccRequested: Boolean = false
        /** 未下发原因码: missing_hint/invalid_hint/catalog_unavailable。 */
        @JvmField var spccUnavailableReason: String = ""
        @JvmField var spccCatalogFile: String = ""
        @JvmField var spccHintRaDeg: Double = Double.NaN
        @JvmField var spccHintDecDeg: Double = Double.NaN
        @JvmField var horizonOffsetFrac: Float = 0f
        @JvmField var maskPaintFile: String = ""
        @JvmField var semanticMaskFile: String = ""
        @JvmField var semanticMaskW: Int = 0
        @JvmField var semanticMaskH: Int = 0
        @JvmField var semanticWeight: Float = 0.35f // v68.28: 全链统一 0.35 (旧 0.55)
        @JvmField var maskPaintW: Int = 0
        @JvmField var maskPaintH: Int = 0
        /** 涂抹格式: 1 旧网格 / 2 像素级带符号 alpha 平面。 */
        @JvmField var maskPaintFormat: Int = 1
        /** 手动融合权重 0..1 (1=手动优先于 AI/DP/motion)。 */
        @JvmField var maskPaintWeight: Float = 1f
        @JvmField var threads: Int = 0
        @JvmField var threadsDecode: Int = 0
        /** 重采样核旧键: true 写 interp_cubic=1; 现行恒 false 不写键, 引擎按 v70 策略 A 分模式默认 (深空 lanczos3/其余 bilinear), summary 明示实际核。 */
        @JvmField var interpCubic: Boolean = false
        /** 彩噪：色度收缩档位 0=标准(现行基线) 1/2/3=渐强（仅 RAW 线性管线）。 */
        @JvmField var chromaNr: Int = 0
        /** 帧质量：自动剔除云遮/失焦/抖动帧（仅 RAW 线性管线）。 */
        @JvmField var qualityReject: Boolean = false
        /** 帧质量：按锐度×星点覆盖加权（仅 RAW 线性管线）。 */
        @JvmField var qualityWeight: Boolean = false
        /** 逐帧天空背景归一化（仅 RAW 线性管线）。 */
        @JvmField var normalizeBg: Boolean = false
        @JvmField var exposureMatch: Boolean = false
        /** HDR 包围曝光合成 (默认关): 增益归一 + 饱和感知权重。 */
        @JvmField var hdrBracket: Boolean = false
        /** 部分冻结: 0 平均 / 1 冻参考 / 2 中值; 选区 = 涂抹蒙版文件。 */
        @JvmField var partialMode: Int = 0
        @JvmField var partialMaskFile: String = ""
        @JvmField var partialMaskW: Int = 0
        @JvmField var partialMaskH: Int = 0
        /** 部分冻结选区与涂抹共用同一平面及格式/权重。 */
        @JvmField var partialMaskFormat: Int = 1
        @JvmField var partialMaskWeight: Float = 1f
        /** TIFF 输入口径: 0 自动判定 / 1 强制线性 / 2 强制已成像 sRGB。 */
        @JvmField var tiffDomain: Int = 0
        /** 去光污染强度: 0 轻 / 1 标准 / 2 强（纯天空与流星模式）。 */
        @JvmField var gradientLevel: Int = 1
        /** 纯净降噪强度: 0 轻 / 1 保护暗星 / 2 强。 */
        @JvmField var denoiseLevel: Int = 0 // v68.24 默认轻档保细节
        @JvmField var fastMode: Boolean = false
        /** 星轨渐隐尾迹: 0 关; 1/2/3 = 长/中/短尾 (仅星轨模式)。 */
        @JvmField var trailFade: Int = 0
        /** 星轨生长视频数据记录; 星轨模式由 MainActivity 置 true, 其余恒 false。 */
        @JvmField var trailGrowth: Boolean = false
        /** R34 星轨缺口填补: 0 关; 1/2/3 = 轻/中/强 (仅星轨模式)。 */
        @JvmField var trailGapFill: Int = 0
        /** R34 Pass-B 单通道色度离群保护 (默认开): 防止彩色频闪/热噪点绕过亮度裁剪。 */
        @JvmField var clipChromaGuard: Boolean = true
        /** 手动排除区: 每项 (x/宽, y/高, 半径/宽), 取点预览图的归一化坐标。 */
        @JvmField var excludeCircles: List<FloatArray> = emptyList()
        /** 取点预览图宽/高 (引擎据此校验方向)。 */
        @JvmField var excludeAspect: Float = 0f
        /** 校正帧 (可选, 仅 RAW 线性管线): 暗场 / 偏置 / 平场。URI 由界面设置, 文件由 ViewModel 复制后填入。 */
        @JvmField var calibDarkUris: List<Uri> = emptyList()
        @JvmField var calibBiasUris: List<Uri> = emptyList()
        @JvmField var calibFlatUris: List<Uri> = emptyList()
        @JvmField var calibDark: List<File> = emptyList()
        @JvmField var calibBias: List<File> = emptyList()
        @JvmField var calibFlat: List<File> = emptyList()
        @JvmField var displayNames: Array<String>? = null
        /** Stable identity metadata; native currently validates identity only, not accumulator resume. */
        @JvmField var checkpointTaskId: Long = -1L
        @JvmField var checkpointSourceFingerprint: String = ""
        @JvmField var checkpointRequestFingerprint: String = ""
        @JvmField var checkpointDir: File = File("")
        /** 引擎任务种类: stack (默认) / comet (彗星双栈) / sho (窄带合成)。 */
        @JvmField var jobKind: String = "stack"
        /** 彗星双栈: 自动定位彗核 (首末帧 DoG 弥散峰)。 */
        @JvmField var cometAuto: Boolean = true
        /** 彗星蒙版半径 px; 0 = 引擎默认 (短边 5%)。 */
        @JvmField var cometRadius: Float = 0f
        @JvmField var cometAdaptive: Boolean = false
        /** 窄带 palette: sho/hoo/hso; 空 = 引擎按组自动。 */
        @JvmField var shoPalette: String = ""
    }

    class FrameRef(@JvmField val kind: String, @JvmField val file: File)

    /** 一条保留下来的亮轨迹。`craft` = 判为疑似飞机/卫星。 */
    class Trail(
        @JvmField val index: Int,
        @JvmField val craft: Boolean,
        @JvmField val why: String,
        @JvmField val length: Int,
        @JvmField val photo: String,
        /** 引擎帧序/端点/头端 (0=p0,1=p1,-1=未知), 流星雨视频用。 */
        @JvmField val frame: Int = -1,
        @JvmField val p0x: Float = 0f,
        @JvmField val p0y: Float = 0f,
        @JvmField val p1x: Float = 0f,
        @JvmField val p1y: Float = 0f,
        @JvmField val head: Int = -1,
        @JvmField val headRatio: Float = 1f
    )

    class Result {
        @JvmField var trailPatch: String? = null
        /** 星轨生长视频数据文件 (增长帧号/首帧底图) 与帧数; 无则 null/0。 */
        @JvmField var growthFile: String? = null
        @JvmField var growthBaseFile: String? = null
        @JvmField var growthFrames: Int = 0
        @JvmField var trails: List<Trail> = emptyList()
        @JvmField var trailsOff: Set<Int> = emptySet()
        @JvmField var w: Int = 0
        @JvmField var h: Int = 0
        @JvmField var summary: String = ""
        @JvmField var checkpointIdentity: String? = null
        @JvmField var argbFile: String? = null
        @JvmField var lin16R: String? = null
        @JvmField var lin16G: String? = null
        @JvmField var lin16B: String? = null
        @JvmField var lin32R: String? = null
        @JvmField var lin32G: String? = null
        @JvmField var lin32B: String? = null
        @JvmField var disp16R: String? = null
        @JvmField var disp16G: String? = null
        @JvmField var disp16B: String? = null
        @JvmField var floatR: String? = null
        @JvmField var floatG: String? = null
        @JvmField var floatB: String? = null
        @JvmField var linearPipeline: Boolean = false
        @JvmField var validFrames: Int = 0
        @JvmField var skippedFrames: Int = 0
        /** 被跳过帧的人话原因, 每行一条; 无跳过时为空。 */
        @JvmField var skippedReasons: String = ""
        /** 断点续算因文件系统问题不可用时的原因 (任务本身照常完成); 正常为空。 */
        @JvmField var checkpointUnavailable: String = ""
        @JvmField var selfcheckJson: String? = null
        @JvmField var jobStartMs: Long = 0L
        @JvmField val tempFiles: MutableList<File> = ArrayList()

        fun deleteTempFiles() {
            for (f in tempFiles) f.delete()
            tempFiles.clear()
        }
    }
}
