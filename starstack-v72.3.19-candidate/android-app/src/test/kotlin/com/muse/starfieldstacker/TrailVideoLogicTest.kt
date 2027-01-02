package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class TrailVideoLogicTest {
    @Test
    fun scheduleClampsTotalAndKeepsOrder() {
        val few = TrailVideoLogic.scheduleMeteors(listOf(40, 3, 17))
        assertTrue(few.totalS >= 15.0)
        assertTrue(few.starts[0] < few.starts[1] && few.starts[1] < few.starts[2])
        val many = TrailVideoLogic.scheduleMeteors((0 until 80).map { it * 3 })
        assertTrue(many.totalS <= 30.0)
        for (i in 1 until many.starts.size) {
            assertTrue(many.starts[i] > many.starts[i - 1])
        }
    }

    @Test
    fun weightDrawsThenDecaysToClean() {
        // 头端像素 (along=1) 在画出完成时最亮, 尾端更早沉积已衰减
        val headAtDraw = TrailVideoLogic.meteorWeight(1.0, 1f, true, 1.32)
        val tailAtDraw = TrailVideoLogic.meteorWeight(1.0, 0f, true, 1.32)
        assertTrue(headAtDraw > tailAtDraw)
        assertEquals(0.0, TrailVideoLogic.meteorWeight(1.0, 1f, true, 1.1), 1e-9)
        val late = TrailVideoLogic.meteorWeight(1.0, 0.5f, true, 4.0)
        assertTrue(late < 0.01)
        // 方向未知: 整条淡入, 不编造方向
        assertTrue(TrailVideoLogic.meteorWeight(1.0, 0f, false, 1.05) <
            TrailVideoLogic.meteorWeight(1.0, 0f, false, 1.12))
    }

    @Test
    fun renderMeteorReturnsToBaseAndKeepsColor() {
        val base = IntArray(100) { 0xFF102030.toInt() }
        val green = 0xFF20FF40.toInt()
        val trail = TrailVideoLogic.TrailPixels(
            frame = 0, craft = false, headKnown = true,
            idx = intArrayOf(55), keep = intArrayOf(green),
            alt = intArrayOf(base[55]), along = floatArrayOf(1f)
        )
        val out = IntArray(100)
        val buf = FloatArray(100)
        TrailVideoLogic.renderMeteorFrame(
            base, listOf(trail), doubleArrayOf(0.0), 0.32, out, buf)
        // 峰值接近源像素真实颜色 (绿通道占优, 非灰度)
        val g = (out[55] shr 8) and 0xFF
        val r = (out[55] shr 16) and 0xFF
        assertTrue(g > r + 100)
        TrailVideoLogic.renderMeteorFrame(
            base, listOf(trail), doubleArrayOf(0.0), 5.0, out, buf)
        assertEquals(base[55], out[55])
    }

    @Test
    fun starTrailMonotonicAndEndsAtFinal() {
        val frames = 111
        val total = TrailVideoLogic.starTrailTotalS(frames)
        assertTrue(total in 15.0..30.0)
        val base = IntArray(4) { 0xFF000000.toInt() }
        val final = IntArray(4) { 0xFFFFFFFF.toInt() }
        val growth = intArrayOf(0, 30, 60, 110)
        val out = IntArray(4)
        var prevLit = -1
        for (step in 0..20) {
            val t = total * step / 20.0
            TrailVideoLogic.renderStarTrailFrame(
                base, final, growth, frames, t, total, out)
            val lit = out.count { it == final[0] }
            assertTrue(lit >= prevLit)
            prevLit = lit
        }
        TrailVideoLogic.renderStarTrailFrame(
            base, final, growth, frames, total, total, out)
        assertTrue(out.contentEquals(final))
    }

    @Test
    fun videoDimsEvenAndCapped() {
        val (w, h) = TrailVideoLogic.videoDims(6000, 4001)
        assertEquals(1920, w)
        assertEquals(0, h % 2)
        val (w2, h2) = TrailVideoLogic.videoDims(1280, 720)
        assertEquals(1280, w2); assertEquals(720, h2)
    }

    @Test
    fun starTrailZeroFramesExplicitNotFakeEffective() {
        // growth_frames=0 (非星轨趟缺省) 不得绕过 <10 门假生效
        val r = NativeEngine.Result()
        r.growthFrames = 0
        try {
            TrailVideoGenerator.generateStarTrailVideo(
                r, java.io.File("/tmp/never.mp4"), { false }) { _, _ -> }
            org.junit.Assert.fail("应明示帧数太少")
        } catch (e: java.io.IOException) {
            assertTrue(e.message!!.contains("至少需要 10 帧"))
        }
    }

    @Test
    fun consecutiveRenderNoStateLeak() {
        // 同一渲染器连跑两次/切换策略: 输出只取决于入参
        val base = IntArray(16) { 0xFF101010.toInt() }
        val trail = TrailVideoLogic.TrailPixels(
            0, false, true, intArrayOf(3),
            intArrayOf(0xFFFFFFFF.toInt()), intArrayOf(base[3]), floatArrayOf(0.5f))
        val out1 = IntArray(16); val out2 = IntArray(16)
        val buf = FloatArray(16)
        TrailVideoLogic.renderMeteorFrame(base, listOf(trail), doubleArrayOf(0.0), 0.2, out1, buf)
        TrailVideoLogic.renderStarTrailFrame(
            base, base, IntArray(16), 10, 20.0, 20.0, out2)
        TrailVideoLogic.renderMeteorFrame(base, listOf(trail), doubleArrayOf(0.0), 0.2, out2, buf)
        assertTrue(out1.contentEquals(out2))
    }
}
