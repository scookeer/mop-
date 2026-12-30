package com.muse.starfieldstacker

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class CrashLogTest {
    private val start = "[12-30 23:00:29] ===== 会话开始 v72.3.5 ====="
    private val mark = "[12-30 23:00:30] MARK 启动"
    private val end = "[12-30 23:05:00] ===== 会话正常结束 ====="
    private val ack = "[12-30 23:07:14] ===== 未正常结束日志已展示确认 ====="

    @Test fun incompleteWithoutAckPops() {
        assertTrue(CrashLog.incompleteFromLines(listOf(start, mark)))
    }

    @Test fun ackAfterStartSuppressesRepeat() {
        // 旧会话被杀 -> 冷启动展示并写确认 (确认在新会话开始之前)
        // -> 下次冷启动同一旧日志不再弹。
        assertFalse(CrashLog.incompleteFromLines(listOf(start, mark, ack)))
        // 确认后新会话正常结束, 也不弹。
        assertFalse(CrashLog.incompleteFromLines(
            listOf(start, mark, ack, start, mark, end)))
    }

    @Test fun newIncompleteAfterAckPopsAgain() {
        // 确认只豁免被展示的那一会话; 其后新会话再被杀仍弹一次。
        assertTrue(CrashLog.incompleteFromLines(
            listOf(start, mark, ack, start, mark)))
    }

    @Test fun normalEndAndNoMarkDoNotPop() {
        assertFalse(CrashLog.incompleteFromLines(listOf(start, mark, end)))
        assertFalse(CrashLog.incompleteFromLines(listOf(start)))
        assertFalse(CrashLog.incompleteFromLines(emptyList()))
    }
}
