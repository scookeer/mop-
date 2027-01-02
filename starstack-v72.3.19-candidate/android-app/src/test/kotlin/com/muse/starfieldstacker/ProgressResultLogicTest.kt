package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** v70 第③期: 阶段映射/ETA/帧计数/摘要解析/历史卡片口径 (纯函数)。 */
class ProgressResultLogicTest {

    @Test
    fun stageMappingCoversEnginePrefixes() {
        assertEquals(0, ProgressStages.stageIndexOf("正在检测第 3 / 40 张星点… · 已用 0:12"))
        assertEquals(0, ProgressStages.stageIndexOf("正在渲染第 2 张 RAW…"))
        assertEquals(0, ProgressStages.stageIndexOf("正在处理暗场 (10 张)…"))
        assertEquals(1, ProgressStages.stageIndexOf("正在对齐星点… 已对齐 5/40 · 正在处理IMG_1"))
        assertEquals(2, ProgressStages.stageIndexOf("正在累加线性帧…"))
        assertEquals(2, ProgressStages.stageIndexOf("正在做 sigma 截断第二遍…"))
        assertEquals(2, ProgressStages.stageIndexOf("正在融合流星…"))
        assertEquals(3, ProgressStages.stageIndexOf("正在合成冻结地面…"))
        assertEquals(3, ProgressStages.stageIndexOf("正在做选区时序中值…"))
        assertEquals(4, ProgressStages.stageIndexOf("正在去除光污染梯度…"))
        assertEquals(4, ProgressStages.stageIndexOf("正在拉平背景…"))
        assertEquals(4, ProgressStages.stageIndexOf("正在做最终调色…"))
        assertEquals(4, ProgressStages.stageIndexOf("正在做质量自检…"))
        // 彗星双栈带标签前缀
        assertEquals(1, ProgressStages.stageIndexOf("[彗星栈] 正在对齐星点…"))
        // 准备段/未知文案映射不到, 不假装推进
        assertEquals(-1, ProgressStages.stageIndexOf("开始处理…"))
        assertEquals(-1, ProgressStages.stageIndexOf(""))
    }

    @Test
    fun stageStatusesHonestAboutUnvisited() {
        // 运行中: 到过检测/对齐, 当前累积, 地面/后期等待中
        assertEquals(
            listOf(
                StageStatus.DONE, StageStatus.DONE, StageStatus.CURRENT,
                StageStatus.WAITING, StageStatus.WAITING
            ),
            ProgressStages.statuses(setOf(0, 1, 2), current = 2, terminal = null)
        )
        // 纯天空成功但地面合成从未触发: 明示本次未进行, 不假装已完成
        assertEquals(
            listOf(
                StageStatus.DONE, StageStatus.DONE, StageStatus.DONE,
                StageStatus.NOT_RUN, StageStatus.DONE
            ),
            ProgressStages.statuses(setOf(0, 1, 2, 4), current = 4, terminal = true)
        )
        // 失败中断在对齐
        assertEquals(
            StageStatus.INTERRUPTED,
            ProgressStages.statuses(setOf(0, 1), current = 1, terminal = false)[1]
        )
    }

    @Test
    fun frameCounterParsing() {
        assertEquals(3 to 40, ProgressStages.frameCounterOf("正在检测第 3 / 40 张星点… · 已用 0:12"))
        assertEquals(5 to 40, ProgressStages.frameCounterOf("正在对齐星点… 已对齐 5/40"))
        assertNull(ProgressStages.frameCounterOf("正在累加线性帧…"))
        assertNull(ProgressStages.frameCounterOf("正在检测第 50 / 40 张星点…"))
    }

    @Test
    fun etaNeedsEnoughDataAndGivesInterval() {
        assertNull(ProgressStages.etaText(5, 0.5f))   // 已用太短
        assertNull(ProgressStages.etaText(60, 0.02f)) // 进度太低
        assertNull(ProgressStages.etaText(60, 1.0f))
        val eta = ProgressStages.etaText(120, 0.5f)
        assertTrue(eta!!.contains("预计还需"))
        assertTrue(eta.contains("粗估"))
        assertEquals("2:05", ProgressStages.formatDuration(125))
        assertEquals("1:02:05", ProgressStages.formatDuration(3725))
    }

    @Test
    fun summaryFactsParsing() {
        val summary = """
            模式: 线性天空堆栈 + 地面冻结
            线性堆栈: 40 张 · 6000×4000
            成功对齐 38 张, 跳过 2 张
            对齐中位残差: 0.49 px
            耗时: 解码 10.0s｜检测 20.0s｜总计 169.4s
        """.trimIndent()
        val facts = SummaryFactsParser.parse(summary)
        assertEquals(38, facts.validFrames)
        assertEquals(40, facts.totalFrames)
        assertEquals(2, facts.skippedFrames)
        assertEquals(0.49, facts.residualPx!!, 0.001)
        assertEquals("6000×4000", facts.outputSize)
        assertEquals(169.4, facts.totalSeconds!!, 0.001)
        assertEquals("38 / 40 张（跳过 2 张）", SummaryFactsParser.validFramesText(facts))
        assertEquals("中位 0.49 px", SummaryFactsParser.residualText(facts))
        // 解析不到不编造
        val empty = SummaryFactsParser.parse("没有这些字段")
        assertNull(empty.validFrames)
        assertNull(SummaryFactsParser.validFramesText(empty))
        assertNull(SummaryFactsParser.residualText(empty))
    }

    @Test
    fun historyCardFactsOldAndNew() {
        // 新记录: workflowId + tone 档位区分纯天空/深空
        assertEquals("深空堆栈", HistoryCardFacts.modeTitle(1, true, ""))
        assertEquals("纯天空堆栈", HistoryCardFacts.modeTitle(1, false, ""))
        assertEquals("地景堆栈", HistoryCardFacts.modeTitle(0, false, ""))
        assertEquals("彗星双栈", HistoryCardFacts.modeTitle(6, false, ""))
        // 旧记录无模式字段: 回退 summary 模式行, 再无明示未记录
        assertEquals(
            "线性天空堆栈 + 地面冻结",
            HistoryCardFacts.modeTitle(-1, false, "模式: 线性天空堆栈 + 地面冻结\n")
        )
        assertEquals("模式未记录（旧记录）", HistoryCardFacts.modeTitle(-1, false, ""))
        assertEquals(
            "38 / 40 张（跳过 2 张）",
            HistoryCardFacts.countText("线性堆栈: 40 张 · 6000×4000\n成功对齐 38 张, 跳过 2 张")
        )
        assertNull(HistoryCardFacts.residualText("无残差"))
    }

    @Test
    fun panoSummaryAndHistoryFacts() {
        val summary = "全景拼接: 5 张 → 12000×3200 (已裁掉黑边)\n" +
            "估计焦距: 2850 px\n" +
            "第 1 张 ↔ 第 2 张: 匹配 132 颗星, 误差 0.8 px\n" +
            "第 2 张 ↔ 第 3 张: 匹配 98 颗星, 误差 1.1 px\n"
        val facts = PanoSummaryParser.parse(summary)
        assertEquals(5, facts.frames)
        assertEquals("12000×3200", facts.outputSize)
        assertTrue(facts.cropped)
        assertEquals(2850.0, facts.focalPx!!, 0.001)
        assertEquals(2, facts.linkCount)
        // 历史卡: 全景模式名/张数/焦距, 不把焦距冒充残差
        assertEquals("全景拼接", HistoryCardFacts.modeTitle(4, false, summary))
        assertEquals("5 张拼接", HistoryCardFacts.countText(summary))
        assertEquals("估计焦距 2850 px", HistoryCardFacts.detailText(summary))
        assertNull(HistoryCardFacts.residualText(summary))
        // 堆栈细节行带残差标签; 解析不到不编造
        assertEquals("残差 中位 0.49 px",
            HistoryCardFacts.detailText("对齐中位残差: 0.49 px"))
        assertNull(HistoryCardFacts.detailText("无字段"))
        assertNull(PanoSummaryParser.parse("无字段").frames)
    }
}
