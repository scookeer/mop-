package com.muse.starfieldstacker

import org.junit.Assert.assertTrue
import org.junit.Test

class EngineFailureDiagTest {
    @Test
    fun rc1NoResultExplicit() {
        val s = EngineFailureDiag.format(1, "result_parse", "missing", "堆栈 3/8", null, false)
        assertTrue(s.contains("engine_rc=1"))
        assertTrue(s.contains("engine_stage=result_parse"))
        assertTrue(s.contains("engine_result_state=missing"))
        assertTrue(s.contains("engine_stderr_tail=unavailable_inprocess"))
        assertTrue(s.contains("engine_stderr_truncated=0"))
    }

    @Test
    fun stderrTailTruncatedMarked() {
        val long = "x".repeat(EngineFailureDiag.STDERR_TAIL_MAX_CHARS + 500)
        val s = EngineFailureDiag.format(1, "jni_call", "present", null, long, false)
        assertTrue(s.contains("engine_stderr_truncated=1"))
        assertTrue(s.contains("engine_stderr_tail_begin"))
        assertTrue(s.contains("engine_stderr_tail_end"))
        assertTrue(s.length < EngineFailureDiag.STDERR_TAIL_MAX_CHARS + 500)
    }

    @Test
    fun noJniRcNone() {
        val s = EngineFailureDiag.format(null, "load", "missing", null, "", false)
        assertTrue(s.contains("engine_rc=none"))
        assertTrue(s.contains("engine_stage=load"))
    }
}
