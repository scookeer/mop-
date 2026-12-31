package com.muse.starfieldstacker

import android.app.Application
import android.content.Context
import android.graphics.Bitmap
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import androidx.compose.runtime.mutableStateOf
import androidx.lifecycle.AndroidViewModel
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/**
 * 全景拼接的界面状态 (v70 第④期并入三步向导骨架后, 由 MainActivity
 * 投影到向导第③步进度/结果页, 不再弹独立对话框)。
 * terminal: null=未结束/无任务, true=成功, false=失败/取消。
 */
data class PanoUiState(
    val busy: Boolean = false,
    val cancelling: Boolean = false,
    val saving: Boolean = false,
    val status: String = "",
    val summary: String = "",
    val preview: Bitmap? = null,
    val canSave: Boolean = false,
    val startedAtMs: Long = 0L,
    val stageVisited: Set<Int> = emptySet(),
    val currentStage: Int = -1,
    val logLines: List<String> = emptyList(),
    val terminal: Boolean? = null,
    val runId: String = "",
    val resultWidth: Int = 0,
    val resultHeight: Int = 0,
    val sourceCount: Int = 0
)

/**
 * 全景拼接任务。放在 ViewModel 里，旋转屏幕不会丢；与堆栈任务互斥
 * (MainActivity 启动前双向拦截)。引擎下发语义与并入骨架前逐项一致:
 * 2～12 张、单张长边封顶 [PanoRules.maxDimFor]、job=pano、保存 JPG/PNG。
 * 拼接与保存期间复用堆栈的保活 (StackService 前台服务 + 部分唤醒锁),
 * 切后台/息屏不被系统冻结或回收; 终态 (成功/失败/取消) 在 finally 释放。
 */
class PanoViewModel(app: Application) : AndroidViewModel(app) {
    val state = mutableStateOf<PanoUiState?>(null)
    private val ui = Handler(Looper.getMainLooper())
    @Volatile private var cancelled = false
    private var result: Triple<File, Int, Int>? = null

    /** 状态变更通知 (MainActivity 刷新向导投影/记历史); 主线程回调。 */
    var onChanged: (() -> Unit)? = null

    /** 成功一趟待记入历史的数据; MainActivity 消费后清空, 防重复记。 */
    data class PendingHistory(
        val runId: String,
        val summary: String,
        val preview: Bitmap,
        val sourceUris: List<String>
    )

    private var pendingHistory: PendingHistory? = null

    fun consumePendingHistory(): PendingHistory? {
        val pending = pendingHistory
        pendingHistory = null
        return pending
    }

    val isBusy: Boolean get() = state.value?.busy == true

    /** 当前可保存的全景产物文件 (全屏查看用); 无结果时 null。 */
    val resultFile: Triple<File, Int, Int>? get() = result

    private val workDir: File get() = File(getApplication<Application>().cacheDir, "starfield-pano")

    private fun publish(next: PanoUiState?) {
        state.value = next
        onChanged?.invoke()
    }

    fun start(uris: List<Uri>) {
        if (isBusy) return
        val block = PanoRules.startBlockReason(uris.size)
        if (block != null) {
            // 张数不合规明示原因并留在向导, 不静默、不弹独立对话框
            publish(PanoUiState(status = block, terminal = false, sourceCount = uris.size))
            return
        }
        cancelled = false
        result = null
        val runId = "pano-" + System.currentTimeMillis()
        val sourceUris = uris.map { it.toString() }
        publish(
            PanoUiState(
                busy = true, status = "正在读取照片…",
                startedAtMs = System.currentTimeMillis(),
                runId = runId, sourceCount = uris.size,
                logLines = listOf("正在读取照片…")
            )
        )
        val app = getApplication<Application>()
        // 保活须在应用前台时启动 (本函数由界面按钮调用), 不等工作线程;
        // 启动失败不阻塞拼接, 只是退回无保活 (与堆栈 beginKeepAlive 同口径)。
        beginKeepAlive("星野堆栈 · 正在拼接全景", "正在读取照片…")
        Thread(null, {
            try {
                val dir = workDir
                dir.deleteRecursively()
                if (!dir.mkdirs()) throw java.io.IOException("无法创建工作目录")
                // 张数多时降低单张尺寸，避免内存不足 (口径与并入前一致)
                val maxDim = PanoRules.maxDimFor(uris.size)
                val inputs = ArrayList<String>()
                val tempFiles = ArrayList<File>()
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
                        tempFiles.add(file)
                        inputs.add("raw:" + file.absolutePath)
                        continue
                    }
                    val bmp = FrameIo.decodeUpright(app.contentResolver, uri, maxDim)
                        ?: throw java.io.IOException("第 ${i + 1} 张无法读取")
                    val file = File(dir, "in$i.argb")
                    FrameIo.writeBitmapArgbFile(file, bmp)
                    tempFiles.add(file)
                    inputs.add("argb:${bmp.width},${bmp.height}," + file.absolutePath)
                    bmp.recycle()
                }
                val kv = NativeEngine.pano(dir, inputs, File(dir, "pano"), object : NativeEngine.ProgressCallback {
                    override fun onProgress(done: Int, total: Int, text: String): Boolean {
                        // 回调由 JNI 线程调用: post 内通知更新已自带 try/catch,
                        // 不得带着 pending exception 返回 native。
                        post(if (cancelled) "正在取消拼接…" else text, done, total)
                        return !cancelled
                    }
                }, maxDim)
                tempFiles.forEach { it.delete() }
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
                    val s = state.value
                    if (s != null) {
                        pendingHistory = PendingHistory(runId, summary, preview, sourceUris)
                        publish(
                            s.copy(
                                busy = false, cancelling = false, status = "拼接完成",
                                summary = summary, preview = preview, canSave = true,
                                terminal = true, resultWidth = w, resultHeight = h,
                                logLines = (s.logLines + "拼接完成").takeLast(60)
                            )
                        )
                    }
                }
            } catch (t: Throwable) {
                CrashLog.mark("全景拼接失败：$t")
                val msg = if (cancelled) "已取消拼接" else if (t is OutOfMemoryError) "内存不足，请减少张数" else (t.message ?: t.toString())
                ui.post {
                    val s = state.value
                    if (s != null) {
                        publish(
                            s.copy(
                                busy = false, cancelling = false, status = msg,
                                terminal = false,
                                logLines = (s.logLines + msg).takeLast(60)
                            )
                        )
                    }
                }
            } finally {
                endKeepAlive()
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

    private fun post(text: String, done: Int = 0, total: Int = 0) {
        // 通知栏与界面同一文案; 读取段无引擎进度 (done/total=0 不确定进度条),
        // 引擎段透传回调的 done/total。工作线程直调, 不经 UI 队列。
        try {
            StackService.updateProgress(getApplication<Application>(), done, total, text)
        } catch (_: Throwable) {
        }
        ui.post {
            val s = state.value
            if (s != null && s.busy) {
                val stage = PanoStages.stageIndexOf(text)
                publish(
                    s.copy(
                        status = text,
                        currentStage = if (stage >= 0) stage else s.currentStage,
                        stageVisited = if (stage >= 0) s.stageVisited + stage else s.stageVisited,
                        logLines = if (text.isNotBlank() && s.logLines.lastOrNull() != text)
                            (s.logLines + text).takeLast(60) else s.logLines
                    )
                )
            }
        }
    }

    fun cancel() {
        if (!isBusy || state.value?.saving == true) return
        cancelled = true
        try {
            StackService.updateProgress(getApplication<Application>(), 0, 0, "正在取消拼接…")
        } catch (_: Throwable) {
        }
        val s = state.value ?: return
        publish(s.copy(cancelling = true, status = "正在取消拼接…"))
    }

    /**
     * 选图集合变更后清掉旧全景结果 (防旧产物误存, 与堆栈结果失效同口径);
     * 运行中不清 (选图本就锁定)。
     */
    fun clearResultIfIdle() {
        if (isBusy) return
        if (state.value == null && result == null) return
        result = null
        pendingHistory = null
        publish(null)
    }

    fun save(png: Boolean) {
        val r = result
        if (r == null) {
            // 无结果点保存明示, 不静默 (与堆栈 saveResult 同口径)
            publish((state.value ?: PanoUiState()).copy(
                status = "没有可保存的全景结果，请先完成拼接", terminal = false))
            return
        }
        val (file, w, h) = r
        val s = state.value ?: PanoUiState(canSave = true)
        if (s.busy) return
        publish(s.copy(busy = true, saving = true, status = "正在保存…", canSave = false))
        val app = getApplication<Application>()
        beginKeepAlive("星野堆栈 · 正在保存全景", "正在保存…")
        Thread({
            try {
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
                    if (now != null) {
                        publish(now.copy(busy = false, saving = false, status = message, canSave = true))
                    }
                }
            } finally {
                endKeepAlive()
            }
        }, "starfield-pano-save").start()
    }

    // ---------- 保活 (复用堆栈 StackService + 部分唤醒锁, 与 StackViewModel 同口径) ----------

    private var panoWakeLock: PowerManager.WakeLock? = null

    private fun beginKeepAlive(title: String, text: String) {
        val app = getApplication<Application>()
        try {
            StackService.start(app, title, text)
        } catch (ignored: Throwable) {
        }
        try {
            val pm = app.getSystemService(Context.POWER_SERVICE) as? PowerManager
            if (pm != null) {
                val wl = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "starfield:pano")
                wl.setReferenceCounted(false)
                // 2 小时兜底上限 (全景至多 12 张, 远短于堆栈的 12 小时),
                // 正常路径在终态 finally 中提前释放
                wl.acquire(2L * 60 * 60 * 1000)
                panoWakeLock = wl
            }
        } catch (ignored: Throwable) {
        }
    }

    private fun endKeepAlive() {
        try {
            val wl = panoWakeLock
            if (wl != null && wl.isHeld) wl.release()
        } catch (ignored: Throwable) {
        }
        panoWakeLock = null
        try {
            StackService.stop(getApplication<Application>())
        } catch (ignored: Throwable) {
        }
    }
}
