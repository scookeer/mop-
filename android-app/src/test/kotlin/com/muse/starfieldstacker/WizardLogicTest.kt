package com.muse.starfieldstacker

import org.junit.Assert.*
import org.junit.Test

/** v70 第②期向导逻辑: 入口映射不重编号、纯天空/深空档位、最近使用、选图合并、体检芯片。 */
class WizardLogicTest {

    @Test fun entryWorkflowIdsAreNotRenumbered() {
        assertEquals(0, StackModeEntry.LANDSCAPE.workflowId)
        assertEquals(1, StackModeEntry.SKY.workflowId)
        assertEquals(1, StackModeEntry.DEEPSKY.workflowId) // 深空与纯天空同 workflowId
        assertEquals(2, StackModeEntry.TRAILS.workflowId)
        assertEquals(3, StackModeEntry.METEOR.workflowId)
        assertEquals(4, StackModeEntry.PANORAMA.workflowId)
        assertEquals(6, StackModeEntry.COMET.workflowId)
        assertEquals(7, StackModeEntry.TIMELAPSE.workflowId)
        assertEquals(StackModeEntry.Group.TRAIL, StackModeEntry.TIMELAPSE.group)
        // 窄带 5 无入口
        assertTrue(StackModeEntry.entries.none { it.workflowId == 5 })
    }

    @Test fun skyAndDeepskyDifferOnlyByToneDeepskyTier() {
        val base = StarStackParameterState(mode = 0)
        val sky = StackModeEntry.applyTo(StackModeEntry.SKY, base)
        val deep = StackModeEntry.applyTo(StackModeEntry.DEEPSKY, base)
        assertEquals(1, sky.mode)
        assertEquals(1, deep.mode)
        assertEquals(false, sky.options["tone_deepsky"])
        assertEquals(true, deep.options["tone_deepsky"])
        // 除 tone_deepsky 外参数逐项不变, 不静默清其它设置
        assertEquals(
            sky.options - "tone_deepsky", deep.options - "tone_deepsky")
        assertEquals(sky.choices, deep.choices)
        // 入口反查随档位变
        assertEquals(StackModeEntry.SKY, StackModeEntry.fromParameterState(sky))
        assertEquals(StackModeEntry.DEEPSKY, StackModeEntry.fromParameterState(deep))
        // 引擎有效档位: 深空 toneDeepsky 生效, 纯天空不生效 (Policy 原语义)
        assertTrue(PhotographyWorkflowPolicy.resolve(deep).toneDeepsky)
        assertFalse(PhotographyWorkflowPolicy.resolve(sky).toneDeepsky)
    }

    @Test fun defaultStateIsDeepskyEntryAsBefore() {
        // ①期默认 mode=0 地景; 切到纯天空默认 tone_deepsky=true 即深空档 (旧默认行为)
        val skyDefault = StarStackParameterState(mode = 1)
        assertEquals(StackModeEntry.DEEPSKY, StackModeEntry.fromParameterState(skyDefault))
        assertEquals(StackModeEntry.LANDSCAPE,
            StackModeEntry.fromParameterState(StarStackParameterState()))
    }

    @Test fun applyEntryKeepsOtherParamsAndForcesMeteor() {
        val base = StarStackParameterState(mode = 0)
            .withBoolean("spcc", true).withChoice("drizzle", 2)
        val meteor = StackModeEntry.applyTo(StackModeEntry.METEOR, base)
        assertEquals(3, meteor.mode)
        assertEquals(true, meteor.options["meteor"])
        assertEquals(true, meteor.options["spcc"]) // 不静默清, Policy 按模式门控
        // v70 第④期全景并入骨架: 写 mode=4, 其余参数原样保留不静默清
        val pano = StackModeEntry.applyTo(StackModeEntry.PANORAMA, base)
        assertEquals(4, pano.mode)
        assertEquals(base.options, pano.options)
        assertEquals(base.choices, pano.choices)
        assertEquals(StackModeEntry.PANORAMA, StackModeEntry.fromParameterState(pano))
        // 进阶延时入口: 写 mode=7, 其余参数原样保留不静默清
        val tl = StackModeEntry.applyTo(StackModeEntry.TIMELAPSE, base)
        assertEquals(7, tl.mode)
        assertEquals(base.options, tl.options)
        assertEquals(base.choices, tl.choices)
        assertEquals(StackModeEntry.TIMELAPSE, StackModeEntry.fromParameterState(tl))
    }

    @Test fun recentEntriesDedupeCapAndDropUnknown() {
        var recent = emptyList<String>()
        recent = RecentModeEntries.updated(recent, "landscape")
        recent = RecentModeEntries.updated(recent, "deepsky")
        recent = RecentModeEntries.updated(recent, "landscape")
        assertEquals(listOf("landscape", "deepsky"), recent)
        recent = RecentModeEntries.updated(recent, "trails")
        recent = RecentModeEntries.updated(recent, "meteor")
        recent = RecentModeEntries.updated(recent, "comet")
        assertEquals(listOf("comet", "meteor", "trails", "landscape"), recent)
        assertEquals(listOf("sky", "comet"),
            RecentModeEntries.decode("sky, bogus, comet, sky"))
        assertEquals(emptyList<String>(), RecentModeEntries.decode(null))
        assertEquals("sky,comet", RecentModeEntries.encode(listOf("sky", "comet")))
    }

    @Test fun appendDedupesAndKeepsOrder() {
        val r = SelectionMerge.append(listOf("a", "b"), listOf("b", "c", "c", "d"))
        assertEquals(listOf("a", "b", "c", "d"), r.merged)
        assertEquals(2, r.added)
        assertEquals(2, r.skippedDuplicates)
        val none = SelectionMerge.append(listOf("a"), listOf("a"))
        assertEquals(0, none.added)
        assertEquals(listOf("a"), none.merged)
    }

    @Test fun batchAccumulateBeyondPickerLimit() {
        // 分批累积突破单次 100 张: 100 + 100 + 11, 跨批重复去重
        var cur = (0 until 100).map { "u$it" }
        cur = SelectionMerge.append(cur, (90 until 190).map { "u$it" }).merged
        assertEquals(190, cur.size)
        val r = SelectionMerge.append(cur, (190 until 201).map { "u$it" })
        assertEquals(201, r.merged.size)
        assertEquals(11, r.added)
    }

    @Test fun mixedGroupRejectedAcrossBatches() {
        assertEquals(null, SelectionMerge.mixedGroupError(listOf("a.tif", "b.TIFF")))
        assertEquals(null, SelectionMerge.mixedGroupError(listOf("a.fit", "b.fits")))
        assertEquals(null, SelectionMerge.mixedGroupError(listOf("a.dng", "b.jpg")))
        assertTrue(SelectionMerge.mixedGroupError(listOf("a.tif", "b.jpg")) != null)
        assertTrue(SelectionMerge.mixedGroupError(listOf("a.fit", "b.tif")) != null)
        assertTrue(SelectionMerge.mixedGroupError(listOf("a.jpg", "b.fits")) != null)
    }

    @Test fun formatFilterJpgDngMixedFolder() {
        // JPG+DNG 混拍目录样本: 只选 DNG / 只选 JPG / RAW 含 DNG
        val names = listOf(
            "IMG_001.jpg", "IMG_001.dng", "IMG_002.JPG", "IMG_002.DNG",
            "IMG_003.arw", "notes.txt", "IMG_004.tif", ".nomedia")
        val dng = PhotoFormatFilter.filterFolder(names, 2)
        assertEquals(listOf("IMG_001.dng", "IMG_002.DNG"), dng.kept)
        assertEquals(2, dng.skippedNonPhoto)
        assertEquals(4, dng.filteredOut)
        val jpg = PhotoFormatFilter.filterFolder(names, 1)
        assertEquals(listOf("IMG_001.jpg", "IMG_002.JPG"), jpg.kept)
        val raw = PhotoFormatFilter.filterFolder(names, 3)
        assertEquals(listOf("IMG_001.dng", "IMG_002.DNG", "IMG_003.arw"), raw.kept)
        val all = PhotoFormatFilter.filterFolder(names, 0)
        assertEquals(6, all.kept.size)
        assertEquals(0, all.filteredOut)
        assertTrue(PhotoFormatFilter.matches("a.fits", 5))
        assertTrue(!PhotoFormatFilter.matches("a.dng", 1))
    }

    @Test fun removeAtSingleAndOutOfRange() {
        assertEquals(listOf("a", "c"), SelectionMerge.removeAt(listOf("a", "b", "c"), 1))
        assertEquals(listOf("a"), SelectionMerge.removeAt(listOf("a"), 5))
        assertEquals(listOf("a"), SelectionMerge.removeAt(listOf("a"), -1))
    }

    @Test fun chipsWarnOnFewPhotosMixedSizesBadGapsAndTightCache() {
        val chips = PreflightChips.build(PreflightStats(
            count = 3, totalBytes = 30L * 1024 * 1024, knownSizeCount = 3,
            needBytes = 900L * 1024 * 1024, freeBytes = 800L * 1024 * 1024,
            estMinutes = 0.4,
            dimensions = listOf(4032 to 3024, 4032 to 3024, 1920 to 1080),
            spanMinutes = 2.0, medianGapSeconds = 10.0, badGapCount = 1, missingTimeCount = 1
        ))
        val byLabel = chips.associateBy { it.label }
        assertTrue(byLabel.getValue("张数").warning)
        assertTrue(byLabel.getValue("混组").warning)
        assertTrue(byLabel.getValue("间隔偏长").warning)
        assertTrue(byLabel.getValue("无拍摄时间").warning)
        assertTrue(byLabel.getValue("缓存").warning)
        assertFalse(byLabel.getValue("间隔").warning)
        assertTrue(byLabel.getValue("预计耗时").value.contains("约 1 分钟"))
    }

    @Test fun chipsPortraitLandscapeMixIsNotWarningAndUniformSizeShown() {
        val mixed = PreflightChips.build(PreflightStats(
            count = 10, dimensions = listOf(4032 to 3024, 3024 to 4032)))
        val mix = mixed.first { it.label == "混组" }
        assertFalse(mix.warning)
        assertTrue(mix.value.contains("横竖混组"))
        val uniform = PreflightChips.build(PreflightStats(
            count = 10, dimensions = List(10) { 4032 to 3024 },
            totalBytes = 90L * 1024 * 1024, knownSizeCount = 10,
            needBytes = 700L * 1024 * 1024, freeBytes = 20L * 1024 * 1024 * 1024,
            estMinutes = 5.0, spanMinutes = 9.0, medianGapSeconds = 60.0))
        assertTrue(uniform.none { it.warning })
        assertEquals("4032×3024", uniform.first { it.label == "尺寸" }.value)
    }

    @Test fun panoRulesGateAndMaxDimMatchDispatchSemantics() {
        assertFalse(PanoRules.canStart(1))
        assertTrue(PanoRules.canStart(2))
        assertTrue(PanoRules.canStart(12))
        assertFalse(PanoRules.canStart(13))
        assertTrue(PanoRules.startBlockReason(1)!!.contains("至少"))
        assertTrue(PanoRules.startBlockReason(13)!!.contains("最多"))
        assertEquals(null, PanoRules.startBlockReason(6))
        // 单张长边封顶与并入前下发口径一致: >6 张 2048, 否则 4096
        assertEquals(4096, PanoRules.maxDimFor(6))
        assertEquals(2048, PanoRules.maxDimFor(7))
        // 选图追加超上限提醒 (与延时同口径, 未超不提醒)
        assertEquals(null, PanoRules.overLimitNotice(12))
        assertTrue(PanoRules.overLimitNotice(13)!!.contains("上限 12"))
    }

    @Test fun panoStageMappingFromExistingProgressText() {
        assertEquals(PanoStage.READ.ordinal, PanoStages.stageIndexOf("正在读取第 2 / 5 张…"))
        assertEquals(PanoStage.READ.ordinal, PanoStages.stageIndexOf("正在渲染第 1 张 RAW…"))
        assertEquals(PanoStage.DETECT.ordinal, PanoStages.stageIndexOf("正在检测星点…"))
        assertEquals(PanoStage.MATCH.ordinal, PanoStages.stageIndexOf("正在匹配重叠区域…"))
        assertEquals(PanoStage.BLEND.ordinal, PanoStages.stageIndexOf("正在拼接融合…"))
        assertEquals(-1, PanoStages.stageIndexOf("拼接完成"))
    }

    @Test fun panoPreflightChipsUsePanoCaliber() {
        val stats = PreflightStats(
            count = 3, totalBytes = 30_000_000, knownSizeCount = 3,
            needBytes = 900_000_000, freeBytes = 100_000_000, estMinutes = 9.0,
            dimensions = listOf(6000 to 4000, 6000 to 4000, 6000 to 4000),
            spanMinutes = 5.0, medianGapSeconds = 60.0, badGapCount = 1,
            missingTimeCount = 1
        )
        val pano = PreflightChips.build(stats, panorama = true)
        // 3 张全景合法不警告; 间隔/缓存/预计耗时是堆栈口径不出现
        assertFalse(pano.first { it.label == "张数" }.warning)
        assertTrue(pano.none { it.label in setOf("间隔", "间隔偏长", "无拍摄时间", "缓存", "预计耗时") })
        val tooMany = PreflightChips.build(stats.copy(count = 13), panorama = true)
        assertTrue(tooMany.first { it.label == "张数" }.warning)
        assertTrue(tooMany.first { it.label == "张数" }.value.contains("需 2～12"))
        // 堆栈口径不变: 3 张仍警告 (<4 纯净降噪截断平均无法执行)
        assertTrue(PreflightChips.build(stats).first { it.label == "张数" }.warning)
    }

    @Test fun selectionSpaceEstimateScalesWithCount() {
        // 200 张 3000x2000: argb 缓存 200*24MB=4.8GB 量级, 不得固定 600MB
        val dims = List(200) { 3000 to 2000 }
        val est = SelectionSpaceEstimate.estimateBytes(dims, 200, 3000)
        assertTrue("est=$est", est > 4_000_000_000L)
        // 封顶: 6000x4000 按长边 3000 缩到 3000x2000
        assertEquals(3000L * 2000 * 4, SelectionSpaceEstimate.argbBytes(6000, 4000, 3000))
        // 未知尺寸按已知均值外推; 全未知返回 0 不编造
        val partial = SelectionSpaceEstimate.estimateBytes(listOf(3000 to 2000), 10, 3000)
        assertTrue(partial > 10L * 3000 * 2000 * 4)
        assertEquals(0L, SelectionSpaceEstimate.estimateBytes(emptyList(), 10, 3000))
    }

    @Test fun modeStartRulesSixModesEmptySingleBoundaries() {
        // 深空/地景/星轨: 空选与单帧拦截, 2 张放行, 三元组对账
        for (e in listOf(StackModeEntry.DEEPSKY, StackModeEntry.LANDSCAPE,
                StackModeEntry.TRAILS)) {
            for (n in listOf(0, 1)) {
                val d = ModeStartRules.decision(e, n)
                assertFalse(d.canStart)
                assertEquals(e.id, d.requested)
                assertEquals("", d.effective)
                assertEquals("insufficient_frames", d.reason)
                assertTrue(d.message!!.contains("至少需要 2 张"))
            }
            val ok = ModeStartRules.decision(e, 2)
            assertTrue(ok.canStart)
            assertEquals(e.id, ok.effective)
            assertEquals("", ok.reason)
        }
        // 彗星至少 3 张: 2 张此前界面放行引擎才失败
        val comet2 = ModeStartRules.decision(StackModeEntry.COMET, 2)
        assertFalse(comet2.canStart)
        assertEquals("insufficient_frames", comet2.reason)
        assertTrue(comet2.message!!.contains("至少需要 3 张"))
        assertTrue(ModeStartRules.decision(StackModeEntry.COMET, 3).canStart)
        // 全景 0/1/13 拦截 reason 区分, 2/12 放行
        assertEquals("insufficient_frames",
            ModeStartRules.decision(StackModeEntry.PANORAMA, 0).reason)
        assertEquals("insufficient_frames",
            ModeStartRules.decision(StackModeEntry.PANORAMA, 1).reason)
        assertEquals("too_many_frames",
            ModeStartRules.decision(StackModeEntry.PANORAMA, 13).reason)
        assertTrue(ModeStartRules.decision(StackModeEntry.PANORAMA, 12).canStart)
        // 延时 0/1/3 拦截, 601 超限, 抽帧后不足单独 reason
        assertEquals("insufficient_frames",
            ModeStartRules.decision(StackModeEntry.TIMELAPSE, 1).reason)
        assertEquals("too_many_frames",
            ModeStartRules.decision(StackModeEntry.TIMELAPSE, 601).reason)
        assertEquals("stride_output_too_few", ModeStartRules.decision(
            StackModeEntry.TIMELAPSE, 4, TimelapseParams(stride = 5)).reason)
        assertTrue(ModeStartRules.decision(StackModeEntry.TIMELAPSE, 4).canStart)
        // diag 行三元组恒写
        assertTrue(comet2.diagLine(2).contains(
            "mode_start_requested=comet mode_start_effective= " +
                "mode_start_reason=insufficient_frames mode_start_count=2"))
    }
}
