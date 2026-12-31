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
        val wallMs: Long
    )

    data class Outcome<T>(
        val result: T,
        val passes: Int,
        val requested: Boolean,
        val providerEffective: Boolean,
        val reason: String,
        val diag: String
    )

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
                "reason=$blocked passes=1")
        val files = try {
            provider(first)
        } catch (t: Throwable) {
            if (isCancelled()) throw t
            val reason = t.message?.takeIf {
                it.matches(Regex("[a-z0-9_]+"))
            } ?: "inference_failed"
            return Outcome(first, 1, true, false, reason,
                "ai_twopass requested=1 effective=0 " +
                    "reason=$reason passes=1")
        }
        if (isCancelled()) throw IllegalStateException("cancelled")
        return try {
            val second = pass2(files)
            Outcome(second, 2, true, true, "",
                "ai_twopass requested=1 effective=1 reason= " +
                    "passes=2 tiles=${files.tiles} " +
                    "provider_wall_ms=${files.wallMs} " +
                    "sigma_raw=%.6f sigma_used=%.6f cap_hit=%d"
                        .format(files.sigmaRaw, files.sigmaUsed,
                            if (files.capHit) 1 else 0))
        } catch (t: Throwable) {
            if (isCancelled()) throw t
            Outcome(first, 1, true, false, "second_pass_failed",
                "ai_twopass requested=1 effective=0 " +
                    "reason=second_pass_failed passes=1 " +
                    "tiles=${files.tiles}")
        }
    }
}
