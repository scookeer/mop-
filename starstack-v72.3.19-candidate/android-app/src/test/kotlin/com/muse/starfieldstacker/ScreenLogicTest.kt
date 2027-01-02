package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** 筛片纯逻辑: diag 解析/坏帧标记/一键排除/参考帧与受保护帧免疫/撤销/中文文案。 */
class ScreenLogicTest {

    private fun frame(
        idx: Int,
        action: ScreenAction,
        reason: ExcludeReason = ExcludeReason.NONE
    ): FrameScreenInfo = FrameScreenInfo(
        idx = idx, action = action, reason = reason, reasonCode = reason.code
    )

    @Test
    fun parseMergesScoreActionReasonSortedByIdx() {
        val frames = ScreenLogic.parse(
            frameScoreRaw = "2:42,120,0.8,30,5,1,9;0:90,300,1.5,20,3,0,0;1:55,180,1.1,25,4,2,3",
            frameActionRaw = "0:keep;1:downweight;2:exclude",
            excludeReasonRaw = "0:none;1:defocus;2:cloud"
        )
        assertEquals(listOf(0, 1, 2), frames.map { it.idx })
        val bad = frames[2]
        assertEquals(ScreenAction.EXCLUDE, bad.action)
        assertEquals(ExcludeReason.CLOUD, bad.reason)
        assertEquals("cloud", bad.reasonCode)
        assertTrue(bad.isBad)
        assertTrue(bad.isExclude)
        val score = bad.score!!
        assertEquals(42.0, score.total, 0.001)
        assertEquals(120.0, score.stars, 0.001)
        assertEquals(0.8, score.sharp, 0.001)
        assertEquals(30.0, score.bg, 0.001)
        assertEquals(5.0, score.noise, 0.001)
        assertEquals(1.0, score.trail, 0.001)
        assertEquals(9.0, score.cloud, 0.001)
        assertTrue(frames[0].isReference)
        assertFalse(frames[0].isBad)
        assertTrue(frames[1].isDownweight)
    }

    @Test
    fun parseDiagMapUsesEngineKeyNames() {
        val frames = ScreenLogic.parseDiag(
            mapOf(
                "frame_score" to "1:10,20,0.5,30,5,1,9",
                "frame_action" to "1:exclude",
                "exclude_reason" to "1:noise",
                "score_baseline" to "ignored-here",
                "screen_counts" to "ignored-here"
            )
        )
        assertEquals(1, frames.size)
        assertEquals(ExcludeReason.NOISE, frames[0].reason)
    }

    @Test
    fun parseEmptyAndMalformedEntriesAreSkipped() {
        assertTrue(ScreenLogic.parse(null, null, null).isEmpty())
        assertTrue(ScreenLogic.parse("", "  ", ";").isEmpty())
        // 无冒号/非数字 idx/负 idx 跳过; 空格容忍; 尾分号容忍
        val actions = ScreenLogic.parseFrameActions("x:keep;-1:exclude;2;3:exclude;; 4 : downweight ;")
        assertEquals(mapOf(3 to ScreenAction.EXCLUDE, 4 to ScreenAction.DOWNWEIGHT), actions)
        // 同 idx 重复后者覆盖
        val scores = ScreenLogic.parseFrameScores("1:10,1,1,1,1,1,1;1:20,2,2,2,2,2,2")
        assertEquals(20.0, scores[1]!!.total, 0.001)
    }

    @Test
    fun parseUnknownEnumsAndBadScoreFieldsDoNotFabricate() {
        val frames = ScreenLogic.parse(
            frameScoreRaw = "5:abc,10;7:60,200,1.2,20,3,0,1",
            frameActionRaw = "5:zap;8:exclude",
            excludeReasonRaw = "5:alien"
        )
        // 三键 idx 取并集, 缺键帧动作/原因为 UNKNOWN 不冒充 keep/none
        assertEquals(listOf(5, 7, 8), frames.map { it.idx })
        val unknown = frames[0]
        assertEquals(ScreenAction.UNKNOWN, unknown.action)
        assertEquals(ExcludeReason.UNKNOWN, unknown.reason)
        assertEquals("alien", unknown.reasonCode)
        assertTrue(unknown.score!!.total.isNaN())
        assertEquals(10.0, unknown.score!!.stars, 0.001)
        assertTrue(unknown.score!!.sharp.isNaN())
        assertEquals(ScreenAction.UNKNOWN, frames[1].action)
        assertEquals("", frames[1].reasonCode)
        assertNull(frames[2].score)
        assertEquals("未知原因（alien）", ScreenLogic.reasonLabel("alien"))
        assertEquals("原因未记录", ScreenLogic.reasonLabel(""))
        assertEquals("原因未记录", ScreenLogic.reasonLabel(null))
    }

    @Test
    fun badFramesAreExcludePlusDownweightOnly() {
        val frames = listOf(
            frame(0, ScreenAction.KEEP),
            frame(1, ScreenAction.EXCLUDE, ExcludeReason.CLOUD),
            frame(2, ScreenAction.DOWNWEIGHT, ExcludeReason.DEFOCUS),
            frame(3, ScreenAction.UNKNOWN),
            frame(4, ScreenAction.EXCLUDE, ExcludeReason.NOISE)
        )
        assertEquals(listOf(1, 2, 4), ScreenLogic.badFrames(frames).map { it.idx })
        assertEquals(listOf(2), ScreenLogic.downweightList(frames))
    }

    @Test
    fun oneClickExcludeNeverIncludesReferenceOrProtected() {
        val frames = listOf(
            // 参考帧即使被误标 exclude 也永不入名单
            frame(0, ScreenAction.EXCLUDE, ExcludeReason.MANUAL),
            frame(1, ScreenAction.EXCLUDE, ExcludeReason.CLOUD),
            // reason=protected 免疫, 即使 action=exclude
            frame(2, ScreenAction.EXCLUDE, ExcludeReason.PROTECTED),
            frame(3, ScreenAction.DOWNWEIGHT, ExcludeReason.DEFOCUS),
            frame(4, ScreenAction.KEEP),
            // 流星轨迹帧经 extra protect 免疫
            frame(5, ScreenAction.EXCLUDE, ExcludeReason.TRAIL),
            frame(6, ScreenAction.EXCLUDE, ExcludeReason.NOISE)
        )
        assertEquals(listOf(1, 6), ScreenLogic.oneClickExcludeList(frames, setOf(5)))
        assertEquals(listOf(1, 5, 6), ScreenLogic.oneClickExcludeList(frames))
        // 坏帧展示仍如实含参考/受保护标记, 只是不进排除名单
        assertEquals(listOf(0, 1, 2, 3, 5, 6), ScreenLogic.badFrames(frames).map { it.idx })
        assertEquals(listOf(2, 5), ScreenLogic.protectedList(frames, setOf(5)))
        // 下发前规范化防线: 误填 0/受保护/负数/重复都被剔除
        assertEquals(
            listOf(1),
            ScreenLogic.normalizedExcludeList(listOf(0, 1, 2, 2, -3), setOf(2))
        )
    }

    @Test
    fun undoListAndRemainingAfterUndo() {
        // 撤销名单去重升序, 参考帧保留 (曾被手动排除时须能恢复)
        assertEquals(listOf(0, 1, 6), ScreenLogic.undoList(listOf(6, 1, 1, -2, 0)))
        assertTrue(ScreenLogic.undoList(emptyList<Int>()).isEmpty())
        // 撤销本趟全部一键排除标记 = 一键排除名单本身
        val frames = listOf(
            frame(0, ScreenAction.EXCLUDE, ExcludeReason.MANUAL),
            frame(1, ScreenAction.EXCLUDE, ExcludeReason.CLOUD),
            frame(2, ScreenAction.EXCLUDE, ExcludeReason.PROTECTED),
            frame(3, ScreenAction.KEEP)
        )
        assertEquals(listOf(1), ScreenLogic.undoList(frames))
        assertEquals(listOf(1, 9), ScreenLogic.remainingAfterUndo(listOf(1, 6, 9), listOf(6)))
        assertTrue(ScreenLogic.remainingAfterUndo(listOf(1, 6), listOf(6, 1)).isEmpty())
    }

    @Test
    fun indexListFormatAndParseRoundTrip() {
        assertEquals("1,3", ScreenLogic.formatIndexList(listOf(3, 1, 3, -1)))
        assertEquals("", ScreenLogic.formatIndexList(emptyList()))
        assertEquals(listOf(1, 3), ScreenLogic.parseIndexList("3, 1;3,x,-2"))
        assertTrue(ScreenLogic.parseIndexList(null).isEmpty())
        assertTrue(ScreenLogic.parseIndexList("").isEmpty())
        assertEquals(
            listOf(2, 5, 9),
            ScreenLogic.parseIndexList(ScreenLogic.formatIndexList(listOf(9, 2, 5)))
        )
    }

    @Test
    fun chineseLabelsForEveryReasonAndAction() {
        val expected = mapOf(
            "none" to "无异常",
            "cloud" to "云遮",
            "trail" to "拖线/抖动",
            "defocus" to "失焦",
            "overexposure" to "过曝",
            "noise" to "噪声过高",
            "gradient" to "背景梯度异常",
            "star_loss" to "星点丢失",
            "manual" to "手动排除",
            "protected" to "受保护（流星帧免疫）"
        )
        for ((code, label) in expected) {
            assertEquals(label, ScreenLogic.reasonLabel(code))
            assertEquals(label, ScreenLogic.reasonLabel(ExcludeReason.fromCode(code)))
        }
        assertEquals("保留", ScreenLogic.actionLabel(ScreenAction.KEEP))
        assertEquals("降权", ScreenLogic.actionLabel(ScreenAction.DOWNWEIGHT))
        assertEquals("建议排除", ScreenLogic.actionLabel(ScreenAction.EXCLUDE))
        assertEquals("未标记", ScreenLogic.actionLabel(ScreenAction.UNKNOWN))
    }

    @Test
    fun frameLineCountsTextAndScoreFormatting() {
        val bad = FrameScreenInfo(
            idx = 3,
            score = FrameScore(3, 42.0, 120.0, 0.8, 30.0, 5.0, 1.0, 9.0),
            action = ScreenAction.EXCLUDE,
            reason = ExcludeReason.CLOUD,
            reasonCode = "cloud"
        )
        assertEquals("第 4 张（引擎帧序 #3） · 建议排除 · 云遮 · 总分 42",
            ScreenLogic.frameLine(bad))
        val reference = frame(0, ScreenAction.EXCLUDE, ExcludeReason.MANUAL)
        assertTrue(ScreenLogic.frameLine(reference).contains("参考帧"))
        val frames = listOf(
            frame(0, ScreenAction.KEEP),
            frame(1, ScreenAction.DOWNWEIGHT, ExcludeReason.DEFOCUS),
            frame(2, ScreenAction.EXCLUDE, ExcludeReason.CLOUD),
            frame(3, ScreenAction.UNKNOWN)
        )
        assertEquals("共 4 张：保留 1 · 降权 1 · 建议排除 1 · 未标记 1",
            ScreenLogic.countsText(frames))
        assertEquals("", ScreenLogic.countsText(emptyList()))
        assertEquals("42", ScreenLogic.formatScore(42.0))
        assertEquals("42.3", ScreenLogic.formatScore(42.26))
        assertEquals("-0.5", ScreenLogic.formatScore(-0.5))
        assertEquals("—", ScreenLogic.formatScore(Double.NaN))
        assertEquals("—", ScreenLogic.formatScore(Double.POSITIVE_INFINITY))
    }

    @Test
    fun optionsDefaultsScoreOnlyWithoutAutoApply() {
        val opt = NativeEngine.Options()
        assertTrue(opt.screen)
        assertFalse(opt.screenApply)
        assertTrue(opt.screenExclude.isEmpty())
        assertTrue(opt.screenUndo.isEmpty())
        assertTrue(opt.screenProtect.isEmpty())
        opt.screenApply = true
        opt.screenExclude = listOf(1, 6)
        opt.screenUndo = listOf(3)
        opt.screenProtect = listOf(5)
        assertEquals(listOf(1, 6), opt.screenExclude)
        assertEquals(listOf(3), opt.screenUndo)
        assertEquals(listOf(5), opt.screenProtect)
    }
}
