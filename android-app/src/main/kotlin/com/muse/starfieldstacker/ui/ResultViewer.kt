package com.muse.starfieldstacker.ui

import android.graphics.Bitmap
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/**
 * 全屏查看成片：双指缩放、拖动、双击放大/复位；可切换到单张原图，
 * 两张图共用同一缩放位置，方便对比同一处细节。
 * v70 第③期 focusY 非空时以查看图 100% 打开并聚焦该纵向位置
 * (结果页星点/地平线/地面快捷位; 查看图长边 ≤4096, 非成片全分辨率)。
 */
@Composable
internal fun ResultViewerDialog(
    after: Bitmap, before: Bitmap?, onClose: () -> Unit, focusY: Float? = null,
    afterLabel: String = "堆栈成片"
) {
    var scale by remember(after) { mutableFloatStateOf(1f) }
    var offset by remember(after) { mutableStateOf(Offset.Zero) }
    var view by remember { mutableStateOf(IntSize.Zero) }
    var showBefore by remember(after) { mutableStateOf(false) }
    val afterImage = remember(after) { after.asImageBitmap() }
    val beforeImage = remember(before) { before?.asImageBitmap() }

    // 缩放 1 倍时整图装入视图
    fun fit(): Float =
        if (view.width == 0 || view.height == 0) 1f
        else min(view.width.toFloat() / after.width, view.height.toFloat() / after.height)

    fun maxScale(): Float = max(4f, 3f / fit())

    fun clamped(o: Offset, s: Float): Offset {
        val mx = max(0f, (after.width * fit() * s - view.width) / 2f)
        val my = max(0f, (after.height * fit() * s - view.height) / 2f)
        return Offset(o.x.coerceIn(-mx, mx), o.y.coerceIn(-my, my))
    }

    // 100% 快捷位: 视图尺寸就绪后一次性定位, 之后手势照常
    var focusApplied by remember(after, focusY) { mutableStateOf(false) }
    LaunchedEffect(view, focusY) {
        if (focusY != null && !focusApplied && view.width > 0 && view.height > 0) {
            val target = (1f / fit()).coerceIn(1f, maxScale())
            scale = target
            offset = clamped(
                Offset(0f, (0.5f - focusY.coerceIn(0f, 1f)) * after.height * fit() * target),
                target
            )
            focusApplied = true
        }
    }

    fun zoomAt(point: Offset, newScale: Float, pan: Offset) {
        val s = newScale.coerceIn(1f, maxScale())
        val rel = point - Offset(view.width / 2f, view.height / 2f)
        val next = (offset - rel) * (s / scale) + rel + pan
        scale = s
        offset = clamped(next, s)
    }

    Dialog(onDismissRequest = onClose, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        Column(Modifier.fillMaxSize().background(Color.Black)) {
            Box(
                Modifier.weight(1f).fillMaxWidth().clipToBounds()
                    .onSizeChanged { view = it }
                    .pointerInput(after) {
                        detectTransformGestures { centroid, pan, zoom, _ -> zoomAt(centroid, scale * zoom, pan) }
                    }
                    .pointerInput(after) {
                        detectTapGestures(onDoubleTap = { p ->
                            if (scale > 1.01f) {
                                scale = 1f
                                offset = Offset.Zero
                            } else {
                                zoomAt(p, max(4f, 1f / fit()), Offset.Zero)
                            }
                        })
                    }
            ) {
                Canvas(Modifier.fillMaxSize()) {
                    val dw = after.width * fit() * scale
                    val dh = after.height * fit() * scale
                    val left = (size.width - dw) / 2f + offset.x
                    val top = (size.height - dh) / 2f + offset.y
                    val image = if (showBefore) beforeImage ?: afterImage else afterImage
                    drawImage(
                        image,
                        dstOffset = IntOffset(left.roundToInt(), top.roundToInt()),
                        dstSize = IntSize(dw.roundToInt(), dh.roundToInt())
                    )
                }
            }
            Column(Modifier.fillMaxWidth().padding(12.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                Text(
                    if (showBefore) "当前：单张原图（系统解码，色调与成片不同）" else "当前：$afterLabel",
                    color = Color.White, style = MaterialTheme.typography.bodySmall
                )
                Text(
                    if (focusY != null) "100% 查看（查看图分辨率）· 双指缩放 · 拖动 · 双击复位"
                    else "双指缩放 · 拖动 · 双击放大/复位",
                    color = Color.Gray, style = MaterialTheme.typography.labelSmall
                )
                Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    Button(onClick = { showBefore = !showBefore }, enabled = before != null) {
                        Text(if (showBefore) "看$afterLabel" else "看单张原图")
                    }
                    OutlinedButton(onClick = onClose) { Text("关闭") }
                }
            }
        }
    }
}
