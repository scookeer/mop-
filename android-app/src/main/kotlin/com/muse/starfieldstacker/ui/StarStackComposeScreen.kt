package com.muse.starfieldstacker.ui

import com.muse.starfieldstacker.PhotographyMode
import com.muse.starfieldstacker.QuickPreset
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
import androidx.compose.foundation.gestures.detectTapGestures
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
 */
data class StarStackComposeUiState(
    val versionText: String = "星野堆栈",
    val selectedCount: Int = 0,
    val selectedSummary: String = "尚未选择照片",
    val mode: Int = 0,
    val horizon: Float = 0.5f,
    val maskPreviewBitmap: Bitmap? = null,
    val maskInfoText: String = "选择照片后生成天空蒙版预览",
    val options: Map<String, Boolean> = emptyMap(),
    val choices: Map<String, Int> = emptyMap(),
    val calibrationSummary: String = "未添加校正帧",
    val excludeSummary: String = "未设置手动排除区",
    val advancedExpanded: Boolean = false,
    val isBusy: Boolean = false,
    val isCancelling: Boolean = false,
    val progress: Float = 0f,
    val statusText: String = "",
    val resultSummary: String = "",
    val historyItems: List<String> = emptyList(),
    val shareStatus: String = "",
    val resultBitmap: Bitmap? = null,
    val canSave: Boolean = false,
    val canShare: Boolean = false,
    val trailCount: Int = 0,
    val trailsBusy: Boolean = false,
    val excludeEditorBitmap: Bitmap? = null,
    val excludeEditorCircles: List<List<Float>> = emptyList(),
    /** v67.4.6: 首页缩略图条（选图顺序的前几张）；为空或加载失败时显示序号占位。 */
    val thumbnailUris: List<Uri> = emptyList(),
    /** 全屏查看：成片与单张原图；viewerAfter 非空时打开查看器。 */
    val viewerAfter: Bitmap? = null,
    val viewerBefore: Bitmap? = null,
    /** 手动涂抹蒙版：paintBase 非空时打开编辑器。 */
    val paintBase: Bitmap? = null,
    val paintCells: ByteArray? = null,
    val paintW: Int = 0,
    val paintH: Int = 0,
    val paintWeight: Float = 1f,
    val hasPaint: Boolean = false,
    val spccHintRaText: String = "",
    val spccHintDecText: String = ""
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

/**
 * 六个迁移区域的统一 Compose 页面：照片、模式/蒙版、常用参数、
 * 高级参数、处理状态/结果、工具/关于。回调由 Activity 实现。
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun StarStackComposeScreen(
    state: StarStackComposeUiState,
    onPickPhotos: () -> Unit,
    onModeChange: (Int) -> Unit,
    onHorizonChange: (Float) -> Unit,
    onBooleanOption: (String, Boolean) -> Unit,
    onChoiceOption: (String, Int) -> Unit,
    onSpccHintChange: (String, String) -> Unit = { _, _ -> },
    onAdvancedExpanded: (Boolean) -> Unit,
    onPickCalibration: (String) -> Unit,
    onClearCalibration: () -> Unit,
    onEditExclusions: () -> Unit,
    onExcludeEditorDone: (List<List<Float>>) -> Unit,
    onExcludeEditorCancel: () -> Unit,
    onStartOrCancel: () -> Unit,
    onSave: () -> Unit,
    onShare: () -> Unit,
    onTrails: () -> Unit,
    onRecommended: () -> Unit,
    onPreset: (QuickPreset) -> Unit,
    onAbout: () -> Unit,
    onDiagnostics: () -> Unit,
    onOpenViewer: () -> Unit = {},
    onCloseViewer: () -> Unit = {},
    onEditMask: () -> Unit = {},
    onMaskPaintDone: (ByteArray, Float) -> Unit = { _, _ -> },
    onMaskPaintCancel: () -> Unit = {},
    onMaskPaintClear: () -> Unit = {},
    onPano: () -> Unit = {},
    modifier: Modifier = Modifier
) {
    var showMore by rememberSaveable { mutableStateOf(false) }
    MaterialTheme(colorScheme = StarColorScheme) {
        if (showMore) {
            MoreSettingsSheet(
                state = state,
                onDismiss = { showMore = false },
                onBooleanOption = onBooleanOption,
                onChoiceOption = onChoiceOption,
                onSpccHintChange = onSpccHintChange,
                onPickCalibration = onPickCalibration,
                onClearCalibration = onClearCalibration,
                onEditExclusions = onEditExclusions
            )
        }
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
                    colors = TopAppBarDefaults.topAppBarColors(
                        containerColor = StarPalette.Bg,
                        titleContentColor = StarPalette.Text
                    )
                )
            },
            bottomBar = { BottomActionBar(state, onStartOrCancel) },
            modifier = modifier
        ) { insets ->
            Column(
                Modifier.fillMaxSize().padding(insets).verticalScroll(rememberScrollState())
                    .padding(horizontal = 16.dp, vertical = 12.dp),
                verticalArrangement = Arrangement.spacedBy(14.dp)
            ) {
                SectionCard("照片") {
                    if (state.selectedCount > 0) {
                        PhotoStrip(state.thumbnailUris, state.selectedCount)
                    }
                    Text(state.selectedSummary, style = MaterialTheme.typography.bodyMedium,
                        color = if (state.selectedCount > 0) StarPalette.Text else StarPalette.Muted)
                    if (state.selectedCount > 0) {
                        OutlinedButton(onClick = onPickPhotos, enabled = !state.isBusy,
                            shape = RoundedCornerShape(50),
                            border = BorderStroke(1.dp, StarPalette.Border),
                            modifier = Modifier.fillMaxWidth()) { Text("重新选择照片") }
                    } else {
                        Button(onClick = onPickPhotos, enabled = !state.isBusy,
                            shape = RoundedCornerShape(14.dp),
                            modifier = Modifier.fillMaxWidth().height(48.dp)) { Text("选择照片") }
                    }
                }

                SectionCard("预设") {
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        QuickPreset.values().forEach { preset ->
                            OutlinedButton(
                                onClick = { onPreset(preset) },
                                enabled = !state.isBusy,
                                shape = RoundedCornerShape(50),
                                border = BorderStroke(1.dp, StarPalette.Border),
                                contentPadding = PaddingValues(horizontal = 8.dp),
                                modifier = Modifier.weight(1f)
                            ) { Text(preset.label, maxLines = 1) }
                        }
                    }
                    Text("快速：不做帧质量分析；标准：推荐设置；细节优先：标准加轻度彩噪抑制。预设只改“更多设置”里已有的开关。",
                        style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
                }

                SectionCard("摄影模式") {
                    val modes = PhotographyMode.selectable
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        modes.forEach { mode ->
                            ModeTile(
                                mode = mode,
                                selected = mode != PhotographyMode.PANORAMA && state.mode == mode.workflowId,
                                // 全景是独立流程（自带选图与进度），点按直接进入，不切换堆栈模式
                                onClick = {
                                    if (mode == PhotographyMode.PANORAMA) onPano()
                                    else onModeChange(mode.workflowId)
                                },
                                modifier = Modifier.weight(1f)
                            )
                        }
                    }
                    val current = PhotographyMode.fromWorkflowId(state.mode)
                    Text(current.title + "：" + current.description, style = MaterialTheme.typography.bodySmall,
                        color = StarPalette.Muted)
                    if (state.mode == PhotographyMode.COMET.workflowId) {
                        Text("彗星双栈：先用上方通用选图选同一组帧，再点开始堆栈；同一组帧跑星空对齐栈与彗星对齐栈，蒙版内替换合成。彗核自动定位（首末帧弥散峰），定位不可靠时会报错而非硬跑。",
                            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
                    }
                    if (state.mode == PhotographyMode.METEOR.workflowId) {
                        Text("流星摄影使用纯天空星点对齐，并自动开启流星保留融合。它与普通纯天空模式共用底层对齐引擎。",
                            style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
                    }
                    if (state.mode == 0) {
                        HorizontalDivider(Modifier.padding(vertical = 6.dp), color = StarPalette.Border)
                        Text("天空范围 / 地平线", style = MaterialTheme.typography.titleSmall)
                        Slider(value = state.horizon.coerceIn(0f, 1f), onValueChange = onHorizonChange)
                        Text("左移：天空区域变小。右移：天空区域变大。", style = MaterialTheme.typography.bodySmall,
                            color = StarPalette.Muted)
                        if (state.maskPreviewBitmap != null) {
                            Image(
                                state.maskPreviewBitmap.asImageBitmap(),
                                contentDescription = "天空蒙版预览，蓝色区域表示参与天空对齐的范围",
                                modifier = Modifier.fillMaxWidth().heightIn(max = 260.dp).clip(RoundedCornerShape(12.dp))
                            )
                        }
                        Text(state.maskInfoText, style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
                        if (state.maskPreviewBitmap != null) {
                            OutlinedButton(onClick = onEditMask, enabled = !state.isBusy,
                                shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth()) {
                                Text(if (state.hasPaint) "修改手动涂抹（已使用）" else "自动识别不准？手动涂抹天空/地景")
                            }
                            if (state.hasPaint) {
                                TextButton(onClick = onMaskPaintClear, enabled = !state.isBusy) { Text("清除涂抹，恢复自动") }
                            }
                        }
                    }
                }

                SectionCard("常用设置") {
                    ToggleRow("去光污染", "gradient", state, onBooleanOption)
                    if (state.options["gradient"] == true) {
                        ChoiceRow("去光污染强度（纯天空/流星）", "gradient_level", listOf("轻", "标准", "强"), state, onChoiceOption)
                    }
                    val selectedMode = PhotographyMode.fromWorkflowId(state.mode)
                    if (selectedMode.supportsMeteorFusion) {
                        ToggleRow(
                            if (selectedMode.requiresMeteorFusion) "流星保留（当前模式强制开启）" else "流星保留（最大值融合）",
                            "meteor", state, onBooleanOption,
                            enabled = !selectedMode.requiresMeteorFusion
                        )
                    }
                    ToggleRow("纯净降噪（σ 截断 + 背景平滑）", "purity", state, onBooleanOption)
                    if (state.options["purity"] == true) {
                        ChoiceRow("降噪强度", "denoise_level", listOf("轻", "护暗星", "强"), state, onChoiceOption)
                    }
                    ToggleRow("快速模式（耗时约少三成）", "fast", state, onBooleanOption)
                    ChoiceRow("银河增强", "milky_way", listOf("标准", "强", "关闭"), state, onChoiceOption)
                    ChoiceRow("输出格式", "format", listOf("JPG", "PNG", "TIFF 16 位", "PNG 16 位", "FITS 16 位"), state, onChoiceOption)
                    HorizontalDivider(Modifier.padding(vertical = 4.dp), color = StarPalette.Border)
                    Row(
                        Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).clickable { showMore = true }
                            .padding(vertical = 8.dp),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Column(Modifier.weight(1f)) {
                            Text("更多设置", style = MaterialTheme.typography.bodyLarge)
                            Text("校正帧 · 帧质量 · 后期调性 · 彩噪抑制 · 排除区",
                                style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
                        }
                        Text("›", style = MaterialTheme.typography.headlineSmall, color = StarPalette.Muted)
                    }
                }

                SectionCard("处理结果") {
                    if (state.statusText.isNotBlank()) Text(state.statusText, style = MaterialTheme.typography.bodyMedium)
                    if (state.resultBitmap != null) {
                        Image(state.resultBitmap.asImageBitmap(), contentDescription = "堆栈结果预览",
                            modifier = Modifier.fillMaxWidth().heightIn(max = 360.dp).clip(RoundedCornerShape(16.dp))
                                .clickable { onOpenViewer() })
                        Text("点按图片：放大查看 / 对比单张原图", style = MaterialTheme.typography.bodySmall,
                            color = StarPalette.Muted)
                    } else if (state.statusText.isBlank() && state.resultSummary.isBlank()) {
                        Text("处理完成后，成片和摘要显示在这里。", style = MaterialTheme.typography.bodySmall,
                            color = StarPalette.Muted)
                    }
                    if (state.resultSummary.isNotBlank()) Text(state.resultSummary, style = MaterialTheme.typography.bodySmall)
                    if (state.trailCount > 0) {
                        OutlinedButton(onClick = onTrails, enabled = !state.trailsBusy && !state.isBusy,
                            shape = RoundedCornerShape(14.dp), modifier = Modifier.fillMaxWidth()) {
                            Text("轨迹清单（${state.trailCount} 条）：选择保留/去掉")
                        }
                    }
                    Button(onClick = onSave, enabled = state.canSave, shape = RoundedCornerShape(14.dp),
                        modifier = Modifier.fillMaxWidth().height(48.dp)) { Text("保存到相册") }
                    OutlinedButton(onClick = onShare, enabled = state.canShare, shape = RoundedCornerShape(14.dp),
                        modifier = Modifier.fillMaxWidth()) { Text("打包分享本趟（自检 + 诊断）") }
                    if (state.shareStatus.isNotBlank()) Text(state.shareStatus, style = MaterialTheme.typography.bodySmall)
                }

                SectionCard("最近处理") {
                    Text("仅保留本机处理时间与摘要，不保存照片或预览图。", style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant)
                    if (state.historyItems.isEmpty()) {
                        Text("暂无成功处理记录", style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant)
                    } else {
                        state.historyItems.forEachIndexed { index, item ->
                            Text(item, style = MaterialTheme.typography.bodySmall)
                            if (index != state.historyItems.lastIndex) {
                                HorizontalDivider(Modifier.padding(vertical = 4.dp))
                            }
                        }
                    }
                }

                SectionCard("工具与关于") {
                    OutlinedButton(onClick = onRecommended, modifier = Modifier.fillMaxWidth()) { Text("恢复推荐设置") }
                    OutlinedButton(onClick = onAbout, modifier = Modifier.fillMaxWidth()) { Text("关于 / 开源署名") }
                    OutlinedButton(onClick = onDiagnostics, modifier = Modifier.fillMaxWidth()) { Text("查看上次诊断记录") }
                }
                Spacer(Modifier.height(8.dp))
            }
        }
        state.viewerAfter?.let { after ->
            ResultViewerDialog(after, state.viewerBefore, onCloseViewer)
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
private fun PhotoStrip(uris: List<Uri>, total: Int) {
    val shown = uris.take(5)
    val extra = (total - shown.size).coerceAtLeast(0)
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
        if (shown.isEmpty()) {
            // 没有 URI（例如从任务快照恢复）：只显示张数
            Box(
                Modifier.height(56.dp).weight(1f).clip(RoundedCornerShape(12.dp)).background(StarPalette.Surface2)
                    .border(1.dp, StarPalette.Border, RoundedCornerShape(12.dp)),
                contentAlignment = Alignment.Center
            ) { Text("$total 张", color = StarPalette.Muted) }
        } else {
            shown.forEachIndexed { i, u -> PhotoThumb(u, i, Modifier.weight(1f)) }
            if (extra > 0) {
                Box(
                    Modifier.height(56.dp).weight(1f).clip(RoundedCornerShape(12.dp)).background(StarPalette.Surface2)
                        .border(1.dp, StarPalette.Border, RoundedCornerShape(12.dp)),
                    contentAlignment = Alignment.Center
                ) { Text("+$extra", color = StarPalette.Accent, fontWeight = FontWeight.SemiBold) }
            }
        }
    }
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

@Composable
private fun ModeTile(mode: PhotographyMode, selected: Boolean, onClick: () -> Unit, modifier: Modifier = Modifier) {
    val shape = RoundedCornerShape(16.dp)
    val tint = if (selected) StarPalette.Accent else StarPalette.Muted
    Column(
        modifier.clip(shape)
            .background(if (selected) StarPalette.Surface2 else Color.Transparent)
            .border(1.dp, if (selected) StarPalette.Accent else StarPalette.Border, shape)
            .clickable(onClick = onClick)
            .padding(vertical = 10.dp, horizontal = 2.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.spacedBy(6.dp)
    ) {
        ModeIcon(mode, tint, Modifier.size(30.dp))
        Text(
            mode.title.removeSuffix("堆栈").removeSuffix("摄影").removeSuffix("拼接"),
            color = if (selected) StarPalette.Text else StarPalette.Muted,
            fontSize = 12.sp, maxLines = 1, textAlign = TextAlign.Center,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal
        )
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

/** “更多设置”底部弹层：校正帧、帧质量、后期调性、彩噪抑制、排除区等原“更多选项”内容。 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun MoreSettingsSheet(
    state: StarStackComposeUiState,
    onDismiss: () -> Unit,
    onBooleanOption: (String, Boolean) -> Unit,
    onChoiceOption: (String, Int) -> Unit,
    onSpccHintChange: (String, String) -> Unit,
    onPickCalibration: (String) -> Unit,
    onClearCalibration: () -> Unit,
    onEditExclusions: () -> Unit
) {
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = StarPalette.Surface,
        contentColor = StarPalette.Text
    ) {
        Column(
            Modifier.fillMaxWidth().verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp).padding(bottom = 20.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            Text("更多设置", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
            Text("校正帧（仅 RAW）", style = MaterialTheme.typography.titleSmall, color = StarPalette.Accent)
            Text("暗场、偏置、平场", style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                listOf("dark" to "暗场", "bias" to "偏置", "flat" to "平场").forEach { (key, label) ->
                    OutlinedButton(onClick = { onPickCalibration(key) }, enabled = !state.isBusy,
                        shape = RoundedCornerShape(50), border = BorderStroke(1.dp, StarPalette.Border),
                        contentPadding = PaddingValues(horizontal = 8.dp),
                        modifier = Modifier.weight(1f)) { Text(label, maxLines = 1) }
                }
                OutlinedButton(onClick = onClearCalibration, enabled = !state.isBusy,
                    shape = RoundedCornerShape(50), border = BorderStroke(1.dp, StarPalette.Border),
                    contentPadding = PaddingValues(horizontal = 8.dp),
                    modifier = Modifier.weight(1f)) { Text("清除", maxLines = 1) }
            }
            Text(state.calibrationSummary, style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
            HorizontalDivider(Modifier.padding(vertical = 6.dp), color = StarPalette.Border)
            val selectedMode = PhotographyMode.fromWorkflowId(state.mode)
            Text("当前模式专属参数", style = MaterialTheme.typography.titleSmall, color = StarPalette.Accent)
            if (selectedMode.supportsGroundDenoise) {
                ToggleRow("地面降噪（多帧时序合成）", "ground_denoise", state, onBooleanOption)
            }
            if (selectedMode.supportsDeepsky) {
                ToggleRow("深空档调性（弱星云拉伸，默认开）", "tone_deepsky", state, onBooleanOption)
                ToggleRow("主暗场全量相减（需暗场/偏置帧）", "dark_subtract", state, onBooleanOption)
                Text("深空档跳过 256px 天光减除、只做粗网格拉平，避免弱星云被当背景扣掉；" +
                    "主暗场相减开启但未选暗场/偏置帧时会明确报错，不静默降级。",
                    style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
                // v68.32 SPCC 随附基础包 (Gaia DR3 G<=11, APK 内约 9.55MB,
                // CC BY-NC 须署名, 商用须 ESA 授权): opt-in 默认关。
                // 需填目标中心 hint; 解算失败回退近似星色并标注
                // approx-starcolor-not-spcc, 不冒充 SPCC (结果摘要透传)。
                // v68.45 深空 drizzle: 积累端 drop 重叠核放大网格,
                // 需帧间亚像素抖动; 帧数/抖动不足摘要明确提示。
                ChoiceRow("drizzle 超分辨率（实验）", "drizzle", listOf("关", "1.5×", "2×"), state, onChoiceOption)
                if ((state.choices["drizzle"] ?: 0) > 0) {
                    ChoiceRow("drizzle pixfrac", "drizzle_pixfrac",
                        listOf("0.6", "0.7", "0.8", "0.9", "1.0"), state, onChoiceOption)
                    Text("实验功能: 主机实测细节净增益尚未证明 (颗粒更平滑、画布更大), 默认关。drizzle 在积累端以缩小像素滴 (pixfrac, 默认 0.7) 投到放大网格, 不做后期放大; " +
                        "pixfrac 越小越锐、权重涨落越大。输出像素数变为 2.25/4 倍, 内存峰值约 1.3–1.7GB、临时文件至约 7.3GB, 耗时显著增加, " +
                        "检查点自动关闭; 与部分冻结/HDR 不能同开。帧数少或亚像素抖动不足时收益有限, 摘要会明示。",
                        style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
                }
                ToggleRow("星色校准 SPCC（Gaia BP-RP 回归）", "spcc", state, onBooleanOption)
                if (state.options["spcc"] == true) {
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        OutlinedTextField(
                            value = state.spccHintRaText,
                            onValueChange = { onSpccHintChange(it, state.spccHintDecText) },
                            label = { Text("中心 RA") },
                            placeholder = { Text("05:35:17 或 83.82") },
                            singleLine = true,
                            modifier = Modifier.weight(1f)
                        )
                        OutlinedTextField(
                            value = state.spccHintDecText,
                            onValueChange = { onSpccHintChange(state.spccHintRaText, it) },
                            label = { Text("中心 Dec") },
                            placeholder = { Text("-05:23:28 或 -5.39") },
                            singleLine = true,
                            modifier = Modifier.weight(1f)
                        )
                    }
                }
                Text("SPCC 用随附 Gaia DR3 基础星表（G≤11）解算星图并按 BP-RP 色指数回归校准星色，" +
                    "增益只作用天空、调性仍定背景。填目标中心坐标（时分秒或度），偏差几度内即可；" +
                    "解算失败回退近似星色并在摘要标注（非 SPCC）。星表数据 © ESA/Gaia DPAC，CC BY-NC。",
                    style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
            }
            ChoiceRow("后期调性", "tone", listOf("自然", "强增强", "关闭"), state, onChoiceOption)
            if (selectedMode.supportsRawFrameQuality) {
                HorizontalDivider(Modifier.padding(vertical = 6.dp), color = StarPalette.Border)
                Text("帧质量（RAW）", style = MaterialTheme.typography.titleSmall, color = StarPalette.Accent)
                ToggleRow("自动剔除劣质帧", "quality_reject", state, onBooleanOption)
                ToggleRow("按帧质量加权叠加", "quality_weight", state, onBooleanOption)
                ToggleRow("逐帧天空背景归一化", "normalize_bg", state, onBooleanOption)
                ToggleRow("混合曝光匹配（按未饱和星点亮度）", "exposure_match", state, onBooleanOption)
                ToggleRow("HDR 包围曝光合成（高光由短曝帧补）", "hdr_bracket", state, onBooleanOption)
                ChoiceRow("部分冻结选区处理", "partial_mode", listOf("平均", "冻参考帧", "时序中值"), state, onChoiceOption)
                Text("选区 = 手动涂抹区（蒙版编辑里涂的区域）：冻参考保水面纹理/云形，中值去流动云与鬼影；平均为现行行为。HDR 建议中间曝光帧排第一。",
                    style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
                Text("适用于星点对齐的 RAW 序列；星点样本不足或饱和严重时自动跳过。首次建议与关闭状态对照成片。",
                    style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
            }
            if (selectedMode.supportsTrailFade) {
                HorizontalDivider(Modifier.padding(vertical = 6.dp), color = StarPalette.Border)
                Text("星轨参数", style = MaterialTheme.typography.titleSmall, color = StarPalette.Accent)
                ChoiceRow("星轨渐隐尾迹", "trail_fade", listOf("关闭", "长尾", "中尾", "短尾"), state, onChoiceOption)
                ChoiceRow("星轨缺口填补", "trail_gap_fill", listOf("关闭", "轻度", "中度", "强力"), state, onChoiceOption)
            }
            HorizontalDivider(Modifier.padding(vertical = 6.dp), color = StarPalette.Border)
            Text("实验选项", style = MaterialTheme.typography.titleSmall, color = StarPalette.Accent)
            OutlinedButton(onClick = onEditExclusions, enabled = !state.isBusy, shape = RoundedCornerShape(14.dp),
                modifier = Modifier.fillMaxWidth()) { Text("手动排除区…") }
            Text(state.excludeSummary, style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
            ChoiceRow("彩噪抑制", "chroma_nr", listOf("标准", "加强"), state, onChoiceOption)
            Spacer(Modifier.height(4.dp))
            Button(onClick = onDismiss, shape = RoundedCornerShape(14.dp),
                modifier = Modifier.fillMaxWidth().height(48.dp)) { Text("完成") }
        }
    }
}

@Composable
private fun BottomActionBar(state: StarStackComposeUiState, onStartOrCancel: () -> Unit) {
    val p = state.progress.coerceIn(0f, 1f)
    Surface(
        color = StarPalette.Surface,
        shape = RoundedCornerShape(topStart = 24.dp, topEnd = 24.dp),
        border = BorderStroke(1.dp, StarPalette.Border)
    ) {
        Column(
            Modifier.fillMaxWidth().navigationBarsPadding().padding(horizontal = 16.dp, vertical = 12.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp)
        ) {
            if (state.isBusy) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        state.statusText.lineSequence().firstOrNull { it.isNotBlank() } ?: "处理中…",
                        modifier = Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis,
                        style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted
                    )
                    Text("${(p * 100).roundToInt()}%", fontFamily = FontFamily.Monospace,
                        style = MaterialTheme.typography.labelLarge, color = StarPalette.Accent)
                }
                LinearProgressIndicator(
                    progress = { p },
                    modifier = Modifier.fillMaxWidth().height(6.dp).clip(RoundedCornerShape(3.dp)),
                    color = StarPalette.Accent,
                    trackColor = StarPalette.Border
                )
            } else {
                Text(state.selectedSummary, maxLines = 1, overflow = TextOverflow.Ellipsis,
                    style = MaterialTheme.typography.bodySmall, color = StarPalette.Muted)
            }
            Button(
                onClick = onStartOrCancel,
                enabled = (state.selectedCount > 0 && !state.isBusy) || (state.isBusy && !state.isCancelling),
                shape = RoundedCornerShape(16.dp),
                modifier = Modifier.fillMaxWidth().height(54.dp)
            ) {
                Text(
                    if (state.isCancelling) "正在取消…" else if (state.isBusy) "取消堆栈" else "开始堆栈",
                    style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold
                )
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

@Composable
private fun ToggleRow(
    label: String,
    key: String,
    state: StarStackComposeUiState,
    onChange: (String, Boolean) -> Unit,
    enabled: Boolean = true
) {
    val checked = state.options[key] ?: false
    Row(
        Modifier.fillMaxWidth().clickable(enabled = enabled) { onChange(key, !checked) }.padding(vertical = 2.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        Text(label, modifier = Modifier.weight(1f).padding(end = 12.dp), style = MaterialTheme.typography.bodyMedium,
            color = if (enabled) StarPalette.Text else StarPalette.Muted)
        Switch(checked = checked, onCheckedChange = { onChange(key, it) }, enabled = enabled)
    }
}

@Composable
private fun ChoiceRow(label: String, key: String, items: List<String>, state: StarStackComposeUiState, onChange: (String, Int) -> Unit) {
    val selected = (state.choices[key] ?: 0).coerceIn(items.indices)
    if (items.size <= 4) {
        // 少量选项：分段选择器（自绘，避免依赖实验性 SegmentedButton API）
        Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(label, style = MaterialTheme.typography.bodyMedium)
            val shape = RoundedCornerShape(12.dp)
            Row(Modifier.fillMaxWidth().clip(shape).background(StarPalette.Bg).border(1.dp, StarPalette.Border, shape).padding(3.dp)) {
                items.forEachIndexed { index, item ->
                    val isSel = index == selected
                    Box(
                        Modifier.weight(1f).clip(RoundedCornerShape(9.dp))
                            .background(if (isSel) StarPalette.Accent else Color.Transparent)
                            .clickable { onChange(key, index) }
                            .padding(vertical = 8.dp),
                        contentAlignment = Alignment.Center
                    ) {
                        Text(item, maxLines = 1, style = MaterialTheme.typography.labelLarge,
                            color = if (isSel) StarPalette.OnAccent else StarPalette.Muted,
                            fontWeight = if (isSel) FontWeight.SemiBold else FontWeight.Normal)
                    }
                }
            }
        }
    } else {
        var expanded by remember(key) { mutableStateOf(false) }
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(label, modifier = Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
            Box {
                TextButton(onClick = { expanded = true }) { Text(items[selected]) }
                DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
                    items.forEachIndexed { index, item ->
                        DropdownMenuItem(text = { Text(item) }, onClick = { expanded = false; onChange(key, index) })
                    }
                }
            }
        }
    }
}
