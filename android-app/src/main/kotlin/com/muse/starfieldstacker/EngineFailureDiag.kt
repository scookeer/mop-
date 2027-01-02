package com.muse.starfieldstacker

/**
 * 引擎失败明示块 (纯格式化, 无 Android 依赖, 可单测)。
 *
 * 背景: 引擎为进程内 JNI, 无子进程 stderr 通道; Rust eprintln 只进
 * logcat, diag 此前只有 spec + (可能缺失的) result。rc!=0 且 result
 * 缺失/过期/无 error_b64 时, 失败原因无从对账 (真机 v72.3.20 rc=1
 * 无 result 即此形态)。本块在失败时恒写: rc、阶段、result 状态、
 * 最后进度、引擎 stderr 尾部 (result 键 engine_stderr_tail_b64 有则
 * 解码展示, 无则明示 unavailable_inprocess, 不伪造)。
 */
object EngineFailureDiag {
    const val STDERR_TAIL_MAX_CHARS = 2000

    /**
     * @param rc 引擎返回码; null = 未进入 JNI (加载/spec 写失败等)
     * @param stage 失败阶段: load/workdir/spec_write/jni_call/result_parse/result_stale/ok
     * @param resultState present/missing/stale/empty/unreadable
     * @param lastProgress 最后一条进度文本 (可空)
     * @param stderrTail 引擎 stderr 尾部原文 (可空 = 无通道/未捕获)
     * @param stderrTruncated stderr 是否被截断
     */
    @JvmStatic
    fun format(
        rc: Int?,
        stage: String,
        resultState: String,
        lastProgress: String?,
        stderrTail: String?,
        stderrTruncated: Boolean
    ): String {
        val sb = StringBuilder()
        sb.append("engine_rc=").append(rc?.toString() ?: "none").append('\n')
        sb.append("engine_stage=").append(stage.ifEmpty { "unknown" }).append('\n')
        sb.append("engine_result_state=").append(resultState.ifEmpty { "unknown" }).append('\n')
        sb.append("engine_last_progress=")
            .append((lastProgress ?: "").replace('\n', ' ').take(300)).append('\n')
        if (stderrTail.isNullOrEmpty()) {
            sb.append("engine_stderr_tail=unavailable_inprocess\n")
            sb.append("engine_stderr_truncated=0\n")
        } else {
            val tail = if (stderrTail.length > STDERR_TAIL_MAX_CHARS) {
                stderrTail.takeLast(STDERR_TAIL_MAX_CHARS)
            } else {
                stderrTail
            }
            val truncated = stderrTruncated || stderrTail.length > STDERR_TAIL_MAX_CHARS
            sb.append("engine_stderr_truncated=").append(if (truncated) 1 else 0).append('\n')
            sb.append("engine_stderr_tail_begin\n")
            sb.append(tail)
            if (!tail.endsWith("\n")) sb.append('\n')
            sb.append("engine_stderr_tail_end\n")
        }
        return sb.toString()
    }
}
