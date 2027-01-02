package com.muse.starfieldstacker

import android.app.Application
import android.content.Context
import android.graphics.Bitmap
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.os.PowerManager
import androidx.lifecycle.AndroidViewModel
import java.io.File
import java.io.IOException
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import org.json.JSONArray
import org.json.JSONObject
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

/**
 * V6 状态管理：堆栈任务状态、进度与取消机制的单一状态源。
 *
 * - 状态机：IDLE -> RUNNING -> SUCCEEDED / FAILED / CANCELLED；
 *   取消经 RUNNING -> CANCELLING -> CANCELLED。
 * - Java 侧（MainActivity）通过 [Listener.onStateChanged] 观察，回调保证在主线程。
 * - 取消是协作式的：Rust 引擎没有中断通道，[checkCancelled] 在阶段边界
 *   （帧复制循环、probe 前、native stack 调用前后）抛 [CancelledException]；
 *   native stack 已在执行时的取消需等本次调用返回后才生效。
 * - 任务态不依赖 Activity：旋转时由 Activity.onRetainNonConfigurationInstance
 *   保留本实例（MainActivity 尚未迁移为 ComponentActivity，暂不走
 *   ViewModelProvider；process death 不在保留范围，属既有行为）。
 */
// V6.2: AndroidViewModel——管线持有 Application 上下文（文件 IO / 通知 /
// 自检 / 保活），全程不捕获 Activity；ViewModelProvider 默认工厂
// 对 AndroidViewModel 自动注入 Application。
class StackViewModel(private val app: Application) : AndroidViewModel(app) {

    enum class Phase { IDLE, RUNNING, CANCELLING, SUCCEEDED, FAILED, CANCELLED }

    /** 观察用状态快照；整体替换实例保证读取原子性。 */
    data class TaskState(
        @JvmField val phase: Phase,
        @JvmField val taskId: Long,
        @JvmField val done: Int,
        @JvmField val total: Int,
        @JvmField val progressText: String,
        @JvmField val message: String,
        /** v70 第③期: 任务开始时刻 (elapsed/ETA 口径, 随 VM 跨旋转保留); 0=未开始。 */
        @JvmField val startedAtMs: Long = 0L
    ) {
        /** 是否处于活跃任务（RUNNING 或 CANCELLING）。 */
        val isBusy: Boolean
            get() = phase == Phase.RUNNING || phase == Phase.CANCELLING
    }

    /**
     * 成功产物快照：随 ViewModel 跨配置变更保留，当前监听者据此绑定
     * 预览/保存/分享（V6.1——完成块不再写死在创建线程时的 Activity）。
     */
    data class ResultData(
        @JvmField val preview: Bitmap,
        @JvmField val format: Int,
        @JvmField val encoded: NativeEngine.Result,
        @JvmField val summary: String,
        @JvmField val runId: String,
        @JvmField val selfCheckSection: String,
        /** 被跳过帧的说明; 仅用于结果页展示, 不进入历史记录摘要。 */
        @JvmField val skipNote: String = "",
        /** v70 第③期历史卡片: 本趟输入 URI (重跑用) 与模式, 旧产物为空/-1。 */
        @JvmField val sourceUris: List<String> = emptyList(),
        @JvmField val workflowId: Int = -1,
        @JvmField val toneDeepsky: Boolean = false
    )

    /**
     * 最近成功处理记录。v70 第③期起另存模式/输入 URI (重跑) 与缩略图文件
     * (filesDir/history_thumbs/<runId>.jpg); 旧记录无这些字段, 界面明示占位,
     * 不假装有缩略图/可重跑。成片本体仍不保留。
     */
    data class HistoryEntry(
        @JvmField val timestamp: Long,
        @JvmField val summary: String,
        @JvmField val format: Int,
        @JvmField val runId: String,
        @JvmField val workflowId: Int = -1,
        @JvmField val toneDeepsky: Boolean = false,
        @JvmField val sourceUris: List<String> = emptyList(),
        @JvmField val thumbFileName: String = ""
    )

    /** Java 侧观察接口；回调保证在主线程。 */
    interface Listener {
        fun onStateChanged(state: TaskState)
    }

    /** 工作线程在阶段边界抛出，由 startStacking 的取消分支收尾。 */
    class CancelledException : Exception("堆栈任务已取消")

    companion object {
        /** 进程级唯一任务闸: 旧 Activity/ViewModel 仍在跑时, 新实例不得再开任务 (共用工作目录)。 */
        private val globalBusy = AtomicBoolean(false)
    }

    private val mainHandler = Handler(Looper.getMainLooper())
    private val taskJournal = TaskJournal(File(app.filesDir, "starstack_task_journal.bin"))
    private val taskRequestStore = TaskRequestStore(File(app.filesDir, "starstack_task_request.bin"))
    private var lastJournalPhase: Phase? = null
    private var lastJournalPercent = -1
    private var lastJournalWriteAt = 0L

    /** 上次进程退出时仍处于活跃态的任务，仅用于提示异常中断，不支持从此快照续算。 */
    @Volatile
    internal var interruptedTask: TaskJournal.Entry? = taskJournal.read()
        ?.takeIf { it.phase == Phase.RUNNING.name || it.phase == Phase.CANCELLING.name }
        private set

    /** 上次异常中断任务的可重启请求；它保存输入 URI 和参数，不包含原生中间计算状态。 */
    internal val interruptedRequest: TaskRequestStore.Request? = taskRequestStore.read()
        ?.takeIf { interruptedTask?.taskId == it.taskId }

    @Synchronized
    internal fun consumeInterruptedTask(): TaskJournal.Entry? {
        val previous = interruptedTask
        interruptedTask = null
        if (previous != null) taskJournal.acknowledgeInterrupted(previous)
        return previous
    }

    /** v70 第③期: 本趟实际到过的阶段/当前阶段/去重进度日志 (随 VM 跨旋转)。 */
    @Volatile var visitedStages: Set<Int> = emptySet()
        private set
    @Volatile var currentStage: Int = -1
        private set
    @Volatile var progressLogLines: List<String> = emptyList()
        private set

    // taskId 跨进程种子: 旧版每进程从 1 重数, 新进程新任务会撞上
    // 中断残留的 task_<id> 目录 (身份指纹不符致 checkpoint 不可用,
    // 终态删除还会误删可续算的旧目录)。以已有目录最大 id 与
    // 中断任务 id 为种子, 保证单调不碰撞。
    private val taskIdGen = AtomicLong(
        maxOf(
            StorageGovernance.maxCheckpointTaskId(app.filesDir),
            interruptedTask?.taskId ?: 0L
        )
    )
    private val cancelRequested = AtomicBoolean(false)

    @Volatile
    var state: TaskState = TaskState(Phase.IDLE, 0L, 0, 0, "", "")
        private set

    /** 当前是否忙碌（打包副本补入：委托 state.isBusy，供页面侧 stackVm.isBusy 直读）。 */
    val isBusy: Boolean
        get() = state.isBusy

    /** 当前任务 id；过期任务的进度/终结回调据此丢弃。 */
    @Volatile
    var taskId: Long = 0L
        private set

    @Volatile
    private var listener: Listener? = null

    /**
     * 注册观察者（Activity onCreate 时调用，销毁时置 null 解绑）。
     * 注册后异步回放当前状态，用于旋转后恢复进度 UI。
     */
    fun setListener(l: Listener?) {
        listener = l
        if (l == null) return
        val snapshot = state
        // 异步回放：onCreate 中注册时确保窗口视图已构建。
        mainHandler.post { val cur = listener; if (cur === l) l.onStateChanged(snapshot) }
    }

    /**
     * 开始新任务；忙碌时返回 0 表示拒绝（同一时刻至多一个活跃任务）。
     * 仅在主线程的按钮路径调用，状态回调同步执行。
     */
    @Synchronized
    fun beginTask(): Long {
        if (state.isBusy) return 0L
        if (!globalBusy.compareAndSet(false, true)) return 0L
        val id = taskIdGen.incrementAndGet()
        taskId = id
        cancelRequested.set(false)
        // v70 第③期: 新任务清阶段/日志积累, 起始时刻随状态走 (旋转不丢)
        visitedStages = emptySet()
        currentStage = -1
        progressLogLines = emptyList()
        dispatch(TaskState(Phase.RUNNING, id, 0, 0, "开始处理…", "",
            startedAtMs = System.currentTimeMillis()))
        return id
    }

    /** 工作线程进度；过期任务或取消中丢弃，避免覆盖“正在取消…”。 */
    @Synchronized
    fun publishProgress(id: Long, done: Int, total: Int, text: String?) {
        if (id != taskId) return
        val s = state
        if (s.phase != Phase.RUNNING) return
        val shown = text ?: s.progressText
        // v70 第③期阶段清单/日志折叠: 只按现有进度文案映射积累,
        // 映射不到的文案不推进阶段 (界面明示等待中), 日志只留去重后的最近行。
        val stage = ProgressStages.stageIndexOf(shown)
        if (stage >= 0) {
            currentStage = stage
            visitedStages = visitedStages + stage
        }
        val line = ProgressStages.cleanProgressText(shown)
        if (line.isNotBlank() && progressLogLines.lastOrNull() != line) {
            progressLogLines = (progressLogLines + line).takeLast(60)
        }
        dispatch(TaskState(Phase.RUNNING, id, done, total, shown, "",
            startedAtMs = s.startedAtMs))
    }

    /** 请求取消：RUNNING -> CANCELLING（一次性）。返回是否受理。 */
    @Synchronized
    fun requestCancel(): Boolean {
        val s = state
        if (s.phase != Phase.RUNNING) return false
        cancelRequested.set(true)
        dispatch(TaskState(Phase.CANCELLING, s.taskId, s.done, s.total, "正在取消…", "",
            startedAtMs = s.startedAtMs))
        return true
    }

    /** 是否已请求取消（工作线程读取）。 */
    fun isCancelRequested(): Boolean = cancelRequested.get()

    /**
     * 阶段边界检查：本任务已请求取消则抛 [CancelledException]。
     * 过期任务 id 不触发，旧线程迟到的检查只被忽略。
     */
    fun checkCancelled(id: Long) {
        if (id == taskId && cancelRequested.get()) throw CancelledException()
    }

    /** 任务成功终结；仅当前活跃任务有效，重复/过期调用忽略。 */
    @Synchronized
    fun finishSuccess(id: Long, summary: String) {
        if (id != taskId || !state.isBusy) return
        val s = state
        if (cancelRequested.get()) {
            clearResult()
            dispatch(TaskState(Phase.CANCELLED, id, s.done, s.total, "已取消堆栈", "已取消堆栈",
                startedAtMs = s.startedAtMs))
            deleteTaskRecoveryMetadata(id)
            return
        }
        resultData?.let { recordSuccessfulRun(it) }
        dispatch(TaskState(Phase.SUCCEEDED, id, s.done, s.total, s.progressText, summary,
            startedAtMs = s.startedAtMs))
        deleteTaskRecoveryMetadata(id)
    }

    /** 任务失败终结；仅当前活跃任务有效。 */
    @Synchronized
    fun finishFailure(id: Long, message: String) {
        if (id != taskId || !state.isBusy) return
        val s = state
        dispatch(TaskState(Phase.FAILED, id, s.done, s.total, s.progressText, message,
            startedAtMs = s.startedAtMs))
        deleteTaskRecoveryMetadata(id)
    }

    /** 任务取消终结；仅当前活跃任务有效。 */
    @Synchronized
    fun finishCancelled(id: Long) {
        if (id != taskId || !state.isBusy) return
        val s = state
        dispatch(TaskState(Phase.CANCELLED, id, s.done, s.total, "已取消堆栈", "已取消堆栈",
                startedAtMs = s.startedAtMs))
        deleteTaskRecoveryMetadata(id)
    }

    /** 终态任务不再需要中断恢复元数据，清除请求快照与对应内容清单。 */
    private fun deleteTaskRecoveryMetadata(id: Long) {
        taskRequestStore.delete()
        val manifest = File(app.filesDir, "starstack_checkpoints/task_${id}.source")
        manifest.delete()
        File(manifest.parentFile, manifest.name + ".part").delete()
        // 终态立即删本任务 checkpoint 全平面目录 (51B/px 主凶),
        // 只保留中断未终态的最近一个供续算。
        val freedOwn = StorageGovernance.purgeTaskCheckpoint(app.filesDir, id)
        // v72.3.1: result 临时产物每趟终态只留最近1趟 (旧版仅冷启动,
        // 连跑 starfield-v3 累积 160MB/31文件)。当前趟 mtime 最新保留。
        StorageGovernance.purgeResultTemps(app.cacheDir, keepRuns = 1)
        // 会话内有界: 中断残留 checkpoint 与总量上限旧版只在冷启动
        // 检查, 连跑不重启永不触发; 每趟终态执法一次。
        val freedBound = StorageGovernance.enforceSessionBound(app.cacheDir, app.filesDir)
        val remaining = StorageGovernance.usage(app.cacheDir, app.filesDir)
            .firstOrNull { it.name == "starstack_checkpoints" }
        CrashLog.mark(
            "终态存储治理 task=$id freedOwn=${freedOwn}B freedBound=${freedBound}B " +
                "checkpoint剩余=${remaining?.bytes ?: -1}B/" +
                "${StorageGovernance.checkpointDirs(app.filesDir).size}目录"
        )
        DiagDump.appendStorageFinal()
    }

    /** 最近一次成功产物；失败/取消时清空。 */
    @Volatile
    var resultData: ResultData? = null
        private set

    @Volatile
    var historyEntries: List<HistoryEntry> = loadHistory()
        private set


    private fun loadHistory(): List<HistoryEntry> {
        return try {
            val raw = app.getSharedPreferences("starstack_history", Context.MODE_PRIVATE)
                .getString("recent", "[]") ?: "[]"
            val array = JSONArray(raw)
            val loaded = ArrayList<HistoryEntry>(minOf(array.length(), 20))
            for (i in 0 until minOf(array.length(), 20)) {
                val item = array.optJSONObject(i) ?: continue
                val timestamp = item.optLong("timestamp", 0L)
                val summary = item.optString("summary", "")
                val runId = item.optString("runId", "")
                if (timestamp > 0L && summary.isNotBlank() && runId.isNotBlank()) {
                    // v70 第③期新字段; 旧记录缺键时 workflowId=-1/空列表/无缩略图,
                    // 界面据此明示占位, 不假装可重跑。
                    val uris = ArrayList<String>()
                    val uriArray = item.optJSONArray("sourceUris")
                    if (uriArray != null) {
                        for (k in 0 until uriArray.length()) {
                            uriArray.optString(k, "").takeIf { it.isNotBlank() }?.let { uris.add(it) }
                        }
                    }
                    loaded.add(HistoryEntry(
                        timestamp, summary, item.optInt("format", 0), runId,
                        workflowId = item.optInt("workflowId", -1),
                        toneDeepsky = item.optBoolean("toneDeepsky", false),
                        sourceUris = uris,
                        thumbFileName = item.optString("thumb", "")
                    ))
                }
            }
            loaded
        } catch (_: Exception) {
            emptyList()
        }
    }

    private fun historyThumbDir(): File = File(app.filesDir, "history_thumbs")

    /** 历史缩略图文件; 无记录/文件已删返回 null, 界面明示占位。 */
    fun historyThumbFile(entry: HistoryEntry): File? {
        if (entry.thumbFileName.isBlank()) return null
        val file = File(historyThumbDir(), entry.thumbFileName)
        return if (file.isFile) file else null
    }

    /** 把成片预览缩到长边 320 存 JPEG 作历史缩略图; 失败返回空名 (明示无缩略图)。 */
    private fun writeHistoryThumb(result: ResultData): String =
        writeHistoryThumb(result.preview, result.runId)

    private fun writeHistoryThumb(preview: Bitmap, runId: String): String {
        return try {
            val src = preview
            val scale = 320f / maxOf(src.width, src.height).coerceAtLeast(1)
            val thumb = if (scale < 1f) {
                Bitmap.createScaledBitmap(
                    src,
                    (src.width * scale).toInt().coerceAtLeast(1),
                    (src.height * scale).toInt().coerceAtLeast(1),
                    true
                )
            } else src
            val dir = historyThumbDir()
            if (!dir.exists()) dir.mkdirs()
            val name = runId + ".jpg"
            File(dir, name).outputStream().use { out ->
                thumb.compress(Bitmap.CompressFormat.JPEG, 72, out)
            }
            if (thumb !== src) thumb.recycle()
            name
        } catch (t: Throwable) {
            CrashLog.mark("历史缩略图写入失败: $t")
            ""
        }
    }

    private fun persistHistory() {
        try {
            val array = JSONArray()
            historyEntries.forEach { item ->
                array.put(JSONObject()
                    .put("timestamp", item.timestamp)
                    .put("summary", item.summary)
                    .put("format", item.format)
                    .put("runId", item.runId)
                    .put("workflowId", item.workflowId)
                    .put("toneDeepsky", item.toneDeepsky)
                    .put("sourceUris", JSONArray(item.sourceUris))
                    .put("thumb", item.thumbFileName))
            }
            app.getSharedPreferences("starstack_history", Context.MODE_PRIVATE)
                .edit().putString("recent", array.toString()).apply()
        } catch (_: Exception) {
            // 历史记录属于辅助功能，写入失败不影响堆栈结果。
        }
    }

    private fun recordSuccessfulRun(result: ResultData) {
        val entry = HistoryEntry(
            System.currentTimeMillis(), result.summary, result.format, result.runId,
            workflowId = result.workflowId,
            toneDeepsky = result.toneDeepsky,
            sourceUris = result.sourceUris,
            thumbFileName = writeHistoryThumb(result)
        )
        val kept = (listOf(entry) + historyEntries).take(20)
        // 被截断挤出的旧记录一并删缩略图, 不留孤儿文件
        (historyEntries - kept.toSet()).forEach { old ->
            if (old.thumbFileName.isNotBlank()) {
                try { File(historyThumbDir(), old.thumbFileName).delete() } catch (_: Throwable) { }
            }
        }
        historyEntries = kept
        persistHistory()
    }

    /**
     * v70 第④期: 全景成功一趟记入同一历史 (workflowId=4, 原图 URI 供重跑,
     * 缩略图/20 条上限/挤出删图与堆栈同一口径)。runId 已存在时不重复记
     * (旋转恢复重复消费防护)。format 记 0 (全景保存时才选 JPG/PNG)。
     */
    @Synchronized
    fun recordExternalHistory(
        runId: String, summary: String, preview: Bitmap,
        workflowId: Int, sourceUris: List<String>
    ) {
        if (runId.isBlank() || historyEntries.any { it.runId == runId }) return
        val entry = HistoryEntry(
            System.currentTimeMillis(), summary, 0, runId,
            workflowId = workflowId, toneDeepsky = false,
            sourceUris = sourceUris,
            thumbFileName = writeHistoryThumb(preview, runId)
        )
        val kept = (listOf(entry) + historyEntries).take(20)
        (historyEntries - kept.toSet()).forEach { old ->
            if (old.thumbFileName.isNotBlank()) {
                try { File(historyThumbDir(), old.thumbFileName).delete() } catch (_: Throwable) { }
            }
        }
        historyEntries = kept
        persistHistory()
    }

    /** 删除一条历史 (含缩略图); 返回是否删到。 */
    @Synchronized
    fun deleteHistory(runId: String): Boolean {
        val target = historyEntries.firstOrNull { it.runId == runId } ?: return false
        historyEntries = historyEntries.filter { it.runId != runId }
        if (target.thumbFileName.isNotBlank()) {
            try { File(historyThumbDir(), target.thumbFileName).delete() } catch (_: Throwable) { }
        }
        persistHistory()
        return true
    }

    /** 成功完成时由工作线程调用（须在 finishSuccess 之前）。 */
    fun storeResult(
        preview: Bitmap,
        format: Int,
        encoded: NativeEngine.Result,
        summary: String,
        runId: String,
        selfCheckSection: String,
        skipNote: String = "",
        sourceUris: List<String> = emptyList(),
        workflowId: Int = -1,
        toneDeepsky: Boolean = false
    ) {
        resultData = ResultData(
            preview, format, encoded, summary, runId, selfCheckSection, skipNote,
            sourceUris = sourceUris, workflowId = workflowId, toneDeepsky = toneDeepsky
        )
    }

    /** 去掉/恢复轨迹后更新预览，使旋转恢复拿到的是新图。 */
    fun updatePreview(preview: Bitmap) {
        resultData = resultData?.copy(preview = preview)
    }

    /** 失败/取消时调用：产物随结果失效，避免旋转后恢复出已删文件的态。 */
    fun clearResult() {
        resultData = null
    }

    // v70 第③期: 完成不再自动弹 diag, markDiagShown 已删 (诊断卡点开)。

    override fun onCleared() {
        listener = null
        super.onCleared()
    }

    /** 状态分发：先写 volatile 快照，再投递监听（主线程调用则同步执行）。 */
    private fun dispatch(s: TaskState) {
        val previousPhase = state.phase
        state = s
        val now = System.currentTimeMillis()
        val percent = if (s.total > 0) ((s.done.coerceAtLeast(0).toLong() * 100L) / s.total).toInt() else 0
        val phaseChanged = lastJournalPhase != s.phase || previousPhase != s.phase
        val progressCheckpoint = s.isBusy && (percent >= lastJournalPercent + 5 || now - lastJournalWriteAt >= 5_000L)
        // fsync is intentionally limited to phase changes and coarse progress checkpoints;
        // native progress callbacks may be frequent and must not turn into disk-write storms.
        if (phaseChanged || progressCheckpoint || (!s.isBusy && lastJournalPhase != s.phase)) {
            taskJournal.write(TaskJournal.Entry(
                phase = s.phase.name,
                taskId = s.taskId,
                done = s.done.coerceAtLeast(0),
                total = s.total.coerceAtLeast(0),
                updatedAt = now,
                progressText = s.progressText,
                message = s.message
            ))
            lastJournalPhase = s.phase
            lastJournalPercent = percent
            lastJournalWriteAt = now
        }
        interruptedTask = null
        val l = listener ?: return
        val deliver = { val cur = listener; if (cur === l) l.onStateChanged(s) }
        if (Looper.myLooper() == Looper.getMainLooper()) deliver()
        else mainHandler.post(deliver)
    }

    private fun snapshotRequest(
        id: Long,
        opt: NativeEngine.Options,
        fmt: Int,
        uris: List<Uri>
    ): TaskRequestStore.Request {
        val values = linkedMapOf(
            "workflowMode" to PhotographyMode.fromWorkflowId(opt.workflowMode).workflowId.toString(),
            "mode" to opt.mode.toString(),
            "groundDenoise" to opt.groundDenoise.toString(),
            "removeGradient" to opt.removeGradient.toString(),
            "meteor" to opt.meteor.toString(),
            "purity" to opt.purity.toString(),
            "enhanceMode" to opt.enhanceMode.toString(),
            "mwEnhance" to opt.mwEnhance.toString(),
            "skyFlatten" to opt.skyFlatten.toString(),
            "exportFloat" to opt.exportFloat.toString(),
            "horizonOffsetFrac" to opt.horizonOffsetFrac.toString(),
            "maskPaintFile" to opt.maskPaintFile,
            "maskPaintW" to opt.maskPaintW.toString(),
            "maskPaintH" to opt.maskPaintH.toString(),
            "maskPaintFormat" to opt.maskPaintFormat.toString(),
            "maskPaintWeight" to opt.maskPaintWeight.toString(),
            "threads" to opt.threads.toString(),
            "threadsDecode" to opt.threadsDecode.toString(),
            "chromaNr" to opt.chromaNr.toString(),
            "qualityReject" to opt.qualityReject.toString(),
            "qualityWeight" to opt.qualityWeight.toString(),
            "normalizeBg" to opt.normalizeBg.toString(),
            "exposureMatch" to opt.exposureMatch.toString(),
            "hdrBracket" to opt.hdrBracket.toString(),
            "partialMode" to opt.partialMode.toString(),
            "partialMaskFile" to opt.partialMaskFile,
            "partialMaskW" to opt.partialMaskW.toString(),
            "partialMaskH" to opt.partialMaskH.toString(),
            "partialMaskFormat" to opt.partialMaskFormat.toString(),
            "partialMaskWeight" to opt.partialMaskWeight.toString(),
            "gradientLevel" to opt.gradientLevel.toString(),
            "denoiseLevel" to opt.denoiseLevel.toString(),
            "fastMode" to opt.fastMode.toString(),
            "trailFade" to opt.trailFade.toString(),
            "trailGapFill" to opt.trailGapFill.toString(),
            "meteorEnhance" to opt.meteorEnhance.toString(),
            "meteorEnhanceRequested" to opt.meteorEnhanceRequested.toString(),
            "drizzleRequestedScale" to opt.drizzleRequestedScale.toString(),
            "clipChromaGuard" to opt.clipChromaGuard.toString(),
            // v68.30: 深空档三项进快照 options, fingerprint() 对 options 全量哈希,
            // 故自动纳入检查点 request_fingerprint, 旧检查点不会误续算。
            "darkSubtract" to opt.darkSubtract.toString(),
            "toneDeepsky" to opt.toneDeepsky.toString(),
            "toneDeepskyRequested" to opt.toneDeepskyRequested.toString(),
            "exportFits32" to opt.exportFits32.toString(),
            // v68.45 drizzle 进快照 (fingerprint 全量哈希自动纳入;
            // drizzle 时引擎关检查点, 此处主要供重处理恢复参数)
            "drizzleScale" to opt.drizzleScale.toString(),
            "drizzlePixfrac" to opt.drizzlePixfrac.toString(),
            // v70 Winsorized 拒绝进快照 (fingerprint 全量哈希纳入)
            "rejectWinsor" to opt.rejectWinsor.toString(),
            "calibCfa" to opt.calibCfa.toString(),
            "biasSubtract" to opt.biasSubtract.toString(),
            // 筛片开关与三名单进快照 (fingerprint 全量哈希纳入),
            // 中断后从头重处理不丢一键排除/撤销/流星帧免疫名单。
            "screen" to opt.screen.toString(),
            "screenApply" to opt.screenApply.toString(),
            "screenExclude" to ScreenLogic.formatIndexList(opt.screenExclude),
            "screenUndo" to ScreenLogic.formatIndexList(opt.screenUndo),
            "screenProtect" to ScreenLogic.formatIndexList(opt.screenProtect),
            // AI 两开关进快照: 中断重处理恢复不静默清零
            // (旧快照无键 = 当时未开, 恢复保持关)。
            "aiDenoise" to opt.aiDenoise.toString(),
            "starShrinkNox" to opt.starShrinkNox.toString(),
            "bgExtract" to opt.bgExtract.toString(),
            "starShrinkS1Exceed" to opt.starShrinkS1Exceed.toString()
        )
        return TaskRequestStore.Request(
            taskId = id,
            createdAt = System.currentTimeMillis(),
            format = fmt.coerceIn(0, 4),
            sourceUris = uris.map { it.toString() },
            darkUris = opt.calibDarkUris.map { it.toString() },
            biasUris = opt.calibBiasUris.map { it.toString() },
            flatUris = opt.calibFlatUris.map { it.toString() },
            options = values,
            excludeCircles = opt.excludeCircles.map { c ->
                if (c.size >= 3) listOf(c[0], c[1], c[2]) else listOf(0f, 0f, 0f)
            },
            excludeAspect = opt.excludeAspect
        )
    }

    /** 校验中断任务的原始 URI 内容；调用方必须放在后台线程，避免大 RAW 文件哈希阻塞界面。 */
    internal fun verifyInterruptedSourceManifest(
        request: TaskRequestStore.Request
    ): TaskSourceManifest.Verification {
        val manifestFile = File(app.filesDir, "starstack_checkpoints/task_${request.taskId}.source")
        if (!manifestFile.isFile) return TaskSourceManifest.Verification.UNAVAILABLE
        val manifest = try {
            TaskSourceManifest.read(manifestFile)
        } catch (_: Throwable) {
            return TaskSourceManifest.Verification.UNAVAILABLE
        }
        // v1 recorded process-local paths, so it cannot establish cross-process identity.
        if (manifest.formatVersion != 2) return TaskSourceManifest.Verification.UNAVAILABLE
        val fingerprint = try {
            taskRequestStore.fingerprint(request)
        } catch (_: Throwable) {
            return TaskSourceManifest.Verification.UNAVAILABLE
        }
        val expected = mapOf(
            "light" to request.sourceUris,
            "dark" to request.darkUris,
            "bias" to request.biasUris,
            "flat" to request.flatUris
        )
        val matches = TaskSourceManifest.matches(
            manifest = manifest,
            taskId = request.taskId,
            requestFingerprint = fingerprint,
            opener = TaskSourceManifest.SourceOpener { sourceUri ->
                app.contentResolver.openInputStream(Uri.parse(sourceUri))
            },
            expectedUris = expected
        )
        return if (matches) TaskSourceManifest.Verification.MATCH
        else TaskSourceManifest.Verification.MISMATCH
    }

    /** 将已保存请求转换为原生引擎参数，供用户明确选择“从头重新处理”。 */
    internal fun optionsFrom(request: TaskRequestStore.Request): NativeEngine.Options {
        val v = request.options
        fun bool(key: String, default: Boolean = false) = v[key]?.toBooleanStrictOrNull() ?: default
        fun int(key: String, default: Int = 0) = v[key]?.toIntOrNull() ?: default
        fun float(key: String, default: Float = 0f) = v[key]?.toFloatOrNull()?.takeIf { it.isFinite() } ?: default
        return NativeEngine.Options().apply {
            workflowMode = PhotographyMode.fromPersisted(
                v["workflowMode"]?.toIntOrNull(), int("mode")
            ).workflowId
            // 中断重启须恢复彗星任务种类, 否则 workflowId=6 会静默按普通
            // 纯天空 stack 跑; 旧窄带 workflowId=5 已在 fromPersisted 回退
            // LANDSCAPE, jobKind 保持 stack, 不按 job=sho 跑。
            if (workflowMode == PhotographyMode.COMET.workflowId) {
                jobKind = "comet"
                cometAuto = true
            }
            mode = PhotographyMode.fromWorkflowId(workflowMode).engineMode ?: NativeEngine.MODE_LANDSCAPE
            groundDenoise = bool("groundDenoise")
            removeGradient = bool("removeGradient", true)
            meteor = PhotographyMode.fromWorkflowId(workflowMode).requiresMeteorFusion || bool("meteor", true)
            purity = bool("purity", true)
            enhanceMode = int("enhanceMode", NativeEngine.ENHANCE_NATURAL).coerceIn(0, 2)
            mwEnhance = int("mwEnhance", NativeEngine.MW_STANDARD).coerceIn(0, 2)
            skyFlatten = bool("skyFlatten", true)
            exportFloat = bool("exportFloat")
            horizonOffsetFrac = float("horizonOffsetFrac").coerceIn(-0.12f, 0.12f)
            maskPaintFile = v["maskPaintFile"] ?: ""
            maskPaintW = int("maskPaintW")
            maskPaintH = int("maskPaintH")
            maskPaintFormat = int("maskPaintFormat", 1).coerceIn(1, 2)
            maskPaintWeight = (v["maskPaintWeight"]?.toFloatOrNull() ?: 1f).coerceIn(0f, 1f)
            threads = int("threads").coerceIn(0, 16)
            threadsDecode = int("threadsDecode").coerceIn(0, 16)
            // 旧快照 interpCubic 键忽略 (批8): 无 UI 入口, 不得恢复后覆盖默认核
            chromaNr = int("chromaNr").coerceIn(0, 3)
            qualityReject = bool("qualityReject")
            qualityWeight = bool("qualityWeight")
            normalizeBg = bool("normalizeBg")
            exposureMatch = bool("exposureMatch")
            hdrBracket = bool("hdrBracket")
            partialMode = int("partialMode").coerceIn(0, 2)
            partialMaskFile = v["partialMaskFile"] ?: ""
            partialMaskW = int("partialMaskW")
            partialMaskH = int("partialMaskH")
            partialMaskFormat = int("partialMaskFormat", 1).coerceIn(1, 2)
            partialMaskWeight = (v["partialMaskWeight"]?.toFloatOrNull() ?: 1f).coerceIn(0f, 1f)
            gradientLevel = int("gradientLevel", 1).coerceIn(0, 2)
            denoiseLevel = int("denoiseLevel", 0).coerceIn(0, 2)
            fastMode = bool("fastMode")
            trailFade = int("trailFade").coerceIn(0, 3)
            trailGapFill = int("trailGapFill").coerceIn(0, 3)
            meteorEnhance = int("meteorEnhance").coerceIn(0, 2)
            meteorEnhanceRequested = int("meteorEnhanceRequested").coerceIn(0, 2)
            drizzleRequestedScale = float("drizzleRequestedScale").coerceIn(0f, 2f)
            clipChromaGuard = if (request.options.containsKey("clipChromaGuard")) bool("clipChromaGuard") else true
            darkSubtract = bool("darkSubtract")
            // 旧快照无键 = 深空档当时未启用, 保持关 (新默认开只对新任务生效)
            toneDeepsky = bool("toneDeepsky")
            toneDeepskyRequested = bool("toneDeepskyRequested")
            exportFits32 = bool("exportFits32")
            drizzleScale = float("drizzleScale").coerceIn(0f, 2f)
            drizzlePixfrac = float("drizzlePixfrac", 0.7f).coerceIn(0.3f, 1f)
            rejectWinsor = bool("rejectWinsor")
            calibCfa = bool("calibCfa")
            aiDenoise = bool("aiDenoise")
            starShrinkNox = bool("starShrinkNox")
            bgExtract = bool("bgExtract")
            starShrinkS1Exceed = bool("starShrinkS1Exceed")
            // 旧快照无键 = 当时 CFA 恒减偏置, 恢复保持开
            biasSubtract = if (request.options.containsKey("biasSubtract")) bool("biasSubtract") else true
            // 筛片: 旧快照无键走新默认 (只评分不自动删, 名单为空)
            screen = if (request.options.containsKey("screen")) bool("screen") else true
            screenApply = bool("screenApply")
            screenExclude = ScreenLogic.parseIndexList(v["screenExclude"])
            screenUndo = ScreenLogic.parseIndexList(v["screenUndo"])
            screenProtect = ScreenLogic.parseIndexList(v["screenProtect"])
            excludeCircles = request.excludeCircles.map { c -> floatArrayOf(c[0], c[1], c[2]) }
            excludeAspect = request.excludeAspect
            calibDarkUris = request.darkUris.map { Uri.parse(it) }
            calibBiasUris = request.biasUris.map { Uri.parse(it) }
            calibFlatUris = request.flatUris.map { Uri.parse(it) }
        }
    }

    // ================= 执行管线（V6.2 第 5 项：自 MainActivity 迁入）=================

    private fun queryDisplayName(uri: Uri): String? = try {
        app.contentResolver.query(
            uri, arrayOf(android.provider.OpenableColumns.DISPLAY_NAME), null, null, null
        )?.use { c ->
            if (c.moveToFirst()) c.getString(0)?.takeIf { it.isNotBlank() } else null
        }
    } catch (_: Throwable) {
        null
    }

    /**
     * FITS providers often expose a generic MIME type and may omit the original
     * extension. Fall back to the staged file's mandatory SIMPLE primary-HDU
     * card so valid FITS data is not misrouted into the camera-RAW decoder.
     */
    private fun isFitsSource(uri: Uri, stagedFile: File): Boolean {
        val ext = queryDisplayName(uri)?.substringAfterLast('.', "")?.lowercase(Locale.ROOT) ?: ""
        val mime = app.contentResolver.getType(uri)?.lowercase(Locale.ROOT) ?: ""
        if (ext == "fits" || ext == "fit" || ext == "fts" ||
            mime == "image/fits" || mime == "application/fits" || mime == "application/x-fits") {
            return true
        }
        return try {
            stagedFile.inputStream().use { input ->
                val header = ByteArray(80)
                var offset = 0
                while (offset < header.size) {
                    val read = input.read(header, offset, header.size - offset)
                    if (read <= 0) return@use false
                    offset += read
                }
                val key = String(header, 0, 8, Charsets.US_ASCII)
                val value = String(header, 10, 70, Charsets.US_ASCII).trimStart()
                key == "SIMPLE  " && header[8] == '='.code.toByte() &&
                    header[9] == ' '.code.toByte() && value.startsWith("T")
            }
        } catch (_: Throwable) {
            false
        }
    }

    /**
     * TIFF 识别只看扩展名/MIME: DNG 本身是 TIFF 容器, 魔数回退会把
     * DNG 误路由到 TIFF 解码器。无扩展名且 MIME 通用的 TIFF 无法与
     * DNG 区分, 按 DNG 探测 (不支持时明确报错, 不静默降级)。
     */
    private fun isTiffSource(uri: Uri): Boolean {
        val ext = queryDisplayName(uri)?.substringAfterLast('.', "")?.lowercase(Locale.ROOT) ?: ""
        val mime = app.contentResolver.getType(uri)?.lowercase(Locale.ROOT) ?: ""
        return ext == "tif" || ext == "tiff" || mime == "image/tiff" || mime == "image/x-tiff"
    }

    /** 失败 Toast/诊断弹窗每个任务只触发一次；返回 true 表示本次应当触发。 */
    @Synchronized
    fun markFailureShown(id: Long): Boolean {
        if (failureShownTaskId == id) return false
        failureShownTaskId = id
        return true
    }

    private var failureShownTaskId: Long = -1L

    /**
     * 启动堆栈管线（排序/复制/probe/组帧/stack/预览/自检/产物入库）。
     *
     * 保留 32MB 大栈线程（v3.0.3 经验：默认小栈跑 native 调用会段错误）；
     * 未改用 viewModelScope——协程池线程栈大小不可配置，需另配自定义
     * Dispatcher 才能等价，留待后续。线程整体归 VM 所有，不再捕获
     * Activity：完成/失败/取消一律经状态分发给当前监听者。
     */
    fun startPipeline(taskId: Long, opt: NativeEngine.Options, fmt: Int, uris: List<Uri>) {
        Thread(null, Runnable {
            var workDir: File? = null
            var requestFingerprint = ""
            val pfds = ArrayList<ParcelFileDescriptor>()
            try {
                try {
                    val requestSnapshot = snapshotRequest(taskId, opt, fmt, uris)
                    taskRequestStore.write(requestSnapshot)
                    requestFingerprint = taskRequestStore.fingerprint(requestSnapshot)
                    CrashLog.mark("任务请求指纹：${requestFingerprint.take(16)}")
                } catch (t: Throwable) {
                    // Recovery metadata is best-effort; never block an otherwise valid imaging run.
                    CrashLog.mark("任务请求快照写入失败：${t.message}")
                }
                CrashLog.mark("保活服务启动前")
                beginKeepAlive()
                CrashLog.mark("保活服务已启动")
                // 按拍摄时间排序 (EXIF 读不到则保持原序), 最早一张作参考/底图
                val origPos = IntArray(uris.size)
                val sorted = FrameIo.sortByCaptureTime(app.contentResolver, uris, origPos)
                var reordered = false
                for (k in origPos.indices) {
                    if (origPos[k] != k) { reordered = true; break }
                }
                // 跳过帧/进度文案带真实文件名: 只报「原选择第 N 张」
                // 时选图次序与引擎时间顺序错位会误读跳过了哪张
                // (2026-12-17 真机地景: summary「原选择第 10 张」
                // 实为文件 (9), 一度误判跳过文件 (1))。重排时附原
                // 选择序号作对照; 文件名查不到才回退序号。
                opt.displayNames = Array(sorted.size) { k ->
                    val name = queryDisplayName(sorted[k])
                    when {
                        name != null && reordered -> "$name（原选择第 ${origPos[k] + 1} 张）"
                        name != null -> name
                        reordered -> "原选择第 ${origPos[k] + 1} 张"
                        else -> "第 ${k + 1} 张"
                    }
                }
                val tStart = System.currentTimeMillis()
                val progress = object : NativeEngine.ProgressCallback {
                    override fun onProgress(done: Int, total: Int, text: String): Boolean {
                        // v3.0.1: 通知工作线程直调（应用上下文，V6.2 不再捕获页面）；
                        // 第 3 项: 取消中通知栏同步显示“正在取消…”，不再空转刷进度。
                        // 回调由 JNI 线程调用: 任何异常都不得带着 pending exception
                        // 返回 native（其后的 JNI 调用会 abort），故整体 try/catch。
                        try {
                            // done/total 是引擎换算好的整个任务千分比; 这里只追加已用时间。
                            val el = (System.currentTimeMillis() - tStart) / 1000
                            val shown = text + " · 已用 " + (el / 60) + ":" +
                                    (el % 60).toString().padStart(2, '0')
                            StackService.updateProgress(app, done, total,
                                    if (isCancelRequested()) "正在取消…" else shown)
                            publishProgress(taskId, done, total, shown)
                        } catch (_: Throwable) {
                        }
                        // V6.1: false -> 引擎在下一进度检查点中断
                        return !isCancelRequested()
                    }
                }
                // v3.0: 每帧字节复制到缓存一次, Rust 引擎按文件路径读取
                val wd = File(app.cacheDir, "starfield-v3")
                workDir = wd
                if (!wd.exists()) wd.mkdirs()
                val n = sorted.size
                val srcFiles = ArrayList<File>(n)
                for (i in 0 until n) {
                    checkCancelled(taskId) // V6: 阶段边界取消（逐帧复制间隙）
                    // 优先直读 (/proc/self/fd), 不可用时回退复制到缓存
                    val f = FrameIo.openFrameForNative(
                            app.contentResolver, sorted[i], File(wd, "frame$i.src"), pfds)
                    srcFiles.add(f)
                }
                CrashLog.mark("帧文件就绪：$n 张（直读 ${pfds.size} / 复制 ${n - pfds.size}）")
                checkCancelled(taskId) // V6: 阶段边界取消（probe 前）
                CrashLog.mark("调用 native probe 前（$n 帧）")
                val sourceKinds = sorted.mapIndexed { index, uri ->
                    when {
                        isFitsSource(uri, srcFiles[index]) -> "fits"
                        isTiffSource(uri) -> "tiff"
                        else -> "dng"
                    }
                }
                val probes = NativeEngine.probe(wd, srcFiles, sourceKinds)
                CrashLog.mark("probe 返回")
                // 不支持的相机 RAW (X-Trans/ARQ/mRAW 等) 明确报错, 不降级预览
                for (i in 0 until n) {
                    if (probes[i].kind == "raw" && !probes[i].supported) {
                        throw IOException("第 ${i + 1} 张相机 RAW 不支持：${probes[i].reason}")
                    }
                }
                val fitsCount = probes.count { it.kind == "fits" }
                val tiffCount = probes.count { it.kind == "tiff" }
                val rawCount = probes.count { it.kind == "raw" }
                if (fitsCount > 0 && fitsCount < n) {
                    throw IOException("FITS 目前须整组使用，不能与 RAW/JPEG/PNG/TIFF 混合；请分组处理。")
                }
                if (tiffCount > 0 && tiffCount < n) {
                    throw IOException("TIFF 目前须整组使用，不能与 RAW/JPEG/PNG/FITS 混合；请分组处理。")
                }
                // 第二梯队 6: 相机 RAW / DNG / JPG 混合帧组统一线性
                // 管线 (引擎 MixedSource 逐帧尺寸/方向归一), 混选不再报错。
                if (rawCount > 0 && rawCount < n) {
                    CrashLog.mark("混合帧组：相机 RAW $rawCount/$n 张，与 DNG/JPG 同管线")
                }
                var anyRaw = false
                for (i in 0 until n) anyRaw = anyRaw || probes[i].supported
                val res: NativeEngine.Result
                if (fitsCount == n || tiffCount == n) {
                    val groupKind = if (fitsCount == n) "fits" else "tiff"
                    val groupLabel = if (fitsCount == n) "FITS" else "TIFF"
                    val bad = probes.indexOfFirst { !it.supported || it.displayW <= 0 || it.displayH <= 0 }
                    if (bad >= 0) throw IOException("第 ${bad + 1} 张 $groupLabel 文件无法读取：${probes[bad].reason}")
                    if (opt.calibDarkUris.isNotEmpty() || opt.calibBiasUris.isNotEmpty() || opt.calibFlatUris.isNotEmpty()) {
                        throw IOException("当前 $groupLabel 输入暂不支持暗场、偏置场和平场校准，请先移除校准帧。")
                    }
                    val w = probes[0].displayW
                    val h = probes[0].displayH
                    for (i in 1 until n) {
                        if (probes[i].displayW != w || probes[i].displayH != h) {
                            throw IOException("$groupLabel 帧尺寸不一致：第 1 张为 ${w}×${h}，第 ${i + 1} 张为 ${probes[i].displayW}×${probes[i].displayH}。")
                        }
                    }
                    val estBytes = w.toLong() * h.toLong() * 64L
                    val freeBytes = app.cacheDir.freeSpace
                    if (freeBytes > 0 && freeBytes < estBytes) {
                        throw IOException("临时空间不足：本次 $groupLabel 堆栈约需 " + (estBytes shr 20) + " MB 临时空间，当前可用 " + (freeBytes shr 20) + " MB。")
                    }
                    val frames = ArrayList<NativeEngine.FrameRef>(n)
                    for (i in 0 until n) frames.add(NativeEngine.FrameRef(groupKind, srcFiles[i]))
                    CrashLog.mark("$groupLabel 帧组已识别：$n 张，${w}×${h}，走原生线性管线")
                    checkCancelled(taskId)
                    res = stackWithAi(taskId, wd, "linear", frames, opt, w, h, progress)
                    CrashLog.mark("$groupLabel stack 返回")
                } else if (anyRaw) {
                    // 任一帧为受支持 DNG / 相机 RAW -> 整组走线性管线 (Rust)。
                    // 画布 = 组内多数帧显示尺寸 (横竖混组只旋转少数帧,
                    // 首帧横幅不再把整组旋成横幅; 并列取像素数大者);
                    // 其余帧由引擎逐帧归一 (缩放/竖横旋转), 不再要求同尺寸。
                    val canvasProbe = probes.filter { it.supported }
                        .groupBy { it.displayW to it.displayH }
                        .entries
                        .maxWithOrNull(compareBy(
                            { it.value.size },
                            { it.key.first.toLong() * it.key.second }))
                        ?.value?.first()
                    val w: Int
                    val h: Int
                    if (canvasProbe != null) {
                        w = canvasProbe.displayW
                        h = canvasProbe.displayH
                    } else {
                        val b0 = FrameIo.decodeSampled(app.contentResolver, sorted[0], 4096)
                                ?: throw IOException("无法解码第一张照片")
                        w = b0.width
                        h = b0.height
                        b0.recycle()
                    }
                    // 按系统可用内存与 RAW 像素数约束 Rust 原生并行度。
                    // 只降并发，不降低 RAW 分辨率或改变像素数据。
                    FrameIo.applyRawMemoryBudget(app, opt, w, h)
                    // 空间预检 (与旧版同口径; 引擎内部还会再检一次)
                    val estBytes = w.toLong() * h.toLong() * 64L
                    val freeBytes = app.cacheDir.freeSpace
                    if (freeBytes > 0 && freeBytes < estBytes) {
                        throw IOException("临时空间不足：本次堆栈约需 " +
                                (estBytes shr 20) + " MB 临时空间，当前可用 " +
                                (freeBytes shr 20) + " MB。请清理一些空间后重试。")
                    }
                    // 校正帧 (暗场/偏置/平场): 复制/直读到缓存, 路径交给引擎
                    fun prepCalib(tag: String, us: List<Uri>): List<File> {
                        val out = ArrayList<File>(us.size)
                        for (k in us.indices) {
                            checkCancelled(taskId)
                            out.add(FrameIo.openFrameForNative(
                                    app.contentResolver, us[k], File(wd, "calib_${tag}_$k.src"), pfds))
                        }
                        return out
                    }
                    opt.calibDark = prepCalib("dark", opt.calibDarkUris)
                    opt.calibBias = prepCalib("bias", opt.calibBiasUris)
                    opt.calibFlat = prepCalib("flat", opt.calibFlatUris)
                    if (opt.calibDark.isNotEmpty() || opt.calibBias.isNotEmpty() || opt.calibFlat.isNotEmpty()) {
                        CrashLog.mark("校正帧就绪：暗场 ${opt.calibDark.size} / 偏置 ${opt.calibBias.size} / 平场 ${opt.calibFlat.size}")
                    }
                    // v6.6: 建立输入内容身份清单，区分“同一请求参数”与“同一批源文件”。
                    // 清单失败只记诊断，不阻断正常成像；这不是中间累积状态续算。
                    if (requestFingerprint.isNotBlank()) {
                        try {
                            val sourceManifest = TaskSourceManifest.create(
                                taskId = taskId,
                                requestFingerprint = requestFingerprint,
                                sourceFrames = sorted.indices.map { i ->
                                    TaskSourceManifest.SourceFile(sorted[i].toString(), srcFiles[i])
                                },
                                darkFrames = opt.calibDarkUris.indices.map { i ->
                                    TaskSourceManifest.SourceFile(opt.calibDarkUris[i].toString(), opt.calibDark[i])
                                },
                                biasFrames = opt.calibBiasUris.indices.map { i ->
                                    TaskSourceManifest.SourceFile(opt.calibBiasUris[i].toString(), opt.calibBias[i])
                                },
                                flatFrames = opt.calibFlatUris.indices.map { i ->
                                    TaskSourceManifest.SourceFile(opt.calibFlatUris[i].toString(), opt.calibFlat[i])
                                }
                            )
                            val manifestFile = File(
                                app.filesDir,
                                "starstack_checkpoints/task_${taskId}.source"
                            )
                            TaskSourceManifest.writeAtomic(manifestFile, sourceManifest)
                            val contentFingerprint = TaskSourceManifest.contentFingerprint(sourceManifest)
                            opt.checkpointTaskId = taskId
                            opt.checkpointSourceFingerprint = contentFingerprint
                            opt.checkpointRequestFingerprint = requestFingerprint
                            opt.checkpointDir = File(app.filesDir, "starstack_checkpoints/task_${taskId}/native")
                            CrashLog.mark("源内容身份清单已保存：${sourceManifest.entries.size} 项；原生检查点身份已绑定")
                        } catch (manifestError: Throwable) {
                            CrashLog.mark("源内容身份清单写入失败（不影响本次堆栈）：${manifestError.message}")
                        }
                    }
                    val frames = ArrayList<NativeEngine.FrameRef>(n)
                    for (i in 0 until n) {
                        if (probes[i].supported) {
                            frames.add(NativeEngine.FrameRef(probes[i].kind, srcFiles[i]))
                        } else {
                            // JPG/PNG 帧按原生显示尺寸解码 (EXIF 已转正),
                            // 尺寸/方向归一交给引擎线性域处理; kind 带
                            // 原生尺寸与原 EXIF 方向供转置旋转判定。
                            val af = File(wd, "frame$i.argb")
                            val (aw, ah) = FrameIo.decodeToArgbFileNative(
                                app.contentResolver, sorted[i], maxOf(w, h), af)
                            val ori = FrameIo.exifOrientation(app.contentResolver, sorted[i])
                            frames.add(NativeEngine.FrameRef("argb@${aw}x${ah}@$ori", af))
                        }
                    }
                    CrashLog.mark("调用 native stack 前（引擎=linear）")
                    checkCancelled(taskId) // V6: 阶段边界取消（native 调用前）
                    res = stackWithAi(taskId, wd, "linear", frames, opt, w, h, progress)
                    CrashLog.mark("stack 返回")
                } else {
                    // 纯 JPG/PNG 组: 每帧按原生显示尺寸解码 (EXIF 已
                    // 转正, MAX_DIM 上限), 记录尺寸与原 EXIF 方向。
                    // 全组同尺寸同方向走旧 argb 直通 (逐字节同旧口径);
                    // 横竖混组/180° 倒置帧带 argb@宽x高@方向 交引擎
                    // 按 EXIF 方向差旋转归一到多数帧画布, 不再在壳层
                    // 盲转顺时针 90° (方向符号猜错会被门控跳过)。
                    // 大批量空间预检 (纯 JPG 分支旧无预检): 每帧 argb
                    // 缓存随张数线性增长, 先按文件头尺寸估算, 不足时
                    // 启动前明示, 不写到中途才通用 IO 失败。尺寸全
                    // 读不到时估算为 0 不拦截 (解码阶段仍会明示)。
                    val boundDims = sorted.mapNotNull {
                        FrameIo.boundsOf(app.contentResolver, it)
                    }
                    val estCache = SelectionSpaceEstimate.estimateBytes(boundDims, n, 3000)
                    val freeCache = app.cacheDir.freeSpace
                    if (estCache > 0 && freeCache > 0 && freeCache < estCache) {
                        throw IOException("临时空间不足：本次 $n 张照片预计需约 " +
                            (estCache shr 20) + " MB 缓存（逐帧解码缓存+处理临时），当前可用 " +
                            (freeCache shr 20) + " MB。请清理空间或减少张数后重试。")
                    }
                    val dims = ArrayList<Pair<Int, Int>>(n)
                    val oris = ArrayList<Int>(n)
                    val files = ArrayList<File>(n)
                    for (i in 0 until n) {
                        val af = File(wd, "frame$i.argb")
                        dims.add(FrameIo.decodeToArgbFileNative(
                            app.contentResolver, sorted[i], 3000, af))
                        oris.add(FrameIo.exifOrientation(app.contentResolver, sorted[i]))
                        files.add(af)
                    }
                    fun oriAngle(o: Int) = when (o) {
                        1, 2 -> 0; 3, 4 -> 180; 6, 7 -> 90; 8, 5 -> 270; else -> -1
                    }
                    val canvas = dims.groupingBy { it }.eachCount().entries
                        .maxWithOrNull(compareBy(
                            { it.value },
                            { it.key.first.toLong() * it.key.second }))!!.key
                    val canvasOri = oris.indices
                        .filter { dims[it] == canvas && oriAngle(oris[it]) >= 0 }
                        .groupingBy { oris[it] }.eachCount().entries
                        .maxByOrNull { it.value }?.key ?: 0
                    val needsRotate = oris.indices.any { i ->
                        val a = oriAngle(oris[i]); val c = oriAngle(canvasOri)
                        (a >= 0 && c >= 0 && a != c) ||
                            (dims[i] != canvas &&
                                kotlin.math.abs(1.0 / (dims[i].first.toDouble() / dims[i].second) -
                                    canvas.first.toDouble() / canvas.second) /
                                    (canvas.first.toDouble() / canvas.second) <= 0.02)
                    }
                    val w: Int
                    val h: Int
                    val frames = ArrayList<NativeEngine.FrameRef>(n)
                    if (!needsRotate && dims.all { it == dims[0] }) {
                        w = dims[0].first; h = dims[0].second
                        for (i in 0 until n) frames.add(NativeEngine.FrameRef("argb", files[i]))
                    } else {
                        w = canvas.first; h = canvas.second
                        for (i in 0 until n) {
                            frames.add(NativeEngine.FrameRef(
                                "argb@${dims[i].first}x${dims[i].second}@${oris[i]}", files[i]))
                        }
                        CrashLog.mark("纯 JPG 横竖混组: 画布 ${w}x${h}, 引擎逐帧旋转归一")
                    }
                    CrashLog.mark("调用 native stack 前（引擎=8bit）")
                    // 纯 JPG 组也把校准帧传给引擎：引擎会明确报错说明校准只支持
                    // 全 DNG/相机 RAW，不能在界面选了却被静默忽略。
                    fun prepCalibJpg(tag: String, us: List<Uri>): List<File> {
                        val out = ArrayList<File>(us.size)
                        for (k in us.indices) {
                            checkCancelled(taskId)
                            out.add(FrameIo.openFrameForNative(
                                    app.contentResolver, us[k], File(wd, "calib_${tag}_$k.src"), pfds))
                        }
                        return out
                    }
                    opt.calibDark = prepCalibJpg("dark", opt.calibDarkUris)
                    opt.calibBias = prepCalibJpg("bias", opt.calibBiasUris)
                    opt.calibFlat = prepCalibJpg("flat", opt.calibFlatUris)
                    checkCancelled(taskId) // V6: 阶段边界取消（native 调用前）
                    res = stackWithAi(taskId, wd, "8bit", frames, opt, w, h, progress)
                    CrashLog.mark("stack 返回")
                }
                checkCancelled(taskId) // V6: native 返回后若已请求取消 -> 丢弃结果
                // 预览: 从 argb 产物文件按带重建全分辨率 Bitmap 后缩到 <=2048 宽
                // 大图直接按带盒式降采样，避免先建全分辨率 Bitmap 的内存峰值
                val out = FrameIo.previewFromArgbFile(File(res.argbFile!!), res.w, res.h, 2048)
                // v3.1.6 线三: 自检存储/对照/判定 (线程内做文件 IO)，自检段写进诊断记录
                val runId = SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US).format(Date())
                val scSection = SelfCheck.process(app, res.selfcheckJson, res.summary, runId)
                DiagDump.appendBlock(scSection)
                // V6.1: 产物入 ViewModel，UI 绑定交给当前监听者 applyStackState(SUCCEEDED)
                val skipNote = listOf(
                    if (res.skippedReasons.isBlank()) "" else "被跳过的帧及原因：\n" + res.skippedReasons,
                    if (res.checkpointUnavailable.isBlank()) "" else "断点续算本次不可用（任务已正常完成，但中断后无法续算）：" + res.checkpointUnavailable
                ).filter { it.isNotBlank() }.joinToString("\n\n")
                storeResult(
                    out, fmt, res, res.summary, runId, scSection, skipNote,
                    sourceUris = sorted.map { it.toString() },
                    workflowId = opt.workflowMode,
                    toneDeepsky = opt.toneDeepsky
                )
                finishSuccess(taskId, res.summary)
            } catch (e: CancelledException) {
                CrashLog.mark("堆栈已取消（阶段边界）")
                clearResult()
                finishCancelled(taskId)
            } catch (t: Throwable) {
                if (isCancelRequested()) {
                    // V6.1: native 被回调取消中断后以“用户取消”异常返回，同归取消收尾
                    CrashLog.mark("堆栈已取消（native 中断）: ")
                    clearResult()
                    finishCancelled(taskId)
                } else {
                    CrashLog.mark("堆栈失败：")
                    val msg = if (t is OutOfMemoryError) {
                        "内存不足：这次选入的照片张数或单张分辨率太高，" +
                                "手机内存装不下。请减少一次选入的张数" +
                                "（例如分成两批、每批 6 张左右）后重试。"
                    } else {
                        t.message ?: t.toString()
                    }
                    finishFailure(taskId, msg)
                    clearResult() // V6.1: 失败使上一趟产物随文件清理一并失效
                }
            } finally {
                for (p in pfds) {
                    try {
                        p.close()
                    } catch (_: Throwable) {
                    }
                }
                endKeepAlive()
                cleanFrameFiles(workDir) // V6.2 第 4 项: 终态清帧临时文件
                // Keep the process-wide task gate until shared frame-cache cleanup
                // has finished. Releasing it in finishSuccess/Failure/Cancelled
                // allowed a new task to start while this finally block could still
                // delete frame files belonging to that new task.
                globalBusy.set(false)
            }
        }, "starfield-worker", 32L * 1024 * 1024).start()
    }


    /**
     * AI 二趟 VM 硬接线 (副本, 未合并; 实验默认关):
     * 双关直调单趟 (不查包/不读模型/不探运行时, 锚
     * 逐字节不变); 任一开经 AiTwoPassOrchestrator
     * 首趟 AI 关 -> ORT provider -> 二趟同帧同参重跑,
     * 三分支 (FITS/TIFF、RAW、8bit) 共用本入口, 帧/
     * calib 只备一次。阻断/provider 失败/二趟失败回退
     * 首趟, diag 追加 summary 明示三态 (off/阻断或
     * 失败 reason/effective=1), 不假装生效; 取消上抛。
     * denoise license/AAR 落盘/真机仍为硬门。
     */
    private fun stackWithAi(
        taskId: Long, wd: File, engine: String,
        frames: List<NativeEngine.FrameRef>,
        opt: NativeEngine.Options, w: Int, h: Int,
        progress: NativeEngine.ProgressCallback
    ): NativeEngine.Result {
        // S1超峰实验档单开 (默认关): ncnn full25 二趟供给
        // starless; 与 AI 双开关同开时走下方既有路径 (ORT 砍除
        // 阻断回退, s1 随首趟关)。失败回首趟像素不动明示。
        if (opt.starShrinkS1Exceed && !opt.aiDenoise && !opt.starShrinkNox)
            return stackWithS1Ncnn(taskId, wd, engine, frames, opt, w, h, progress)
        if (!opt.aiDenoise && !opt.starShrinkNox)
            return NativeEngine.stack(wd, engine, frames, opt, w, h, progress)
        if (opt.exportFloat) {
            // P1 纵深防御: UI 漏拦/绕 UI 直达时单趟 + 既有回退修正
            // 三面同步明示 conflict_disp16, 不进 provider/二趟白跑。
            val single = NativeEngine.stack(wd, engine, frames,
                AiVmWire.pass1Options(opt), w, h, progress)
            val amended = AiVmWire.amendFallbackChecklist(
                single.checklist, opt.aiDenoise, opt.starShrinkNox,
                "conflict_disp16")
            single.checklist = amended
            single.summary = AiVmWire.amendFallbackSummary(
                single.summary, amended, opt.aiDenoise, opt.starShrinkNox,
                "conflict_disp16") + "\n" +
                AiVmWire.fallbackDiagLines(opt.aiDenoise, opt.starShrinkNox,
                    "conflict_disp16")
            DiagDump.appendCorrection(AiVmWire.fallbackCorrectionBlock(
                amended, opt.aiDenoise, opt.starShrinkNox,
                "conflict_disp16"))
            CrashLog.mark("ai conflict_disp16 single-pass fallback")
            return single
        }
        val pack = NoxPack.status(app.filesDir)
        val basePlan = AiChainProvider.stagePlan(
            opt.aiDenoise, opt.starShrinkNox,
            if (opt.starShrinkNox) pack else null,
            runtimeAvailable = false, // AI二期: ORT已砍, 显式不可用
            landscape = opt.mode == NativeEngine.MODE_LANDSCAPE)
        // 链 A 降噪单开亦需 nox 分离底图: 包未就绪同阻断
        val packReason = if (pack.state == NoxPack.State.READY) ""
            else pack.engineReason
        val plan = if (opt.aiDenoise && basePlan.denoiseReason.isEmpty()
            && packReason.isNotEmpty())
            basePlan.copy(denoiseReason = packReason) else basePlan
        val outcome = AiTwoPassOrchestrator.execute(
            opt.aiDenoise, opt.starShrinkNox, plan,
            isCancelled = { isCancelRequested() },
            pass1 = {
                NativeEngine.stack(wd, engine, frames,
                    AiVmWire.pass1Options(opt), w, h, progress)
            },
            provider = { first ->
                checkCancelled(taskId)
                progress.onProgress(500, 1000, "AI 推理中")
                val argb = first.argbFile
                    ?: throw IllegalStateException("argb_unreadable")
                val model = try {
                    app.assets.open(AiChainProvider.DENOISE_ASSET)
                        .use { it.readBytes() }
                } catch (t: Throwable) {
                    throw IllegalStateException("no_model")
                }
                if (model.size.toLong() != AiChainProvider.DENOISE_BYTES)
                    throw IllegalStateException("no_model")
                // AI二期: ORT已砍, provider 不可达 (stagePlan 先行
                // 阻断 no_model_pack/inference_failed); 纵深防御明示。
                throw IllegalStateException("no_model_pack")
            },
            pass2 = { files ->
                checkCancelled(taskId)
                NativeEngine.stack(wd, engine, frames,
                    AiVmWire.pass2Options(opt, files), w, h, progress)
            })
        CrashLog.mark(outcome.diag)
        if (outcome.requested && outcome.passes == 1) {
            // 回首趟: 首趟清单 AI requested 恒 0, 按用户开关
            // 改写 + diag 明示行, 不把已开报成 requested=0。
            val amended = AiVmWire.amendFallbackChecklist(
                outcome.result.checklist, opt.aiDenoise,
                opt.starShrinkNox, outcome.reason)
            outcome.result.checklist = amended
            // 三面同步: summary 首段与 DiagDump 落盘均为首趟
            // req0 口径, 只改内存清单真机 diag 仍报 0。
            outcome.result.summary = AiVmWire.amendFallbackSummary(
                outcome.result.summary, amended, opt.aiDenoise,
                opt.starShrinkNox, outcome.reason,
                outcome.errorStage, outcome.errorClass,
                outcome.errorMessage) + "\n" +
                AiVmWire.fallbackDiagLines(opt.aiDenoise,
                    opt.starShrinkNox, outcome.reason,
                    outcome.errorStage, outcome.errorClass,
                    outcome.errorMessage)
            DiagDump.appendCorrection(
                AiVmWire.fallbackCorrectionBlock(amended,
                    opt.aiDenoise, opt.starShrinkNox, outcome.reason,
                    outcome.errorStage, outcome.errorClass,
                    outcome.errorMessage))
        }
        outcome.result.summary =
            outcome.result.summary + "\n" + outcome.diag
        return outcome.result
    }

    /**
     * S1超峰 ncnn 实验档二趟 (副本, 未合并; 默认关):
     * 首趟 s1 关出成品 -> NcnnStarlessProvider tile512/
     * overlap64 分离 starless -> 二趟 s1 开+文件键重跑,
     * 引擎 s1exceed 算子接 starless 生效 (eff1)。资产缺失/
     * 推理失败/二趟失败回首趟, 清单+diag 三面同步明示
     * requested=1/effective=0/reason/changed=0, 不静默。
     * disp16 冲突单趟明示 conflict_disp16 不白跑二趟。
     */
    private fun stackWithS1Ncnn(
        taskId: Long, wd: File, engine: String,
        frames: List<NativeEngine.FrameRef>,
        opt: NativeEngine.Options, w: Int, h: Int,
        progress: NativeEngine.ProgressCallback
    ): NativeEngine.Result {
        if (opt.exportFloat) {
            val single = NativeEngine.stack(wd, engine, frames,
                AiVmWire.pass1Options(opt), w, h, progress)
            val amended = AiVmWire.amendFallbackChecklist(
                single.checklist, false, false, "conflict_disp16",
                s1On = true)
            single.checklist = amended
            single.summary = AiVmWire.amendFallbackSummary(
                single.summary, amended, false, false,
                "conflict_disp16", s1On = true) + "\n" +
                AiVmWire.fallbackDiagLines(false, false,
                    "conflict_disp16", s1On = true)
            DiagDump.appendCorrection(AiVmWire.fallbackCorrectionBlock(
                amended, false, false, "conflict_disp16", s1On = true))
            CrashLog.mark("s1exceed conflict_disp16 single-pass fallback")
            return single
        }
        val outcome = AiTwoPassOrchestrator.execute(
            false, true,
            AiChainProvider.StagePlan("", ""),
            isCancelled = { isCancelRequested() },
            pass1 = {
                NativeEngine.stack(wd, engine, frames,
                    AiVmWire.pass1Options(opt), w, h, progress)
            },
            provider = { first ->
                checkCancelled(taskId)
                progress.onProgress(500, 1000, "ncnn starless 推理中")
                val argb = first.argbFile
                    ?: throw IllegalStateException("argb_unreadable")
                val r = NcnnStarlessProvider.starlessToFile(
                    app, File(argb), w, h, wd,
                    isCancelled = { isCancelRequested() })
                AiTwoPassOrchestrator.ProviderFiles(
                    r.starlessFile, "", 0f, 0f, false,
                    r.tiles, r.wallMs, provider = "ncnn_full25_fp16")
            },
            pass2 = { files ->
                checkCancelled(taskId)
                NativeEngine.stack(wd, engine, frames,
                    AiVmWire.pass2Options(opt, files), w, h, progress)
            })
        CrashLog.mark("s1exceed ncnn " + outcome.diag)
        if (outcome.requested && outcome.passes == 1) {
            val amended = AiVmWire.amendFallbackChecklist(
                outcome.result.checklist, false, false,
                outcome.reason, s1On = true)
            outcome.result.checklist = amended
            outcome.result.summary = AiVmWire.amendFallbackSummary(
                outcome.result.summary, amended, false, false,
                outcome.reason, outcome.errorStage,
                outcome.errorClass, outcome.errorMessage,
                s1On = true) + "\n" +
                AiVmWire.fallbackDiagLines(false, false,
                    outcome.reason, outcome.errorStage,
                    outcome.errorClass, outcome.errorMessage,
                    s1On = true)
            DiagDump.appendCorrection(
                AiVmWire.fallbackCorrectionBlock(amended,
                    false, false, outcome.reason,
                    outcome.errorStage, outcome.errorClass,
                    outcome.errorMessage, s1On = true))
        }
        outcome.result.summary = outcome.result.summary +
            "\ns1exceed_provider=ncnn_full25_fp16 tile=512 overlap=64 power=1.45\n" +
            outcome.diag
        return outcome.result
    }

    // ---------- 保活 (V6.2 自 MainActivity 迁入: 前台服务 + 部分唤醒锁) ----------

    private var stackWakeLock: PowerManager.WakeLock? = null

    private fun beginKeepAlive() {
        try {
            StackService.start(app)
        } catch (ignored: Throwable) {
        }
        try {
            val pm = app.getSystemService(Context.POWER_SERVICE) as? PowerManager
            if (pm != null) {
                val wl = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "starfield:stacking")
                wl.setReferenceCounted(false)
                // 12 小时兜底上限, 正常路径在 finally 中提前释放
                wl.acquire(12L * 60 * 60 * 1000)
                stackWakeLock = wl
            }
        } catch (ignored: Throwable) {
        }
    }

    private fun endKeepAlive() {
        try {
            val wl = stackWakeLock
            if (wl != null && wl.isHeld) wl.release()
        } catch (ignored: Throwable) {
        }
        stackWakeLock = null
        try {
            StackService.stop(app)
        } catch (ignored: Throwable) {
        }
    }

    /** V6.2 第 4 项: 终态清理帧临时文件（.src/.argb）；产物在独立 run 目录不受影响。 */
    private fun cleanFrameFiles(workDir: File?) {
        try {
            val fs = workDir?.listFiles() ?: return
            for (f in fs) {
                val nm = f.name
                if ((nm.startsWith("frame") || nm.startsWith("calib_")) && (nm.endsWith(".src") || nm.endsWith(".argb") || nm.endsWith(".src.part") || nm.endsWith(".argb.part"))) {
                    f.delete()
                }
            }
        } catch (ignored: Throwable) {
        }
    }
}
