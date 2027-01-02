package com.muse.starfieldstacker

/**
 * AI 二趟编排 (副本, 未合并; 实验默认关):
 * 首趟引擎 AI 关出成品 -> provider (nox 分离 +
 * denoise starless) 写 starless/denoised 文件 ->
 * 二趟同帧同参仅 AI 键/文件键开重跑引擎重合成。
 * 双关只跑首趟, 不查包/不读模型/不探运行时,
 * 逐字节同单趟锚。任一 provider/二趟失败回退
 * 首趟成品, diag reason 明示, 不假装生效; 取消
 * 异常原样上抛, 不吞。纯逻辑, 回调注入可单测;
 * 真机编排接线 (StackViewModel 分支重跑) 待定版。
 */
object AiTwoPassOrchestrator {

    data class ProviderFiles(
        val starlessFile: String,
        val denoisedFile: String,
        val sigmaRaw: Float,
        val sigmaUsed: Float,
        val capHit: Boolean,
        val tiles: Int,
        val wallMs: Long,
        val provider: String = ""
    )

    /** provider 阶段异常: 保留阶段键与原始 cause, diag 入原文。 */
    class StageException(val stage: String, cause: Throwable) :
        RuntimeException(cause.message, cause)

    data class Outcome<T>(
        val result: T,
        val passes: Int,
        val requested: Boolean,
        val providerEffective: Boolean,
        val reason: String,
        val diag: String,
        val errorStage: String = "",
        val errorClass: String = "",
        val errorMessage: String = ""
    )

    /** 错误原文单行化 (diag 键值行不被换行打断, b64 保原文)。 */
    fun errorDiagLines(stage: String, cls: String, msg: String): String {
        if (stage.isEmpty() && cls.isEmpty() && msg.isEmpty()) return ""
        val oneLine = msg.replace('\n', ' ').replace('\r', ' ')
            .take(500)
        val b64 = java.util.Base64.getEncoder().encodeToString(
            msg.toByteArray(Charsets.UTF_8))
        return "ai_error_stage=$stage\n" +
            "ai_error_class=$cls\n" +
            "ai_error_message=$oneLine\n" +
            "ai_error_message_b64=$b64\n"
    }

    /** stagePlan 任一开的阶段 reason 非空即不可进二趟。 */
    fun blockedReason(
        denoiseOn: Boolean, shrinkOn: Boolean,
        plan: AiChainProvider.StagePlan
    ): String = when {
        denoiseOn && plan.denoiseReason.isNotEmpty() ->
            plan.denoiseReason
        shrinkOn && plan.shrinkReason.isNotEmpty() ->
            plan.shrinkReason
        else -> ""
    }

    fun <T> execute(
        denoiseOn: Boolean, shrinkOn: Boolean,
        plan: AiChainProvider.StagePlan,
        isCancelled: () -> Boolean = { false },
        pass1: () -> T,
        provider: (T) -> ProviderFiles,
        pass2: (ProviderFiles) -> T
    ): Outcome<T> {
        val requested = denoiseOn || shrinkOn
        val first = pass1()
        if (!requested) return Outcome(first, 1, false, false,
            "off", "ai_twopass requested=0 effective=0 " +
                "reason=off passes=1")
        val blocked = blockedReason(denoiseOn, shrinkOn, plan)
        if (blocked.isNotEmpty()) return Outcome(first, 1,
            true, false, blocked,
            "ai_twopass requested=1 effective=0 " +
                "reason=$blocked passes=1\n" +
                errorDiagLines("stage_plan", "", blocked),
            errorStage = "stage_plan", errorMessage = blocked)
        val files = try {
            provider(first)
        } catch (t: Throwable) {
            if (isCancelled()) throw t
            val cause = (t as? StageException)?.cause ?: t
            val stage = (t as? StageException)?.stage ?: "provider"
            // Error (OOM 等) 同捕: 回退首趟成品, reason
            // 明示 out_of_memory, 原文/类入 diag; 流式
            // provider finally 已 unmap、runtime use 已关
            // session 释放后才构造 diag, 避免二次 OOM。
            val reason = if (cause is OutOfMemoryError)
                "out_of_memory"
            else cause.message?.takeIf {
                it.matches(Regex("[a-z0-9_]+"))
            } ?: "inference_failed"
            val cls = cause.javaClass.name
            val msg = cause.message ?: ""
            return Outcome(first, 1, true, false, reason,
                "ai_twopass requested=1 effective=0 " +
                    "reason=$reason passes=1\n" +
                    errorDiagLines(stage, cls, msg),
                errorStage = stage, errorClass = cls,
                errorMessage = msg)
        }
        if (isCancelled()) throw IllegalStateException("cancelled")
        return try {
            val second = pass2(files)
            Outcome(second, 2, true, true, "",
                "ai_twopass requested=1 effective=1 reason= " +
                    "passes=2 tiles=${files.tiles} " +
                    "provider_wall_ms=${files.wallMs} " +
                    ("sigma_raw=%.6f sigma_used=%.6f cap_hit=%d " +
                    "provider=${files.provider}")
                        .format(files.sigmaRaw, files.sigmaUsed,
                            if (files.capHit) 1 else 0))
        } catch (t: Throwable) {
            if (isCancelled()) throw t
            val cls = t.javaClass.name
            val msg = t.message ?: ""
            Outcome(first, 1, true, false, "second_pass_failed",
                "ai_twopass requested=1 effective=0 " +
                    "reason=second_pass_failed passes=1 " +
                    "tiles=${files.tiles}\n" +
                    errorDiagLines("second_pass", cls, msg),
                errorStage = "second_pass", errorClass = cls,
                errorMessage = msg)
        }
    }
}
