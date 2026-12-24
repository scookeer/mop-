package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Test

class RawMemoryBudgetTest {
    @Test
    fun ordinaryRawKeepsAutomaticParallelism() {
        val limit = rawDecodeWorkerLimit(
            4000, 3000,
            8L * 1024L * 1024L * 1024L,
            16L * 1024L * 1024L * 1024L
        )
        assertEquals(0, limit)
    }

    @Test
    fun highResolutionRawReducesDecodeWorkersUnderPressure() {
        val limit = rawDecodeWorkerLimit(
            10000, 10000,
            2L * 1024L * 1024L * 1024L,
            8L * 1024L * 1024L * 1024L
        )
        assertEquals(2, limit)
    }

    @Test
    fun criticalMemoryPressureFallsBackToSingleDecodeWorker() {
        val limit = rawDecodeWorkerLimit(
            10000, 10000,
            512L * 1024L * 1024L,
            8L * 1024L * 1024L * 1024L
        )
        assertEquals(1, limit)
    }

    @Test
    fun sixWorkerBudgetDoesNotFallBackToEightWorkerAutomaticMode() {
        // 65 MP: 预算可容纳约 6 个 worker，但不足以支持 Rust 自动 8 worker。
        val limit = rawDecodeWorkerLimit(
            13000, 5000,
            8L * 1024L * 1024L * 1024L,
            16L * 1024L * 1024L * 1024L
        )
        assertEquals(6, limit)
    }

    @Test
    fun invalidDimensionsDoNotForceAnOverride() {
        assertEquals(0, rawDecodeWorkerLimit(0, 4000, 2L shl 30, 8L shl 30))
    }

    @Test
    fun extremeDimensionsDoNotOverflowWorkerBudget() {
        assertEquals(1, rawDecodeWorkerLimit(
            Int.MAX_VALUE, Int.MAX_VALUE,
            8L * 1024L * 1024L * 1024L,
            16L * 1024L * 1024L * 1024L
        ))
    }
}
