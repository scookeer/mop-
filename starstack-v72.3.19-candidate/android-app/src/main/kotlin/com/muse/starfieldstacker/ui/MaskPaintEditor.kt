package com.muse.starfieldstacker.ui

import android.graphics.Bitmap
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilterChip
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Slider
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt
import kotlin.math.sqrt

private const val TOOL_SKY = 1
private const val TOOL_GROUND = -1
private const val TOOL_ERASE = 0
private const val TOOL_MOVE = 2

/** 带符号 alpha -> 覆盖层颜色（蓝=天空，橙=地景，透明度随 alpha）。 */
private fun paintColor(v: Byte): Int {
    val a = abs(v.toInt()) / 127f
    if (a <= 0f) return 0
    val alpha = (40 + 180 * a).roundToInt().coerceIn(0, 255)
    val rgb = if (v > 0) 0x40A0FF else 0xFF8A30
    return (alpha shl 24) or rgb
}

/**
 * 像素级手动涂抹天空/地景。[cells] 是与底图同分辨率的 gw×gh 带符号
 * alpha 平面（+127 天空 / -127 地景 / 0 未涂，中间值即羽化 alpha），
 * 未涂处沿用自动识别（AI/DP/motion），手动权重 [initialWeight]
 * 决定覆盖强度（1=手动完全优先）。
 *
 * 画笔：半径（平面像素）、硬度（全强核心占比）、羽化（半径外软边宽）、
 * 强度（单笔 alpha 叠加率）、橡皮（alpha 衰减）。落点公式与引擎
 * MaskPaint::stamp 同式。双指缩放/平移、「移动」工具单指平移，
 * 坐标经视图变换逆映射到平面像素，缩放下涂抹位置精确对应。
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun MaskPaintDialog(
    base: Bitmap,
    cells: ByteArray,
    gw: Int,
    gh: Int,
    initialWeight: Float = 1f,
    onDone: (ByteArray, Float) -> Unit,
    onCancel: () -> Unit
) {
    val work = remember(base) { cells.copyOf() }
    val overlay = remember(base) {
        Bitmap.createBitmap(gw, gh, Bitmap.Config.ARGB_8888).also { b ->
            b.setPixels(IntArray(gw * gh) { paintColor(work[it]) }, 0, gw, 0, 0, gw, gh)
        }
    }
    val baseImage = remember(base) { base.asImageBitmap() }
    val overlayImage = remember(overlay) { overlay.asImageBitmap() }
    var version by remember(base) { mutableIntStateOf(0) }
    var tool by remember { mutableIntStateOf(TOOL_GROUND) }
    var brush by remember { mutableFloatStateOf(max(4f, gw * 0.02f)) } // 半径，平面像素
    var hardness by remember { mutableFloatStateOf(0.7f) }
    var feather by remember { mutableFloatStateOf(max(1f, gw * 0.008f)) } // 平面像素
    var opacity by remember { mutableFloatStateOf(1f) }
    var weight by remember { mutableFloatStateOf(initialWeight.coerceIn(0f, 1f)) }
    var zoom by remember { mutableFloatStateOf(1f) }
    var pan by remember { mutableStateOf(Offset.Zero) } // 视图像素
    var cursor by remember { mutableStateOf<Offset?>(null) }

    // 视图变换：fit 缩放 * zoom，pan 为相对居中的平移（视图像素）。
    fun origin(viewW: Int, viewH: Int): Offset {
        val scale = min(viewW.toFloat() / base.width, viewH.toFloat() / base.height) * zoom
        return Offset(
            (viewW - base.width * scale) / 2f + pan.x,
            (viewH - base.height * scale) / 2f + pan.y
        )
    }
    fun drawScale(viewW: Int, viewH: Int): Float =
        min(viewW.toFloat() / base.width, viewH.toFloat() / base.height) * zoom

    /** 视图坐标 -> 平面像素坐标（精确逆变换）。 */
    fun toPlane(p: Offset, viewW: Int, viewH: Int): Offset {
        val o = origin(viewW, viewH)
        val s = drawScale(viewW, viewH)
        return Offset((p.x - o.x) / s / base.width * gw, (p.y - o.y) / s / base.height * gh)
    }

    /** 画笔落点，与引擎 MaskPaint::stamp 同式；只刷新脏矩形。 */
    fun stamp(cx: Float, cy: Float) {
        val r = brush.coerceIn(0.5f, 4096f)
        val core = r * hardness.coerceIn(0f, 1f)
        val outer = r + feather.coerceIn(0f, 4096f)
        val op = opacity.coerceIn(0f, 1f)
        if (op <= 0f) return
        val x0 = max(0, (cx - outer).toInt() - 1)
        val y0 = max(0, (cy - outer).toInt() - 1)
        val x1 = min(gw, ceil(cx + outer).toInt() + 1)
        val y1 = min(gh, ceil(cy + outer).toInt() + 1)
        if (x1 <= x0 || y1 <= y0) return
        val target = when (tool) { TOOL_SKY -> 127f; TOOL_GROUND -> -127f; else -> 0f }
        for (y in y0 until y1) {
            for (x in x0 until x1) {
                val dx = x + 0.5f - cx
                val dy = y + 0.5f - cy
                val d = sqrt(dx * dx + dy * dy)
                if (d > outer) continue
                val a = (if (d <= core) 1f
                else if (outer > core) {
                    val t = ((d - core) / (outer - core)).coerceIn(0f, 1f)
                    1f - t * t * (3f - 2f * t)
                } else 0f) * op
                if (a <= 0f) continue
                val idx = y * gw + x
                val v = work[idx].toFloat()
                val q = (v + (target - v) * a).roundToInt().coerceIn(-127, 127)
                work[idx] = (if (abs(q) <= 1 && tool == TOOL_ERASE) 0 else q).toByte()
            }
        }
        val wdt = x1 - x0
        val px = IntArray(wdt * (y1 - y0))
        for (y in y0 until y1) {
            for (x in x0 until x1) px[(y - y0) * wdt + (x - x0)] = paintColor(work[y * gw + x])
        }
        overlay.setPixels(px, 0, wdt, x0, y0, wdt, y1 - y0)
    }

    fun stampSegment(from: Offset, to: Offset, viewW: Int, viewH: Int) {
        val a = toPlane(from, viewW, viewH)
        val b = toPlane(to, viewW, viewH)
        val dist = (b - a).getDistance()
        val step = max(0.5f, brush * 0.25f)
        val steps = max(1, ceil(dist / step).toInt())
        for (i in 0..steps) {
            val t = i.toFloat() / steps
            stamp(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
        }
        version++
    }

    val landscape = LocalConfiguration.current.screenWidthDp > LocalConfiguration.current.screenHeightDp
    Dialog(onDismissRequest = onCancel, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        Column(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) {
            Canvas(
                Modifier.weight(1f).fillMaxWidth().clipToBounds().pointerInput(base) {
                    awaitEachGesture {
                        val down = awaitFirstDown()
                        down.consume()
                        var prevCentroid: Offset? = null
                        var prevDist = 0f
                        var lastSingle: Offset? = null
                        var pinching = false
                        var stamped = false
                        while (true) {
                            val event = awaitPointerEvent()
                            val pressed = event.changes.filter { it.pressed }
                            if (pressed.isEmpty()) break
                            pressed.forEach { it.consume() }
                            if (pressed.size >= 2) {
                                // 双指：缩放 + 平移，暂停涂抹
                                val c = Offset(
                                    (pressed[0].position.x + pressed[1].position.x) / 2f,
                                    (pressed[0].position.y + pressed[1].position.y) / 2f
                                )
                                val dist = (pressed[0].position - pressed[1].position).getDistance()
                                val pc = prevCentroid
                                if (pinching && pc != null && prevDist > 0f && dist > 0f) {
                                    val newZoom = (zoom * dist / prevDist).coerceIn(1f, 16f)
                                    val f = newZoom / zoom
                                    // 保持双指中心下的平面点不动，再叠加中心位移
                                    val o = origin(size.width, size.height)
                                    val sOld = drawScale(size.width, size.height)
                                    val u = Offset((pc.x - o.x) / sOld, (pc.y - o.y) / sOld)
                                    val sNew = sOld * f
                                    val oNew = Offset(c.x - u.x * sNew, c.y - u.y * sNew)
                                    pan = Offset(
                                        oNew.x - (size.width - base.width * sNew) / 2f,
                                        oNew.y - (size.height - base.height * sNew) / 2f
                                    )
                                    zoom = newZoom
                                }
                                pinching = true
                                prevCentroid = c
                                prevDist = dist
                                lastSingle = null
                                cursor = null
                            } else {
                                val pos = pressed[0].position
                                cursor = pos
                                val last = lastSingle
                                if (pinching) {
                                    // 双指抬起一指：只记位置不涂，避免跳笔
                                    pinching = false
                                    prevCentroid = null
                                } else if (last == null) {
                                    if (tool != TOOL_MOVE) { stampSegment(pos, pos, size.width, size.height); stamped = true }
                                } else if (tool == TOOL_MOVE) {
                                    pan += pos - last
                                } else {
                                    stampSegment(last, pos, size.width, size.height); stamped = true
                                }
                                lastSingle = pos
                            }
                        }
                        // 轻点（按下即抬起、无移动事件）也要落一笔
                        if (!stamped && !pinching && tool != TOOL_MOVE) {
                            stampSegment(down.position, down.position, size.width, size.height)
                        }
                        cursor = null
                    }
                }
            ) {
                version // 涂抹后触发重绘
                val s = drawScale(size.width.toInt(), size.height.toInt())
                val o = origin(size.width.toInt(), size.height.toInt())
                val at = IntOffset(o.x.roundToInt(), o.y.roundToInt())
                val dst = IntSize((base.width * s).roundToInt(), (base.height * s).roundToInt())
                drawImage(baseImage, dstOffset = at, dstSize = dst)
                drawImage(overlayImage, dstOffset = at, dstSize = dst)
                cursor?.let { c ->
                    if (tool != TOOL_MOVE) {
                        val rScreen = brush / gw * base.width * s
                        val fScreen = feather / gw * base.width * s
                        drawCircle(Color.White, radius = rScreen, center = c, style = Stroke(1.5f))
                        if (fScreen > 1f) {
                            drawCircle(Color.White.copy(alpha = 0.4f), radius = rScreen + fScreen,
                                center = c, style = Stroke(1f))
                        }
                    }
                }
            }
            Column(
                Modifier.fillMaxWidth()
                    .then(if (landscape) Modifier.heightIn(max = 180.dp) else Modifier)
                    .padding(12.dp)
                    .verticalScroll(rememberScrollState())
            ) {
                Text(
                    "像素级涂抹（${gw}×${gh}）。橙色 = 地景（冻结），蓝色 = 天空（对齐）；" +
                        "没涂到的地方仍按自动识别。双指缩放/平移，放大后可修细枝边缘。" +
                        "当前缩放 ${(zoom * 100).roundToInt()}%。",
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant
                )
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    FilterChip(selected = tool == TOOL_GROUND, onClick = { tool = TOOL_GROUND }, label = { Text("涂地景") })
                    FilterChip(selected = tool == TOOL_SKY, onClick = { tool = TOOL_SKY }, label = { Text("涂天空") })
                    FilterChip(selected = tool == TOOL_ERASE, onClick = { tool = TOOL_ERASE }, label = { Text("橡皮") })
                    FilterChip(selected = tool == TOOL_MOVE, onClick = { tool = TOOL_MOVE }, label = { Text("移动") })
                }
                val labelStyle = MaterialTheme.typography.bodyMedium
                val labelColor = MaterialTheme.colorScheme.onSurface
                val hintStyle = MaterialTheme.typography.bodySmall
                val hintColor = MaterialTheme.colorScheme.onSurfaceVariant
                Text("笔刷半径 ${brush.roundToInt()} px", style = labelStyle, color = labelColor)
                Text("一笔涂多宽（涂抹图 ${gw} 宽的像素）。涂山体、地面大面积调大；修细枝、屋檐边缘调小并放大画面。",
                    style = hintStyle, color = hintColor)
                Slider(value = brush, onValueChange = { brush = it },
                    valueRange = 1f..max(50f, gw / 4f))
                Text("硬度 ${(hardness * 100).roundToInt()}%", style = labelStyle, color = labelColor)
                Text("笔芯全强部分占半径的比例。调高边缘硬、分界清（建筑直边）；调低渐变柔（树冠、细枝建议 50%–70%）。",
                    style = hintStyle, color = hintColor)
                Slider(value = hardness, onValueChange = { hardness = it }, valueRange = 0f..1f)
                Text("羽化 ${feather.roundToInt()} px", style = labelStyle, color = labelColor)
                Text("半径外再加一圈软边。调大过渡宽、防硬边和光晕；太大边界会糊、天空地景串色。一般几 px 即可。",
                    style = hintStyle, color = hintColor)
                Slider(value = feather, onValueChange = { feather = it },
                    valueRange = 0f..max(20f, gw / 8f))
                Text("强度 ${(opacity * 100).roundToInt()}%", style = labelStyle, color = labelColor)
                Text("一笔涂到位的程度。100% 一笔涂满；调低要反复涂才满，适合慢慢微调。橡皮同理，低强度擦得慢。",
                    style = hintStyle, color = hintColor)
                Slider(value = opacity, onValueChange = { opacity = it }, valueRange = 0.05f..1f)
                Text("手动优先权重 ${(weight * 100).roundToInt()}%",
                    style = labelStyle, color = labelColor)
                Text("涂过的地方听谁的：100% 完全按你涂的，0% 涂抹不生效、仍按自动识别。一般保持 100%；" +
                    "自动识别大体对、只想轻轻修正时用 70%–90%。",
                    style = hintStyle, color = hintColor)
                Slider(value = weight, onValueChange = { weight = it }, valueRange = 0f..1f, steps = 99)
                if (weight <= 0.01f) {
                    Text("注意：权重 ${(weight * 100).roundToInt()}%，现在涂的几乎不会生效。调高后再点完成。",
                        style = hintStyle, color = MaterialTheme.colorScheme.error)
                }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Button(onClick = { onDone(work.copyOf(), weight) }) { Text("完成") }
                    OutlinedButton(onClick = {
                        work.fill(0)
                        overlay.eraseColor(0)
                        version++
                    }) { Text("清空") }
                    OutlinedButton(onClick = { zoom = 1f; pan = Offset.Zero }) { Text("复位视图") }
                    TextButton(onClick = onCancel) { Text("取消") }
                }
            }
        }
    }
}
