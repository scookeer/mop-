package com.muse.starfieldstacker.ui

import com.muse.starfieldstacker.PhotographyMode
import com.muse.starfieldstacker.PhotoFormatFilter
import com.muse.starfieldstacker.PreflightChip
import com.muse.starfieldstacker.PanoRules
import com.muse.starfieldstacker.ModeStartRules
import com.muse.starfieldstacker.PanoStage
import com.muse.starfieldstacker.PanoSummaryParser
import com.muse.starfieldstacker.ProgressStages
import com.muse.starfieldstacker.StackStage
import com.muse.starfieldstacker.StageStatus
import com.muse.starfieldstacker.SummaryFactsParser
import com.muse.starfieldstacker.FrameScreenInfo
import com.muse.starfieldstacker.ScreenAction
import com.muse.starfieldstacker.ScreenLogic
import com.muse.starfieldstacker.QuickPreset
import com.muse.starfieldstacker.ScenePreset
import com.muse.starfieldstacker.StackModeEntry
import com.muse.starfieldstacker.StarStackParameterState
import com.muse.starfieldstacker.EffectiveChecklist
import com.muse.starfieldstacker.TimelapseRules
import com.muse.starfieldstacker.TimelapseStage
import androidx.compose.ui.viewinterop.AndroidView
import android.widget.MediaController
import android.widget.VideoView
import java.util.Locale
import androidx.activity.compose.BackHandler
import android.graphics.Bitmap
import android.net.Uri
import android.os.Build
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.sp
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import kotlin.math.min
import kotlin.math.roundToInt
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp

/**
 * Compose 层的稳定 UI 契约。Activity 负责把这些值映射到现有堆栈管线，
 * Compose 不直接接触 NativeEngine，避免 UI 迁移改变图像处理行为。
 * v70 第②期: 首页三组大卡 + 二级选模式 + 三步向导 (选图→参数→处理),
 * 底栏 堆栈·历史·我的; 参数分组折叠/说明/运行中锁定承接第①期。
 */
data class StarStackComposeUiState(
    val versionText: String = "星野堆栈",
    val selectedCount: Int = 0,
    /** 选图格式筛选 0全部 1JPG 2DNG 3RAW 4TIFF 5FITS。 */
    val formatFilter: Int = 0,
    /** noX 可选包状态文案 (无包明示, MainActivity 组装)。 */
    val noxPackLabel: String = "",
    val selectedSummary: String = "尚未选择照片",
    val mode: Int = 0,
    val horizon: Float = 0.5f,
    val maskPreviewBitmap: Bitmap? = null,
    /** TIFF 口径预览 (按当前口径解码的显示图) 与判定说明; 非 TIFF 组为空。 */
    val tiffPreviewBitmap: Bitmap? = null,
    val tiffDomainNote: String = "",
    val maskInfoText: String = "选择照片后生成天空蒙版预览",
    val options: Map<String, Boolean> = emptyMap(),
    val choices: Map<String, Int> = emptyMap(),
    val calibDarkCount: Int = 0,
    val calibBiasCount: Int = 0,
    val calibFlatCount: Int = 0,
    val excludeSummary: String = "未设置手动排除区",
    /** 是否已选暗场/偏置帧 (主暗场相减的危险值警告用)。 */
    val hasDarkOrBias: Boolean = false,
    val isBusy: Boolean = false,
    val isCancelling: Boolean = false,
    val progress: Float = 0f,
    val statusText: String = "",
    val resultSummary: String = "",
    /** 静默防线对账清单与危险参数摘要 (判定层组装, UI 只渲染)。 */
    val checklist: List<EffectiveChecklist.Entry> = emptyList(),
    val dangerItems: List<EffectiveChecklist.DangerItem> = emptyList(),
    /** v70 第③期历史卡片 (模式/张数/时间/残差/缩略图); 旧记录无缩略图明示占位。 */
    val historyCards: List<HistoryCardUi> = emptyList(),
    val shareStatus: String = "",
    val resultBitmap: Bitmap? = null,
    val canSave: Boolean = false,
    val canShare: Boolean = false,
    val trailCount: Int = 0,
    val trailsBusy: Boolean = false,
    /** 非飞行器流星条数 (>0 显示流星雨视频入口) / 星轨生长帧数 (>=10 显示星轨视频入口)。 */
    val meteorVideoCount: Int = 0,
    val starTrailVideoFrames: Int = 0,
    val videoBusy: Boolean = false,
    val videoStatus: String = "",
    val excludeEditorBitmap: Bitmap? = null,
    val excludeEditorCircles: List<List<Float>> = emptyList(),
    /** v70 第②期选图页: 全部已选照片 (选择顺序), 与 photoNames 一一对应。 */
    val photoUris: List<Uri> = emptyList(),
    val photoNames: List<String> = emptyList(),
    /** 基准帧在选择顺序中的下标 (拍摄时间最早一张, 引擎自动选); -1=尚未确定。 */
    val referenceIndex: Int = -1,
    /** 体检芯片 (张数/尺寸/混组/间隔/缓存/预计耗时), 警告异色。 */
    val preflightChips: List<PreflightChip> = emptyList(),
    /** 最近使用模式入口 id (StackModeEntry.id), 新选置顶。 */
    val recentEntryIds: List<String> = emptyList(),
    /** 选图变更的明示 (涂抹/结果失效或保留), 不静默。 */
    val selectionNotice: String = "",
    /** 全屏查看：成片与单张原图；viewerAfter 非空时打开查看器。 */
    val viewerAfter: Bitmap? = null,
    val viewerBefore: Bitmap? = null,
    /** v70 第③期 100% 快捷位: 打开查看器时聚焦的纵向位置 (0~1); null=全图。 */
    val viewerFocusY: Float? = null,
    /** v70 第③期进度阶段清单: 本趟实际到过的阶段/当前阶段/去重日志/起始时刻。 */
    val stageVisited: Set<Int> = emptySet(),
    val currentStage: Int = -1,
    val progressLog: List<String> = emptyList(),
    val taskStartedAtMs: Long = 0L,
    /** null=运行中或无任务, true=成功, false=失败/取消 (阶段状态口径)。 */
    val taskTerminal: Boolean? = null,
    /** 结果页单张对比图 (基准帧系统/引擎解码); 为空时 resultBeforeNote 明示原因。 */
    val resultBeforeBitmap: Bitmap? = null,
    val resultBeforeNote: String = "",
    /** 本趟输出格式文案 (诊断摘要卡); 空=未记录。 */
    val resultFormatText: String = "",
    /** 是否有可导出的诊断记录 (导出 diag 入口可用性)。 */
    val hasDiag: Boolean = false,
    /** 筛片逐帧结论 (引擎 diag 解析); 空=本趟无筛片数据, 结果页不展示区块。 */
    val screenFrames: List<FrameScreenInfo> = emptyList(),
    /** 筛片 diag 原文透传展示 (screen_counts/score_baseline); 空=引擎未报。 */
    val screenCountsText: String = "",
    val scoreBaselineText: String = "",
    /** 已选一键排除名单 (引擎帧序 idx, 下趟及后续重跑生效, 撤销/改选照片清)。 */
    val screenExcludeList: List<Int> = emptyList(),
    /** 已选撤销名单 (下趟以 screen_undo 下发)。 */
    val screenUndoList: List<Int> = emptyList(),
    /** 流星帧免疫名单 (轨迹帧 + reason=protected), 一键排除永不含这些帧。 */
    val screenProtectList: List<Int> = emptyList(),
    /** 筛片操作明示 (已排入/已撤销等); 空=无。 */
    val screenNotice: String = "",
    /** 手动涂抹蒙版：paintBase 非空时打开编辑器。 */
    val paintBase: Bitmap? = null,
    val paintCells: ByteArray? = null,
    val paintW: Int = 0,
    val paintH: Int = 0,
    val paintWeight: Float = 1f,
    val hasPaint: Boolean = false,
    val spccHintRaText: String = "",
    val spccHintDecText: String = "",
    /** v70 第④期全景投影: 与堆栈共用向导第③步, 状态来自 PanoViewModel。 */
    val panoStatus: String = "",
    val panoSummary: String = "",
    val panoPreview: Bitmap? = null,
    val panoCanSave: Boolean = false,
    val panoSaving: Boolean = false,
    val panoStageVisited: Set<Int> = emptySet(),
    val panoCurrentStage: Int = -1,
    val panoLog: List<String> = emptyList(),
    val panoStartedAtMs: Long = 0L,
    val panoTerminal: Boolean? = null,
    val panoResultSize: String = "",
    /** 启动准备段 (semantic 生成中, 任务未开始): 取消按钮据此给「取消准备」。 */
    val stackStartPending: Boolean = false,
    /** 全屏查看器成片标签 (堆栈成片/全景成片), 不混称。 */
    val viewerAfterLabel: String = "堆栈成片",
    /** 进阶延时投影: 与堆栈/全景共用向导第③步, 状态来自 TimelapseViewModel。 */
    val tlStatus: String = "",
    val tlSummary: String = "",
    val tlPreview: Bitmap? = null,
    val tlPreviewNote: String = "",
    val tlCanSave: Boolean = false,
    val tlSaving: Boolean = false,
    val tlStageVisited: Set<Int> = emptySet(),
    val tlCurrentStage: Int = -1,
    val tlLog: List<String> = emptyList(),
    val tlStartedAtMs: Long = 0L,
    val tlTerminal: Boolean? = null,
    val tlResultSize: String = "",
    val tlProgressFraction: Float = 0f,
    /** 成片播放 URI (DiagFileProvider); 空=无成片。 */
    val tlVideoUri: Uri? = null
)

/** v70 第③期历史卡片的界面投影; thumb 为空时界面明示占位, 不假装有缩略图。 */
data class HistoryCardUi(
    val runId: String,
    val timeText: String,
    val modeTitle: String,
    val countText: String?,
    /** 带标签细节行: 堆栈「残差 中位 x px」/ 全景「估计焦距 x px」。 */
    val detailText: String?,
    val workflowId: Int = -1,
    val thumb: Bitmap?,
    val thumbNote: String,
    val canRerun: Boolean,
    val isCurrentResult: Boolean,
    val summary: String
)

/** v67.4.5 深空蓝配色（设计稿方案 A）。只在本文件内使用，不影响引擎。 */
private object StarPalette {
    val Bg = Color(0xFF070B16)
    val Surface = Color(0xFF0E1628)
    val Surface2 = Color(0xFF141F38)
    val Border = Color(0xFF1E2B4A)
    val Text = Color(0xFFE8EEFB)
    val Muted = Color(0xFF8A97B8)
    val Accent = Color(0xFF7FB3FF)
    val OnAccent = Color(0xFF06101F)
    val Amber = Color(0xFFF2B866)
    val Danger = Color(0xFFFF7A72)
}

private val StarColorScheme = darkColorScheme(
    primary = StarPalette.Accent,
    onPrimary = StarPalette.OnAccent,
    primaryContainer = StarPalette.Surface2,
    onPrimaryContainer = StarPalette.Text,
    secondary = StarPalette.Accent,
    onSecondary = StarPalette.OnAccent,
    tertiary = StarPalette.Amber,
    background = StarPalette.Bg,
    onBackground = StarPalette.Text,
    surface = StarPalette.Surface,
    onSurface = StarPalette.Text,
    surfaceVariant = StarPalette.Surface2,
    onSurfaceVariant = StarPalette.Muted,
    outline = StarPalette.Border,
    outlineVariant = StarPalette.Border
)

/** 顶层页面: 首页 / 二级选模式(堆栈组·轨迹组) / 三步向导 / 历史 / 我的。 */
private enum class TopScreen { HOME, GROUP_STACK, GROUP_TRAIL, WIZARD, HISTORY, MINE }

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
fun StarStackComposeScreen(
    state: StarStackComposeUiState,
    onPickPhotos: () -> Unit,
    onAppendPhotos: () -> Unit,
    onRemovePhoto: (Int) -> Unit,
    onClearPhotos: () -> Unit,
    onModeEntry: (String) -> Unit,
    onHorizonChange: (Float) -> Unit,
    onBooleanOption: (String, Boolean) -> Unit,
    onChoiceOption: (String, Int) -> Unit,
    onSpccHintChange: (String, String) -> Unit = { _, _ -> },
    onPickCalibration: (String) -> Unit,
    onClearCalibration: () -> Unit,
    onClearCalibrationType: (String) -> Unit = {},
    onEditExclusions: () -> Unit,
    onExcludeEditorDone: (List<List<Float>>) -> Unit,
    onExcludeEditorCancel: () -> Unit,
    onStartOrCancel: () -> Unit,
    onSave: () -> Unit,
    onShare: () -> Unit,
    onTrails: () -> Unit,
    onRecommended: () -> Unit,
    onPreset: (QuickPreset) -> Unit, onScenePreset: (ScenePreset) -> Unit = {},
    onAbout: () -> Unit,
    onDiagnostics: () -> Unit,
    onOpenViewer: () -> Unit = {},
    onOpenViewerAt: (Float) -> Unit = {},
    onCloseViewer: () -> Unit = {},
    onCancelTask: () -> Unit = {},
    onExportDiag: () -> Unit = {},
    onHistoryRerun: (String) -> Boolean = { false },
    onHistoryDelete: (String) -> Unit = {},
    onEditMask: () -> Unit = {},
    onMaskPaintDone: (ByteArray, Float) -> Unit = { _, _ -> },
    onMaskPaintCancel: () -> Unit = {},
    onMaskPaintClear: () -> Unit = {},
    onSavePano: (Boolean) -> Unit = {},
    onSaveTimelapse: () -> Unit = {},
    onShareTimelapse: () -> Unit = {},
    onPlayTimelapse: () -> Unit = {},
    onMeteorVideo: () -> Unit = {},
    onStarTrailVideo: () -> Unit = {},
    onPickFolder: () -> Unit = {},
    onFormatFilter: (Int) -> Unit = {},
    /** 筛片一键排除 (名单为引擎帧序 idx) / 撤销一键排除。 */
    onScreenExcludeBad: (List<Int>) -> Unit = {},
    onScreenUndoExclude: () -> Unit = {},
    onResetDefaults: () -> Unit = {},
    onFeedback: () -> Unit = {},
    onImportNoxPack: () -> Unit = {},
    modifier: Modifier = Modifier
) {
    var screenName by rememberSaveable { mutableStateOf(TopScreen.HOME.name) }
    var wizardStep by rememberSaveable { mutableIntStateOf(0) } // 0选图 1参数 2处理
    val screen = TopScreen.entries.firstOrNull { it.name == screenName } ?: TopScreen.HOME
    val locked = state.isBusy
    val currentEntry = StackModeEntry.fromParameterState(
        StarStackParameterState(mode = state.mode, options = state.options)
    )
    // 开始堆栈后自动进第③步看进度; 拦截启动 (如 SPCC 未填) 时 isBusy 不成立, 留在参数步。
    LaunchedEffect(state.isBusy) {
        if (state.isBusy && screen == TopScreen.WIZARD) wizardStep = 2
    }
    fun goWizard(step: Int) { screenName = TopScreen.WIZARD.name; wizardStep = step }
    fun pickEntry(entry: StackModeEntry) {
        if (locked) return
        // 全景与其它入口同骨架: 写 mode=4 进向导选图步, 已选照片保留不重选
        onModeEntry(entry.id)
        goWizard(0)
    }
    BackHandler(enabled = screen != TopScreen.HOME) {
        when {
            screen == TopScreen.WIZARD && wizardStep > 0 && !locked -> wizardStep -= 1
            else -> screenName = TopScreen.HOME.name
        }
    }
    MaterialTheme(colorScheme = StarColorScheme) {
        Scaffold(
            containerColor = StarPalette.Bg,
            topBar = {
                TopAppBar(
                    title = {
                        Column {
                            Text("星野堆栈", fontWeight = FontWeight.SemiBold)
                            Text(state.versionText, style = MaterialTheme.typography.labelSmall,
                                color = StarPalette.Muted, maxLines = 1, overflow = TextOverflow.Ellipsis)
                        }
                    },
                    navigationIcon = {
                        if (screen != TopScreen.HOME) {
                            TextButton(onClick = {
                                if (screen == TopScreen.WIZARD && wizardStep > 0 && !locked) wizardStep -= 1
                                else screenName = TopScreen.HOME.name
                            }) { Text("返回") }
                        }
                    },
                    colors = TopAppBarDefaults.topAppBarColors(
                        containerColor = StarPalette.Bg,
                        titleContentColor = StarPalette.Text
                    )
                )
            },
            bottomBar = {
                if (screen == TopScreen.WIZARD) {
                    WizardBottomBar(state, wizardStep,
                        onPrev = {
                            if (wizardStep > 0) wizardStep -= 1
                            else screenName = when (currentEntry.group) {
                                StackModeEntry.Group.TRAIL -> TopScreen.GROUP_TRAIL.name
                                StackModeEntry.Group.PANORAMA -> TopScreen.HOME.name
                                else -> TopScreen.GROUP_STACK.name
                            }
                        },
                        onNext = { if (wizardStep < 2) wizardStep += 1 },
                        onStartOrCancel = onStartOrCancel,
                        onHome = { screenName = TopScreen.HOME.name })
                } else if (screen == TopScreen.GROUP_STACK || screen == TopScreen.GROUP_TRAIL) {
                    // 二级页无底栏操作, 返回走顶栏/系统返回
                } else {
                    TabBottomBar(screen) { screenName = it.name }
                }
            },
            modifier = modifier
        ) { insets ->
            Column(
                Modifier.fillMaxSize().padding(insets).verticalScroll(rememberScrollState())
                    .padding(horizontal = 16.dp, vertical = 12.dp),
                verticalArrangement = Arrangement.spacedBy(14.dp)
            ) {
                when (screen) {
                    TopScreen.HOME -> HomeContent(state, currentEntry, locked,
                        onContinue = {
                            goWizard(
                                if (locked || state.resultBitmap != null ||
                                    state.panoPreview != null ||
                                    state.tlPreview != null) 2 else 0)
                        },
                        onGroup = { g ->
                            if (!locked) screenName = if (g == StackModeEntry.Group.TRAIL)
                                TopScreen.GROUP_TRAIL.name else TopScreen.GROUP_STACK.name
                        },
                        onPano = { pickEntry(StackModeEntry.PANORAMA) },
                        onRecent = { entry -> pickEntry(entry) })
                    TopScreen.GROUP_STACK -> GroupContent(
                        title = "堆栈降噪", subtitle = "多张对齐叠加，细节更多、噪点更少",
                        entries = listOf(StackModeEntry.LANDSCAPE, StackModeEntry.SKY, StackModeEntry.DEEPSKY),
                        currentEntry = currentEntry, locked = locked, onPick = { pickEntry(it) })
                    TopScreen.GROUP_TRAIL -> GroupContent(
                        title = "轨迹与动态", subtitle = "星轨、流星、彗星与延时摄影的动态合成",
                        entries = listOf(
                            StackModeEntry.TRAILS, StackModeEntry.METEOR,
                            StackModeEntry.COMET, StackModeEntry.TIMELAPSE),
                        currentEntry = currentEntry, locked = locked, onPick = { pickEntry(it) })
                    TopScreen.WIZARD -> WizardContent(
                        state = state, step = wizardStep, currentEntry = currentEntry, locked = locked,
                        onStep = { wizardStep = it },
                        onChangeMode = {
                            if (!locked) screenName = when (currentEntry.group) {
                                StackModeEntry.Group.TRAIL -> TopScreen.GROUP_TRAIL.name
                                StackModeEntry.Group.PANORAMA -> TopScreen.HOME.name
                                else -> TopScreen.GROUP_STACK.name
                            }
                        },
                        onPickPhotos = onPickPhotos, onAppendPhotos = onAppendPhotos,
                        onRemovePhoto = onRemovePhoto, onClearPhotos = onClearPhotos,
                        onHorizonChange = onHorizonChange, onBooleanOption = onBooleanOption,
                        onChoiceOption = onChoiceOption, onSpccHintChange = onSpccHintChange,
                        onPickCalibration = onPickCalibration, onClearCalibration = onClearCalibration,
                        onClearCalibrationType = onClearCalibrationType,
                        onEditExclusions = onEditExclusions, onPreset = onPreset, onScenePreset = onScenePreset,
                        onSave = onSave, onShare = onShare, onTrails = onTrails,
                        onMeteorVideo = onMeteorVideo, onStarTrailVideo = onStarTrailVideo,
                        onPickFolder = onPickFolder, onFormatFilter = onFormatFilter,
                        onOpenViewer = onOpenViewer, onOpenViewerAt = onOpenViewerAt,
                        onCancelTask = onCancelTask, onExportDiag = onExportDiag,
                        onShowDiag = onDiagnostics,
                        onEditMask = onEditMask,
                        onMaskPaintClear = onMaskPaintClear,
                        onResetDefaults = onResetDefaults,
                        onImportNoxPack = onImportNoxPack,
                        onSavePano = onSavePano,
                        onSaveTimelapse = onSaveTimelapse,
                        onShareTimelapse = onShareTimelapse,
                        onPlayTimelapse = onPlayTimelapse,
                        onScreenExcludeBad = onScreenExcludeBad,
                        onScreenUndoExclude = onScreenUndoExclude, onFeedback = onFeedback)
                    TopScreen.HISTORY -> HistoryContent(state, locked,
                        onOpenCurrentResult = { card ->
                            // 本次成片可能与当前模式不同 (如全景): 先切到该趟入口再看结果页
                            val entry = when {
                                card.workflowId == 4 -> StackModeEntry.PANORAMA
                                card.workflowId == 1 && card.modeTitle == "深空堆栈" ->
                                    StackModeEntry.DEEPSKY
                                card.workflowId == 1 -> StackModeEntry.SKY
                                else -> StackModeEntry.entries
                                    .firstOrNull { it.workflowId == card.workflowId }
                            }
                            if (entry != null && entry != currentEntry && !locked) {
                                onModeEntry(entry.id)
                            }
                            goWizard(2)
                        },
                        onRerun = { runId -> if (onHistoryRerun(runId)) goWizard(1) },
                        onDelete = onHistoryDelete)
                    TopScreen.MINE -> MineContent(state, locked, currentEntry.title,
                        onRecommended, onAbout, onDiagnostics, onExportDiag, onFeedback)
                }
                Spacer(Modifier.height(8.dp))
            }
        }
        state.viewerAfter?.let { after ->
            ResultViewerDialog(after, state.viewerBefore, onCloseViewer, state.viewerFocusY,
                state.viewerAfterLabel)
        }
        val paintBase = state.paintBase
        val paintCells = state.paintCells
        if (paintBase != null && paintCells != null) {
            MaskPaintDialog(paintBase, paintCells, state.paintW, state.paintH, state.paintWeight, onMaskPaintDone, onMaskPaintCancel)
        }
        state.excludeEditorBitmap?.let { bitmap ->
            ExcludeEditorDialog(
                bitmap = bitmap,
                initialCircles = state.excludeEditorCircles,
                onDone = onExcludeEditorDone,
                onCancel = onExcludeEditorCancel
            )
        }
    }
}

@Composable
private fun TabBottomBar(screen: TopScreen, onSelect: (TopScreen) -> Unit) {
    Surface(color = StarPalette.Surface, border = BorderStroke(1.dp, StarPalette.Border)) {
        Row(
            Modifier.fillMaxWidth().navigationBarsPadding().padding(horizontal = 16.dp, vertical = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            listOf(TopScreen.HOME to "堆栈", TopScreen.HISTORY to "历史", TopScreen.MINE to "我的")
                .forEach { (target, label) ->
                    val selected = screen == target
                    Box(
                        Modifier.weight(1f).clip(RoundedCornerShape(14.dp))
                            .background(if (selected) StarPalette.Surface2 else Color.Transparent)
                            .border(1.dp, if (selected) StarPalette.Accent else StarPalette.Border, RoundedCornerShape(14.dp))
                            .clickable { onSelect(target) }.padding(vertical = 12.dp),
                        contentAlignment = Alignment.Center
                    ) {
                        Text(label, color = if (selected) StarPalette.Text else StarPalette.Muted,
                            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal)
                    }
                }
        }
    }
}

@Composable
private fun WizardBottomBar(
    state: StarStackComposeUiState, step: Int,
    onPrev: () -> Unit, onNext: () -> Unit, onStartOrCancel: () -> Unit, onHome: () -> Unit
) {
    Surface(
        color = StarPalette.Surface,
        shape = RoundedCornerShape(topStart = 24.dp, topEnd = 24.dp),
        border = BorderStroke(1.dp, StarPalette.Border)
    ) {
        Column(
            Modifier.fillMaxWidth().navigationBarsPadding().padding(horizontal = 16.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp)
        ) {
            // v70 第③期: 进度只在第③步阶段清单卡显示一处, 底栏不再重复
            // 状态文案/百分比/进度条, 只留操作按钮 (取消走现有取消路径)。
            val isPano = state.mode == StackModeEntry.PANORAMA.workflowId
            val isTimelapse = state.mode == StackModeEntry.TIMELAPSE.workflowId
            val panoCountOk = PanoRules.canStart(state.selectedCount)
            val tlParams = TimelapseRules.paramsFrom(
                StarStackParameterState(
                    mode = state.mode, options = state.options, choices = state.choices))
            val tlBlock = TimelapseRules.startBlockReason(state.selectedCount, tlParams)
            val tlCountOk = state.selectedCount in
                TimelapseRules.MIN_FRAMES..TimelapseRules.MAX_FRAMES
            // 批11: 堆栈类张数门与 ModeStartRules 同口径 (彗星至少 3 张,
            // 此前底栏按 >=2 放行、引擎才失败)
            val stackEntry = StackModeEntry.fromParameterState(
                StarStackParameterState(
                    mode = state.mode, options = state.options, choices = state.choices))
            val stackDecision = ModeStartRules.decision(stackEntry, state.selectedCount)
            val stackCountOk = stackDecision.canStart
            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                when {
                    state.isBusy -> {
                        OutlinedButton(onClick = onHome, shape = RoundedCornerShape(16.dp),
                            modifier = Modifier.weight(1f).height(54.dp)) { Text("回首页") }
                        Button(onClick = onStartOrCancel,
                            enabled = !state.isCancelling && !state.panoSaving && !state.tlSaving,
                            shape = RoundedCornerShape(16.dp),
                            modifier = Modifier.weight(2f).height(54.dp)) {
                            Text(
                                when {
                                    state.panoSaving || state.tlSaving -> "正在保存…"
                                    state.isCancelling -> "正在取消…"
                                    // 准备段取消是真动作: 放弃启动 (生成结束后不开始)
                                    state.stackStartPending -> "取消准备"
                                    isPano -> "取消拼接"
                                    isTimelapse -> "取消合成"
                                    else -> "取消堆栈"
                                },
                                style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                        }
                    }
                    step == 0 -> {
                        OutlinedButton(onClick = onPrev, shape = RoundedCornerShape(16.dp),
                            modifier = Modifier.weight(1f).height(54.dp)) { Text("选模式") }
                        Button(
                            onClick = onNext,
                            enabled = when {
                                isPano -> panoCountOk
                                isTimelapse -> tlCountOk
                                else -> stackCountOk
                            },
                            shape = RoundedCornerShape(16.dp),
                            modifier = Modifier.weight(2f).height(54.dp)) {
                            Text(
                                when {
                                    isPano && panoCountOk -> "下一步：拼接确认"
                                    isPano -> "需 2～12 张（当前 ${state.selectedCount} 张）"
                                    isTimelapse && tlCountOk -> "下一步：延时参数"
                                    isTimelapse -> "需 ${TimelapseRules.MIN_FRAMES}～${TimelapseRules.MAX_FRAMES} 张（当前 ${state.selectedCount} 张）"
                                    stackCountOk -> "下一步：参数"
                                    else -> "至少选 ${ModeStartRules.minFrames(stackEntry)} 张"
                                },
                                style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
                        }
                    }
                    step == 1 -> {
                        OutlinedButton(onClick = onPrev, shape = RoundedCornerShape(16.dp),
                            modifier = Modifier.weight(1f).height(54.dp)) { Text("选图") }
                        Button(
                            onClick = onStartOrCancel,
                            enabled = when {
                                isPano -> panoCountOk
                                isTimelapse -> tlBlock == null
                                else -> stackCountOk
                            },
                            shape = RoundedCornerShape(16.dp),
                            modifier = Modifier.weight(2f).height(54.dp)) {
                            Text(
                                when {
                                    isPano -> "开始拼接"
                                    isTimelapse && tlBlock != null -> tlBlock
                                    isTimelapse -> "开始合成延时"
                                    !stackCountOk -> stackDecision.message ?: "张数不足"
                                    else -> "开始堆栈"
                                },
                                style = MaterialTheme.typography.titleMedium,
                                fontWeight = FontWeight.SemiBold)
                        }
                    }
                    else -> {
                        OutlinedButton(onClick = onHome, shape = RoundedCornerShape(16.dp),
                            modifier = Modifier.weight(1f).height(54.dp)) { Text("回首页") }
                        Button(onClick = onPrev, shape = RoundedCornerShape(16.dp),
                            modifier = Modifier.weight(2f).height(54.dp)) {
                            Text(
                                when {
                                    isPano -> "回确认页重拼"
                                    isTimelapse -> "改参数重合成"
                                    else -> "改参数重跑"
                                },
                                style = MaterialTheme.typography.titleMedium,
                                fontWeight = FontWeight.SemiBold)
                        }
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun HomeContent(
    state: StarStackComposeUiState, currentEntry: StackModeEntry, locked: Boolean,
    onContinue: () -> Unit, onGroup: (StackModeEntry.Group) -> Unit,
    onPano: () -> Unit, onRecent: (StackModeEntry) -> Unit
) {
    if (locked) LockBanner()
    // 继续上次: 参数已持久化恢复; 已选照片/成片在本次会话内保留。
    SectionCard("继续上次") {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            ModeEntryIcon(currentEntry, StarPalette.Accent, Modifier.size(40.dp))
            Column(Modifier.weight(1f)) {
                Text(currentEntry.title, style = MaterialTheme.typography.titleMedium, color = StarPalette.Text)
                Text(
                    when {
                        locked -> "正在处理，点按查看进度"
                        state.selectedCount > 0 -> "已选 ${state.selectedCount} 张，参数已恢复"
                        state.resultBitmap != null || state.panoPreview != null ||
                            state.tlPreview != null ->
                            "上一趟成片还在，点按查看"
                        else -> "参数已恢复，尚未选图"
                    },
                    style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted
                )
            }
        }
        Button(onClick = onContinue, shape = RoundedCornerShape(14.dp),
            modifier = Modifier.fillMaxWidth().height(48.dp)) {
            Text(if (locked) "查看处理进度" else "继续")
        }
    }
    Text("新建任务", style = MaterialTheme.typography.titleSmall, color = StarPalette.Accent,
        fontWeight = FontWeight.SemiBold)
    GroupCard("堆栈降噪", "地景 · 纯天空 · 深空", "多张对齐叠加，细节更多、噪点更少",
        StackModeEntry.LANDSCAPE, locked) { onGroup(StackModeEntry.Group.STACK) }
    GroupCard("轨迹与动态", "星轨 · 流星 · 彗星 · 延时", "轨迹融合、动态目标与延时视频合成",
        StackModeEntry.TRAILS, locked) { onGroup(StackModeEntry.Group.TRAIL) }
    GroupCard("全景拼接", "2～12 张 · 同三步向导", StackModeEntry.PANORAMA.description,
        StackModeEntry.PANORAMA, locked) { onPano() }
    SectionCard("最近使用") {
        val recents = state.recentEntryIds.mapNotNull { StackModeEntry.fromId(it) }
        if (recents.isEmpty()) {
            Text("选过模式后会出现在这里，点按直达选图。", style = MaterialTheme.typography.bodySmall,
                color = StarPalette.Muted)
        } else {
            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp)) {
                recents.forEach { entry ->
                    Box(
                        Modifier.clip(RoundedCornerShape(50))
                            .background(StarPalette.Surface2)
                            .border(1.dp, StarPalette.Border, RoundedCornerShape(50))
                            .clickable(enabled = !locked) { onRecent(entry) }
                            .padding(horizontal = 14.dp, vertical = 10.dp)
                    ) {
                        Text(entry.title, color = if (locked) StarPalette.Muted else StarPalette.Text,
                            style = MaterialTheme.typography.labelLarge)
                    }
                }
            }
        }
    }
}

@Composable
private fun GroupCard(
    title: String, members: String, description: String,
    iconEntry: StackModeEntry, locked: Boolean, onClick: () -> Unit
) {
    Card(
        modifier = Modifier.fillMaxWidth().clickable(enabled = !locked, onClick = onClick),
        shape = RoundedCornerShape(20.dp),
        colors = CardDefaults.cardColors(containerColor = StarPalette.Surface),
        border = BorderStroke(1.dp, StarPalette.Border)
    ) {
        Row(
            Modifier.padding(16.dp), verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(14.dp)
        ) {
            ModeEntryIcon(iconEntry, if (locked) StarPalette.Muted else StarPalette.Accent, Modifier.size(44.dp))
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(title, style = MaterialTheme.typography.titleMedium, color = StarPalette.Text,
                    fontWeight = FontWeight.SemiBold)
                Text(members, style = MaterialTheme.typography.bodySmall, color = StarPalette.Accent)
                Text(description, style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
            }
            Text("›", style = MaterialTheme.typography.titleLarge, color = StarPalette.Muted)
        }
    }
}

@Composable
private fun GroupContent(
    title: String, subtitle: String, entries: List<StackModeEntry>,
    currentEntry: StackModeEntry, locked: Boolean, onPick: (StackModeEntry) -> Unit
) {
    Text(title, style = MaterialTheme.typography.titleLarge, color = StarPalette.Text,
        fontWeight = FontWeight.SemiBold)
    Text(subtitle, style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
    if (locked) LockBanner()
    entries.forEach { entry ->
        val selected = entry == currentEntry
        Card(
            modifier = Modifier.fillMaxWidth().clickable(enabled = !locked) { onPick(entry) },
            shape = RoundedCornerShape(20.dp),
            colors = CardDefaults.cardColors(
                containerColor = if (selected) StarPalette.Surface2 else StarPalette.Surface),
            border = BorderStroke(1.dp, if (selected) StarPalette.Accent else StarPalette.Border)
        ) {
            Row(
                Modifier.padding(16.dp), verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(14.dp)
            ) {
                ModeEntryIcon(entry, if (selected) StarPalette.Accent else StarPalette.Muted, Modifier.size(40.dp))
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(entry.title + if (selected) "（当前）" else "",
                        style = MaterialTheme.typography.titleMedium, color = StarPalette.Text,
                        fontWeight = FontWeight.SemiBold)
                    Text(entry.description, style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
                }
                Text("›", style = MaterialTheme.typography.titleLarge, color = StarPalette.Muted)
            }
        }
    }
    if (entries.contains(StackModeEntry.DEEPSKY)) {
        Text("纯天空与深空共用同一对齐引擎，区别只在深空调性档位（深空开、纯天空关）；" +
            "在参数页切换「深空档调性」即可互换，入口名称随档位变。",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun WizardContent(
    state: StarStackComposeUiState, step: Int, currentEntry: StackModeEntry, locked: Boolean,
    onStep: (Int) -> Unit, onChangeMode: () -> Unit,
    onPickPhotos: () -> Unit, onAppendPhotos: () -> Unit,
    onRemovePhoto: (Int) -> Unit, onClearPhotos: () -> Unit,
    onHorizonChange: (Float) -> Unit, onBooleanOption: (String, Boolean) -> Unit,
    onChoiceOption: (String, Int) -> Unit, onSpccHintChange: (String, String) -> Unit,
    onPickCalibration: (String) -> Unit, onClearCalibration: () -> Unit,
    onClearCalibrationType: (String) -> Unit,
    onEditExclusions: () -> Unit, onPreset: (QuickPreset) -> Unit, onScenePreset: (ScenePreset) -> Unit = {},
    onSave: () -> Unit, onShare: () -> Unit, onTrails: () -> Unit,
    onOpenViewer: () -> Unit, onOpenViewerAt: (Float) -> Unit,
    onCancelTask: () -> Unit, onExportDiag: () -> Unit, onShowDiag: () -> Unit,
    onEditMask: () -> Unit, onMaskPaintClear: () -> Unit,
    onMeteorVideo: () -> Unit = {}, onStarTrailVideo: () -> Unit = {},
    onPickFolder: () -> Unit = {}, onFormatFilter: (Int) -> Unit = {},
    onSavePano: (Boolean) -> Unit = {},
    onSaveTimelapse: () -> Unit = {},
    onShareTimelapse: () -> Unit = {},
    onPlayTimelapse: () -> Unit = {},
    onScreenExcludeBad: (List<Int>) -> Unit = {},
    onScreenUndoExclude: () -> Unit = {},
    onResetDefaults: () -> Unit = {},
    onFeedback: () -> Unit = {},
    onImportNoxPack: () -> Unit = {}
) {
    // 步进指示: ①选图 → ②参数 → ③处理, 点按可跳 (运行中锁定编辑但可查看)
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        listOf("① 选图", if (currentEntry == StackModeEntry.PANORAMA) "② 确认" else "② 参数",
            "③ 处理").forEachIndexed { index, label ->
            val selected = index == step
            Box(
                Modifier.weight(1f).clip(RoundedCornerShape(50))
                    .background(if (selected) StarPalette.Accent else StarPalette.Surface)
                    .border(1.dp, if (selected) StarPalette.Accent else StarPalette.Border, RoundedCornerShape(50))
                    .clickable { onStep(index) }.padding(vertical = 10.dp),
                contentAlignment = Alignment.Center
            ) {
                Text(label, maxLines = 1, style = MaterialTheme.typography.labelLarge,
                    color = if (selected) StarPalette.OnAccent else StarPalette.Muted,
                    fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal)
            }
        }
    }
    Row(verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f)) {
            Text(currentEntry.title, style = MaterialTheme.typography.titleMedium, color = StarPalette.Text,
                fontWeight = FontWeight.SemiBold)
            Text(currentEntry.description, style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        }
        TextButton(onClick = onChangeMode, enabled = !locked) { Text("换模式") }
    }
    // 纯天空入口下深空高级项仍开时明示, 不静默生效也不静默关掉。
    if (currentEntry == StackModeEntry.SKY &&
        (state.options["spcc"] == true || state.options["dark_subtract"] == true ||
            (state.choices["drizzle"] ?: 0) > 0)) {
        Text("注意：深空高级项（SPCC/主暗场/drizzle）仍开启，将随本趟生效；不需要时在参数-高级里关闭。",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Amber)
    }
    val isPano = currentEntry == StackModeEntry.PANORAMA
    val isTimelapse = currentEntry == StackModeEntry.TIMELAPSE
    when (step) {
        0 -> PickStepContent(state, locked, onPickPhotos, onAppendPhotos, onRemovePhoto,
            onClearPhotos, onPickCalibration, onClearCalibration, onClearCalibrationType,
            onPickFolder, onFormatFilter,
            isPano = isPano, isTimelapse = isTimelapse)
        1 -> when {
            isPano -> PanoParamsContent(state, locked)
            isTimelapse -> TimelapseParamsContent(
                state, locked, onBooleanOption, onChoiceOption)
            else -> ParamsStepContent(state, locked, onPreset, onScenePreset, onHorizonChange, onBooleanOption,
                onChoiceOption, onSpccHintChange, onEditExclusions, onEditMask, onMaskPaintClear,
                onResetDefaults, onImportNoxPack)
        }
        else -> when {
            isPano -> PanoResultStepContent(state, onSavePano, onOpenViewer,
                onOpenViewerAt, onCancelTask, onRerunParams = { onStep(1) })
            isTimelapse -> TimelapseResultStepContent(
                state, onSaveTimelapse, onShareTimelapse, onPlayTimelapse,
                onCancelTask, onRerunParams = { onStep(1) })
            else -> ResultStepContent(state, onSave, onShare, onTrails, onOpenViewer,
                onOpenViewerAt, onCancelTask, onExportDiag, onShowDiag,
                onMeteorVideo, onStarTrailVideo,
                onScreenExcludeBad = onScreenExcludeBad,
                onScreenUndoExclude = onScreenUndoExclude,
                onFeedback = onFeedback,
                onRerunParams = { onStep(1) })
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun PickStepContent(
    state: StarStackComposeUiState, locked: Boolean,
    onPickPhotos: () -> Unit, onAppendPhotos: () -> Unit,
    onRemovePhoto: (Int) -> Unit, onClearPhotos: () -> Unit,
    onPickCalibration: (String) -> Unit, onClearCalibration: () -> Unit,
    onClearCalibrationType: (String) -> Unit,
    onPickFolder: () -> Unit = {},
    onFormatFilter: (Int) -> Unit = {},
    isPano: Boolean = false,
    isTimelapse: Boolean = false
) {
    var confirmReplace by remember { mutableStateOf(false) }
    var confirmClear by remember { mutableStateOf(false) }
    var calibExpanded by rememberSaveable { mutableStateOf(false) }
    if (locked) LockBanner()
    SectionCard("照片") {
        Text(state.selectedSummary, style = MaterialTheme.typography.bodyMedium,
            color = if (state.selectedCount > 0) StarPalette.Text else StarPalette.Muted)
        if (state.selectionNotice.isNotBlank()) {
            Text(state.selectionNotice, style = MaterialTheme.typography.bodySmall, color = StarPalette.Amber)
        }
        Text("格式筛选（JPG+DNG 混拍时只选一种；作用于选图追加与文件夹导入）",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp)) {
            PhotoFormatFilter.LABELS.forEachIndexed { idx, label ->
                val sel = state.formatFilter == idx
                Box(
                    Modifier.clip(RoundedCornerShape(50))
                        .background(if (sel) StarPalette.Accent else StarPalette.Surface2)
                        .border(1.dp, if (sel) StarPalette.Accent else StarPalette.Border,
                            RoundedCornerShape(50))
                        .clickable(enabled = !locked) { onFormatFilter(idx) }
                        .padding(horizontal = 14.dp, vertical = 7.dp)
                ) {
                    Text(label, style = MaterialTheme.typography.labelLarge,
                        color = if (sel) StarPalette.OnAccent else StarPalette.Text)
                }
            }
        }
        OutlinedButton(onClick = onPickFolder, enabled = !locked,
            shape = RoundedCornerShape(14.dp), border = BorderStroke(1.dp, StarPalette.Border),
            modifier = Modifier.fillMaxWidth()) {
            Text("导入文件夹（整层累积，突破单次 100 张）")
        }
        // 体检芯片: 分项显示, 警告异色
        if (state.preflightChips.isNotEmpty()) {
            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp)) {
                state.preflightChips.forEach { chip ->
                    val warn = chip.warning
                    Box(
                        Modifier.clip(RoundedCornerShape(50))
                            .background(if (warn) StarPalette.Amber.copy(alpha = 0.16f) else StarPalette.Surface2)
                            .border(1.dp, if (warn) StarPalette.Amber else StarPalette.Border, RoundedCornerShape(50))
                            .padding(horizontal = 12.dp, vertical = 7.dp)
                    ) {
                        Text("${chip.label} ${chip.value}", style = MaterialTheme.typography.labelLarge,
                            color = if (warn) StarPalette.Amber else StarPalette.Text)
                    }
                }
            }
        } else if (state.selectedCount > 0) {
            Text("体检中…", style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        }
        if (state.selectedCount == 0) {
            Button(onClick = onPickPhotos, enabled = !locked, shape = RoundedCornerShape(14.dp),
                modifier = Modifier.fillMaxWidth().height(48.dp)) { Text("选择照片") }
        } else {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Button(onClick = onAppendPhotos, enabled = !locked, shape = RoundedCornerShape(14.dp),
                    modifier = Modifier.weight(1f).height(48.dp)) { Text("追加照片") }
                OutlinedButton(onClick = { confirmReplace = true }, enabled = !locked,
                    shape = RoundedCornerShape(14.dp), border = BorderStroke(1.dp, StarPalette.Border),
                    modifier = Modifier.weight(1f).height(48.dp)) { Text("重新选择") }
                OutlinedButton(onClick = { confirmClear = true }, enabled = !locked,
                    shape = RoundedCornerShape(14.dp), border = BorderStroke(1.dp, StarPalette.Border),
                    modifier = Modifier.weight(1f).height(48.dp)) { Text("清空") }
            }
            Text(
                when {
                    isPano -> "全景需 2～12 张同相机同焦距、相邻有重叠的照片；追加/单删与堆栈共用同一选图，" +
                        "已选照片进全景不重选。混入错图可单删，不必整组重选。"
                    isTimelapse -> "延时需 ${TimelapseRules.MIN_FRAMES}～${TimelapseRules.MAX_FRAMES} 张同一机位序列；" +
                        "处理时按拍摄时间排序，序列中段帧作对齐与蒙版参考帧，逐帧读 EXIF 方向，" +
                        "横竖混组按基准画布裁切并在诊断中计数。混入错图可单删，不必整组重选。"
                    else -> "处理时按拍摄时间排序，拍摄最早的一张自动作基准帧（地面冻结与对齐的参照）；" +
                        "混入错图可单删，不必整组重选。"
                },
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
            state.photoUris.forEachIndexed { index, uri ->
                Row(verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    PhotoThumb(uri, index, Modifier.width(56.dp))
                    Column(Modifier.weight(1f)) {
                        Text(state.photoNames.getOrElse(index) { "第 ${index + 1} 张" },
                            maxLines = 1, overflow = TextOverflow.Ellipsis,
                            style = MaterialTheme.typography.bodyMedium, color = StarPalette.Text)
                        if (!isPano && !isTimelapse && index == state.referenceIndex) {
                            Text("基准帧", style = MaterialTheme.typography.labelLarge, color = StarPalette.Accent,
                                fontWeight = FontWeight.SemiBold)
                        }
                    }
                    TextButton(onClick = { onRemovePhoto(index) }, enabled = !locked) { Text("删除") }
                }
            }
        }
    }
    // 校准帧折叠槽: 折叠时也显暗/偏/平各张数; 全景/延时不使用校准帧, 不摆空槽
    if (!isPano && !isTimelapse) SectionCard("校准帧（仅 RAW，可选）") {
        Row(
            Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
                .clickable { calibExpanded = !calibExpanded }.padding(vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Text("暗场 ${state.calibDarkCount} · 偏置 ${state.calibBiasCount} · 平场 ${state.calibFlatCount}",
                modifier = Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium,
                color = StarPalette.Text)
            Text(if (calibExpanded) "收起" else "展开", style = MaterialTheme.typography.labelLarge,
                color = StarPalette.Muted)
        }
        if (calibExpanded) {
            Text("暗场扣热噪、偏置扣读出底噪、平场校正暗角；不选也能堆栈，只是少一层校正。" +
                "点某一类重新选择会替换该类已有帧。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
            listOf(
                Triple("dark", "暗场", state.calibDarkCount),
                Triple("bias", "偏置", state.calibBiasCount),
                Triple("flat", "平场", state.calibFlatCount)
            ).forEach { (key, label, count) ->
                Row(verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedButton(onClick = { onPickCalibration(key) }, enabled = !locked,
                        shape = RoundedCornerShape(14.dp), border = BorderStroke(1.dp, StarPalette.Border),
                        modifier = Modifier.weight(1f)) {
                        Text(if (count > 0) "$label $count 张 · 重新选择" else "选择$label")
                    }
                    TextButton(onClick = { onClearCalibrationType(key) },
                        enabled = !locked && count > 0) { Text("清除") }
                }
            }
            OutlinedButton(onClick = onClearCalibration, enabled = !locked &&
                (state.calibDarkCount + state.calibBiasCount + state.calibFlatCount > 0),
                shape = RoundedCornerShape(14.dp), border = BorderStroke(1.dp, StarPalette.Border),
                modifier = Modifier.fillMaxWidth()) { Text("清除全部校准帧") }
        }
    }
    if (confirmReplace) {
        AlertDialog(
            onDismissRequest = { confirmReplace = false },
            title = { Text("重新选择照片？") },
            text = {
                Text(
                    if (isPano) "将整组替换当前 ${state.selectedCount} 张" +
                        (if (state.panoCanSave) "，上一趟全景结果将失效、不能再保存" else "") +
                        "。只想加几张或删错图，请用「追加照片」/单张删除。"
                    else if (isTimelapse) "将整组替换当前 ${state.selectedCount} 张" +
                        (if (state.tlCanSave) "，上一趟延时结果将失效、不能再保存" else "") +
                        "。只想加几张或删错图，请用「追加照片」/单张删除。"
                    else "将整组替换当前 ${state.selectedCount} 张。底图会变，手动涂抹将清除" +
                        (if (state.canSave) "，上一趟结果将失效、不能再保存" else "") +
                        "。只想加几张或删错图，请用「追加照片」/单张删除，涂抹与结果处理会明示保留或失效。")
            },
            confirmButton = {
                TextButton(onClick = { confirmReplace = false; onPickPhotos() }) { Text("整组替换") }
            },
            dismissButton = { TextButton(onClick = { confirmReplace = false }) { Text("取消") } }
        )
    }
    if (confirmClear) {
        AlertDialog(
            onDismissRequest = { confirmClear = false },
            title = { Text("清空已选照片？") },
            text = {
                Text(
                    if (isPano) "将移除当前 ${state.selectedCount} 张" +
                        (if (state.panoCanSave) "，上一趟全景结果将失效、不能再保存" else "") + "。"
                    else if (isTimelapse) "将移除当前 ${state.selectedCount} 张" +
                        (if (state.tlCanSave) "，上一趟延时结果将失效、不能再保存" else "") + "。"
                    else "将移除当前 ${state.selectedCount} 张，手动涂抹将清除" +
                        (if (state.canSave) "，上一趟结果将失效、不能再保存" else "") + "。")
            },
            confirmButton = {
                TextButton(onClick = { confirmClear = false; onClearPhotos() }) { Text("清空") }
            },
            dismissButton = { TextButton(onClick = { confirmClear = false }) { Text("取消") } }
        )
    }
}

@Composable
private fun ParamsStepContent(
    state: StarStackComposeUiState, locked: Boolean,
    onPreset: (QuickPreset) -> Unit, onScenePreset: (ScenePreset) -> Unit = {}, onHorizonChange: (Float) -> Unit,
    onBooleanOption: (String, Boolean) -> Unit, onChoiceOption: (String, Int) -> Unit,
    onSpccHintChange: (String, String) -> Unit, onEditExclusions: () -> Unit,
    onEditMask: () -> Unit, onMaskPaintClear: () -> Unit,
    onResetDefaults: () -> Unit = {},
    onImportNoxPack: () -> Unit = {}
) {
    // v70 第①期参数分组折叠展开状态 (高级默认收起, 其余默认展开), 第②期原样承接。
    var alignExpanded by rememberSaveable { mutableStateOf(true) }
    var synthExpanded by rememberSaveable { mutableStateOf(true) }
    var colorExpanded by rememberSaveable { mutableStateOf(true) }
    var outputExpanded by rememberSaveable { mutableStateOf(true) }
    var advancedExpanded by rememberSaveable { mutableStateOf(false) }
    if (state.selectedCount < 2) {
        Text("尚未选够 2 张照片：参数可先调整，选图后即可开始。校准帧在第①步选图页。",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Amber)
    }
    if (state.dangerItems.isNotEmpty()) {
        SectionCard("危险参数摘要（与出厂默认不同）") {
            state.dangerItems.forEach { item ->
                Text((if (item.level == "red") "● " else "○ ") + item.label,
                    style = MaterialTheme.typography.bodyMedium,
                    color = if (item.level == "red") StarPalette.Amber else StarPalette.Text,
                    fontWeight = FontWeight.SemiBold)
                Text(item.detail, style = MaterialTheme.typography.bodySmall,
                    color = StarPalette.Muted)
            }
            OutlinedButton(onClick = onResetDefaults, enabled = !locked,
                shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth()) {
                Text("一键恢复默认参数")
            }
            Text("不拦截开跑（手动蒙版权重≤1% 除外，开跑前拦截确认）。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        }
    }
    SectionCard("预设") {
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            QuickPreset.values().forEach { preset ->
                OutlinedButton(
                    onClick = { onPreset(preset) },
                    enabled = !locked,
                    shape = RoundedCornerShape(50),
                    border = BorderStroke(1.dp, StarPalette.Border),
                    contentPadding = PaddingValues(horizontal = 8.dp),
                    modifier = Modifier.weight(1f)
                ) { Text(preset.label, maxLines = 1) }
            }
        }
        Text("快速：不做帧质量分析；标准：推荐设置；细节优先：标准加轻度彩噪抑制。预设只改下方参数区已有的开关。",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            ScenePreset.values().forEach { preset ->
                OutlinedButton(
                    onClick = { onScenePreset(preset) },
                    enabled = !locked,
                    shape = RoundedCornerShape(50),
                    border = BorderStroke(1.dp, StarPalette.Border),
                    contentPadding = PaddingValues(horizontal = 8.dp),
                    modifier = Modifier.weight(1f)
                ) { Text(preset.label, maxLines = 1) }
            }
        }
        Text("场景预设：深空/地景/流星一键组合模式与开关；深空背景提取为候选、以实际生效诊断为准。先选场景、再选速度档；速度档不覆盖场景的地面合成/流星加强。",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
    }
SectionCard("参数") {
    if (locked) LockBanner()
    val selectedMode = PhotographyMode.fromWorkflowId(state.mode)
    val drizzleOn = (state.choices["drizzle"] ?: 0) > 0
    val partialOn = (state.choices["partial_mode"] ?: 0) > 0

    ParamGroup("对齐与地景", "地平线 · 地面冻结 · 流星保留 · 选区处理",
        alignExpanded, { alignExpanded = it }) {
        if (state.mode == 0) {
            Text("天空范围 / 地平线", style = MaterialTheme.typography.titleSmall)
            Slider(value = state.horizon.coerceIn(0f, 1f), onValueChange = onHorizonChange,
                enabled = !locked)
            val horizonPct = (state.horizon.coerceIn(0f, 1f) - 0.5f) * 24f
            Text("左移天空区域变小、右移变大；当前偏移 ${if (horizonPct >= 0) "+" else ""}${"%.1f".format(horizonPct)}% 画高（范围 ±12%）。自动识别不准时可用下方手动涂抹修正。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
            if (state.maskPreviewBitmap != null) {
                Image(
                    state.maskPreviewBitmap.asImageBitmap(),
                    contentDescription = "天空蒙版预览，蓝色区域表示参与天空对齐的范围",
                    modifier = Modifier.fillMaxWidth().heightIn(max = 260.dp).clip(RoundedCornerShape(12.dp))
                )
            }
            Text(state.maskInfoText, style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
            if (state.maskPreviewBitmap != null) {
                OutlinedButton(onClick = onEditMask, enabled = !locked,
                    shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth()) {
                    Text(if (state.hasPaint) "修改手动涂抹（已使用）" else "自动识别不准？手动涂抹天空/地景")
                }
                if (state.hasPaint) {
                    TextButton(onClick = onMaskPaintClear, enabled = !locked) { Text("清除涂抹，恢复自动") }
                }
            }
            ToggleRow("地面降噪（多帧时序合成）", "ground_denoise", state, onBooleanOption,
                description = "开：地面用多帧时序合成降噪，地面更干净；关：地面直接用参考帧冻结，纹理原样但噪点和单张一样多。",
                enabled = !locked)
        }
        if (selectedMode.supportsMeteorFusion) {
            ToggleRow(
                if (selectedMode.requiresMeteorFusion) "流星保留（当前模式强制开启）" else "流星保留（最大值融合）",
                "meteor", state, onBooleanOption,
                description = "开：把各帧里一闪而过的流星最大值融合进成片（飞机尾迹也会一并保留）；关：流星会被堆栈当噪声去掉。",
                enabled = !locked && !selectedMode.requiresMeteorFusion
            )
            ChoiceRow("流星加强", "meteor_enhance", listOf("关闭", "仅弱流星", "全部可信"), state, onChoiceOption,
                description = "默认关；开启后只提亮通过置信门的真实流星轨迹（弱档增益最大），飞机/卫星与低置信轨迹不加强。",
                enabled = !locked && (selectedMode.requiresMeteorFusion || state.options["meteor"] == true))
        }
        // 排除区各模式都可编辑: 已设的圈会随本趟下发, 入口不能按模式藏掉。
        OutlinedButton(onClick = onEditExclusions, enabled = !locked, shape = RoundedCornerShape(14.dp),
            modifier = Modifier.fillMaxWidth()) { Text("手动排除区…") }
        Text("在图上圈出不参与流星融合的区域（如飞机航线）。" + state.excludeSummary,
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        if (selectedMode.supportsRawFrameQuality) {
            ChoiceRow("部分冻结选区处理", "partial_mode", listOf("平均", "冻参考帧", "时序中值"), state, onChoiceOption,
                description = "选区来自手动涂抹：平均是多帧平均（现行行为）；冻参考帧保水面纹理/云形、噪点同单张；时序中值去流动云与鬼影。",
                warning = when {
                    partialOn && drizzleOn -> "与 drizzle 不能同开，开始时会明确报错：请关掉 drizzle 或把选区处理改回平均。"
                    partialOn && !state.hasPaint -> "尚未手动涂抹选区：请先涂抹要冻结的区域，否则此项没有选区可作用。"
                    else -> null
                },
                enabled = !locked)
        }
    }

    ParamGroup("合成与降噪", "纯净降噪 · 帧质量 · 星轨 · 速度",
        synthExpanded, { synthExpanded = it }) {
        ToggleRow("纯净降噪（σ 截断 + 背景平滑）", "purity", state, onBooleanOption,
            description = "开：σ 截断剔除异常像素并平滑背景，颗粒更细；关：保留全部像素，弱星更全但噪点更明显。",
            enabled = !locked)
        if (state.options["purity"] == true) {
            ChoiceRow("降噪强度", "denoise_level", listOf("轻", "护暗星", "强"), state, onChoiceOption,
                description = "轻：保留最多细节；护暗星：降噪与暗星保护均衡；强：颗粒最细，但最暗的星可能被抹掉。",
                warning = if ((state.choices["denoise_level"] ?: 0) == 2)
                    "强档可能抹掉最暗的星，弱星变少时请改回护暗星。" else null,
                enabled = !locked)
        }
        if (selectedMode.supportsRawFrameQuality) {
            ToggleRow("单通道色度离群保护", "clip_chroma_guard", state, onBooleanOption,
                description = if (state.options["purity"] == true)
                    "开：σ 截断时额外拦截只在单个颜色通道出现的离群像素，防纯色热噪点与彩色频闪灯绕过亮度裁剪（默认开）；关：只按亮度裁剪，真实彩色瞬变保留更全但彩色噪点可能漏入。"
                    else "纯净降噪已关：σ 截断不执行，本保护本趟不生效、不可调；开纯净降噪后可调。",
                warning = if (state.options["purity"] != true)
                    "纯净降噪已关，本保护本趟不生效。" else null,
                enabled = !locked && state.options["purity"] == true)
            ToggleRow("自动剔除劣质帧", "quality_reject", state, onBooleanOption,
                description = "开：自动去掉云遮、抖动等质量差的帧（RAW）；关：所有帧都参与，坏帧会拉低成片。",
                enabled = !locked)
            ToggleRow("按帧质量加权叠加", "quality_weight", state, onBooleanOption,
                description = "开：清晰帧权重高、差帧权重低（RAW）；关：每帧等权平均。",
                enabled = !locked)
            ToggleRow("逐帧天空背景归一化", "normalize_bg", state, onBooleanOption,
                description = "把每帧天空亮度拉到同一水平再叠加，防拼缝与亮度漂移（RAW，默认开，与引擎默认一致）。注意：引擎恒开此项，此开关暂不能真正关闭，关时成片与开时相同。",
                warning = if (state.options["normalize_bg"] != true)
                    "已关但引擎恒开：本趟仍会做背景归一化，摘要口径不变。" else null,
                enabled = !locked)
            ToggleRow("混合曝光匹配", "exposure_match", state, onBooleanOption,
                description = "开：按未饱和星点亮度对齐不同曝光的帧（RAW）；关：不同曝光直接叠加，亮度不一致会糊在一起。",
                enabled = !locked)
        }
        if (selectedMode.supportsTrailFade) {
            ChoiceRow("星轨渐隐尾迹", "trail_fade", listOf("关闭", "长尾", "中尾", "短尾"), state, onChoiceOption,
                description = "关闭：星轨全程等亮；长/中/短尾：轨迹向一端渐隐，尾越短渐隐越快。",
                enabled = !locked)
            ChoiceRow("星轨缺口填补", "trail_gap_fill", listOf("关闭", "轻度", "中度", "强力"), state, onChoiceOption,
                description = "关闭：帧间缺口原样保留；轻/中/强：插值补齐轨迹断口，补得越满越可能补出假轨迹。",
                warning = if ((state.choices["trail_gap_fill"] ?: 0) == 3)
                    "强力填补可能在云层/遮挡处补出并不存在的轨迹。" else null,
                enabled = !locked)
        }
        ToggleRow("快速模式", "fast", state, onBooleanOption,
            description = "开：跳过部分精细计算，耗时约少三成，细节与降噪略打折；关：全量计算，成片质量优先。",
            enabled = !locked)
    }

    ParamGroup("色彩后期", "去光污染 · 银河 · 调性 · 彩噪",
        colorExpanded, { colorExpanded = it }) {
        ToggleRow("去光污染", "gradient", state, onBooleanOption,
            description = "开：压平城市光晕造成的天空亮度梯度，背景更均匀；关：保留原始天光，亮度不均会留在成片里。",
            enabled = !locked)
        if (state.options["gradient"] == true) {
            // 深空档 (tone_deepsky 开) 引擎跳过天光 glow 减除防星云被扣,
            // 强度档不施加: 禁用并标注, 非深空不变 (不放行 glow)。
            val deepskyGlowSkipped = selectedMode.supportsDeepsky &&
                (state.options["tone_deepsky"] ?: true)
            // 地景线性梯度去除不消费强度档 (批8实测 0/2 档像素同值):
            // 禁用并标注, 不让档位假生效。
            val landscapeLevelUnused = selectedMode == PhotographyMode.LANDSCAPE
            ChoiceRow("去光污染强度", "gradient_level", listOf("轻", "标准", "强"), state, onChoiceOption,
                description = when {
                    deepskyGlowSkipped ->
                        "深空档已跳过天光 glow 减除（防弱星云被当背景扣除），强度档不施加、不可调；只做粗网格拉平。关深空档调性后可调。"
                    landscapeLevelUnused ->
                        "地景模式走线性域梯度去除，不消费强度档，本档位不施加、不可调；纯天空/流星/彗星模式可调。"
                    else -> "轻：只做粗网格拉平；标准：均衡减除天光；强：压得最平，但可能连弥散的弱星云一起压淡。"
                },
                warning = when {
                    deepskyGlowSkipped -> "深空档 glow 减除已跳过，本档位本趟不生效。"
                    landscapeLevelUnused -> "地景模式强度档不施加，本档位本趟不生效。"
                    (state.choices["gradient_level"] ?: 1) == 2 ->
                        "强档可能压淡弥散星云与银河暗部，目标变淡时请改回标准。"
                    else -> null
                },
                enabled = !locked && !deepskyGlowSkipped && !landscapeLevelUnused)
        }
        if (selectedMode.supportsDeepsky) {
            ToggleRow("深空档调性（弱星云拉伸）", "tone_deepsky", state, onBooleanOption,
                description = "开：按深空目标拉伸弱星云与弱星（纯天空模式默认开）；关：用普通调性，弱目标可能被压暗。深空档跳过天光减除、只做粗网格拉平，避免弱星云被当背景扣掉。",
                enabled = !locked)
        }
        ChoiceRow("银河增强", "milky_way", listOf("标准", "强", "关闭"), state, onChoiceOption,
            description = "标准：适度提亮银河结构；强：银河更突出、对比更高；关闭：不做银河增强，画面最素。",
            enabled = !locked)
        ChoiceRow("后期调性", "tone", listOf("自然", "强增强", "关闭"), state, onChoiceOption,
            description = "自然：克制拉伸；强增强：对比与色彩更浓；关闭：不做调性拉伸，成片偏暗偏灰、留给后期软件。",
            enabled = !locked)
        ChoiceRow("彩噪抑制", "chroma_nr", listOf("标准", "加强"), state, onChoiceOption,
            description = "标准：常规抑制彩色噪点；加强：彩噪更少，但星点与星云的真实颜色也会被压淡。",
            enabled = !locked)
    }

    // TIFF 整组才出现口径选择: Siril 等天文软件线性 TIFF16 挂 sRGB
    // ICC 靠文件头分不出来, 自动判定+手动覆盖, 预览亮度即时反映。
    val isTiffGroup = state.photoNames.isNotEmpty() && state.photoNames.all {
        val n = it.lowercase()
        n.endsWith(".tif") || n.endsWith(".tiff")
    }
    if (isTiffGroup) {
        ParamGroup("TIFF 输入口径", "自动判定 · 可手动覆盖", true, {}) {
            ChoiceRow("TIFF 口径", "tiff_domain", listOf("自动", "线性", "已成像 sRGB"),
                state, onChoiceOption,
                description = "自动：浮点/线性 ICC、天文软件（Siril/PixInsight 等）16 位按线性，8 位与 Photoshop/Lightroom 16 位按已成像 sRGB，其余 16 位默认线性。线性：未拉伸数据直通；已成像 sRGB：先做 EOTF 线性化。判错时成片会明显发暗或发灰，可在此手动覆盖，预览亮度随切换变化。",
                warning = when (state.choices["tiff_domain"] ?: 0) {
                    1 -> "已强制线性：若这组其实是已拉伸成片，成片会发灰发亮。"
                    2 -> "已强制已成像 sRGB：若这组其实是 Siril 等导出的线性数据，中间调会被压暗约 6 倍。"
                    else -> null
                },
                enabled = !locked)
            if (state.tiffPreviewBitmap != null) {
                Image(
                    state.tiffPreviewBitmap.asImageBitmap(),
                    contentDescription = "TIFF 口径预览，亮度随口径选择变化",
                    modifier = Modifier.fillMaxWidth().heightIn(max = 260.dp)
                        .clip(RoundedCornerShape(12.dp))
                )
            }
            if (state.tiffDomainNote.isNotEmpty()) {
                Text(state.tiffDomainNote,
                    style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
            }
        }
    }

    ParamGroup("输出", "成片格式与位深",
        outputExpanded, { outputExpanded = it }) {
        ChoiceRow("输出格式", "format", listOf("JPG", "PNG", "TIFF 16 位", "PNG 16 位", "FITS"), state, onChoiceOption,
            description = "JPG 体积小、可直接分享；PNG 无损；TIFF/PNG 16 位与 FITS 保留更多位深，适合后期软件再处理，文件也更大。",
            enabled = !locked)
    }

    ParamGroup("高级", "SPCC · drizzle · HDR · 主暗场（默认收起）",
        advancedExpanded, { advancedExpanded = it }) {
Text("校准帧在第①步选图页的折叠槽里选（暗/偏/平各显张数）；这里是主暗场等高级开关。",
    style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        if (selectedMode.supportsDeepsky) {
            HorizontalDivider(Modifier.padding(vertical = 6.dp), color = StarPalette.Border)
            ToggleRow("主暗场全量相减", "dark_subtract", state, onBooleanOption,
                description = "开：用暗场/偏置帧整帧扣除热噪与辉光；关：校正帧只做热像素修补、偏置扣平场与平场增益。",
                warning = if (state.options["dark_subtract"] == true && !state.hasDarkOrBias)
                    "已开启但未选暗场/偏置帧：开始时会明确报错、不会静默降级，请先选帧或关闭此项。" else null,
                enabled = !locked)
            ChoiceRow("drizzle 超分辨率（实验）", "drizzle", listOf("关", "1.5×", "2×"), state, onChoiceOption,
                description = "关：原分辨率输出；1.5×/2×：利用帧间亚像素抖动在放大网格上重建（实验功能，主机实测细节净增益尚未证明），输出像素数变为 2.25/4 倍，内存峰值约 1.3–1.7GB、临时文件至约 7.3GB，耗时显著增加，检查点自动关闭。",
                warning = if (drizzleOn && (state.options["hdr_bracket"] == true || partialOn))
                    "与 HDR/部分冻结不能同开，开始时会明确报错：请关掉冲突项或关闭 drizzle。" else null,
                enabled = !locked)
            if (drizzleOn) {
                ChoiceRow("drizzle pixfrac", "drizzle_pixfrac",
                    listOf("0.6", "0.7", "0.8", "0.9", "1.0"), state, onChoiceOption,
                    description = "像素滴边长：越小越锐、权重涨落越大；0.7 为实测默认，1.0 最平滑。帧数少或亚像素抖动不足时收益有限，摘要会明示。",
                    enabled = !locked)
            }
            ToggleRow("星色校准 SPCC（Gaia BP-RP 回归）", "spcc", state, onBooleanOption,
                description = "开：用随附 Gaia DR3 基础星表（G≤11）解算星图并按 BP-RP 色指数回归校准星色，需填目标中心坐标，增益只作用天空；关：不校准星色，颜色由调性决定。解算失败回退近似星色并在摘要标注（非 SPCC）。星表数据 © ESA/Gaia DPAC，CC BY-NC。",
                warning = if (state.options["spcc"] == true &&
                    (state.spccHintRaText.isBlank() || state.spccHintDecText.isBlank()))
                    "已开启但中心 RA/Dec 未填全：开始时会被拦截，请填写坐标或关闭 SPCC。" else null,
                enabled = !locked)
            if (state.options["spcc"] == true) {
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedTextField(
                        value = state.spccHintRaText,
                        onValueChange = { onSpccHintChange(it, state.spccHintDecText) },
                        label = { Text("中心 RA") },
                        placeholder = { Text("05:35:17 或 83.82") },
                        singleLine = true,
                        enabled = !locked,
                        modifier = Modifier.weight(1f)
                    )
                    OutlinedTextField(
                        value = state.spccHintDecText,
                        onValueChange = { onSpccHintChange(state.spccHintRaText, it) },
                        label = { Text("中心 Dec") },
                        placeholder = { Text("-05:23:28 或 -5.39") },
                        singleLine = true,
                        enabled = !locked,
                        modifier = Modifier.weight(1f)
                    )
                }
            }
        }
        if (selectedMode.supportsRawFrameQuality) {
            HorizontalDivider(Modifier.padding(vertical = 6.dp), color = StarPalette.Border)
            ToggleRow("背景梯度提取", "bg_extract", state, onBooleanOption,
                description = "关（默认）：成片与既往版本一致。开：多项式+RBF 提取并扣除背景梯度（光污染/月光渐变），星云与星点保留；摘要明示 requested/effective。",
                enabled = !locked)
            ToggleRow("缩星（noX候选）", "star_shrink_nox", state, onBooleanOption,
                description = "关（默认）：成片与既往版本一致。开：noX 分离星层后门控自适应 gamma 压亮星半高（候选档 R5+中心窗+f0.60，验收线未定）；翼部收益未保留，星晕外圈基本不变。需可选包 noX fp16 模型（约 109MB，不随基础包分发，显式导入后校验落盘）；未装包/运行时未就绪时摘要明示 effective=0 与原因，不静默生效。",
                warning = if (state.options["star_shrink_nox"] == true)
                    "候选项已开：翼收益未保留；摘要会明示 requested/effective。" else null,
                enabled = !locked)
            if (state.noxPackLabel.isNotEmpty()) {
                Text(state.noxPackLabel, style = MaterialTheme.typography.bodySmall,
                    color = StarPalette.Muted)
                TextButton(onClick = onImportNoxPack, enabled = !locked) {
                    Text("导入 noX 可选包（本地文件，不联网下载）")
                }
            }
            ToggleRow("AI降噪（mi li候选）", "ai_denoise", state, onBooleanOption,
                description = "关（默认）：成片与既往版本一致，与缩星开关独立。开（实验态）：二趟编排已接线——首趟 AI 关出成品，noX 分离后降噪只施 starless（双开串联 A 序、缩星只施星层），第二趟同帧同参下发；降噪模型 fp16 已内置（2.19MB，自训项目自有，4 通道/sigma MAD 口径、sigma 输入钳 0.06），标准 ORT 运行时接线（arm64）；需 noX 可选包做分离，未装包/地景场景/任一阶段失败时明示 effective=0 与原因（如 no_model_pack）并降级回首趟，不静默替代；真机未验，摘要核 requested/effective。",
                warning = if (state.options["ai_denoise"] == true)
                    "候选项已开：实验态、真机未验；失败将明示降级回首趟，摘要核 requested/effective。" else null,
                enabled = !locked)
            ToggleRow("筛片历史臂（实验）", "screen_history", state, onBooleanOption,
                description = "关（默认）：不使用历史基线，筛片与既往版本一致，diag 三键 0/0/-1 明示。开：用近 3 次同场景成功趟的筛片分数中位数抬高降权线（系数 0.92/0.75，真实坏帧未标定），整组同坏时可能多降权、护栏保底 keep≥3；摘要明示 requested/effective/reason。",
                warning = if (state.options["screen_history"] == true)
                    "实验项已开：系数未真实标定，请看摘要 screen_history_diag。" else null,
                enabled = !locked)
            ToggleRow("Winsorized 离群拒绝（实验）", "reject_winsor", state, onBooleanOption,
                description = "关（默认）：旧单遍 σ 截断，成片与既往版本一致。开：迭代 Winsorized 中心/分通道 σ 再拒绝，强离群（卫星/飞机轨迹）拒绝更干净、误拒大降，但全量验证弱星峰计数下降（M45 prom40 188→165）、耗时增加（Pass B 多读 2 趟帧），收益未定版。",
                warning = if (state.options["reject_winsor"] == true)
                    "实验项已开：弱星可能变少、耗时增加；摘要会明示实际拒绝路径。" else null,
                enabled = !locked)
            ToggleRow("CFA 拜耳域校准", "calib_cfa", state, onBooleanOption,
                description = "开（默认）：选了暗/偏/平校准帧时，去马赛克前逐像素减暗/偏、除全分辨率平场，角部均匀性更好；检测/对齐阶段自动不减 subtract 防临界帧掉帧，错选校准帧会警告。无校准帧时自动跳过、不报错。关：旧 RGB 路径校准（去马赛克后暗场+粗平场）。平场须与亮场同场次、同镜头同焦距拍摄，跨场次借用平场可能过校正（摘要警告会明示）。",
                warning = when {
                    state.options["calib_cfa"] == false ->
                        "CFA 校准已关：将走旧 RGB 校准路径，角部均匀性与坏点处理弱于 CFA 路径。"
                    state.calibDarkCount + state.calibBiasCount + state.calibFlatCount == 0 ->
                        "CFA 校准已开但未选校准帧：本次将自动跳过校准（不报错）。要校准请在第①步选暗场/偏置/平场帧。"
                    else -> null
                },
                enabled = !locked)
            ToggleRow("主偏置相减", "bias_subtract", state, onBooleanOption,
                description = "开（默认）：CFA 校准时主偏置逐像素扣除亮场。关：偏置只用于平场扣偏置与坏点检测、不减亮场（主暗场相减开启且有暗场时不受影响，减暗已含偏置）。检测/对齐阶段引擎已自动不减 subtract 防临界帧掉帧，此开关管累积阶段是否减偏置。",
                warning = if (state.options["bias_subtract"] == false)
                    "主偏置相减已关：亮场偏置图样将保留在成片中，摘要会明示。" else null,
                enabled = !locked)
            ToggleRow("HDR 包围曝光合成", "hdr_bracket", state, onBooleanOption,
                description = "开：高光由短曝帧补、暗部由长曝帧供，包围曝光不削顶（建议中间曝光帧排第一）；关：按普通堆栈合成，亮部可能过曝成纯白。",
                warning = if (state.options["hdr_bracket"] == true && drizzleOn)
                    "与 drizzle 不能同开，开始时会明确报错：请关掉 drizzle 或关闭 HDR。" else null,
                enabled = !locked)
        }
        if (!selectedMode.supportsDeepsky && !selectedMode.supportsRawFrameQuality) {
            Text("当前模式无 SPCC/drizzle/主暗场/HDR 高级项；校准帧在第①步选图页。SPCC/drizzle/主暗场在纯天空/深空，HDR 在星点对齐模式。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        }
    }
}


}


/**
 * v70 第④期全景第②步确认页: 全景没有堆栈参数可调, 只把真实下发口径
 * (张数门槛/单张长边封顶/保存格式在结果页选) 明示, 不摆假开关;
 * 堆栈参数对全景不生效在此说清, 不静默。
 */
/**
 * 进阶延时参数页: 每项一句说明, 危险值红警, 预计时长实时显示。
 * 堆栈参数不作用于延时 (tl_* 独立键), 明示不假装作用。
 */
@Composable
private fun TimelapseParamsContent(
    state: StarStackComposeUiState, locked: Boolean,
    onBooleanOption: (String, Boolean) -> Unit,
    onChoiceOption: (String, Int) -> Unit
) {
    if (locked) LockBanner()
    val params = TimelapseRules.paramsFrom(
        StarStackParameterState(
            mode = state.mode, options = state.options, choices = state.choices))
    val block = TimelapseRules.startBlockReason(state.selectedCount, params)
    val outputFrames = TimelapseRules.outputCount(state.selectedCount, params.stride)
    val duration = TimelapseRules.durationSeconds(state.selectedCount, params)
    SectionCard("延时参数") {
        Text(
            if (state.selectedCount > 0) String.format(
                Locale.US, "已选 %d 张 → 输出 %d 帧 · 预计时长 %.2f 秒（%d fps）",
                state.selectedCount, outputFrames, duration, params.fps)
            else "尚未选图：参数可先调整，选图后显示预计时长。",
            style = MaterialTheme.typography.bodyMedium,
            color = if (block == null) StarPalette.Text else StarPalette.Amber)
        if (block != null) {
            Text(block + "。回第①步追加或删除照片后再开始。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Amber)
        }
        TimelapseRules.warnings(state.selectedCount, params).forEach { ParamWarning(it) }
        ChoiceRow(
            label = "帧率", key = "tl_fps",
            items = TimelapseRules.FPS_OPTIONS.map { "$it fps" },
            state = state, onChange = onChoiceOption,
            description = "每秒播放帧数：12 fps 星空流动更慢、时长更长；30 fps 更顺滑但时长最短。",
            enabled = !locked)
        ChoiceRow(
            label = "分辨率", key = "tl_res",
            items = listOf("720p", "1080p", "原图封顶"),
            state = state, onChange = onChoiceOption,
            description = "短边口径不放大：720p 文件小合成快；1080p 推荐；" +
                "原图封顶短边 ${TimelapseRules.ORIG_SHORT_CAP} px，更慢更占内存。",
            enabled = !locked)
        ChoiceRow(
            label = "抽帧间隔", key = "tl_stride",
            items = TimelapseRules.STRIDE_OPTIONS.map {
                if (it == 1) "每帧" else "每 $it 张取 1"
            },
            state = state, onChange = onChoiceOption,
            description = "跳过部分帧缩短合成时间、加快星空流动；抽得越多时长越短、" +
                "对齐与去闪烁样本越少。",
            enabled = !locked)
    }
    SectionCard("进阶稳像与合成") {
        ToggleRow(
            label = "星点对齐稳像", key = "tl_align", state = state,
            onChange = onBooleanOption,
            description = "逐帧检测星点求相对参考帧的变换，轨迹平滑只去掉机位抖动、" +
                "保留星空自然流动；关掉则抖动原样保留。匹配失败的帧以轨迹插值校正并在诊断计数。",
            enabled = !locked)
        ToggleRow(
            label = "地面冻结", key = "tl_ground_freeze", state = state,
            onChange = onBooleanOption,
            description = "用引擎地景蒙版（AI+DP+手动涂抹）把地面换成时序合成的静止地面，" +
                "天空逐帧对齐后合成；纯天空序列自动不生效并在诊断明示。",
            warning = if (!params.align && params.groundFreeze)
                "星点对齐已关：机位抖动时天空晃而地面不动，地平线处可能相对错动。" else null,
            enabled = !locked)
        ToggleRow(
            label = "去闪烁", key = "tl_deflicker", state = state,
            onChange = onBooleanOption,
            description = "合成后最终画布测视觉亮度，log 均值窗 21 目标多遍迭代，" +
                "增益钳制 0.80–1.25；曝光平稳时自动不校正。增益曲线与范围写入结果诊断。" +
                "关掉则曝光跳变原样保留。",
            enabled = !locked)
        Text(
            "逐帧解码 JPG/DNG/相机 RAW 并逐帧读 EXIF 方向；横竖混组按基准画布 cover 裁切" +
                "并在诊断计数。逐帧流式处理不全载序列，最多 ${TimelapseRules.MAX_FRAMES} 张。" +
                "堆栈的降噪/调性/校准帧参数不作用于延时，切回堆栈模式时原样保留。",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
    }
}

/** 进阶延时第③步: 进度清单/结果页与堆栈/全景同骨架。 */
@Composable
private fun TimelapseResultStepContent(
    state: StarStackComposeUiState,
    onSaveTimelapse: () -> Unit,
    onShareTimelapse: () -> Unit,
    onPlayTimelapse: () -> Unit,
    onCancelTask: () -> Unit,
    onRerunParams: () -> Unit
) {
    when {
        state.isBusy && state.tlPreview == null ->
            TimelapseProgressCard(state, onCancelTask)
        state.tlPreview != null -> TimelapseResultContent(
            state, onSaveTimelapse, onShareTimelapse, onPlayTimelapse, onRerunParams)
        else -> {
            SectionCard("处理") {
                Text(
                    state.tlStatus.ifBlank {
                        "尚未开始合成：选 ${TimelapseRules.MIN_FRAMES}～${TimelapseRules.MAX_FRAMES} 张" +
                            "同一机位序列后在第②步确认参数，点「开始合成延时」，阶段进度会显示在这里。"
                    },
                    style = MaterialTheme.typography.bodyMedium,
                    color = if (state.tlStatus.isBlank()) StarPalette.Muted else StarPalette.Text
                )
                if (state.tlStageVisited.isNotEmpty()) {
                    StageChecklistRows(
                        TimelapseStage.entries.map { it.title to it.subtitle },
                        ProgressStages.statuses(
                            state.tlStageVisited, state.tlCurrentStage, state.tlTerminal)
                    )
                    LogFold(state.tlLog)
                }
            }
        }
    }
}

@Composable
private fun TimelapseProgressCard(state: StarStackComposeUiState, onCancelTask: () -> Unit) {
    var nowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }
    DisposableEffect(state.isBusy) {
        val handler = android.os.Handler(android.os.Looper.getMainLooper())
        val tick = object : Runnable {
            override fun run() {
                nowMs = System.currentTimeMillis()
                handler.postDelayed(this, 1000L)
            }
        }
        handler.post(tick)
        onDispose { handler.removeCallbacks(tick) }
    }
    val elapsedSec = if (state.tlStartedAtMs > 0L)
        ((nowMs - state.tlStartedAtMs) / 1000L).coerceAtLeast(0L) else 0L
    val p = state.tlProgressFraction.coerceIn(0f, 1f)
    SectionCard("合成中") {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
                state.tlStatus.ifBlank { "准备中…" },
                modifier = Modifier.weight(1f), maxLines = 2,
                overflow = TextOverflow.Ellipsis,
                style = MaterialTheme.typography.bodyMedium, color = StarPalette.Text
            )
            Text("${(p * 100).roundToInt()}%", fontFamily = FontFamily.Monospace,
                style = MaterialTheme.typography.titleMedium, color = StarPalette.Accent,
                fontWeight = FontWeight.SemiBold)
        }
        LinearProgressIndicator(
            progress = { p },
            modifier = Modifier.fillMaxWidth().height(6.dp).clip(RoundedCornerShape(3.dp)),
            color = StarPalette.Accent, trackColor = StarPalette.Border
        )
        StageChecklistRows(
            TimelapseStage.entries.map { it.title to it.subtitle },
            ProgressStages.statuses(
                state.tlStageVisited, state.tlCurrentStage, state.tlTerminal)
        )
        Text(
            "共 ${state.selectedCount} 张 · 已用 ${ProgressStages.formatDuration(elapsedSec)}" +
                if (state.isCancelling) " · 正在取消" else "",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted
        )
        Text("请保持应用在前台；逐帧流式处理，取消在帧边界生效。",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        Button(onClick = onCancelTask, enabled = !state.isCancelling,
            shape = RoundedCornerShape(14.dp),
            modifier = Modifier.fillMaxWidth().height(48.dp)) {
            Text(if (state.isCancelling) "正在取消…" else "取消合成")
        }
        LogFold(state.tlLog)
    }
}

@Composable
private fun TimelapseResultContent(
    state: StarStackComposeUiState,
    onSaveTimelapse: () -> Unit,
    onShareTimelapse: () -> Unit,
    onPlayTimelapse: () -> Unit,
    onRerunParams: () -> Unit
) {
    val preview = state.tlPreview ?: return
    var summaryExpanded by rememberSaveable { mutableStateOf(false) }
    SectionCard("延时成片") {
        val videoUri = state.tlVideoUri
        var previewError by remember(videoUri) { mutableStateOf<String?>(null) }
        if (videoUri != null && previewError == null) {
            // 系统 VideoView 预览 (无 ExoPlayer 依赖)。v72.3.1: 错误监听
            // 拦截系统「无法播放此视频」弹窗, 降级参考帧+明示; 点按
            // toggle 播放/暂停 (MediaController 在 Compose 内常不显示);
            // prepared 后定位首帧不自动播 (避免进页即播耗电)。
            AndroidView(
                factory = { context ->
                    VideoView(context).apply {
                        tag = videoUri.toString()
                        setOnErrorListener { _, what, extra ->
                            previewError = "预览播放失败（what=$what extra=$extra），" +
                                "成片文件本身已生成，可点「系统播放器」打开或保存到相册查看。"
                            true
                        }
                        setOnPreparedListener { it.seekTo(1) }
                        setOnClickListener {
                            if (isPlaying) pause() else start()
                        }
                        setVideoURI(videoUri)
                    }
                },
                update = { view ->
                    if (view.tag != videoUri.toString()) {
                        view.tag = videoUri.toString()
                        view.setVideoURI(videoUri)
                    }
                },
                modifier = Modifier.fillMaxWidth()
                    .aspectRatio(preview.width.toFloat() / preview.height.coerceAtLeast(1))
                    .clip(RoundedCornerShape(16.dp)).background(Color.Black)
            )
            Text("点按画面播放/暂停；预览无声，保存后在相册 Movies/StarField。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        } else if (videoUri != null) {
            Image(
                preview.asImageBitmap(), contentDescription = "延时成片参考帧",
                modifier = Modifier.fillMaxWidth()
                    .aspectRatio(preview.width.toFloat() / preview.height.coerceAtLeast(1))
                    .clip(RoundedCornerShape(16.dp)).background(Color.Black)
            )
            Text(previewError ?: "预览不可用。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Amber)
        } else {
            Image(
                preview.asImageBitmap(), contentDescription = "延时成片参考帧",
                modifier = Modifier.fillMaxWidth()
                    .aspectRatio(preview.width.toFloat() / preview.height.coerceAtLeast(1))
                    .clip(RoundedCornerShape(16.dp)).background(Color.Black)
            )
            Text("成片文件不可用，仅显示参考帧；请重新合成。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Amber)
        }
        if (state.tlPreviewNote.isNotBlank()) {
            Text(state.tlPreviewNote,
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Amber)
        }
        if (state.tlResultSize.isNotBlank()) {
            Text("输出 ${state.tlResultSize}",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        }
    }
    SectionCard("合成诊断") {
        if (state.tlStageVisited.isNotEmpty()) {
            StageChecklistRows(
                TimelapseStage.entries.map { it.title to it.subtitle },
                ProgressStages.statuses(
                    state.tlStageVisited, state.tlCurrentStage, state.tlTerminal)
            )
        }
        Row(
            Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
                .clickable { summaryExpanded = !summaryExpanded }.padding(vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Text("诊断摘要（增益曲线/对齐/地面口径）", modifier = Modifier.weight(1f),
                style = MaterialTheme.typography.bodyMedium, color = StarPalette.Text)
            Text(if (summaryExpanded) "收起" else "展开", style = MaterialTheme.typography.labelLarge,
                color = StarPalette.Muted)
        }
        if (summaryExpanded) {
            Text(state.tlSummary.ifBlank { "（无摘要）" },
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        }
        LogFold(state.tlLog)
    }
    SectionCard("下一步") {
        if (state.tlStatus.isNotBlank() && state.tlStatus != "延时合成完成") {
            Text(state.tlStatus, style = MaterialTheme.typography.bodySmall,
                color = StarPalette.Muted)
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Button(onClick = onSaveTimelapse,
                enabled = state.tlCanSave && !state.tlSaving,
                shape = RoundedCornerShape(14.dp),
                modifier = Modifier.weight(1f).height(48.dp)) {
                Text(if (state.tlSaving) "正在保存…" else "保存到相册")
            }
            Button(onClick = onShareTimelapse,
                enabled = state.tlCanSave && !state.tlSaving,
                shape = RoundedCornerShape(14.dp),
                modifier = Modifier.weight(1f).height(48.dp)) {
                Text("分享视频")
            }
        }
        OutlinedButton(onClick = onPlayTimelapse,
            enabled = state.tlVideoUri != null,
            shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth()) {
            Text("用系统播放器打开")
        }
        OutlinedButton(onClick = onRerunParams, enabled = !state.isBusy,
            shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth()) {
            Text("改参数重合成（可对比开/关）")
        }
        Text("本趟已记入历史（缩略图+摘要+原图），可在底栏「历史」点开或重跑；成片本体保存后在相册。",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
    }
}

@Composable
private fun PanoParamsContent(state: StarStackComposeUiState, locked: Boolean) {
    if (locked) LockBanner()
    val block = PanoRules.startBlockReason(state.selectedCount)
    SectionCard("拼接确认") {
        Text("已选 ${state.selectedCount} 张（需 2～12 张）",
            style = MaterialTheme.typography.bodyMedium,
            color = if (block == null) StarPalette.Text else StarPalette.Amber)
        if (block != null) {
            Text(block + "。回第①步追加或删除照片后再开始。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Amber)
        }
        Text("同相机同焦距、相邻照片有重叠时拼接最稳；按星点对齐，找不到重叠的照片引擎会明确报错并指出第几张。",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        Text("单张长边封顶 ${PanoRules.maxDimFor(state.selectedCount)} px" +
            (if (state.selectedCount > 6) "（超过 6 张自动降封顶防内存不足）" else "（6 张以内）") +
            "；DNG/相机 RAW 由引擎直读渲染后拼接。保存格式（JPG/PNG）在结果页选择。",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        Text("堆栈参数（降噪/调性/校准帧等）不作用于全景拼接，切回堆栈模式时原样保留。",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
    }
}

/** v70 第④期全景第③步: 进度清单/结果页与堆栈同骨架。 */
@Composable
private fun PanoResultStepContent(
    state: StarStackComposeUiState,
    onSavePano: (Boolean) -> Unit, onOpenViewer: () -> Unit,
    onOpenViewerAt: (Float) -> Unit, onCancelTask: () -> Unit,
    onRerunParams: () -> Unit
) {
    when {
        state.isBusy && state.panoPreview == null -> PanoProgressCard(state, onCancelTask)
        state.panoPreview != null -> PanoResultContent(
            state, onSavePano, onOpenViewer, onOpenViewerAt, onRerunParams)
        else -> {
            SectionCard("处理") {
                Text(
                    state.panoStatus.ifBlank {
                        "尚未开始拼接：选 2～12 张照片后在第②步确认，点「开始拼接」，阶段进度会显示在这里。"
                    },
                    style = MaterialTheme.typography.bodyMedium,
                    color = if (state.panoStatus.isBlank()) StarPalette.Muted else StarPalette.Text
                )
                if (state.panoStageVisited.isNotEmpty()) {
                    PanoStageChecklist(state)
                    LogFold(state.panoLog)
                }
            }
        }
    }
}

@Composable
private fun PanoProgressCard(state: StarStackComposeUiState, onCancelTask: () -> Unit) {
    var nowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }
    DisposableEffect(state.isBusy) {
        val handler = android.os.Handler(android.os.Looper.getMainLooper())
        val tick = object : Runnable {
            override fun run() {
                nowMs = System.currentTimeMillis()
                handler.postDelayed(this, 1000L)
            }
        }
        handler.post(tick)
        onDispose { handler.removeCallbacks(tick) }
    }
    val elapsedSec = if (state.panoStartedAtMs > 0L)
        ((nowMs - state.panoStartedAtMs) / 1000L).coerceAtLeast(0L) else 0L
    val frameCounter = ProgressStages.frameCounterOf(state.panoStatus)
    SectionCard("拼接中") {
        Text(state.panoStatus.ifBlank { "准备中…" }, maxLines = 2,
            overflow = TextOverflow.Ellipsis,
            style = MaterialTheme.typography.bodyMedium, color = StarPalette.Text)
        // 引擎全景进度无百分比回调: 不编造百分比, 用阶段清单 + 已用时
        LinearProgressIndicator(
            modifier = Modifier.fillMaxWidth().height(6.dp).clip(RoundedCornerShape(3.dp)),
            color = StarPalette.Accent, trackColor = StarPalette.Border
        )
        PanoStageChecklist(state)
        Text(
            buildString {
                if (frameCounter != null) append("帧 ${frameCounter.first} / ${frameCounter.second}")
                else if (state.selectedCount > 0) append("共 ${state.selectedCount} 张（当前阶段不报帧计数）")
                if (isNotEmpty()) append(" · ")
                append("已用 ${ProgressStages.formatDuration(elapsedSec)}")
                if (state.isCancelling) append(" · 正在取消，等引擎在检查点停下")
            },
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted
        )
        Text("可切到后台，处理继续，通知栏显示进度。取消在引擎检查点生效，长阶段可能要等一会。",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        Button(onClick = onCancelTask, enabled = !state.isCancelling,
            shape = RoundedCornerShape(14.dp),
            modifier = Modifier.fillMaxWidth().height(48.dp)) {
            Text(if (state.isCancelling) "正在取消…" else "取消拼接")
        }
        LogFold(state.panoLog)
    }
}

@Composable
private fun PanoResultContent(
    state: StarStackComposeUiState,
    onSavePano: (Boolean) -> Unit, onOpenViewer: () -> Unit,
    onOpenViewerAt: (Float) -> Unit, onRerunParams: () -> Unit
) {
    val preview = state.panoPreview ?: return
    var summaryExpanded by rememberSaveable { mutableStateOf(false) }
    SectionCard("全景成片") {
        Image(
            preview.asImageBitmap(), contentDescription = "全景成片预览，点按全屏放大",
            modifier = Modifier.fillMaxWidth()
                .aspectRatio(preview.width.toFloat() / preview.height.coerceAtLeast(1))
                .clip(RoundedCornerShape(16.dp)).background(Color.Black)
                .clickable { onOpenViewer() }
        )
        Text("点按图片全屏放大。预览为缩小图，保存时按全景全分辨率写出。",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        Text("100% 查看（查看图分辨率）", style = MaterialTheme.typography.bodySmall,
            color = StarPalette.Muted)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            listOf("上部" to 0.25f, "中部" to 0.55f, "下部" to 0.85f).forEach { (label, y) ->
                OutlinedButton(onClick = { onOpenViewerAt(y) }, shape = RoundedCornerShape(14.dp),
                    border = BorderStroke(1.dp, StarPalette.Border),
                    modifier = Modifier.weight(1f)) { Text(label, maxLines = 1) }
            }
        }
    }
    SectionCard("拼接摘要") {
        val facts = remember(state.panoSummary) { PanoSummaryParser.parse(state.panoSummary) }
        val rows = listOfNotNull(
            PanoSummaryParser.framesText(facts)?.let { "拼接张数" to it },
            (facts.outputSize ?: state.panoResultSize.ifBlank { null })?.let {
                "输出" to it + if (facts.cropped) "（已裁掉黑边）" else ""
            },
            PanoSummaryParser.focalText(facts)?.let { "估计焦距" to it.removePrefix("估计焦距 ") },
            if (facts.linkCount > 0) "匹配链接" to "${facts.linkCount} 组（逐组星数/误差见摘要全文）" else null
        )
        if (rows.isEmpty()) {
            Text("摘要里没有可解析的张数/尺寸/焦距，展开下方看引擎摘要原文。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Amber)
        } else {
            rows.forEach { (label, value) ->
                Row {
                    Text(label, modifier = Modifier.width(76.dp),
                        style = MaterialTheme.typography.bodyMedium, color = StarPalette.Muted)
                    Text(value, style = MaterialTheme.typography.bodyMedium, color = StarPalette.Text)
                }
            }
        }
        if (state.panoStageVisited.isNotEmpty()) PanoStageChecklist(state)
        Row(
            Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
                .clickable { summaryExpanded = !summaryExpanded }.padding(vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Text("引擎摘要全文", modifier = Modifier.weight(1f),
                style = MaterialTheme.typography.bodyMedium, color = StarPalette.Text)
            Text(if (summaryExpanded) "收起" else "展开", style = MaterialTheme.typography.labelLarge,
                color = StarPalette.Muted)
        }
        if (summaryExpanded) {
            Text(state.panoSummary.ifBlank { "（无摘要）" },
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        }
        LogFold(state.panoLog)
    }
    SectionCard("下一步") {
        if (state.panoStatus.isNotBlank() && state.panoStatus != "拼接完成") {
            Text(state.panoStatus, style = MaterialTheme.typography.bodySmall,
                color = StarPalette.Muted)
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Button(onClick = { onSavePano(false) },
                enabled = state.panoCanSave && !state.panoSaving,
                shape = RoundedCornerShape(14.dp),
                modifier = Modifier.weight(1f).height(48.dp)) {
                Text(if (state.panoSaving) "正在保存…" else "保存 JPG")
            }
            Button(onClick = { onSavePano(true) },
                enabled = state.panoCanSave && !state.panoSaving,
                shape = RoundedCornerShape(14.dp),
                modifier = Modifier.weight(1f).height(48.dp)) {
                Text(if (state.panoSaving) "正在保存…" else "保存 PNG")
            }
        }
        OutlinedButton(onClick = onRerunParams, enabled = !state.isBusy,
            shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth()) {
            Text("回确认页重拼")
        }
        Text("本趟已记入历史（缩略图+摘要+原图），可在底栏「历史」点开或重跑；成片本体保存后在相册。",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
    }
}

@Composable
private fun ResultStepContent(
    state: StarStackComposeUiState,
    onSave: () -> Unit, onShare: () -> Unit, onTrails: () -> Unit, onOpenViewer: () -> Unit,
    onOpenViewerAt: (Float) -> Unit, onCancelTask: () -> Unit,
    onExportDiag: () -> Unit, onShowDiag: () -> Unit,
    onMeteorVideo: () -> Unit = {}, onStarTrailVideo: () -> Unit = {},
    onScreenExcludeBad: (List<Int>) -> Unit = {},
    onScreenUndoExclude: () -> Unit = {},
    onFeedback: () -> Unit = {},
    onRerunParams: () -> Unit
) {
    when {
        state.isBusy -> ProgressCard(state, onCancelTask)
        state.resultBitmap != null -> ResultContent(
            state, onSave, onShare, onTrails, onOpenViewer, onOpenViewerAt,
            onExportDiag, onShowDiag, onMeteorVideo, onStarTrailVideo,
            onScreenExcludeBad = onScreenExcludeBad,
            onScreenUndoExclude = onScreenUndoExclude,
            onFeedback = onFeedback,
            onRerunParams = onRerunParams
        )
        else -> {
            SectionCard("处理") {
                Text(
                    state.statusText.ifBlank { "尚未开始处理：选图并调整参数后点「开始堆栈」，阶段进度会显示在这里。" },
                    style = MaterialTheme.typography.bodyMedium,
                    color = if (state.statusText.isBlank()) StarPalette.Muted else StarPalette.Text
                )
                if (state.stageVisited.isNotEmpty()) {
                    StageChecklist(state)
                    LogFold(state.progressLog)
                }
                if (state.hasDiag) {
                    OutlinedButton(onClick = onShowDiag, shape = RoundedCornerShape(14.dp),
                        modifier = Modifier.fillMaxWidth()) { Text("查看诊断记录") }
                    OutlinedButton(onClick = onExportDiag, shape = RoundedCornerShape(14.dp),
                        modifier = Modifier.fillMaxWidth()) { Text("导出 diag") }
                }
            }
        }
    }
}

/** v70 第③期进度卡: 阶段清单是全界面唯一进度显示 (底栏已去重复)。 */
@Composable
private fun ProgressCard(state: StarStackComposeUiState, onCancelTask: () -> Unit) {
    // 已用时每秒走动: 准备段无引擎回调时也不冻结 (Handler tick, 不引新依赖)
    var nowMs by remember { mutableLongStateOf(System.currentTimeMillis()) }
    DisposableEffect(state.isBusy) {
        val handler = android.os.Handler(android.os.Looper.getMainLooper())
        val tick = object : Runnable {
            override fun run() {
                nowMs = System.currentTimeMillis()
                handler.postDelayed(this, 1000L)
            }
        }
        handler.post(tick)
        onDispose { handler.removeCallbacks(tick) }
    }
    val p = state.progress.coerceIn(0f, 1f)
    val elapsedSec = if (state.taskStartedAtMs > 0L)
        ((nowMs - state.taskStartedAtMs) / 1000L).coerceAtLeast(0L) else 0L
    val frameCounter = ProgressStages.frameCounterOf(state.statusText)
    SectionCard("处理中") {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(
                ProgressStages.cleanProgressText(state.statusText).ifBlank { "准备中…" },
                modifier = Modifier.weight(1f), maxLines = 2, overflow = TextOverflow.Ellipsis,
                style = MaterialTheme.typography.bodyMedium, color = StarPalette.Text
            )
            Text("${(p * 100).roundToInt()}%", fontFamily = FontFamily.Monospace,
                style = MaterialTheme.typography.titleMedium, color = StarPalette.Accent,
                fontWeight = FontWeight.SemiBold)
        }
        LinearProgressIndicator(
            progress = { p },
            modifier = Modifier.fillMaxWidth().height(6.dp).clip(RoundedCornerShape(3.dp)),
            color = StarPalette.Accent, trackColor = StarPalette.Border
        )
        StageChecklist(state)
        Text(
            buildString {
                if (frameCounter != null) append("帧 ${frameCounter.first} / ${frameCounter.second}")
                else if (state.selectedCount > 0) append("共 ${state.selectedCount} 张（当前阶段不报帧计数）")
                if (isNotEmpty()) append(" · ")
                append("已用 ${ProgressStages.formatDuration(elapsedSec)}")
                append(" · ")
                append(
                    if (state.isCancelling) "正在取消，等引擎在检查点停下"
                    else ProgressStages.etaText(elapsedSec, p) ?: "剩余时间估算中"
                )
            },
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted
        )
        Text("可切到后台，处理继续，通知栏显示进度。取消在引擎检查点生效，长阶段可能要等一会。",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        // 准备段 (semantic 生成中) 取消 = 放弃启动: 生成本身不可中断,
        // 生成结束后不开始堆栈, 文案明示, 不再是点了无动作的按钮。
        Button(onClick = onCancelTask,
            enabled = !state.isCancelling,
            shape = RoundedCornerShape(14.dp),
            modifier = Modifier.fillMaxWidth().height(48.dp)) {
            Text(when {
                state.isCancelling && state.stackStartPending -> "正在放弃启动…"
                state.isCancelling -> "正在取消…"
                state.stackStartPending -> "取消准备（放弃启动）"
                else -> "取消堆栈"
            })
        }
        LogFold(state.progressLog)
    }
}

/** 阶段清单: 已完成/进行中/等待中/本次未进行/中断于此, 按实际回调如实呈现。 */
@Composable
private fun StageChecklist(state: StarStackComposeUiState) {
    StageChecklistRows(
        StackStage.entries.map { it.title to it.subtitle },
        ProgressStages.statuses(state.stageVisited, state.currentStage, state.taskTerminal)
    )
}

/** 全景阶段清单: 与堆栈同一呈现口径, 阶段表换全景四阶段。 */
@Composable
private fun PanoStageChecklist(state: StarStackComposeUiState) {
    StageChecklistRows(
        PanoStage.entries.map { it.title to it.subtitle },
        ProgressStages.statuses(state.panoStageVisited, state.panoCurrentStage, state.panoTerminal)
    )
}

@Composable
private fun StageChecklistRows(stages: List<Pair<String, String>>, statuses: List<StageStatus>) {
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        stages.forEachIndexed { index, stage ->
            val status = statuses[index]
            Row(verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                Text(
                    when (status) {
                        StageStatus.DONE -> "✓"
                        StageStatus.CURRENT -> "●"
                        StageStatus.INTERRUPTED -> "✕"
                        else -> "○"
                    },
                    color = when (status) {
                        StageStatus.DONE, StageStatus.CURRENT -> StarPalette.Accent
                        StageStatus.INTERRUPTED -> StarPalette.Danger
                        else -> StarPalette.Muted
                    },
                    style = MaterialTheme.typography.labelLarge,
                    fontWeight = FontWeight.SemiBold
                )
                Column(Modifier.weight(1f)) {
                    Text(stage.first, style = MaterialTheme.typography.bodyMedium,
                        color = if (status == StageStatus.WAITING || status == StageStatus.NOT_RUN)
                            StarPalette.Muted else StarPalette.Text,
                        fontWeight = if (status == StageStatus.CURRENT)
                            FontWeight.SemiBold else FontWeight.Normal)
                    Text(stage.second, style = MaterialTheme.typography.bodySmall,
                        color = StarPalette.Muted)
                }
                Text(
                    when (status) {
                        StageStatus.DONE -> "已完成"
                        StageStatus.CURRENT -> "进行中"
                        StageStatus.WAITING -> "等待中"
                        StageStatus.NOT_RUN -> "本次未进行"
                        StageStatus.INTERRUPTED -> "中断于此"
                    },
                    style = MaterialTheme.typography.labelLarge,
                    color = when (status) {
                        StageStatus.CURRENT -> StarPalette.Accent
                        StageStatus.INTERRUPTED -> StarPalette.Danger
                        else -> StarPalette.Muted
                    }
                )
            }
        }
    }
}

/** 进度日志折叠: 默认收起, 展开看去重后的最近进度行。 */
@Composable
private fun LogFold(lines: List<String>) {
    if (lines.isEmpty()) return
    var expanded by rememberSaveable { mutableStateOf(false) }
    Row(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
            .clickable { expanded = !expanded }.padding(vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Text("处理日志（${lines.size} 行）", modifier = Modifier.weight(1f),
            style = MaterialTheme.typography.bodyMedium, color = StarPalette.Text)
        Text(if (expanded) "收起" else "展开", style = MaterialTheme.typography.labelLarge,
            color = StarPalette.Muted)
    }
    if (expanded) {
        Column(
            Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
                .background(StarPalette.Bg).border(1.dp, StarPalette.Border, RoundedCornerShape(12.dp))
                .padding(12.dp),
            verticalArrangement = Arrangement.spacedBy(2.dp)
        ) {
            lines.forEach { line ->
                Text(line, style = MaterialTheme.typography.bodySmall,
                    fontFamily = FontFamily.Monospace, color = StarPalette.Muted)
            }
        }
    }
}

/** v70 第③期结果页: 成片全图 + 长按/分割线对比 + 100% 快捷位 + 诊断摘要卡。 */
@Composable
private fun ResultContent(
    state: StarStackComposeUiState,
    onSave: () -> Unit, onShare: () -> Unit, onTrails: () -> Unit, onOpenViewer: () -> Unit,
    onOpenViewerAt: (Float) -> Unit, onExportDiag: () -> Unit, onShowDiag: () -> Unit,
    onMeteorVideo: () -> Unit = {}, onStarTrailVideo: () -> Unit = {},
    onScreenExcludeBad: (List<Int>) -> Unit = {},
    onScreenUndoExclude: () -> Unit = {},
    onFeedback: () -> Unit = {},
    onRerunParams: () -> Unit
) {
    val result = state.resultBitmap ?: return
    var splitMode by remember(result) { mutableStateOf(false) }
    var summaryExpanded by rememberSaveable { mutableStateOf(false) }
    if (state.checklist.isNotEmpty()) {
        var checklistExpanded by rememberSaveable { mutableStateOf(false) }
        SectionCard("生效对账") {
            Row(
                Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
                    .clickable { checklistExpanded = !checklistExpanded }
                    .padding(vertical = 4.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Text(EffectiveChecklist.barText(state.checklist),
                    modifier = Modifier.weight(1f),
                    style = MaterialTheme.typography.bodyMedium,
                    color = if (EffectiveChecklist.notEffectiveCount(state.checklist) > 0)
                        StarPalette.Amber else StarPalette.Text,
                    fontWeight = FontWeight.SemiBold)
                Text(if (checklistExpanded) "收起" else "展开",
                    style = MaterialTheme.typography.labelLarge, color = StarPalette.Muted)
            }
            if (checklistExpanded) {
                state.checklist.forEach { e ->
                    Text(
                        "${e.label}：请求=${e.requested} 生效=${e.effective}" +
                            if (e.reason.isNotEmpty())
                                " 原因=${EffectiveChecklist.reasonLabel(e.reason)}" else "",
                        style = MaterialTheme.typography.bodySmall,
                        color = if (e.notEffective) StarPalette.Amber else StarPalette.Muted)
                    if (e.detail.isNotEmpty()) {
                        Text(e.detail, style = MaterialTheme.typography.bodySmall,
                            color = StarPalette.Muted)
                    }
                }
            }
        }
    }
    SectionCard("成片") {
        CompareImage(
            after = result,
            before = state.resultBeforeBitmap,
            splitMode = splitMode,
            onTap = onOpenViewer
        )
        if (state.resultBeforeBitmap != null) {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedButton(onClick = { splitMode = false }, shape = RoundedCornerShape(14.dp),
                    border = BorderStroke(1.dp, if (!splitMode) StarPalette.Accent else StarPalette.Border),
                    modifier = Modifier.weight(1f)) { Text("长按看单张") }
                OutlinedButton(onClick = { splitMode = true }, shape = RoundedCornerShape(14.dp),
                    border = BorderStroke(1.dp, if (splitMode) StarPalette.Accent else StarPalette.Border),
                    modifier = Modifier.weight(1f)) { Text("分割线对比") }
            }
            Text(
                if (splitMode) "拖动分割线：线左为单张原图、线右为成片（同缩放同框）；点按图片全屏放大。"
                else "长按图片看单张原图、松开回成片；点按全屏放大。单张为系统/引擎解码，色调与成片不同。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted
            )
        } else {
            Text(
                state.resultBeforeNote.ifBlank { "单张对比不可用：原图未保留。" } +
                    "点按图片全屏放大看成片。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Amber
            )
        }
        // 100% 快捷位: 在全屏查看器里以查看图 100% 聚焦对应纵向位置
        Text("100% 查看（查看图分辨率）", style = MaterialTheme.typography.bodySmall,
            color = StarPalette.Muted)
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            listOf("星点" to 0.25f, "地平线" to 0.55f, "地面" to 0.85f).forEach { (label, y) ->
                OutlinedButton(onClick = { onOpenViewerAt(y) }, shape = RoundedCornerShape(14.dp),
                    border = BorderStroke(1.dp, StarPalette.Border),
                    modifier = Modifier.weight(1f)) { Text(label, maxLines = 1) }
            }
        }
    }
    SectionCard("诊断摘要") {
        val facts = remember(state.resultSummary) { SummaryFactsParser.parse(state.resultSummary) }
        val rows = listOfNotNull(
            SummaryFactsParser.validFramesText(facts)?.let { "有效帧" to it },
            SummaryFactsParser.residualText(facts)?.let { "对齐残差" to it },
            SummaryFactsParser.totalTimeText(facts)?.let { "耗时" to it },
            listOfNotNull(facts.outputSize, state.resultFormatText.ifBlank { null })
                .joinToString(" · ").takeIf { it.isNotBlank() }?.let { "输出" to it }
        )
        if (rows.isEmpty()) {
            Text("摘要里没有可解析的有效帧/残差/耗时/输出，展开下方看引擎摘要原文。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Amber)
        } else {
            rows.forEach { (label, value) ->
                Row {
                    Text(label, modifier = Modifier.width(76.dp),
                        style = MaterialTheme.typography.bodyMedium, color = StarPalette.Muted)
                    Text(value, style = MaterialTheme.typography.bodyMedium, color = StarPalette.Text)
                }
            }
        }
        if (state.stageVisited.isNotEmpty()) StageChecklist(state)
        Row(
            Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
                .clickable { summaryExpanded = !summaryExpanded }.padding(vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Text("引擎摘要全文", modifier = Modifier.weight(1f),
                style = MaterialTheme.typography.bodyMedium, color = StarPalette.Text)
            Text(if (summaryExpanded) "收起" else "展开", style = MaterialTheme.typography.labelLarge,
                color = StarPalette.Muted)
        }
        if (summaryExpanded) {
            Text(state.resultSummary.ifBlank { "（无摘要）" },
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        }
        LogFold(state.progressLog)
    }
    ScreenBadFramesCard(state, onScreenExcludeBad, onScreenUndoExclude)
    SectionCard("下一步") {
        if (state.trailCount > 0) {
            OutlinedButton(onClick = onTrails, enabled = !state.trailsBusy && !state.isBusy,
                shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth()) {
                Text("轨迹清单（${state.trailCount} 条）：选择保留/去掉")
            }
        }
        if (state.meteorVideoCount > 0) {
            OutlinedButton(onClick = onMeteorVideo,
                enabled = !state.videoBusy && !state.isBusy && !state.trailsBusy,
                shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth()) {
                Text("生成流星雨视频（${state.meteorVideoCount} 条流星，飞行器已排除）")
            }
            Text("流星按真实帧序划过、余迹衰减消退；短弱流星低于轨迹长度门不进视频。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        }
        if (state.starTrailVideoFrames >= 10) {
            OutlinedButton(onClick = onStarTrailVideo,
                enabled = !state.videoBusy && !state.isBusy,
                shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth()) {
                Text("生成星轨视频（${state.starTrailVideoFrames} 帧生长）")
            }
            Text("星轨随时间逐帧生长延长，结尾定格完整星轨成图。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        }
        if (state.videoStatus.isNotBlank()) {
            Text(state.videoStatus, style = MaterialTheme.typography.bodySmall)
        }
        Button(onClick = onSave, enabled = state.canSave, shape = RoundedCornerShape(14.dp),
            modifier = Modifier.fillMaxWidth().height(48.dp)) { Text("保存到相册") }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            OutlinedButton(onClick = onShare, enabled = state.canShare,
                shape = RoundedCornerShape(14.dp), modifier = Modifier.weight(1f)) {
                Text("打包分享", maxLines = 1)
            }
            OutlinedButton(onClick = onRerunParams, shape = RoundedCornerShape(14.dp),
                modifier = Modifier.weight(1f)) { Text("改参数重跑", maxLines = 1) }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            OutlinedButton(onClick = onShowDiag, enabled = state.hasDiag,
                shape = RoundedCornerShape(14.dp), modifier = Modifier.weight(1f)) {
                Text("诊断全文", maxLines = 1)
            }
            OutlinedButton(onClick = onExportDiag, enabled = state.hasDiag,
                shape = RoundedCornerShape(14.dp), modifier = Modifier.weight(1f)) {
                Text("导出 diag", maxLines = 1)
            }
        }
        if (!state.hasDiag) {
            Text("本趟没有诊断记录可导出。", style = MaterialTheme.typography.bodySmall,
                color = StarPalette.Muted)
        }
        OutlinedButton(onClick = onFeedback, shape = RoundedCornerShape(14.dp),
            modifier = Modifier.fillMaxWidth()) { Text("反馈问题") }
        Text("一键打包 diag/summary/崩溃日志/版本与设备信息（约 150KB），成图默认不带；分享或点上传后才发送。",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        if (state.shareStatus.isNotBlank()) {
            Text(state.shareStatus, style = MaterialTheme.typography.bodySmall)
        }
    }
}

/**
 * 筛片坏帧区块: 展示引擎逐帧评分标记 (建议排除/降权 + 中文原因),
 * 一键排除只排入下一趟 (screen_exclude + screen_apply), 本趟成片不变;
 * 参考帧与受保护帧 (流星帧免疫) 永不进名单。无筛片数据时整卡不展示。
 */
@Composable
private fun ScreenBadFramesCard(
    state: StarStackComposeUiState,
    onScreenExcludeBad: (List<Int>) -> Unit,
    onScreenUndoExclude: () -> Unit
) {
    if (state.screenFrames.isEmpty() && state.screenExcludeList.isEmpty() &&
        state.screenUndoList.isEmpty()) return
    val bad = remember(state.screenFrames) { ScreenLogic.badFrames(state.screenFrames) }
    val candidates = remember(state.screenFrames, state.screenProtectList) {
        ScreenLogic.oneClickExcludeList(state.screenFrames, state.screenProtectList)
    }
    val markedExclude = state.screenFrames.count { it.isExclude }
    val skippedProtected = (markedExclude - candidates.size).coerceAtLeast(0)
    SectionCard("筛片（逐帧评分）") {
        val counts = ScreenLogic.countsText(state.screenFrames)
        if (counts.isNotEmpty()) {
            Text(counts, style = MaterialTheme.typography.bodyMedium, color = StarPalette.Text)
        }
        if (state.screenCountsText.isNotBlank()) {
            Text("引擎计数：${state.screenCountsText}",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        }
        if (state.scoreBaselineText.isNotBlank()) {
            Text("评分基线：${state.scoreBaselineText}",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        }
        if (bad.isEmpty()) {
            Text("未发现建议排除或降权的帧。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        } else {
            Text("坏帧标记 ${bad.size} 张（本趟未自动删除，确认后下趟生效）：",
                style = MaterialTheme.typography.bodyMedium, color = StarPalette.Text)
            bad.take(30).forEach { frame ->
                Row(verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text("●",
                        color = if (frame.action == ScreenAction.EXCLUDE)
                            StarPalette.Danger else StarPalette.Amber,
                        style = MaterialTheme.typography.labelLarge)
                    Text(ScreenLogic.frameLine(frame), modifier = Modifier.weight(1f),
                        style = MaterialTheme.typography.bodySmall, color = StarPalette.Text)
                }
            }
            if (bad.size > 30) {
                Text("其余 ${bad.size - 30} 张未展开，一键排除仍包含全部建议排除帧。",
                    style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
            }
        }
        if (skippedProtected > 0) {
            Text("参考帧/受保护帧（流星帧免疫）不会被一键排除，已跳过 $skippedProtected 张标记。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Amber)
        }
        if (candidates.isNotEmpty()) {
            val alreadyQueued = state.screenExcludeList == candidates
            Button(onClick = { onScreenExcludeBad(candidates) },
                enabled = !state.isBusy && !alreadyQueued,
                shape = RoundedCornerShape(14.dp),
                modifier = Modifier.fillMaxWidth().height(48.dp)) {
                Text(if (alreadyQueued) "已排入一键排除（${candidates.size} 张）"
                    else "一键排除建议排除的 ${candidates.size} 张（下趟生效）")
            }
            Text("一键排除会在下趟开启应用筛片标记：名单内帧排除，降权标记帧同时按引擎标记降权；本趟成片不变，点「改参数重跑」后开始堆栈生效。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        }
        if (state.screenExcludeList.isNotEmpty()) {
            Text("已选排除 ${state.screenExcludeList.size} 张（引擎帧序 " +
                state.screenExcludeList.joinToString(", ") { "#$it" } +
                "）：下趟及后续重跑生效，直到撤销或改选照片。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Amber)
            OutlinedButton(onClick = onScreenUndoExclude, enabled = !state.isBusy,
                shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth()) {
                Text("撤销一键排除")
            }
        } else if (state.screenUndoList.isNotEmpty()) {
            Text("已排入撤销 ${state.screenUndoList.size} 张：下趟恢复这些帧参与堆栈。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        }
        if (state.screenNotice.isNotBlank()) {
            Text(state.screenNotice, style = MaterialTheme.typography.bodySmall,
                color = StarPalette.Amber)
        }
    }
}

/**
 * 成片/单张同框对比: 长按显示单张、松开恢复; 分割线模式拖动分界,
 * 线左单张、线右成片。两图画入同一矩形 (同缩放), 画幅不同时明示。
 */
@Composable
private fun CompareImage(
    after: Bitmap,
    before: Bitmap?,
    splitMode: Boolean,
    onTap: () -> Unit
) {
    var showBefore by remember(after, before) { mutableStateOf(false) }
    var split by remember(after) { mutableFloatStateOf(0.5f) }
    val afterImage = remember(after) { after.asImageBitmap() }
    val beforeImage = remember(before) { before?.asImageBitmap() }
    val aspect = after.width.toFloat() / after.height.coerceAtLeast(1)
    val aspectMismatch = before != null &&
        kotlin.math.abs(before.width.toFloat() / before.height.coerceAtLeast(1) - aspect) > aspect * 0.01f
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Box(
            Modifier.fillMaxWidth().aspectRatio(aspect)
                .clip(RoundedCornerShape(16.dp)).background(Color.Black).clipToBounds()
                .pointerInput(after, before, splitMode) {
                    if (splitMode && before != null) {
                        detectTapGestures(onTap = { offset ->
                            split = (offset.x / size.width).coerceIn(0.02f, 0.98f)
                        })
                    } else {
                        detectTapGestures(onPress = {
                            if (before == null) {
                                if (tryAwaitRelease()) onTap()
                            } else {
                                val downAt = System.currentTimeMillis()
                                var pressed = true
                                val handler = android.os.Handler(android.os.Looper.getMainLooper())
                                handler.postDelayed({ if (pressed) showBefore = true }, 350L)
                                val released = tryAwaitRelease()
                                pressed = false
                                val wasShowing = showBefore
                                showBefore = false
                                if (released && !wasShowing &&
                                    System.currentTimeMillis() - downAt < 350L
                                ) onTap()
                            }
                        })
                    }
                }
                .pointerInput(after, before, splitMode) {
                    if (splitMode && before != null) {
                        detectHorizontalDragGestures { change, dragAmount ->
                            split = (split + dragAmount / size.width).coerceIn(0.02f, 0.98f)
                            change.consume()
                        }
                    }
                }
        ) {
            Canvas(Modifier.fillMaxSize()) {
                val dstSize = IntSize(size.width.roundToInt(), size.height.roundToInt())
                drawImage(afterImage, dstOffset = IntOffset.Zero, dstSize = dstSize)
                if (beforeImage != null && splitMode) {
                    clipRect(right = size.width * split) {
                        drawImage(beforeImage, dstOffset = IntOffset.Zero, dstSize = dstSize)
                    }
                    val x = size.width * split
                    drawLine(Color.White, Offset(x, 0f), Offset(x, size.height), 2.dp.toPx())
                    drawCircle(Color.White, 14.dp.toPx(), Offset(x, size.height / 2f))
                    drawCircle(StarPalette.Accent, 5.dp.toPx(), Offset(x, size.height / 2f))
                } else if (beforeImage != null && showBefore) {
                    drawImage(beforeImage, dstOffset = IntOffset.Zero, dstSize = dstSize)
                }
            }
            val tag = when {
                splitMode && before != null -> "左：单张 · 右：成片"
                showBefore -> "单张原图"
                else -> "成片"
            }
            Box(
                Modifier.align(Alignment.TopStart).padding(10.dp)
                    .clip(RoundedCornerShape(50)).background(Color.Black.copy(alpha = 0.55f))
                    .padding(horizontal = 10.dp, vertical = 4.dp)
            ) {
                Text(tag, color = Color.White, style = MaterialTheme.typography.labelLarge)
            }
        }
        if (aspectMismatch) {
            Text("单张与成片画幅不同（如 drizzle 放大），对比按同框缩放，细节位置可能不完全对齐。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Amber)
        }
    }
}

@Composable
private fun HistoryContent(
    state: StarStackComposeUiState, locked: Boolean,
    onOpenCurrentResult: (HistoryCardUi) -> Unit, onRerun: (String) -> Unit,
    onDelete: (String) -> Unit
) {
    var detail by remember { mutableStateOf<HistoryCardUi?>(null) }
    var confirmDelete by remember { mutableStateOf<HistoryCardUi?>(null) }
    Text("历史", style = MaterialTheme.typography.titleLarge, color = StarPalette.Text,
        fontWeight = FontWeight.SemiBold)
    Text("保留最近 20 趟的缩略图与摘要；成片本体不保留，保存过的成片在相册里。",
        style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
    if (state.historyCards.isEmpty()) {
        SectionCard("最近处理") {
            Text("暂无成功处理记录。完成一次堆栈或全景拼接后，这里会出现缩略图卡片。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        }
    }
    state.historyCards.forEach { card ->
        Card(
            modifier = Modifier.fillMaxWidth(),
            shape = RoundedCornerShape(20.dp),
            colors = CardDefaults.cardColors(containerColor = StarPalette.Surface),
            border = BorderStroke(1.dp,
                if (card.isCurrentResult) StarPalette.Accent else StarPalette.Border)
        ) {
            Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    val thumb = card.thumb
                    if (thumb != null) {
                        Image(thumb.asImageBitmap(), contentDescription = "历史成片缩略图",
                            contentScale = ContentScale.Crop,
                            modifier = Modifier.width(104.dp).height(72.dp)
                                .clip(RoundedCornerShape(12.dp)))
                    } else {
                        Box(
                            Modifier.width(104.dp).height(72.dp).clip(RoundedCornerShape(12.dp))
                                .background(StarPalette.Surface2)
                                .border(1.dp, StarPalette.Border, RoundedCornerShape(12.dp))
                                .padding(8.dp),
                            contentAlignment = Alignment.Center
                        ) {
                            Text(card.thumbNote, style = MaterialTheme.typography.bodySmall,
                                color = StarPalette.Muted, textAlign = TextAlign.Center)
                        }
                    }
                    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        Text(card.modeTitle + if (card.isCurrentResult) "（本次成片）" else "",
                            style = MaterialTheme.typography.titleMedium, color = StarPalette.Text,
                            fontWeight = FontWeight.SemiBold)
                        Text(card.timeText, style = MaterialTheme.typography.bodySmall,
                            color = StarPalette.Muted)
                        Text(
                            listOfNotNull(card.countText, card.detailText)
                                .joinToString(" · ").ifBlank { "张数/细节未记录" },
                            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted
                        )
                    }
                }
                if (!card.canRerun) {
                    Text("旧记录未保存原照片，不能重跑；可查看摘要或删除。",
                        style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
                }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedButton(
                        onClick = { if (card.isCurrentResult) onOpenCurrentResult(card) else detail = card },
                        shape = RoundedCornerShape(14.dp), modifier = Modifier.weight(1f)
                    ) { Text(if (card.isCurrentResult) "看成片" else "查看", maxLines = 1) }
                    OutlinedButton(
                        onClick = { onRerun(card.runId) },
                        enabled = card.canRerun && !locked,
                        shape = RoundedCornerShape(14.dp), modifier = Modifier.weight(1f)
                    ) { Text("重跑", maxLines = 1) }
                    OutlinedButton(
                        onClick = { confirmDelete = card },
                        shape = RoundedCornerShape(14.dp),
                        border = BorderStroke(1.dp, StarPalette.Danger),
                        modifier = Modifier.weight(1f)
                    ) { Text("删除", maxLines = 1, color = StarPalette.Danger) }
                }
            }
        }
    }
    detail?.let { card ->
        AlertDialog(
            onDismissRequest = { detail = null },
            title = { Text("${card.modeTitle} · ${card.timeText}") },
            text = {
                Column(
                    Modifier.verticalScroll(rememberScrollState()),
                    verticalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    val thumb = card.thumb
                    if (thumb != null) {
                        Image(thumb.asImageBitmap(), contentDescription = "历史成片缩略图",
                            modifier = Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)))
                    } else {
                        Text(card.thumbNote, style = MaterialTheme.typography.bodySmall,
                            color = StarPalette.Amber)
                    }
                    Text("成片本体未保留（只保留缩略图与摘要）；保存过的成片在相册里。",
                        style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
                    Text(card.summary, style = MaterialTheme.typography.bodySmall)
                }
            },
            confirmButton = { TextButton(onClick = { detail = null }) { Text("关闭") } }
        )
    }
    confirmDelete?.let { card ->
        AlertDialog(
            onDismissRequest = { confirmDelete = null },
            title = { Text("删除这条历史？") },
            text = { Text("${card.modeTitle} · ${card.timeText} 的缩略图与摘要将被删除，相册里已保存的成片不受影响。") },
            confirmButton = {
                TextButton(onClick = { onDelete(card.runId); confirmDelete = null }) {
                    Text("删除", color = StarPalette.Danger)
                }
            },
            dismissButton = { TextButton(onClick = { confirmDelete = null }) { Text("取消") } }
        )
    }
}

@Composable
private fun MineContent(
    state: StarStackComposeUiState, locked: Boolean, currentEntryTitle: String,
    onRecommended: () -> Unit, onAbout: () -> Unit, onDiagnostics: () -> Unit,
    onExportDiag: () -> Unit, onFeedback: () -> Unit = {}
) {
    SectionCard("设置") {
        Text("当前模式：$currentEntryTitle。模式与参数会自动保存，下次打开从「继续上次」恢复；" +
            "已选照片与成片只保留在本次会话。参数在向导第②步调整，每项带说明。",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        OutlinedButton(onClick = onRecommended, enabled = !locked,
            shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth()) {
            Text("恢复推荐设置")
        }
        if (locked) {
            Text("处理中参数已锁定，恢复推荐设置等本趟结束后再用。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Amber)
        }
    }
    SectionCard("诊断") {
        Text("每趟堆栈生成诊断记录（参数、输入校验、引擎逐帧结果）。完成时不再自动弹出盖住成片，" +
            "在结果页诊断卡或这里点开。",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        OutlinedButton(onClick = onDiagnostics, shape = RoundedCornerShape(14.dp),
            modifier = Modifier.fillMaxWidth()) { Text("查看上次诊断记录") }
        OutlinedButton(onClick = onExportDiag, enabled = state.hasDiag,
            shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth()) {
            Text("导出 diag")
        }
        if (!state.hasDiag) {
            Text("暂无诊断记录：完成一次堆栈后会自动生成。",
                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        }
    }
    SectionCard("关于") {
        Text(state.versionText, style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        OutlinedButton(onClick = onAbout, shape = RoundedCornerShape(14.dp),
            modifier = Modifier.fillMaxWidth()) { Text("关于 / 开源署名") }
        OutlinedButton(onClick = onFeedback, shape = RoundedCornerShape(14.dp),
            modifier = Modifier.fillMaxWidth()) { Text("反馈问题") }
        Text("打包 diag/summary/崩溃日志/版本与设备信息（约 150KB），成图默认不带；分享或点上传后才发送。",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
    }
}

@Composable
private fun ExcludeEditorDialog(
    bitmap: Bitmap,
    initialCircles: List<List<Float>>,
    onDone: (List<List<Float>>) -> Unit,
    onCancel: () -> Unit
) {
    var circles by remember(bitmap) { mutableStateOf(initialCircles) }
    var radius by remember(bitmap) { mutableFloatStateOf(0.08f) }
    val image = remember(bitmap) { bitmap.asImageBitmap() }
    AlertDialog(
        onDismissRequest = onCancel,
        title = { Text("手动排除区") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("点按图片添加圆形排除区。红圈内不参与流星融合，圆的大小可用下方滑杆调整。", style = MaterialTheme.typography.bodySmall)
                BoxWithConstraints(
                    Modifier.fillMaxWidth().height(340.dp).pointerInput(bitmap, radius) {
                        detectTapGestures { tap ->
                            val scale = min(size.width.toFloat() / bitmap.width, size.height.toFloat() / bitmap.height)
                            val drawW = bitmap.width * scale
                            val drawH = bitmap.height * scale
                            val left = (size.width - drawW) / 2f
                            val top = (size.height - drawH) / 2f
                            val x = (tap.x - left) / drawW
                            val y = (tap.y - top) / drawH
                            if (x in 0f..1f && y in 0f..1f) circles = circles + listOf(listOf(x, y, radius))
                        }
                    }
                ) {
                    Canvas(Modifier.fillMaxSize()) {
                        val scale = min(size.width / bitmap.width, size.height / bitmap.height)
                        val drawW = bitmap.width * scale
                        val drawH = bitmap.height * scale
                        val left = (size.width - drawW) / 2f
                        val top = (size.height - drawH) / 2f
                        drawImage(image, dstOffset = IntOffset(left.roundToInt(), top.roundToInt()),
                            dstSize = IntSize(drawW.roundToInt(), drawH.roundToInt()))
                        circles.forEach { c ->
                            if (c.size >= 3) {
                                val center = Offset(left + c[0] * drawW, top + c[1] * drawH)
                                val r = c[2] * drawW
                                drawCircle(Color(0x44FF3030), r, center)
                                drawCircle(Color(0xFFFF3030), r, center, style = Stroke(width = 2.dp.toPx()))
                            }
                        }
                    }
                }
                Text("圆半径：画面宽度的 ${(radius * 100).roundToInt()}%", style = MaterialTheme.typography.bodySmall)
                Slider(value = radius, onValueChange = { radius = it }, valueRange = 0.02f..0.22f)
                Text("当前 ${circles.size} 个排除区", style = MaterialTheme.typography.labelMedium)
            }
        },
        confirmButton = { TextButton(onClick = { onDone(circles) }) { Text("完成") } },
        dismissButton = {
            Column(horizontalAlignment = Alignment.End) {
                Row {
                    TextButton(onClick = { if (circles.isNotEmpty()) circles = circles.dropLast(1) }) { Text("撤销") }
                    TextButton(onClick = { circles = emptyList<List<Float>>() }) { Text("清空") }
                }
                TextButton(onClick = onCancel) { Text("取消") }
            }
        }
    )
}

@Composable
private fun PhotoThumb(uri: Uri, index: Int, modifier: Modifier) {
    val context = LocalContext.current
    var bmp by remember(uri) { mutableStateOf<Bitmap?>(null) }
    // 缩略图在后台线程加载；失败（DNG/提供方不支持/API<29）就保留序号占位，不影响处理。
    DisposableEffect(uri) {
        var alive = true
        val worker = Thread {
            val b = try {
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    context.contentResolver.loadThumbnail(uri, android.util.Size(192, 192), null)
                } else null
            } catch (_: Throwable) {
                null
            }
            if (alive) bmp = b
        }
        worker.isDaemon = true
        worker.start()
        onDispose { alive = false }
    }
    val shape = RoundedCornerShape(12.dp)
    Box(
        modifier.height(56.dp).clip(shape).background(StarPalette.Surface2).border(1.dp, StarPalette.Border, shape),
        contentAlignment = Alignment.Center
    ) {
        val b = bmp
        if (b != null) {
            Image(b.asImageBitmap(), contentDescription = "第 ${index + 1} 张缩略图",
                contentScale = ContentScale.Crop, modifier = Modifier.fillMaxSize())
        } else {
            Text("${index + 1}", color = StarPalette.Muted, style = MaterialTheme.typography.labelLarge)
        }
    }
}


/** 入口图标: 深空与纯天空同引擎, 图标加弥散圈区分档位。 */
@Composable
private fun ModeEntryIcon(entry: StackModeEntry, tint: Color, modifier: Modifier) {
    if (entry == StackModeEntry.DEEPSKY) {
        Canvas(modifier) {
            val w = size.width; val h = size.height; val sw = w * 0.08f
            drawCircle(tint.copy(alpha = 0.35f), radius = w * 0.34f, center = Offset(w * 0.5f, h * 0.52f))
            drawLine(tint, Offset(w * 0.28f, h * 0.52f), Offset(w * 0.72f, h * 0.52f), sw, StrokeCap.Round)
            drawLine(tint, Offset(w * 0.5f, h * 0.30f), Offset(w * 0.5f, h * 0.74f), sw, StrokeCap.Round)
            drawCircle(tint, radius = w * 0.05f, center = Offset(w * 0.84f, h * 0.16f))
        }
    } else {
        ModeIcon(
            when (entry) {
                StackModeEntry.LANDSCAPE -> PhotographyMode.LANDSCAPE
                StackModeEntry.SKY -> PhotographyMode.SKY
                StackModeEntry.TRAILS -> PhotographyMode.TRAILS
                StackModeEntry.PANORAMA -> PhotographyMode.PANORAMA
                StackModeEntry.TIMELAPSE -> PhotographyMode.TIMELAPSE
                else -> PhotographyMode.METEOR // 流星/彗星共用斜线星图标
            }, tint, modifier)
    }
}

/** 简笔图标（Canvas 自绘，避免引入 material-icons-extended）。 */
@Composable
private fun ModeIcon(mode: PhotographyMode, tint: Color, modifier: Modifier) {
    Canvas(modifier) {
        val w = size.width
        val h = size.height
        val sw = w * 0.08f
        when (mode) {
            PhotographyMode.LANDSCAPE -> {
                val ridge = Path().apply {
                    moveTo(0f, h * 0.88f)
                    lineTo(w * 0.30f, h * 0.50f)
                    lineTo(w * 0.48f, h * 0.72f)
                    lineTo(w * 0.68f, h * 0.38f)
                    lineTo(w, h * 0.88f)
                    close()
                }
                drawPath(ridge, tint)
                drawCircle(tint, radius = w * 0.06f, center = Offset(w * 0.78f, h * 0.16f))
                drawCircle(tint, radius = w * 0.04f, center = Offset(w * 0.30f, h * 0.20f))
            }
            PhotographyMode.SKY -> {
                fun star(cx: Float, cy: Float, r: Float) {
                    drawLine(tint, Offset(cx - r, cy), Offset(cx + r, cy), sw, StrokeCap.Round)
                    drawLine(tint, Offset(cx, cy - r), Offset(cx, cy + r), sw, StrokeCap.Round)
                }
                star(w * 0.40f, h * 0.45f, w * 0.30f)
                star(w * 0.80f, h * 0.20f, w * 0.12f)
                star(w * 0.78f, h * 0.78f, w * 0.10f)
            }
            PhotographyMode.TRAILS -> {
                val c = Offset(w * 0.5f, h * 0.92f)
                listOf(0.35f, 0.62f, 0.88f).forEach { r ->
                    drawArc(
                        color = tint, startAngle = 200f, sweepAngle = 140f, useCenter = false,
                        topLeft = Offset(c.x - w * r, c.y - w * r), size = androidx.compose.ui.geometry.Size(w * r * 2f, w * r * 2f),
                        style = Stroke(width = sw, cap = StrokeCap.Round)
                    )
                }
            }
            PhotographyMode.TIMELAPSE -> {
                // 胶片框 + 播放三角 + 星点: 延时视频
                drawRect(tint, topLeft = Offset(w * 0.08f, h * 0.14f),
                    size = androidx.compose.ui.geometry.Size(w * 0.84f, h * 0.72f),
                    style = Stroke(width = sw))
                val play = Path().apply {
                    moveTo(w * 0.42f, h * 0.34f)
                    lineTo(w * 0.42f, h * 0.66f)
                    lineTo(w * 0.68f, h * 0.50f)
                    close()
                }
                drawPath(play, tint)
                drawCircle(tint, radius = w * 0.045f, center = Offset(w * 0.22f, h * 0.28f))
                drawCircle(tint, radius = w * 0.045f, center = Offset(w * 0.80f, h * 0.72f))
            }
            PhotographyMode.PANORAMA -> {
                // 两张错开的画框表示多图拼接
                drawRect(tint.copy(alpha = 0.55f), topLeft = Offset(w * 0.04f, h * 0.30f),
                    size = androidx.compose.ui.geometry.Size(w * 0.56f, h * 0.52f), style = Stroke(width = sw))
                drawRect(tint, topLeft = Offset(w * 0.40f, h * 0.14f),
                    size = androidx.compose.ui.geometry.Size(w * 0.56f, h * 0.52f), style = Stroke(width = sw))
                drawCircle(tint, radius = w * 0.05f, center = Offset(w * 0.68f, h * 0.40f))
            }
            else -> {
                drawLine(tint, Offset(w * 0.12f, h * 0.14f), Offset(w * 0.70f, h * 0.72f), sw, StrokeCap.Round)
                drawLine(tint.copy(alpha = 0.55f), Offset(w * 0.04f, h * 0.30f), Offset(w * 0.40f, h * 0.66f), sw * 0.7f, StrokeCap.Round)
                drawCircle(tint, radius = w * 0.11f, center = Offset(w * 0.76f, h * 0.78f))
            }
        }
    }
}

@Composable
private fun SectionCard(title: String, content: @Composable ColumnScope.() -> Unit) {
    Card(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(20.dp),
        colors = CardDefaults.cardColors(containerColor = StarPalette.Surface),
        border = BorderStroke(1.dp, StarPalette.Border)
    ) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(title, style = MaterialTheme.typography.titleSmall, color = StarPalette.Accent,
                fontWeight = FontWeight.SemiBold)
            content()
        }
    }
}

/** 运行中锁定明示: 参数改动不影响本趟。 */
@Composable
private fun LockBanner() {
    Box(
        Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
            .background(StarPalette.Amber.copy(alpha = 0.14f))
            .border(1.dp, StarPalette.Amber, RoundedCornerShape(12.dp))
            .padding(horizontal = 12.dp, vertical = 8.dp)
    ) {
        Text("运行中参数已锁定，改动不影响本趟；本趟结束后可继续调整。",
            style = MaterialTheme.typography.bodySmall, color = StarPalette.Amber)
    }
}

/** 参数分组折叠: 标题行点按展开/收起, 展开状态由调用方 rememberSaveable 持有。 */
@Composable
private fun ParamGroup(
    title: String,
    subtitle: String,
    expanded: Boolean,
    onExpandedChange: (Boolean) -> Unit,
    content: @Composable ColumnScope.() -> Unit
) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(
            Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp))
                .clickable { onExpandedChange(!expanded) }.padding(vertical = 6.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Column(Modifier.weight(1f)) {
                Text(title, style = MaterialTheme.typography.titleSmall, color = StarPalette.Accent,
                    fontWeight = FontWeight.SemiBold)
                Text(subtitle, style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
            }
            Text(if (expanded) "收起" else "展开", style = MaterialTheme.typography.labelLarge,
                color = StarPalette.Muted)
        }
        if (expanded) content()
        HorizontalDivider(Modifier.padding(vertical = 2.dp), color = StarPalette.Border)
    }
}

/** 危险值行内红警 (与涂抹权重 0% 警告同规格)。 */
@Composable
private fun ParamWarning(text: String) {
    Text("注意：" + text, style = MaterialTheme.typography.bodySmall, color = StarPalette.Danger)
}

@Composable
private fun ToggleRow(
    label: String,
    key: String,
    state: StarStackComposeUiState,
    onChange: (String, Boolean) -> Unit,
    description: String? = null,
    warning: String? = null,
    enabled: Boolean = true
) {
    val checked = state.options[key] ?: false
    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Row(
            Modifier.fillMaxWidth().clickable(enabled = enabled) { onChange(key, !checked) }.padding(vertical = 2.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Text(label, modifier = Modifier.weight(1f).padding(end = 12.dp), style = MaterialTheme.typography.bodyMedium,
                color = if (enabled) StarPalette.Text else StarPalette.Muted)
            Switch(checked = checked, onCheckedChange = { onChange(key, it) }, enabled = enabled)
        }
        if (description != null) {
            Text(description, style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        }
        if (warning != null) ParamWarning(warning)
    }
}

@Composable
private fun ChoiceRow(
    label: String,
    key: String,
    items: List<String>,
    state: StarStackComposeUiState,
    onChange: (String, Int) -> Unit,
    description: String? = null,
    warning: String? = null,
    enabled: Boolean = true
) {
    val selected = (state.choices[key] ?: 0).coerceIn(items.indices)
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        if (items.size <= 4) {
            // 少量选项：分段选择器（自绘，避免依赖实验性 SegmentedButton API）
            Text(label, style = MaterialTheme.typography.bodyMedium,
                color = if (enabled) StarPalette.Text else StarPalette.Muted)
            val shape = RoundedCornerShape(12.dp)
            Row(Modifier.fillMaxWidth().clip(shape).background(StarPalette.Bg).border(1.dp, StarPalette.Border, shape).padding(3.dp)) {
                items.forEachIndexed { index, item ->
                    val isSel = index == selected
                    Box(
                        Modifier.weight(1f).clip(RoundedCornerShape(9.dp))
                            .background(if (isSel) StarPalette.Accent.copy(alpha = if (enabled) 1f else 0.45f) else Color.Transparent)
                            .clickable(enabled = enabled) { onChange(key, index) }
                            .padding(vertical = 8.dp),
                        contentAlignment = Alignment.Center
                    ) {
                        Text(item, maxLines = 1, style = MaterialTheme.typography.labelLarge,
                            color = if (isSel) StarPalette.OnAccent else StarPalette.Muted.copy(alpha = if (enabled) 1f else 0.5f),
                            fontWeight = if (isSel) FontWeight.SemiBold else FontWeight.Normal)
                    }
                }
            }
        } else {
            var expanded by remember(key) { mutableStateOf(false) }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(label, modifier = Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium,
                    color = if (enabled) StarPalette.Text else StarPalette.Muted)
                Box {
                    TextButton(onClick = { expanded = true }, enabled = enabled) { Text(items[selected]) }
                    DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
                        items.forEachIndexed { index, item ->
                            DropdownMenuItem(text = { Text(item) }, onClick = { expanded = false; onChange(key, index) })
                        }
                    }
                }
            }
        }
        if (description != null) {
            Text(description, style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
        }
        if (warning != null) ParamWarning(warning)
    }
}
