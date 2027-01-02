package com.muse.starfieldstacker

import java.io.File

/**
 * VM 硬接线纯逻辑 (副本, 未合并; 实验默认关):
 * Options 变体 (首趟 AI 关 / 二趟文件键开)、成品
 * argb 读回、provider 文件生成。StackViewModel 三
 * 分支统一经 stackWithAi 调 AiTwoPassOrchestrator;
 * 双关不进本文件任何路径, 单趟逐字节同锚。
 */
object AiVmWire {

    /** 全字段浅拷贝 (Options 为 @JvmField 可变类)。 */
    fun cloneOptions(src: NativeEngine.Options): NativeEngine.Options {
        val dst = NativeEngine.Options()
        for (f in NativeEngine.Options::class.java.fields) {
            // 跳过 static/final (Compose 编译器 $stable 等合成字段 set 抛 IllegalAccess)
            if (java.lang.reflect.Modifier.isStatic(f.modifiers) ||
                java.lang.reflect.Modifier.isFinal(f.modifiers)) continue
            f.set(dst, f.get(src))
        }
        return dst
    }

    /** 首趟: AI 双关、文件键空, 其余同参。 */
    fun pass1Options(src: NativeEngine.Options): NativeEngine.Options =
        cloneOptions(src).apply {
            aiDenoise = false
            starShrinkNox = false
            starShrinkS1Exceed = false
            s1ExceedProvider = ""
            aiDenoiseDenoisedFile = ""
            starShrinkStarlessFile = ""
            aiDenoiseSigmaRaw = 0f
            aiDenoiseSigma = 0f
            aiDenoiseSigmaCapHit = false
        }

    /** 二趟: 开关同用户、文件/sigma 下发、provider
     *  reason 清空 (已就绪, 引擎 reason 以实际为准)。 */
    fun pass2Options(
        src: NativeEngine.Options,
        files: AiTwoPassOrchestrator.ProviderFiles
    ): NativeEngine.Options = cloneOptions(src).apply {
        starShrinkStarlessFile = files.starlessFile
        s1ExceedProvider = files.provider
        aiDenoiseDenoisedFile = files.denoisedFile
        aiDenoiseSigmaRaw = files.sigmaRaw
        aiDenoiseSigma = files.sigmaUsed
        aiDenoiseSigmaCapHit = files.capHit
        if (aiDenoise) aiDenoiseProviderReason = ""
        if (starShrinkNox) starShrinkProviderReason = ""
    }

    /**
     * 回退清单修正: 阻断/provider 失败/二趟失败回首趟时,
     * 首趟 spec/result 的 AI requested 恒 0, 清单若原样展示
     * 会把用户已开开关报成 requested=0 无 reason (真机五臂
     * 现象)。按用户开关改写对应条目 requested=1/effective=0
     * + 编排 reason; 未开开关条目不动。纯逻辑可单测。
     */
    fun amendFallbackChecklist(
        checklist: List<EffectiveChecklist.Entry>,
        denoiseOn: Boolean, shrinkOn: Boolean, reason: String,
        s1On: Boolean = false
    ): List<EffectiveChecklist.Entry> = checklist.map { e ->
        when {
            e.feature == "ai_denoise" && denoiseOn ->
                e.copy(requested = "1", effective = "0",
                    reason = reason.ifEmpty { "no_model" })
            e.feature == "star_shrink_nox" && shrinkOn ->
                e.copy(requested = "1", effective = "0",
                    reason = reason.ifEmpty { "no_model_pack" })
            e.feature == "star_shrink_s1exceed" && s1On ->
                e.copy(requested = "1", effective = "0",
                    reason = reason.ifEmpty { "no_model_pack" })
            else -> e
        }
    }

    /** 回退 diag 明示行 (summary 尾部恒写, 与清单同口径)。 */
    fun fallbackDiagLines(
        denoiseOn: Boolean, shrinkOn: Boolean, reason: String,
        errorStage: String = "", errorClass: String = "",
        errorMessage: String = "", s1On: Boolean = false
    ): String = buildString {
        if (denoiseOn) append(
            "ai_denoise_requested=1\nai_denoise_effective=0\n" +
                "ai_denoise_reason=${reason.ifEmpty { "no_model" }}\n")
        if (shrinkOn) append(
            "star_shrink_requested=1\nstar_shrink_effective=0\n" +
                "star_shrink_reason=${reason.ifEmpty { "no_model_pack" }}\n")
        if (s1On) append(
            "s1exceed_requested=1\ns1exceed_effective=0\n" +
                "s1exceed_reason=${reason.ifEmpty { "no_model_pack" }}\n" +
                "s1exceed_diag=provider=ncnn_full25_fp16 changed=0.000% " +
                "changed_def=luma299_587_114_gt1dn_per_pixel " +
                "any_changed=0.000% r_changed=0.000% g_changed=0.000% " +
                "b_changed=0.000% rgb_signed_mean_dn=0.000/0.000/0.000 " +
                "channel_def=any_rgb_gt1dn_per_pixel_total\n")
        append(AiTwoPassOrchestrator.errorDiagLines(
            errorStage, errorClass, errorMessage))
    }

    /**
     * 回退修正块: 首趟 NativeEngine.stack 已把 req0 清单写进
     * DiagDump 落盘与 summary 首段, amend 只改内存清单不够
     * (真机 UI true diag0 根因)。本块明示 supersede 首趟
     * 清单, 含三件套行/b64/文本, 供 diag 追加与 summary 前置。
     */
    fun fallbackCorrectionBlock(
        amended: List<EffectiveChecklist.Entry>,
        denoiseOn: Boolean, shrinkOn: Boolean, reason: String,
        errorStage: String = "", errorClass: String = "",
        errorMessage: String = "", s1On: Boolean = false
    ): String = buildString {
        append("ai_fallback_correction=1\n")
        append("supersedes=pass1_checklist\n")
        append(fallbackDiagLines(denoiseOn, shrinkOn, reason,
            errorStage, errorClass, errorMessage, s1On))
        append(EffectiveChecklist.diagLines(amended))
        append("effective_checklist_b64=")
        append(java.util.Base64.getEncoder().encodeToString(
            EffectiveChecklist.renderJson(amended)
                .toByteArray(Charsets.UTF_8)))
        append("\n")
        append(EffectiveChecklist.renderText(amended))
    }

    /** summary 前置修正清单 (首段原 req0 清单保留但被 supersede)。 */
    fun amendFallbackSummary(
        summary: String,
        amended: List<EffectiveChecklist.Entry>,
        denoiseOn: Boolean, shrinkOn: Boolean, reason: String,
        errorStage: String = "", errorClass: String = "",
        errorMessage: String = "", s1On: Boolean = false
    ): String = "[AI回退修正清单 supersedes 首趟清单]\n" +
        fallbackCorrectionBlock(amended, denoiseOn, shrinkOn, reason,
            errorStage, errorClass, errorMessage, s1On) +
        "\n" + summary

    /**
     * provider 流式 (OOM 修复): 首趟成品 argb 文件 mmap
     * 堆外 -> nox tile 直写 starless 文件 -> denoiseOn
     * 时行带累积直写 denoised 文件。整帧堆 FloatArray
     * 零分配 (旧 readArgbRgb+noxStarless+denoiseStarless
     * 多份 290MB 级数组为真机 OOM 根因, 已移除 App
     * 路径)。缩星单开 denoisedFile 空、sigma 0 明示。
     */
    fun providerFiles(
        runtime: AiChainProvider.AiInferenceRuntime,
        argbFile: File, w: Int, h: Int, dir: File,
        denoiseOn: Boolean
    ): AiTwoPassOrchestrator.ProviderFiles {
        val t0 = System.nanoTime()
        val starless = File(dir, "ai_starless.argb")
        val nox = AiStreamProvider.noxToFile(argbFile, starless, w, h, runtime)
        val provider = null as String? // AI二期 ORT已砍
            ?: runtime.name
        if (!denoiseOn) {
            return AiTwoPassOrchestrator.ProviderFiles(
                starless.absolutePath, "", 0f, 0f, false,
                nox.tiles, (System.nanoTime() - t0) / 1_000_000,
                provider = provider)
        }
        val denoised = File(dir, "ai_denoised.argb")
        val den = AiStreamProvider.denoiseToFile(
            starless, denoised, w, h, runtime)
        return AiTwoPassOrchestrator.ProviderFiles(
            starless.absolutePath, denoised.absolutePath,
            den.stats.sigmaRaw, den.stats.sigma,
            den.stats.sigmaCapHit, nox.tiles + den.tiles,
            (System.nanoTime() - t0) / 1_000_000,
            provider = null as String? // AI二期 ORT已砍
                ?: runtime.name)
    }
}
