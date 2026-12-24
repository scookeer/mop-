package com.muse.starfieldstacker

import android.app.Application
import android.graphics.Bitmap
import android.net.Uri
import android.os.Handler
import android.os.Looper
import androidx.compose.runtime.mutableStateOf
import androidx.lifecycle.AndroidViewModel
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/** 全景拼接对话框的界面状态。 */
data class PanoUiState(
    val busy: Boolean = false,
    val status: String = "",
    val summary: String = "",
    val preview: Bitmap? = null,
    val canSave: Boolean = false
)

/**
 * 全景拼接任务。与堆栈任务相互独立；放在 ViewModel 里，旋转屏幕不会丢。
 * [state] 为 null 时不显示对话框。
 */
class PanoViewModel(app: Application) : AndroidViewModel(app) {
    val state = mutableStateOf<PanoUiState?>(null)
    private val ui = Handler(Looper.getMainLooper())
    @Volatile private var cancelled = false
    private var result: Triple<File, Int, Int>? = null

    val isBusy: Boolean get() = state.value?.busy == true

    private val workDir: File get() = File(getApplication<Application>().cacheDir, "starfield-pano")

    fun start(uris: List<Uri>) {
        if (isBusy) return
        if (uris.size < 2 || uris.size > 12) {
            state.value = PanoUiState(status = "请选 2 到 12 张照片（当前 ${uris.size} 张）。")
            return
        }
        cancelled = false
        result = null
        state.value = PanoUiState(busy = true, status = "正在读取照片…")
        val app = getApplication<Application>()
        Thread(null, {
            try {
                val dir = workDir
                dir.deleteRecursively()
                if (!dir.mkdirs()) throw java.io.IOException("无法创建工作目录")
                // 张数多时降低单张尺寸，避免内存不足
                val maxDim = if (uris.size > 6) 2048 else 4096
                val images = ArrayList<Triple<File, Int, Int>>()
                val rawFiles = ArrayList<File>()
                for ((i, uri) in uris.withIndex()) {
                    if (cancelled) throw java.io.IOException("已取消")
                    post("正在读取第 ${i + 1} / ${uris.size} 张…")
                    val name = queryDisplayName(app, uri)
                    if (RawFormatHint.needsEngineRender(name)) {
                        // DNG / 相机 RAW: 复制到缓存, 引擎直读渲染后拼接
                        val file = File(dir, "in$i.raw")
                        val input = app.contentResolver.openInputStream(uri)
                            ?: throw java.io.IOException("第 ${i + 1} 张无法读取")
                        input.use { inp -> file.outputStream().use { out -> inp.copyTo(out) } }
                        rawFiles.add(file)
                        continue
                    }
                    val bmp = FrameIo.decodeUpright(app.contentResolver, uri, maxDim)
                        ?: throw java.io.IOException("第 ${i + 1} 张无法读取")
                    val file = File(dir, "in$i.argb")
                    FrameIo.writeBitmapArgbFile(file, bmp)
                    images.add(Triple(file, bmp.width, bmp.height))
                    bmp.recycle()
                }
                val kv = NativeEngine.pano(dir, images, File(dir, "pano"), object : NativeEngine.ProgressCallback {
                    override fun onProgress(done: Int, total: Int, text: String): Boolean {
                        post(text)
                        return !cancelled
                    }
                }, rawFiles, maxDim)
                images.forEach { it.first.delete() }
                rawFiles.forEach { it.delete() }
                val out = File(kv["argb_file"] ?: throw java.io.IOException("引擎没有返回结果"))
                val w = kv["width"]?.toIntOrNull() ?: 0
                val h = kv["height"]?.toIntOrNull() ?: 0
                if (w <= 0 || h <= 0) throw java.io.IOException("结果尺寸无效")
                val preview = FrameIo.previewFromArgbFile(out, w, h, 2048)
                val summary = DiagDump.withVersionHeader(
                    NativeEngine.decodeB64(kv["summary_b64"]) ?: "", kv["engine_crate_version"]
                )
                ui.post {
                    result = Triple(out, w, h)
                    if (state.value != null) {
                        state.value = PanoUiState(status = "拼接完成", summary = summary, preview = preview, canSave = true)
                    }
                }
            } catch (t: Throwable) {
                CrashLog.mark("全景拼接失败：$t")
                val msg = if (cancelled) "已取消" else if (t is OutOfMemoryError) "内存不足，请减少张数" else (t.message ?: t.toString())
                ui.post { if (state.value != null) state.value = PanoUiState(status = msg) }
            }
        }, "starfield-pano", 32L * 1024 * 1024).start()
    }

    private fun queryDisplayName(app: Application, uri: Uri): String? = try {
        app.contentResolver.query(uri, arrayOf(android.provider.OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
            if (c.moveToFirst()) c.getString(0) else null
        }
    } catch (_: Throwable) {
        null
    }

    private fun post(text: String) {
        ui.post {
            val s = state.value
            if (s != null && s.busy) state.value = s.copy(status = text)
        }
    }

    fun cancel() {
        cancelled = true
        val s = state.value ?: return
        state.value = s.copy(status = "正在取消…")
    }

    fun close() {
        if (isBusy) return
        state.value = null
        result = null
    }

    fun save(png: Boolean) {
        val (file, w, h) = result ?: return
        val s = state.value ?: return
        if (s.busy) return
        state.value = s.copy(busy = true, status = "正在保存…", canSave = false)
        val app = getApplication<Application>()
        Thread({
            val message = try {
                val name = "starfield_pano_" + SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US).format(Date()) +
                    if (png) ".png" else ".jpg"
                ResultExporter(app).saveOneFile(name, if (png) "image/png" else "image/jpeg") { os ->
                    val bmp = FrameIo.bitmapFromArgbFile(file, w, h)
                    try {
                        bmp.compress(if (png) Bitmap.CompressFormat.PNG else Bitmap.CompressFormat.JPEG, 95, os)
                    } finally {
                        bmp.recycle()
                    }
                }
                "已保存到相册 Pictures/StarField：$name"
            } catch (t: Throwable) {
                CrashLog.mark("全景保存失败：$t")
                "保存失败：" + (t.message ?: t.toString())
            }
            ui.post {
                val now = state.value
                if (now != null) state.value = now.copy(busy = false, status = message, canSave = true)
            }
        }, "starfield-pano-save").start()
    }
}
