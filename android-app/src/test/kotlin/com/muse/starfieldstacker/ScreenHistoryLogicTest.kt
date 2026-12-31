package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** 筛片历史填充: 同键近3次聚合/趟分数 keep 中位数/无历史明示/序列化。 */
class ScreenHistoryLogicTest {

    private fun entry(key: String, ts: Long, score: Double, sample: Int) =
        ScreenHistoryLogic.Entry(key, ts, score, sample)

    @Test
    fun keyDistinguishesTone() {
        assertEquals("wf1", ScreenHistoryLogic.keyFor(1, false))
        assertEquals("wf1_tone", ScreenHistoryLogic.keyFor(1, true))
        assertEquals("wf0", ScreenHistoryLogic.keyFor(0, false))
    }

    @Test
    fun runScoreKeepMedianIgnoresBadFrames() {
        // keep total 0.90/0.96/0.99 中位数 0.96; exclude 0.40 不拖低基线
        val run = ScreenHistoryLogic.runScore(
            "0:0.90,1,1,1,1,1,1;1:0.99,1,1,1,1,1,1;" +
                "2:0.96,1,1,1,1,1,1;3:0.40,1,1,1,1,1,1",
            "0:keep;1:keep;2:keep;3:exclude"
        )!!
        assertEquals(0.96, run.first, 1e-9)
        assertEquals(3, run.second)
    }

    @Test
    fun runScoreFallsBackAllFramesAndNullWhenEmpty() {
        val run = ScreenHistoryLogic.runScore(
            "0:0.80,1,1,1,1,1,1;1:0.60,1,1,1,1,1,1",
            "0:downweight;1:exclude"
        )!!
        assertEquals(0.70, run.first, 1e-9)
        assertEquals(2, run.second)
        assertNull(ScreenHistoryLogic.runScore("", ""))
        assertNull(ScreenHistoryLogic.runScore(null, null))
        assertNull(ScreenHistoryLogic.runScore("0:0,1,1,1,1,1,1", "0:keep"))
    }

    @Test
    fun aggregateLastThreeSameKeyOnly() {
        val now = 1_000_000_000L
        val entries = listOf(
            entry("wf1_tone", now - 60_000, 0.80, 10), // 第4新, 不计
            entry("wf1_tone", now - 3_000, 0.90, 12),
            entry("wf1_tone", now - 2_000, 0.96, 12),
            entry("wf1_tone", now - 4_000, 0.99, 9),
            entry("wf0", now - 1_000, 0.50, 100), // 异键不计
            entry("wf1", now - 1_000, 0.50, 100) // tone 不同不计
        )
        val fill = ScreenHistoryLogic.aggregate(entries, "wf1_tone", now)
        assertTrue(fill.hasHistory)
        assertEquals(3, fill.runs)
        assertEquals(0.96, fill.score, 1e-9) // 0.90/0.96/0.99 中位数
        assertEquals(33, fill.sample) // 12+12+9
        assertEquals(2L, fill.ageSec) // 最近一趟 2 秒前
    }

    @Test
    fun aggregateNoHistoryExplicit() {
        val fill = ScreenHistoryLogic.aggregate(
            listOf(entry("wf0", 1000, 0.9, 10)), "wf1_tone", 2000)
        assertFalse(fill.hasHistory)
        assertEquals(0.0, fill.score, 0.0)
        assertEquals(0, fill.sample)
        assertEquals(-1L, fill.ageSec)
        assertEquals(0, fill.runs)
    }

    @Test
    fun aggregateSkipsFutureAndBad() {
        val now = 10_000L
        val fill = ScreenHistoryLogic.aggregate(
            listOf(
                entry("wf0", now + 5_000, 0.99, 10), // 未来不计
                entry("wf0", now - 1_000, Double.NaN, 10),
                entry("wf0", now - 2_000, 0.88, 7)
            ), "wf0", now)
        assertEquals(1, fill.runs)
        assertEquals(0.88, fill.score, 1e-9)
        assertEquals(7, fill.sample)
        assertEquals(2L, fill.ageSec)
    }

    @Test
    fun serializeParseRoundTripAndBadLinesSkipped() {
        val entries = listOf(
            entry("wf1_tone", 3000, 0.96, 12),
            entry("wf0", 2000, 0.90, 10)
        )
        val raw = ScreenHistoryLogic.serialize(entries) +
            "\ngarbage\nwf0|bad|0.9|3\nwf0|1000|-1|3\n"
        assertEquals(entries, ScreenHistoryLogic.parse(raw))
        assertTrue(ScreenHistoryLogic.parse("").isEmpty())
        assertTrue(ScreenHistoryLogic.parse(null).isEmpty())
    }

    @Test
    fun appendTruncatesToMaxEntriesNewestFirst() {
        var entries = emptyList<ScreenHistoryLogic.Entry>()
        for (i in 1..25) {
            entries = ScreenHistoryLogic.append(
                entries, entry("wf0", i * 1000L, 0.9, 10))
        }
        assertEquals(ScreenHistoryLogic.MAX_ENTRIES, entries.size)
        assertEquals(25_000L, entries.first().timestampMs)
        assertEquals(6_000L, entries.last().timestampMs)
    }
}
