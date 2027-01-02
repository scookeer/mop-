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
        // 失败明示: 最近一趟 rc/阶段/result 状态/最后进度 (diag 恒写用)。
        private val lastFailureLocal = ThreadLocal<String?>()

        @JvmStatic
        fun lastFailureDiag(): String? = lastFailureLocal.get()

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
            lastFailureLocal.remove()
            var stage = "load"
            var lastProgress: String? = null
            val loadErr = ensureLoaded()
            if (loadErr != null) {
                lastFailureLocal.set(EngineFailureDiag.format(null, stage, "missing", null, null, false))
                throw IOException(loadErr)
            }
            stage = "workdir"
            if (!workDir.exists() && !workDir.mkdirs()) {
                lastFailureLocal.set(EngineFailureDiag.format(null, stage, "missing", null, null, false))
                throw IOException("无法创建工作目录")
            }

            val id = jobSeq.incrementAndGet()
            lastResultTextLocal.remove()
            val spec = File(workDir, "job$id.spec")
            val result = File(workDir, "job$id.result")
            try {
                // 先删除同名旧结果，避免误解析上次进程留下的文件。
                result.delete()
                stage = "spec_write"
                Files.write(spec.toPath(), specBody.toByteArray(StandardCharsets.UTF_8))

                var jobName = specBody
                val nl = jobName.indexOf('\n')
                if (nl > 0) jobName = jobName.substring(0, nl)
                CrashLog.mark("native runJob 调用前 $jobName")
                val jobStartMs = System.currentTimeMillis()
                stage = "jni_call"
                val wrappedCb = if (cb == null) null else object : ProgressCallback {
                    override fun onProgress(done: Int, total: Int, text: String): Boolean {
                        lastProgress = "[$done/$total] $text"
                        return cb.onProgress(done, total, text)
                    }
                }
                val rc = try {
                    runJob(spec.absolutePath, result.absolutePath, wrappedCb)
                } catch (t: Throwable) {
                    lastFailureLocal.set(
                        EngineFailureDiag.format(null, stage, "missing", lastProgress, t.toString(), false)
                    )
                    throw IOException("原生引擎调用失败：$t。请把手机型号与这段提示反馈给开发者。")
                }
                CrashLog.mark("native runJob 返回 rc=$rc $jobName")
                stage = "result_parse"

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

                val resultState = when {
                    staleResult -> "stale"
                    !result.exists() -> "missing"
                    kv.isEmpty() -> "empty"
                    else -> "present"
                }
                if (staleResult) {
                    lastFailureLocal.set(
                        EngineFailureDiag.format(rc, "result_stale", resultState, lastProgress,
                            decodeB64(kv["engine_stderr_tail_b64"]),
                            kv["engine_stderr_truncated"] == "1")
                    )
                    throw IOException("引擎结果文件已过期（疑似上一趟残留），已按失败处理，请重试。")
                }
                if (kv["ok"] != "1") {
                    lastFailureLocal.set(
                        EngineFailureDiag.format(rc, stage, resultState, lastProgress,
                            decodeB64(kv["engine_stderr_tail_b64"]),
                            kv["engine_stderr_truncated"] == "1")
                    )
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
                // 静默防线: comet 三键恒写 0/1 (半径恒写数值), 关不靠缺席
                sb.append("comet_auto=").append(if (o.cometAuto) 1 else 0).append('\n')
                sb.append("comet_radius=").append(o.cometRadius).append('\n')
                sb.append("comet_adaptive=").append(if (o.cometAdaptive) 1 else 0).append('\n')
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
            // 流星加强恒写 0/1/2 钉死 (防连跑残留): 关=0 引擎跳过加强,
            // 成片与未加强逐字节一致; diag 回 requested/effective/增益分布。
            sb.append("meteor_enhance=").append(o.meteorEnhance.coerceIn(0, 2)).append('\n')
            sb.append("meteor_enhance_requested=").append(o.meteorEnhanceRequested.coerceIn(0, 2)).append('\n')
            sb.append("purity=").append(if (o.purity) 1 else 0).append('\n')
            sb.append("enhance=").append(o.enhanceMode).append('\n')
            sb.append("mw=").append(o.mwEnhance).append('\n')
            sb.append("sky_flatten=").append(if (o.skyFlatten) 1 else 0).append('\n')
            sb.append("export_float=").append(if (o.exportFloat) 1 else 0).append('\n')
            sb.append("export_fits32=").append(if (o.exportFits32) 1 else 0).append('\n')
            // dark_subtract 恒写 0/1 (残留审计第1项): 与 tone_deepsky/
            // reject_winsor/calib_cfa/bias_subtract 同族, 关时写 0 钉死,
            // 防同进程上一趟 env/默认值残留串扰。
            sb.append("dark_subtract=").append(if (o.darkSubtract) 1 else 0).append('\n')
            // tone_deepsky 在 Rust 侧经环境变量 SF_TONE_DEEPSKY 生效
            // (进程内残留): 关时也必须显式写 0 钉死, 只写 1 会让
            // 上一趟纯天空的深空调性串到后续地景/关开关的趟次,
            // 强行停止应用才恢复。与 ground_denoise 等同口径恒写 0/1。
            sb.append("tone_deepsky=").append(if (o.toneDeepsky) 1 else 0).append('\n')
            // 深空档意图恒写: Policy 非纯天空模式清零时 diag 对账
            // requested/effective/reason=mode_not_deepsky, 不静默清零无原因。
            sb.append("tone_deepsky_requested=").append(if (o.toneDeepskyRequested) 1 else 0).append('\n')
            // reject_winsor 同理恒写 0/1: Rust 侧经 SF_REJECT_MODE
            // 环境变量生效, 关时写 0 钉死防同进程上一趟残留。
            sb.append("reject_winsor=").append(if (o.rejectWinsor) 1 else 0).append('\n')
            // 背景提取恒写钉死 (默认关 0), 防 env/残留静默生效或不生效
            sb.append("bg_extract=").append(if (o.bgExtract) 1 else 0).append('\n')
            // 缩星候选恒写钉死 (默认关 0); starless 文件未下发时
            // 引擎 effective=0 reason=no_starless 明示
            sb.append("star_shrink_nox=").append(if (o.starShrinkNox) 1 else 0).append('\n')
            sb.append("star_shrink_s1exceed=").append(if (o.starShrinkS1Exceed) 1 else 0).append('\n')
            if (o.starShrinkS1Exceed && o.s1ExceedProvider.isNotEmpty())
                sb.append("s1exceed_provider=").append(o.s1ExceedProvider).append('\n')
            // AI降噪恒写钉死 (默认关 0); 开时 provider reason 明示
            // (无包/阻断 = no_model 等, 引擎 effective=0 不静默替代)
            sb.append("ai_denoise=").append(if (o.aiDenoise) 1 else 0).append('\n')
            if (o.aiDenoise) {
                sb.append("ai_denoise_provider_reason=").append(o.aiDenoiseProviderReason).append('\n')
                // 聚合域主臂 global_scalar (逐通道仅敏感性对照)
                sb.append("ai_denoise_aggregation=global_scalar\n")
                // 门控 diag: sigma_raw/used/cap_hit/alpha (provider
                // 推理后下发; 未推理时 raw=0 明示缺失不猜测)
                sb.append("ai_denoise_sigma_raw=").append(o.aiDenoiseSigmaRaw).append('\n')
                sb.append("ai_denoise_sigma=").append(o.aiDenoiseSigma).append('\n')
                sb.append("ai_denoise_sigma_cap_hit=").append(if (o.aiDenoiseSigmaCapHit) 1 else 0).append('\n')
                sb.append("ai_denoise_alpha=1.0\n")
                // provider denoised starless 文件下发 (编排落地后
                // 填; 空 = 未下发, 引擎 reason=no_model 明示)
                if (o.aiDenoiseDenoisedFile.isNotEmpty())
                    sb.append("ai_denoise_denoised_file=")
                        .append(o.aiDenoiseDenoisedFile).append('\n')
            }
            if (o.starShrinkNox) {
                // 可选包 diag 透传: 包未就绪/运行时未落地时
                // 引擎 reason=no_model_pack 等明示, 像素不动
                sb.append("star_shrink_provider_reason=").append(o.starShrinkProviderReason).append('\n')
                sb.append("star_shrink_pack_version=").append(o.starShrinkPackVersion).append('\n')
                sb.append("star_shrink_model_sha256=").append(o.starShrinkModelSha256).append('\n')
            }
            // provider starless 文件下发 (降噪单开亦需分离底图,
            // 故独立于缩星开关写; 空 = 未下发不写键, 引擎
            // reason=no_starless 明示)
            if ((o.starShrinkNox || o.aiDenoise || o.starShrinkS1Exceed) &&
                o.starShrinkStarlessFile.isNotEmpty())
                sb.append("star_shrink_starless_file=")
                    .append(o.starShrinkStarlessFile).append('\n')
            // calib_cfa 恒写 0/1 (默认开有帧触发; 0=legacy/无帧跳过)
            sb.append("calib_cfa=").append(if (o.calibCfa) 1 else 0).append('\n')
            // 界面意图恒写: calib_cfa 已被无帧门控, 对账 requested 用意图键
            sb.append("calib_cfa_requested=").append(if (o.calibCfaRequested) 1 else 0).append('\n')
            // bias_subtract 恒写 0/1 (引擎默认开; 关时写 0 钉死,
            // 防同进程上一趟残留口径混淆)
            sb.append("bias_subtract=").append(if (o.biasSubtract) 1 else 0).append('\n')
            // drizzle 恒写 (关写 0): 引擎 spec 显式值压 env 残留
            sb.append("drizzle_scale=").append(if (o.drizzleScale > 1f) o.drizzleScale else 0f).append('\n')
            sb.append("drizzle_requested_scale=").append(o.drizzleRequestedScale).append('\n')
            sb.append("drizzle_pixfrac=").append(o.drizzlePixfrac.coerceIn(0.3f, 1f)).append('\n')
            // SPCC 请求状态必须进 spec/diag: requested 与 effective
            // 分开记录, 未启用带原因码, 不再静默无痕。
            // SPCC requested/effective 意图恒写 0/1, 关也明示
            sb.append("spcc_requested=").append(if (o.spccRequested || o.spcc) 1 else 0).append('\n')
            sb.append("spcc=").append(
                if (o.spcc && o.spccCatalogFile.isNotEmpty() && File(o.spccCatalogFile).isFile &&
                    o.spccHintRaDeg.isFinite() && o.spccHintDecDeg.isFinite()) 1 else 0
            ).append('\n')
            if (o.spccRequested || o.spcc) {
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
            // interp_cubic 旧键不再由 App 下发 (批8清残留): 无 UI 入口的
            // 旧快照值不得覆盖分模式默认核; 引擎 spec 旧键兼容保留主机 A/B。
            sb.append("chroma_nr=").append(o.chromaNr.coerceIn(0, 3)).append('\n')
            // 静默防线: 只开时写的开关改恒写 0/1 (norm_bg 除外:
            // 引擎默认恒开, 写 0 会改像素破锚; 关时保持缺席,
            // 对账层明示 engine_default_always_on 不静默)
            sb.append("q_reject=").append(if (o.qualityReject) 1 else 0).append('\n')
            sb.append("q_weight=").append(if (o.qualityWeight) 1 else 0).append('\n')
            // 筛片 screen/screen_apply 恒写 0/1 (防连跑残留): 默认只评分
            // 标记 (screen=1) 不自动降权/排除 (screen_apply=0), 用户在
            // 结果页点一键排除后下一趟才置 screen_apply=1 应用标记。
            // 三个名单非空才写; 下发前规范化, 参考帧 0 与受保护帧
            // 即使误填进排除名单也不下发 (ScreenLogic 防线)。
            sb.append("screen=").append(if (o.screen) 1 else 0).append('\n')
            sb.append("screen_apply=").append(if (o.screenApply) 1 else 0).append('\n')
            // history 基线恒写 (默认 0=无基线): 防连跑/旧 spec 残留
            // 静默启用 history 臂; diag 三元组对账。
            sb.append("screen_history_score=")
                .append(String.format(java.util.Locale.US, "%.4f", o.screenHistoryScore))
                .append('\n')
            val screenExcludeIdx = ScreenLogic.normalizedExcludeList(o.screenExclude, o.screenProtect)
            if (screenExcludeIdx.isNotEmpty()) {
                sb.append("screen_exclude=").append(screenExcludeIdx.joinToString(",")).append('\n')
            }
            val screenUndoIdx = ScreenLogic.normalizedIndexList(o.screenUndo)
            if (screenUndoIdx.isNotEmpty()) {
                sb.append("screen_undo=").append(screenUndoIdx.joinToString(",")).append('\n')
            }
            val screenProtectIdx = ScreenLogic.normalizedIndexList(o.screenProtect)
            if (screenProtectIdx.isNotEmpty()) {
                sb.append("screen_protect=").append(screenProtectIdx.joinToString(",")).append('\n')
            }
            if (o.normalizeBg) sb.append("norm_bg=1\n")
            sb.append("exposure_match=").append(if (o.exposureMatch) 1 else 0).append('\n')
            sb.append("hdr=").append(if (o.hdrBracket) 1 else 0).append('\n')
            sb.append("partial_mode=").append(o.partialMode.coerceIn(0, 2)).append('\n')
            if (o.partialMode > 0) {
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
            sb.append("fast=").append(if (o.fastMode) 1 else 0).append('\n')
            sb.append("trail_fade=").append(o.trailFade.coerceIn(0, 3)).append('\n')
            // 星轨生长数据恒写 0/1 (防连跑残留): 星轨模式开, 其余关
            sb.append("trail_growth=").append(if (o.trailGrowth) 1 else 0).append('\n')
            sb.append("trail_gap_fill=").append(o.trailGapFill.coerceIn(0, 3)).append('\n')
            sb.append("clip_chroma_guard=").append(if (o.clipChromaGuard) 1 else 0).append('\n')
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
                DiagDump.writeStackDiag(specBody, frames, o.displayNames, lastResultText(), e.message ?: e.toString(), lastFailureDiag())
                throw e
            }
            // 静默防线对账: 单一 Kotlin 判定层组装清单, 同步进
            // diag (三件套行 + effective_checklist_b64) 与 summary 首段
            val specMap = LinkedHashMap<String, String>()
            for (line in specBody.lineSequence()) {
                val eq = line.indexOf('=')
                if (eq > 0 && !line.startsWith("frame=") && !line.startsWith("calib_") ||
                    eq > 0 && line.startsWith("calib_cfa")) {
                    specMap[line.substring(0, eq)] = line.substring(eq + 1)
                }
            }
            val checklist = EffectiveChecklist.build(specMap, kv)
            val checklistDiag = "\n===== 生效对账 =====\n" +
                EffectiveChecklist.diagLines(checklist) +
                "effective_checklist_b64=" +
                encodeB64(EffectiveChecklist.renderJson(checklist)) + "\n" +
                EffectiveChecklist.renderText(checklist)
            DiagDump.writeStackDiag(specBody, frames, o.displayNames,
                (lastResultText() ?: "") + checklistDiag, null)

            val r = Result()
            r.jobStartMs = jobStartMs
            r.w = parseInt(kv["w"])
            r.h = parseInt(kv["h"])
            r.checklist = checklist
            r.summary = DiagDump.withVersionHeader(
                EffectiveChecklist.renderText(checklist) + (decodeB64(kv["summary_b64"]) ?: ""),
                kv["engine_crate_version"])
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
            // 筛片 diag 原文透传 + 解析后逐帧结论 (旧引擎无键时为空,
            // 结果页据此不展示筛片区块, 不假装有标记)。
            r.frameScoreRaw = kv["frame_score"] ?: ""
            r.frameActionRaw = kv["frame_action"] ?: ""
            r.excludeReasonRaw = kv["exclude_reason"] ?: ""
            r.scoreBaselineRaw = kv["score_baseline"] ?: ""
            r.screenCountsRaw = kv["screen_counts"] ?: ""
            r.screenUndoRaw = kv["screen_undo"] ?: ""
            r.screenFrames = ScreenLogic.parse(
                r.frameScoreRaw, r.frameActionRaw, r.excludeReasonRaw
            )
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
            workDir: File, inputs: List<String>, outPrefix: File, cb: ProgressCallback?,
            maxDim: Int = 4096
        ): Map<String, String> {
            // inputs 逐项即选图顺序: "raw:<路径>" / "argb:<宽>,<高>,<路径>",
            // RAW/JPG 混排不打乱相邻重叠关系; pano_max_dim 恒写明示档位。
            val spec = StringBuilder("job=pano\n")
            spec.append("pano_max_dim=").append(maxDim).append('\n')
            for (input in inputs) {
                spec.append("pano_input=").append(input).append('\n')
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
        ): Map<String, String> {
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
            return runJobSpec(workDir, spec, null)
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
        /** 流星加强: 0关(默认)/1仅弱档/2全档, 只作用可信轨迹。 */
        @JvmField var meteorEnhance: Int = 0
        @JvmField var meteorEnhanceRequested: Int = 0
        @JvmField var purity: Boolean = true
        @JvmField var enhanceMode: Int = ENHANCE_NATURAL
        @JvmField var mwEnhance: Int = MW_STANDARD
        @JvmField var skyFlatten: Boolean = true
        @JvmField var exportFloat: Boolean = false
        /** 32 位浮点线性快照 (FITS32 导出); 默认关。 */
        @JvmField var exportFits32: Boolean = false
        /** 深空主暗场全量相减 (需暗场/偏置帧); 默认关 = 旧语义只修坏点。 */
        @JvmField var darkSubtract: Boolean = false
        /** 深空档用户意图 (参数页/预设值); Policy 清零时 diag 明示 reason。 */
        @JvmField var toneDeepskyRequested: Boolean = false
        /** 深空调性档 (弱星云拉伸); Options 默认关, 纯天空模式由 Policy 默认开。 */
        @JvmField var toneDeepsky: Boolean = false
        /** Winsorized 离群拒绝 (高级选项, 默认关=legacy 保锚)。 */
        @JvmField var rejectWinsor: Boolean = false
        @JvmField var bgExtract: Boolean = false
        /** 缩星候选 R5+中心窗+f0.60 (默认关; 二趟编排下发 starless, 无包/失败 effective=0 明示)。 */
        @JvmField var starShrinkNox: Boolean = false
        /** S1超峰实验档 (默认关; ncnn full25 starless 二趟供给,
         *  无资产/失败 eff0 明示 reason, 像素不动)。 */
        @JvmField var starShrinkS1Exceed: Boolean = false
        /** S1 starless provider 串 (二趟 provider 填, diag 透传)。 */
        @JvmField var s1ExceedProvider: String = ""
        /** 可选包 provider diag (NoxPack 状态; 开关关时不写不查包)。 */
        @JvmField var starShrinkProviderReason: String = ""
        @JvmField var starShrinkPackVersion: String = ""
        @JvmField var starShrinkModelSha256: String = ""
        /** AI降噪候选 (默认关, 与缩星独立; 双开A序降噪只施starless)。 */
        @JvmField var aiDenoise: Boolean = false
        /** 降噪 provider diag (无包/阻断时 reason 明示)。 */
        @JvmField var aiDenoiseProviderReason: String = ""
        /** 门控 sigma diag (钳 0.06; provider 推理后填, 默认 0=未推理)。 */
        @JvmField var aiDenoiseSigmaRaw: Float = 0f
        @JvmField var aiDenoiseSigma: Float = 0f
        @JvmField var aiDenoiseSigmaCapHit: Boolean = false
        /** provider denoised starless argb 文件 (空=未下发)。 */
        @JvmField var aiDenoiseDenoisedFile: String = ""
        /** provider starless argb 文件 (降噪单开/双开共用底图)。 */
        @JvmField var starShrinkStarlessFile: String = ""
        /** CFA 拜耳域校准 (界面默认开, MainActivity 有帧才置 true)。 */
        @JvmField var calibCfa: Boolean = false
        /** 界面 CFA 意图 (无帧门控前); 对账 requested 用, spec 恒写。 */
        @JvmField var calibCfaRequested: Boolean = false
        /** 主偏置相减 (默认开; 关=偏置只扣平场/坏点不减亮场)。 */
        @JvmField var biasSubtract: Boolean = true
        /** 深空 drizzle 倍数 (0=关, 1.5/2.0) 与 pixfrac; 仅纯天空模式由 Policy 放行。 */
        @JvmField var drizzleScale: Float = 0f
        @JvmField var drizzleRequestedScale: Float = 0f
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
        /** 彩噪：色度收缩档位 0=标准(现行基线) 1/2/3=渐强（仅 RAW 线性管线）。 */
        @JvmField var chromaNr: Int = 0
        /** 帧质量：自动剔除云遮/失焦/抖动帧（仅 RAW 线性管线）。 */
        @JvmField var qualityReject: Boolean = false
        /** 帧质量：按锐度×星点覆盖加权（仅 RAW 线性管线）。 */
        @JvmField var qualityWeight: Boolean = false
        /** 逐帧天空背景归一化（仅 RAW 线性管线）。 */
        @JvmField var normalizeBg: Boolean = false
        /** 筛片评分开关 (spec screen, 默认开): 只评分标记, 不删帧。 */
        @JvmField var screen: Boolean = true
        /** 应用筛片降权/排除 (spec screen_apply, 默认关不自动删; 一键排除后下一趟开)。 */
        @JvmField var screenApply: Boolean = false
        /** 一键排除名单 (spec screen_exclude, 引擎帧序 idx; 参考帧 0/受保护帧不下发)。 */
        @JvmField var screenExclude: List<Int> = emptyList()
        /** 撤销排除名单 (spec screen_undo, 引擎帧序 idx)。 */
        @JvmField var screenUndo: List<Int> = emptyList()
        /** 流星帧免疫名单 (spec screen_protect, 引擎帧序 idx)。 */
        @JvmField var screenProtect: List<Int> = emptyList()
        /** 筛片 history 基线分 (spec screen_history_score, 默认 0 无基线)。 */
        @JvmField var screenHistoryScore: Float = 0f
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
        /** 彗星蒙版半径 px; 恒 0 = 自动 (引擎短边 5%), UI 无入口不可调。 */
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
        /** 静默防线对账清单 (判定层组装, UI 只渲染)。 */
        @JvmField var checklist: List<EffectiveChecklist.Entry> = emptyList()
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
        /** 筛片 diag 原文 (frame_score/frame_action/exclude_reason/score_baseline/screen_counts/screen_undo); 旧引擎无键时为空串。 */
        @JvmField var frameScoreRaw: String = ""
        @JvmField var frameActionRaw: String = ""
        @JvmField var excludeReasonRaw: String = ""
        @JvmField var scoreBaselineRaw: String = ""
        @JvmField var screenCountsRaw: String = ""
        /** diag screen_undo 原文 (与 spec 同名键方向相反: 此为引擎回报名单)。 */
        @JvmField var screenUndoRaw: String = ""
        /** 解析后的逐帧筛片结论 (ScreenLogic.parse); 无筛片数据时为空表。 */
        @JvmField var screenFrames: List<FrameScreenInfo> = emptyList()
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
