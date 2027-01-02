package com.muse.starfieldstacker

import org.junit.Assert.*
import org.junit.Test
import kotlin.math.abs
import kotlin.math.cos
import kotlin.math.sin
import kotlin.random.Random

/** 进阶延时纯逻辑: 增益钳制/时长估算/方向画布/星点匹配/轨迹平滑。 */
class TimelapseLogicTest {

    @Test fun deflickerGainsAreClampedAndSmoothExposureJumps() {
        // 交替曝光跳变 100/130: 去闪烁后帧间差应显著小于校正前
        val luma = DoubleArray(40) { if (it % 2 == 0) 100.0 else 130.0 }
        val gains = Deflicker.gains(luma, enabled = true)
        assertTrue(gains.all { it in Deflicker.GAIN_MIN..Deflicker.GAIN_MAX })
        fun meanAbsDiff(x: DoubleArray): Double =
            (1 until x.size).map { abs(x[it] - x[it - 1]) }.average()
        val before = meanAbsDiff(luma)
        val after = meanAbsDiff(DoubleArray(luma.size) { luma[it] * gains[it] })
        assertTrue("before=$before after=$after", after < before * 0.35)
        // 关时增益恒 1 (开/关可对比口径)
        assertTrue(Deflicker.gains(luma, enabled = false).all { it == 1.0 })
        // 极端跳变也不越钳制
        val extreme = DoubleArray(20) { if (it % 2 == 0) 10.0 else 200.0 }
        assertTrue(Deflicker.gains(extreme, true)
            .all { it in Deflicker.GAIN_MIN..Deflicker.GAIN_MAX })
    }

    @Test fun deflickerDeadZoneLeavesStableSequenceUntouched() {
        // 镇安口径: 原始帧间差 ~0.096 < 死区 0.15, 增益全 1 不注入台阶
        val stable = DoubleArray(111) { 35.0 + 0.05 * ((it * 7) % 3 - 1) }
        val r = Deflicker.solve(stable, stable, enabled = true)
        assertTrue("diffBefore=${r.diffBefore}", r.diffBefore < Deflicker.DEAD_ZONE_DIFF)
        assertFalse(r.applied)
        assertTrue(r.gains.all { it == 1.0 })
        assertEquals(r.diffBefore, r.diffAfter, 1e-9)
    }

    @Test fun deflickerSkyContributionModelCorrectsFinalCanvas() {
        // 地面冻结固定贡献 8 + 天空交替 24/36: 最终画布 32/44 交替,
        // 增益只作用天空层, 模型校正后帧间差应压到接近 0
        val brightness = DoubleArray(60) { if (it % 2 == 0) 32.0 else 44.0 }
        val sky = DoubleArray(60) { if (it % 2 == 0) 24.0 else 36.0 }
        val r = Deflicker.solve(brightness, sky, enabled = true)
        assertTrue(r.applied)
        assertTrue(r.gains.all { it in Deflicker.GAIN_MIN..Deflicker.GAIN_MAX })
        assertTrue(
            "before=${r.diffBefore} after=${r.diffAfter}",
            r.diffAfter < r.diffBefore * 0.1
        )
    }

    @Test fun durationEstimateAndDangerWarnings() {
        val params = TimelapseParams(fps = 24, stride = 1)
        assertEquals(111, TimelapseRules.outputCount(111, 1))
        assertEquals(56, TimelapseRules.outputCount(111, 2))
        assertEquals(111 / 24.0, TimelapseRules.durationSeconds(111, params), 1e-9)
        // 时长 <1s 红警
        val short = TimelapseRules.warnings(10, TimelapseParams(fps = 30, stride = 1))
        assertTrue(short.any { it.contains("预计时长") })
        assertTrue(TimelapseRules.warnings(111, params)
            .none { it.contains("预计时长") })
        // 张数门槛与上限明示
        assertNotNull(TimelapseRules.startBlockReason(3, params))
        assertNotNull(TimelapseRules.startBlockReason(601, params))
        assertNull(TimelapseRules.startBlockReason(111, params))
        assertTrue(TimelapseRules.startBlockReason(601, params)!!.contains("600"))
    }

    @Test fun canvasKeepsBaseAspectEvenDimsAndShortCap() {
        // 镇安竖图转正 3072x4096: 1080p 短边封顶 -> 1080x1440
        assertEquals(1080 to 1440, TimelapseRules.canvasSize(3072, 4096, 1))
        assertEquals(720 to 960, TimelapseRules.canvasSize(3072, 4096, 0))
        assertEquals(1440 to 1920, TimelapseRules.canvasSize(3072, 4096, 2))
        // 横图同口径
        assertEquals(1440 to 1080, TimelapseRules.canvasSize(4096, 3072, 1))
        // 小图不放大, 宽高偶数
        val (w, h) = TimelapseRules.canvasSize(801, 601, 1)
        assertTrue(w <= 801 && h <= 601 && w % 2 == 0 && h % 2 == 0)
    }

    @Test fun fitCoverCropsMixedOrientationToBaseCanvas() {
        // 横帧进竖画布: cover 放大后居中裁切, 缩放尺寸盖满画布
        val fit = TimelapseRules.fitCover(4096, 3072, 1080, 1440)
        assertTrue(fit[0] >= 1080 && fit[1] >= 1440)
        assertTrue(fit[2] <= 0 && fit[3] <= 0)
        assertTrue(TimelapseRules.isCroppedFrame(4096, 3072, 1080, 1440))
        assertFalse(TimelapseRules.isCroppedFrame(3072, 4096, 1080, 1440))
        // 同宽高比不裁切
        val exact = TimelapseRules.fitCover(3072, 4096, 1080, 1440)
        assertEquals(1080, exact[0]); assertEquals(1440, exact[1])
        assertEquals(0, exact[2]); assertEquals(0, exact[3])
    }

    @Test fun paramsFromStateDefaultsAndPersistenceKeys() {
        val defaults = TimelapseRules.paramsFrom(StarStackParameterState(mode = 7))
        assertEquals(24, defaults.fps)
        assertEquals(1, defaults.resTier)
        assertEquals(1, defaults.stride)
        assertTrue(defaults.deflicker && defaults.align && defaults.groundFreeze)
        val custom = StarStackParameterState(mode = 7)
            .withChoice("tl_fps", 0).withChoice("tl_res", 2)
            .withChoice("tl_stride", 3).withBoolean("tl_align", false)
        val params = TimelapseRules.paramsFrom(custom)
        assertEquals(12, params.fps)
        assertEquals(2, params.resTier)
        assertEquals(5, params.stride)
        assertFalse(params.align)
        // 持久化往返: mode=7 与 tl_* 键不丢失 (旧存档缺键回默认开)
        val restored = StarStackParameterState.fromPersistedValues(
            custom.toPersistedValues())
        assertEquals(7, restored.mode)
        assertEquals(params, TimelapseRules.paramsFrom(restored))
        val legacy = StarStackParameterState.fromPersistedValues(
            mapOf("mode_idx" to "0"))
        assertTrue(TimelapseRules.paramsFrom(legacy).align)
    }

    @Test fun starDetectionFindsSyntheticStarsAndRespectsSkyMask() {
        val w = 320
        val h = 240
        val gray = FloatArray(w * h) { 30f }
        val truth = listOf(50 to 40, 150 to 80, 260 to 60, 100 to 160, 220 to 180)
        for ((cx, cy) in truth) {
            for (dy in -2..2) for (dx in -2..2) {
                val d2 = dx * dx + dy * dy
                gray[(cy + dy) * w + cx + dx] += (180 * kotlin.math.exp(-d2 / 2.0)).toFloat()
            }
        }
        val stars = StarDetect.detect(gray, w, h, null)
        assertTrue("stars=${stars.size}", stars.size >= truth.size)
        for ((cx, cy) in truth) {
            assertTrue(stars.any { abs(it.x - cx) < 1.5 && abs(it.y - cy) < 1.5 })
        }
        // 天空蒙版只留上半: 下半星点被排除 (地面灯光口径)
        val mask = FloatArray(w * h) { if (it / w < h / 2) 1f else 0f }
        val skyStars = StarDetect.detect(gray, w, h, mask)
        assertTrue(skyStars.all { it.y < h / 2 })
        assertTrue(skyStars.size >= 3)
    }

    @Test fun triangleMatchingRecoversSimilarityTransform() {
        val random = Random(42)
        val ref = (0 until 80).map {
            StarPoint(
                20.0 + random.nextDouble() * 440.0,
                20.0 + random.nextDouble() * 600.0,
                1000.0 - it * 5.0
            )
        }
        // 真值变换 frame->ref: 旋转 2 度 + 平移 (15,-9), 刚体尺度=1
        // (同机位同焦距口径; 尺度自由度已禁, 见 rigidFitFixesScale)
        val theta = Math.toRadians(2.0)
        val truth = Similarity(cos(theta), sin(theta), 15.0, -9.0)
        val inv = truth.inverse()
        val frame = ref.map { s ->
            StarPoint(inv.applyX(s.x, s.y), inv.applyY(s.x, s.y), s.flux)
        }.filter { it.x in 5.0..475.0 && it.y in 5.0..635.0 }
        val match = StarAlign.match(ref, frame, 480, 640)
        assertNotNull(match)
        match!!
        assertTrue("inliers=${match.inliers}", match.inliers >= 30)
        assertTrue(match.residualMedianPx < 0.5)
        assertEquals(15.0, match.transform.tx, 1.0)
        assertEquals(-9.0, match.transform.ty, 1.0)
        assertEquals(2.0, Math.toDegrees(match.transform.theta), 0.2)
        // 无星/太少星明确失败 (返回 null, 不假装对齐)
        assertNull(StarAlign.match(ref, emptyList(), 480, 640))
        assertNull(StarAlign.match(emptyList(), frame, 480, 640))
    }

    @Test fun trajectorySmoothingRemovesJitterKeepsTrend() {
        // 真值轨迹: tx 线性漂移 0->40 (星空自然运动) + 交替抖动 +-2px
        val n = 41
        val raw = (0 until n).map { i ->
            Similarity(1.0, 0.0, i.toDouble() + if (i % 2 == 0) 2.0 else -2.0, 0.0)
        }
        val smoothed = StarAlign.smoothTrajectory(raw, List(n) { true })
        // 平滑轨迹保留趋势 (末端接近 40) 且抖动显著减小
        assertEquals(40.0, smoothed.last().tx, 3.0)
        fun jitter(ts: List<Similarity>): Double =
            (1 until ts.size).map { abs((ts[it].tx - ts[it - 1].tx) - 1.0) }.average()
        assertTrue("raw=${jitter(raw)} smooth=${jitter(smoothed)}",
            jitter(smoothed) < jitter(raw) * 0.4)
        // 校正变换 W=smooth^-1 o raw 近单位 (只去抖动, 不锁死星空)
        val w = StarAlign.correction(raw[20], smoothed[20])
        assertTrue(abs(w.tx) < 3.0 && abs(w.ty) < 1.0)
        // 无效帧插值不崩, 全无效回单位变换
        val withGap = StarAlign.smoothTrajectory(
            raw, List(n) { it !in 18..22 })
        assertEquals(n, withGap.size)
        assertTrue(StarAlign.smoothTrajectory(raw, List(n) { false })
            .all { it == Similarity.IDENTITY })
    }

    @Test fun rigidFitFixesScaleAndTrackingRefines() {
        // 刚体精修: 尺度固定=1 (尺度自由度是抽动根因), 旋转/平移仍恢复
        val random = Random(7)
        val ref = (0 until 80).map {
            StarPoint(
                20.0 + random.nextDouble() * 440.0,
                20.0 + random.nextDouble() * 600.0,
                1000.0 - it * 5.0
            )
        }
        val theta = Math.toRadians(1.5)
        val truth = Similarity(cos(theta), sin(theta), 12.0, -7.0)
        val inv = truth.inverse()
        val frame = ref.map { s ->
            StarPoint(inv.applyX(s.x, s.y), inv.applyY(s.x, s.y), s.flux)
        }
        val match = StarAlign.match(ref, frame, 480, 640)
        assertNotNull(match)
        assertEquals(1.0, match!!.transform.scale, 1e-9)
        assertEquals(1.5, Math.toDegrees(match.transform.theta), 0.05)

        // 固定星表跟踪: 合成灰度图上按预测位置质心跟踪恢复变换
        val w = 480
        val h = 640
        val gray = FloatArray(w * h) { 25f }
        for (s in frame) {
            val cx = s.x.toInt()
            val cy = s.y.toInt()
            if (cx !in 3 until w - 3 || cy !in 3 until h - 3) continue
            for (dy in -2..2) for (dx in -2..2) {
                val d2 = dx * dx + dy * dy
                gray[(cy + dy) * w + cx + dx] +=
                    (170 * kotlin.math.exp(-d2 / 2.0)).toFloat()
            }
        }
        val tracked = StarAlign.trackRefine(gray, w, h, ref, truth)
        assertNotNull(tracked)
        assertTrue("tracked=${tracked!!.inliers}", tracked.inliers >= 30)
        assertEquals(1.0, tracked.transform.scale, 1e-9)
        assertEquals(1.5, Math.toDegrees(tracked.transform.theta), 0.1)
        assertEquals(12.0, tracked.transform.tx, 1.5)
        // 无星图跟踪明确失败
        assertNull(StarAlign.trackRefine(
            FloatArray(w * h) { 25f }, w, h, ref, truth))

        // 校正中值去单帧尖峰: 中间一帧野值被压回邻帧水平
        val corrections = (0 until 9).map { i ->
            if (i == 4) Similarity(1.0, 0.0, 6.0, -5.0)
            else Similarity(1.0, 0.0, 0.2, 0.1)
        }
        val smoothed = StarAlign.smoothCorrections(corrections, w, h)
        assertTrue(abs(smoothed[4].tx) < 1.0 && abs(smoothed[4].ty) < 1.0)
        assertEquals(1.0, smoothed[4].scale, 1e-9)
    }

    @Test fun preflightChipsUseTimelapseCaliber() {
        val stats = PreflightStats(
            count = 3, totalBytes = 30_000_000, knownSizeCount = 3,
            needBytes = 900_000_000, freeBytes = 100_000_000, estMinutes = 9.0,
            dimensions = listOf(3072 to 4096, 3072 to 4096, 3072 to 4096),
            spanMinutes = 5.0, medianGapSeconds = 60.0
        )
        val tl = PreflightChips.build(stats, timelapse = true)
        assertTrue(tl.first { it.label == "张数" }.warning)
        assertTrue(tl.first { it.label == "张数" }.value.contains("4～600"))
        // 缓存/预计耗时是堆栈口径, 延时不显示; 间隔显示 (漏拍跳格)
        assertTrue(tl.none { it.label in setOf("缓存", "预计耗时") })
        assertTrue(tl.any { it.label == "间隔" })
        val ok = PreflightChips.build(stats.copy(count = 111), timelapse = true)
        assertFalse(ok.first { it.label == "张数" }.warning)
    }

    @Test fun diagSummaryCarriesGainCurveAndAlignFacts() {
        val summary = TimelapseDiag.summary(
            params = TimelapseParams(),
            selectedCount = 111, outputFrames = 111,
            canvasW = 1080, canvasH = 1440,
            decodeFailed = 0, croppedFrames = 2,
            alignRequested = true, alignFailed = 1,
            alignResidualMedianPx = 1.2,
            jitterBeforePx = 0.8, correctionChangePx = 0.2,
            groundRequested = true, groundApplied = true,
            groundNote = "地面占比 18.0%，引擎蒙版（AI+DP）",
            gains = doubleArrayOf(1.0, 0.95, 1.05),
            deflickerApplied = true,
            lumaDiffBefore = 3.0, lumaDiffAfter = 0.5,
            fileBytes = 2_000_000, elapsedSeconds = 42.0
        )
        assertTrue(summary.contains("延时摄影: 111 帧"))
        assertTrue(summary.contains("增益曲线: 1.000,0.950,1.050"))
        assertTrue(summary.contains("钳制 0.80–1.25"))
        assertTrue(summary.contains("最终画布视觉亮度"))
        assertTrue(summary.contains("log 均值窗 21"))
        assertTrue(summary.contains("地面冻结: 开"))
        assertTrue(summary.contains("匹配失败以轨迹插值"))
        // 历史卡片口径可解析
        assertEquals("111 帧延时", HistoryCardFacts.countText(summary))
        assertEquals("对齐残差中位 1.20 px", HistoryCardFacts.detailText(summary))
        assertEquals("延时摄影", HistoryCardFacts.modeTitle(7, false, summary))
    }

    @Test
    fun priorCacheHitOnlyForSameKeyWithCachedPrior() {
        // v71 同进程连跑回归: 同序列第二趟必须命中缓存, 不再二次推理
        assertTrue(TimelapseRules.priorCacheHit("uri|1080x1440", "uri|1080x1440", true))
        // 换序列/换画布/无缓存/空键都不得命中 (须重新推理或回退)
        assertTrue(!TimelapseRules.priorCacheHit("uri2|1080x1440", "uri|1080x1440", true))
        assertTrue(!TimelapseRules.priorCacheHit("uri|720x960", "uri|1080x1440", true))
        assertTrue(!TimelapseRules.priorCacheHit("uri|1080x1440", "uri|1080x1440", false))
        assertTrue(!TimelapseRules.priorCacheHit("", "", true))
        assertTrue(!TimelapseRules.priorCacheHit("uri|1080x1440", null, true))
    }

    @Test
    fun clampedChoicesNamedNotSilent() {
        val bad = StarStackParameterState(choices = mapOf(
            "tl_fps" to 9, "tl_res" to -1, "tl_stride" to 2))
        val clamped = TimelapseRules.clampedChoices(bad)
        assertEquals(2, clamped.size)
        assertTrue(clamped[0].contains("tl_fps=9"))
        assertTrue(clamped[1].contains("tl_res=-1"))
        // 生效档与明示一致; 合法档无钳制
        assertEquals(30, TimelapseRules.paramsFrom(bad).fps)
        assertEquals(0, TimelapseRules.paramsFrom(bad).resTier)
        assertTrue(TimelapseRules.clampedChoices(StarStackParameterState()).isEmpty())
    }

    @Test
    fun priorKeyIncludesContentIdentity() {
        // 残留审计: 同 uri 文件被替换 (大小或 mtime 变) 不得误命中
        val base = TimelapseRules.priorKey("uri", 1000L, 123000L, 1080, 1440)
        assertTrue(TimelapseRules.priorCacheHit(base, base, true))
        assertTrue(!TimelapseRules.priorCacheHit(
            TimelapseRules.priorKey("uri", 2000L, 123000L, 1080, 1440), base, true))
        assertTrue(!TimelapseRules.priorCacheHit(
            TimelapseRules.priorKey("uri", 1000L, 456000L, 1080, 1440), base, true))
        assertTrue(!TimelapseRules.priorCacheHit(
            TimelapseRules.priorKey("uri", 1000L, 123000L, 720, 960), base, true))
    }

    @org.junit.Test fun previewDimsCapped() {
        org.junit.Assert.assertEquals(720 to 480,
            TimelapsePreview.dims(6000, 4000))
        org.junit.Assert.assertEquals(640 to 480,
            TimelapsePreview.dims(640, 480))
        org.junit.Assert.assertEquals(1 to 720,
            TimelapsePreview.dims(1, 10000))
    }
}
