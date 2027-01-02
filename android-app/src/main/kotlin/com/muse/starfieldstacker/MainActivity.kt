package com.muse.starfieldstacker

import android.app.AlertDialog
import android.content.ClipData
import android.content.ClipboardManager
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.media.MediaScannerConnection
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.provider.MediaStore
import android.text.SpannableStringBuilder
import android.text.TextPaint
import android.widget.LinearLayout
import android.text.Spanned
import android.text.method.LinkMovementMethod
import android.text.style.ClickableSpan
import android.view.View
import android.widget.TextView
import android.widget.Toast

import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.runtime.mutableStateOf
import androidx.lifecycle.ViewModelProvider
import com.muse.starfieldstacker.ui.StarStackComposeScreen
import com.muse.starfieldstacker.ui.HistoryCardUi
import com.muse.starfieldstacker.ui.StarStackComposeUiState

import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.text.SimpleDateFormat
import java.util.ArrayList
import java.util.Date
import java.util.Locale

/**
 * 星野堆栈 — Sequator 式星野地景堆栈: 天空星点对齐堆栈降噪 + 地面冻结,
 * 地平线羽化融合。星点检测/对齐算法移植自 OpenSkyStacker (MIT)。
 */
// V6.1: ComponentActivity 实现 ViewModelStoreOwner，配合 ViewModelProvider
// 跨配置变更保留 StackViewModel（替代 V6 手写的 onRetainNonConfigurationInstance）
class MainActivity : ComponentActivity() {

    private companion object {
        /** 关于页链接强调色 (可供性修复)。 */
        const val ABOUT_LINK_COLOR = 0xFF1565C0.toInt()

        /** 进程级: 上次会话是否异常结束只判断一次。 */
        var sessionChecked = false

        /** 进程级: 冷启动占用治理只跑一次 (页面重建不重复)。 */
        var storagePurged = false

        const val REQ_PICK = 1001
        const val REQ_PERM_SAVE = 1002
        // v3.0.1 保活: 堆栈期间前台服务 (StackService) + 部分唤醒锁,
        // 防息屏后进程被 Doze / 厂商省电冻结导致任务停滞。
        const val REQ_PERM_NOTIF = 1003
        const val REQ_CALIB_DARK = 1004
        const val REQ_CALIB_BIAS = 1005
        const val REQ_CALIB_FLAT = 1006
        const val REQ_PERM_PANO = 1008 // 全景保存 (API<29) 存储权限; 选图已并入向导共用 REQ_PICK
        const val REQ_PERM_TL = 1009 // 延时保存 (API<29) 存储权限
        const val REQ_PICK_FOLDER = 1010 // 文件夹导入 (OPEN_DOCUMENT_TREE)

        // v1.4 输出格式: 与结果绑定的保存状态 (格式在堆栈时确定, TIFF
        // 需要堆栈期导出浮点数据; 保存时按 resultFormat 写出并回报大小)

        const val PREVIEW_DIM = 1024  // 蒙版预览图单边上限
        // v68.28: AI semantic 约束权重 (全链统一 0.35; v2 全域置信约束下 0.35=全强度标定, 见 skymask::semantic_strength)
        const val SEMANTIC_WEIGHT = 0.35f
        // v70 第①期: 参数持久化 (冷启动恢复上次参数, 含 SPCC 坐标)
        const val PARAMS_PREFS = "starstack_params_v1"
    }

    private val selected = ArrayList<Uri>()
    /** 选图格式筛选 0全部 1JPG 2DNG 3RAW 4TIFF 5FITS (持久化)。 */
    private var formatFilter = 0
    // 校正帧 (可选): 暗场 / 偏置 / 平场
    private val calibDark = ArrayList<Uri>()
    private val calibBias = ArrayList<Uri>()
    private val calibFlat = ArrayList<Uri>()
    private val ui = Handler(Looper.getMainLooper())
    private val excludeCircles = ArrayList<FloatArray>()
    private var excludeAspect = 0f
    private val composeUiState = mutableStateOf(StarStackComposeUiState())
    // Compose/Kotlin 参数模型是唯一参数来源；Activity 只保留系统 API 与任务协调。
    private var parameterState = StarStackParameterState()
    // v70 第①期运行中锁定: 堆栈启动准备段 (AI semantic 生成) 尚未 beginTask,
    // 但参数已快照进 Options, 同样锁定, 防改动与本趟实际参数不一致。
    private var stackStartPending = false
    // v70 第④期: 准备段取消请求 (放弃启动; semantic 生成本身不可中断,
    // 生成结束后不 launch, 界面明示)。此前准备段底栏「取消堆栈」点按无动作。
    private var stackStartCancelRequested = false
    private val persistParamsRunnable = Runnable { persistParameters() }
    // TIFF 口径预览令牌: 选图/口径变更后旧预览结果丢弃, 防 stale 覆盖
    private var tiffPreviewToken = 0
    private var persistFailureToastShown = false

    /** 参数是否锁定: 任务运行中或启动准备段。UI 禁用与回调拦截共用此口径。 */
    private fun paramsLocked(): Boolean =
        stackStartPending || (::stackVm.isInitialized && stackVm.isBusy) ||
            (::panoVm.isInitialized && panoVm.isBusy) ||
            (::tlVm.isInitialized && tlVm.isBusy)

    /** 冷启动恢复上次参数; 无存档/坏存档回默认并记日志, 不静默吞掉异常。 */
    private fun loadPersistedParameters(): StarStackParameterState {
        return try {
            val prefs = getSharedPreferences(PARAMS_PREFS, Context.MODE_PRIVATE)
            if (!prefs.contains("mode_idx")) return StarStackParameterState()
            val values = prefs.all.mapValues { (_, v) -> v.toString() }
            StarStackParameterState.fromPersistedValues(values)
        } catch (t: Throwable) {
            CrashLog.mark("参数持久化读取失败, 回退默认参数: $t")
            StarStackParameterState()
        }
    }

    /** 保存当前参数 (含模式/地平线/SPCC 坐标); 失败记日志并提示一次, 不静默。 */
    private fun persistParameters() {
        try {
            val editor = getSharedPreferences(PARAMS_PREFS, Context.MODE_PRIVATE).edit()
            parameterState.toPersistedValues().forEach { (key, value) -> editor.putString(key, value) }
            if (!editor.commit()) throw IllegalStateException("SharedPreferences commit 返回 false")
        } catch (t: Throwable) {
            CrashLog.mark("参数持久化保存失败: $t")
            if (!persistFailureToastShown) {
                persistFailureToastShown = true
                Toast.makeText(this, "参数保存失败，下次启动可能恢复默认设置", Toast.LENGTH_LONG).show()
            }
        }
    }

    /** 高频改动 (地平线滑杆/SPCC 输入) 防抖落盘; onPause 时立即补存。 */
    private fun persistParametersDebounced() {
        ui.removeCallbacks(persistParamsRunnable)
        ui.postDelayed(persistParamsRunnable, 400L)
    }
    /** 最近使用模式入口 (与参数同 prefs 文件, 新键不影响①期持久化兼容)。 */
    private fun loadRecentEntries(): List<String> {
        return try {
            val prefs = getSharedPreferences(PARAMS_PREFS, Context.MODE_PRIVATE)
            val decoded = RecentModeEntries.decode(prefs.getString("recent_entries", null))
            // ①期存档只有模式没有最近列表: 以恢复出的当前入口播种, 不假装用过别的。
            if (decoded.isEmpty() && prefs.contains("mode_idx"))
                listOf(StackModeEntry.fromParameterState(parameterState).id)
            else decoded
        } catch (t: Throwable) {
            CrashLog.mark("最近使用读取失败: $t")
            emptyList()
        }
    }

    private fun recordRecentEntry(entryId: String) {
        recentEntryIds = RecentModeEntries.updated(recentEntryIds, entryId)
        try {
            getSharedPreferences(PARAMS_PREFS, Context.MODE_PRIVATE).edit()
                .putString("recent_entries", RecentModeEntries.encode(recentEntryIds)).commit()
        } catch (t: Throwable) {
            CrashLog.mark("最近使用保存失败: $t")
        }
    }

    private var pendingRecoveryRequest: TaskRequestStore.Request? = null
    private var recoveryCheckRunning = false
    private var recoveryCheckDialog: android.app.ProgressDialog? = null
    private var composeUiReady = false
    private var nativeStatusText = "原生库检测中…"
    // v70 第②期选图页状态: 体检芯片/文件名/基准帧下标/变更明示/最近使用入口
    private var preflightChips: List<PreflightChip> = emptyList()
    private var photoNamesCache: List<String> = emptyList()
    private var referenceIndex = -1
    private var selectionNotice = ""
    private var recentEntryIds: List<String> = emptyList()
    private var pickAppend = false
    private var currentStatusText = ""
    private var currentShareStatus = ""
    private var canSaveResult = false
    private var canShareRun = false

    private var resultBitmap: Bitmap? = null
    // v70 第③期结果页单张对比图 (基准帧解码, 与成片预览同上限) 与不可用原因
    private var resultBeforeBitmap: Bitmap? = null
    private var resultBeforeNote = ""
    private var resultBeforeRunId = ""
    // 历史缩略图解码缓存 (runId -> Bitmap), 避免每次刷新重解码
    private val historyThumbCache = HashMap<String, Bitmap?>()
    private lateinit var stackVm: StackViewModel // V6: 任务状态/进度/取消的单一状态源（原 volatile boolean stacking）
    // (V6.2: 保活 begin/endKeepAlive 已迁入 StackViewModel——由管线 finally 收尾)

    private var resultFormat = FMT_JPG
    private var editingTrails = false
    private var videoBusy = false
    private var videoStatus = ""
    private var maskWeightConfirmed = false
    // P1: 16 位格式与 AI 冲突启动前三选一 (0 未选/1 保16位关AI/2 改JPG续AI)
    private var disp16ConflictChoice = 0
    @Volatile private var videoCancelled = false
    private var lastResult: NativeEngine.Result? = null   // 产物文件 (argb/lin16/float) 在缓存目录, 保存时按格式导出
    private var lastSummary = ""
    // 筛片一键排除/撤销名单 (引擎帧序 idx): 结果页选定, 下趟及后续重跑
    // 随 Options 下发, 改选照片时清 (帧序已变, 旧名单失效)。
    private var screenExcludeSelection: List<Int> = emptyList()
    private var screenUndoSelection: List<Int> = emptyList()
    private var screenNotice = ""
    // v3.1.6 线三: 自检段与本趟 run_id (打包分享用)
    private var lastSelfCheckSection = ""
    private var lastRunId = ""
    // v3.1.7 小修②: 打包落盘结果的常驻状态行 (不靠瞬态 Toast)

    // 蒙版预览状态 (预览分辨率下估计)
    private var maskBaseBitmap: Bitmap? = null      // 预览用底图 (已缩放)
    private var paintIgnoredNote: String = ""        // 批9: 涂抹方向不一致明示
    private var maskModelFile: File? = null    // 预览分辨率的蒙版模型 (Rust 引擎模型文件)
    @Volatile private var maskBusy = false
    private val maskPaint = MaskPaintStore()
    private var viewerBusy = false
    private lateinit var panoVm: PanoViewModel
    private lateinit var tlVm: TimelapseViewModel
    private val exporter by lazy { ResultExporter(this) }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        stackVm = ViewModelProvider(this).get(StackViewModel::class.java) // V6.1: 正式 ViewModelProvider（取代手动 onRetain）
        // V6 检测修复: 补上监听注册——回放经主线程队列投递，onCreate 结束后视图已建好
        stackVm.setListener(object : StackViewModel.Listener { override fun onStateChanged(state: StackViewModel.TaskState) = applyStackState(state) })

        // v3.0.3 诊断: 全局未捕获异常进日志 + 会话/里程碑打点。原生段错误
        // 不会走 Java 异常通道, 诊断靠里程碑停在哪一步。
        CrashLog.init(applicationContext)
        pendingRecoveryRequest = stackVm.interruptedRequest
        stackVm.consumeInterruptedTask()?.let { interrupted ->
            val hasRequest = pendingRecoveryRequest?.taskId == interrupted.taskId
            CrashLog.mark(
                "检测到上次堆栈任务异常中断：阶段=${interrupted.phase}，进度=${interrupted.done}/${interrupted.total}，任务=${interrupted.taskId}；" +
                    if (hasRequest) "已保存输入与参数，可选择从头重新处理" else "未找到可用的输入请求快照"
            )
        }
        DiagDump.init(applicationContext)
        panoVm = ViewModelProvider(this).get(PanoViewModel::class.java)
        // v70 第④期: 全景状态投影进向导; 成功一趟记入同一历史卡片
        panoVm.onChanged = { recordPanoHistoryIfPending(); refreshComposeUi() }
        tlVm = ViewModelProvider(this).get(TimelapseViewModel::class.java)
        // 进阶延时: 状态投影进向导; 成功一趟记入同一历史卡片 (workflowId=7)
        tlVm.onChanged = { recordTimelapseHistoryIfPending(); refreshComposeUi() }
        CrashLog.installHandler()
        var verName = "3.2.0-kotlin-full"
        try {
            verName = packageManager.getPackageInfo(packageName, 0).versionName ?: verName
        } catch (ignored: Exception) {
        }
        val verNameF = verName
        // 必须在写本次“会话开始”之前判断上次会话, 否则看到的永远是刚开始、还没结束的本次会话。
        // 只在进程内首次创建页面时判断: 页面重建不是“上次运行异常结束”。
        var crashTail: String? = null
        if (!sessionChecked) {
            sessionChecked = true
            if (CrashLog.lastSessionIncomplete()) {
                crashTail = CrashLog.tailLines(40)
                // 展示确认必须在本次 sessionStart 之前落盘, 否则确认行
                // 归到本次会话, 下次冷启动仍重复弹同一旧日志。
                CrashLog.acknowledgeIncompleteShown()
            }
        } else {
            CrashLog.mark("页面重建（同一进程，任务运行中=${stackVm.isBusy}）")
        }
        CrashLog.sessionStart(verNameF)
        CrashLog.mark("启动")
        // 冷启动清理上次被杀/崩溃遗留的大体积临时文件（无任务在跑时才做）。
        // 旧版要求 savedInstanceState==null: 进程被杀后从最近任务恢复时
        // savedInstanceState 非空, 清理被整趟跳过, 中断 checkpoint 无限
        // 残留。改为进程内只跑一次, 与页面重建/恢复方式无关; purge 内
        // cutoff 保护竞态中新建的任务文件。
        if (!storagePurged && !stackVm.isBusy && !StackService.isRunning()) {
            storagePurged = true
            val cd = cacheDir
            val fd = filesDir
            Thread {
                val report = StorageGovernance.purge(cd, fd)
                CrashLog.mark("冷启动占用治理 freed=" + report.freedBytes + "B " + report.summary())
            }.start()
        }

        // 主界面完全由 Compose 构建。Activity 不再创建或持有旧 View 控件树。
        nativeStatusText = "版本 $verNameF · 原生库检测中…"
        Thread({
            val err = NativeEngine.ensureLoaded()
            CrashLog.mark(if (err == null) "原生库加载：成功" else "原生库加载：失败 $err")
            ui.post {
                nativeStatusText = "版本 $verNameF" +
                    (if (err == null) " · 原生库已加载" else " · 原生库加载失败")
                refreshComposeUi()
            }
        }, "lib-check").start()

        // v36.59: Compose 参数模型为唯一状态源。
        // v70 第①期: 冷启动先恢复上次参数; 旋转/进程重建的 Bundle 在下方
        // 覆盖 (更新), Bundle 缺 SPCC 坐标时保留持久化值。
        parameterState = loadPersistedParameters()
        recentEntryIds = loadRecentEntries()
        // Compose 正式接管 Activity 内容视图；Rust/JNI 与 NativeEngine 参数映射保持不变。
        composeUiReady = true
        setContent {
            StarStackComposeScreen(
                state = composeUiState.value,
                onPickPhotos = { pickImages(append = false) },
                onAppendPhotos = { pickImages(append = true) },
                onRemovePhoto = { index -> removePhotoAt(index) },
                onClearPhotos = { clearPhotos() },
                onModeEntry = { entryId ->
                    if (!paramsLocked()) {
                        val entry = StackModeEntry.fromId(entryId)
                        if (entry != null) {
                            // 批11 切换残留清零: 筛片排除/撤销名单与蒙版
                            // 低权重确认是上一模式那趟的运行态, 切模式后
                            // 不得静默带进新模式下发; 选图/参数偏好/校准帧/
                            // 涂抹蒙版/结果按向导设计保留 (参数页明示)。
                            if (entry != StackModeEntry.fromParameterState(parameterState)) {
                                val cleared = screenExcludeSelection.size +
                                    screenUndoSelection.size
                                screenExcludeSelection = emptyList()
                                screenUndoSelection = emptyList()
                                screenNotice = ""
                                maskWeightConfirmed = false
                                if (cleared > 0) CrashLog.mark(
                                    "切换模式清筛片残留名单 $cleared 项")
                            }
                            recordRecentEntry(entry.id)
                            // 纯天空/深空只差 tone_deepsky 档位, workflowId 同为 1;
                            // 全景写 mode=4 并入向导, 已选照片原样保留不重选。
                            parameterState = StackModeEntry.applyTo(entry, parameterState)
                            persistParameters()
                            updateModeVisibility()
                            updatePreflight() // 体检芯片口径随模式 (全景 2～12)
                            refreshComposeUi()
                        }
                    }
                },
                onHorizonChange = { value ->
                    if (!paramsLocked()) {
                        parameterState = parameterState.copy(horizon = value.coerceIn(0f, 1f))
                        persistParametersDebounced()
                        renderMaskPreview()
                        refreshComposeUi()
                    }
                },
                onBooleanOption = { key, value ->
                    if (!paramsLocked() && key in StarStackParameterState.booleanKeys &&
                        !(key == "meteor" && PhotographyMode.fromWorkflowId(parameterState.mode).requiresMeteorFusion && !value)) {
                        parameterState = parameterState.withBoolean(key, value)
                        persistParameters()
                        if (key == "spcc" && value) {
                            // 首次启用后台解包随附星表 (校验后落 filesDir)
                            Thread { SpccPack.ensureCatalog(this) }.start()
                        }
                    }
                    refreshComposeUi()
                },
                onSpccHintChange = { ra, dec ->
                    if (!paramsLocked()) {
                        parameterState = parameterState.withSpccHint(ra, dec)
                        persistParametersDebounced()
                        refreshComposeUi()
                    }
                },
                onChoiceOption = { key, value ->
                    if (!paramsLocked() && key in StarStackParameterState.choiceKeys) {
                        parameterState = parameterState.withChoice(key, value)
                        persistParameters()
                        // TIFF 口径切换: 预览亮度即时反映新口径
                        if (key == "tiff_domain") updateTiffPreview()
                    }
                    refreshComposeUi()
                },
                onPickCalibration = { key ->
                    if (!paramsLocked()) pickCalib(when (key) { "dark" -> REQ_CALIB_DARK; "bias" -> REQ_CALIB_BIAS; else -> REQ_CALIB_FLAT })
                },
                onClearCalibration = {
                    if (!paramsLocked()) {
                        calibDark.clear(); calibBias.clear(); calibFlat.clear(); updateCalibText(); refreshComposeUi()
                    }
                },
                onClearCalibrationType = { key ->
                    if (!paramsLocked()) {
                        when (key) {
                            "dark" -> calibDark.clear()
                            "bias" -> calibBias.clear()
                            else -> calibFlat.clear()
                        }
                        updateCalibText(); refreshComposeUi()
                    }
                },
                onEditExclusions = { if (!paramsLocked()) showExcludeDialog() },
                onExcludeEditorDone = { circles ->
                    val bitmap = composeUiState.value.excludeEditorBitmap
                    excludeCircles.clear()
                    circles.forEach { c -> if (c.size >= 3) excludeCircles.add(floatArrayOf(c[0], c[1], c[2])) }
                    if (bitmap != null) excludeAspect = bitmap.width.toFloat() / bitmap.height.toFloat()
                    composeUiState.value = composeUiState.value.copy(excludeEditorBitmap = null, excludeEditorCircles = emptyList())
                    updateExcludeText()
                    CrashLog.mark("排除区：${excludeCircles.size} 个，预览宽高比 $excludeAspect")
                },
                onExcludeEditorCancel = {
                    composeUiState.value = composeUiState.value.copy(excludeEditorBitmap = null, excludeEditorCircles = emptyList())
                },
                onStartOrCancel = { onStackButtonClick(); refreshComposeUi() },
                onSave = { saveResult() },
                onTrails = { showTrailDialog() },
                onScreenExcludeBad = { idxList -> applyScreenExclude(idxList) },
                onScreenUndoExclude = { undoScreenExclude() },
                onPickFolder = { pickFolder() },
                onFormatFilter = { f ->
                    formatFilter = f.coerceIn(0, 5)
                    getSharedPreferences(PARAMS_PREFS, Context.MODE_PRIVATE).edit()
                        .putInt("format_filter", formatFilter).apply()
                    selectionNotice = if (formatFilter == 0) "格式筛选：全部"
                        else "格式筛选：只选 ${PhotoFormatFilter.LABELS[formatFilter]}，" +
                            "下次选图/文件夹导入时生效，已选照片不自动删除。"
                    refreshComposeUi()
                },
                onMeteorVideo = { generateTrailVideo(meteor = true) },
                onStarTrailVideo = { generateTrailVideo(meteor = false) },
                onShare = { shareRun() },
                onRecommended = { applyRecommended(); refreshComposeUi() },
                onResetDefaults = {
                    if (!paramsLocked()) {
                        parameterState = EffectiveChecklist.resetDefaults(parameterState)
                        persistParameters()
                        Toast.makeText(this, "已恢复默认参数", Toast.LENGTH_SHORT).show()
                    }
                    refreshComposeUi()
                },
                onSavePano = { png -> savePano(png) },
                onSaveTimelapse = { saveTimelapse() },
                onShareTimelapse = { shareTimelapse() },
                onPlayTimelapse = { playTimelapse() },
                onOpenViewer = { openViewer() },
                onOpenViewerAt = { focusY -> openViewer(focusY) },
                onCloseViewer = {
                    composeUiState.value = composeUiState.value.copy(
                        viewerAfter = null, viewerBefore = null, viewerFocusY = null)
                },
                onCancelTask = {
                    when {
                        tlVm.isBusy -> { CrashLog.mark("用户在进度卡点了取消延时合成"); tlVm.cancel() }
                        panoVm.isBusy -> { CrashLog.mark("用户在进度卡点了取消拼接"); panoVm.cancel() }
                        stackStartPending -> requestCancelStackStart()
                        stackVm.isBusy -> { CrashLog.mark("用户在进度卡点了取消"); stackVm.requestCancel() }
                    }
                    refreshComposeUi()
                },
                onExportDiag = { shareDiag() },
                onFeedback = { showFeedbackDialog() },
                onHistoryRerun = { runId -> rerunFromHistory(runId) },
                onHistoryDelete = { runId ->
                    if (stackVm.deleteHistory(runId)) {
                        historyThumbCache.remove(runId)
                        Toast.makeText(this, "已删除该条历史", Toast.LENGTH_SHORT).show()
                    } else {
                        Toast.makeText(this, "删除失败：记录已不存在", Toast.LENGTH_SHORT).show()
                    }
                    refreshComposeUi()
                },
                onEditMask = { openMaskPaint() },
                onMaskPaintDone = { cells, weight -> finishMaskPaint(cells, weight) },
                onMaskPaintCancel = {
                    composeUiState.value = composeUiState.value.copy(paintBase = null, paintCells = null)
                },
                onMaskPaintClear = {
                    if (!paramsLocked()) {
                        maskPaint.clear()
                        renderMaskPreview()
                        refreshComposeUi()
                    }
                },
                onPreset = { p -> applyPreset(p); refreshComposeUi() },
                onScenePreset = { p -> applyScenePreset(p); refreshComposeUi() },
                onAbout = { showAbout() },
                onDiagnostics = {
                    val diagnostic = DiagDump.readLastDiagFromDisk()
                    if (diagnostic.isNullOrEmpty()) Toast.makeText(this, "暂无诊断记录：完成一次堆栈后会自动生成", Toast.LENGTH_LONG).show()
                    else showDiagDialog(diagnostic)
                }
            )
        }
        updateModeVisibility()
        // 旋转/进程重建：恢复选图、完整参数、校正帧与排除区。
        try {
            val saved = savedInstanceState?.getStringArrayList("sel_uris")
            formatFilter = getSharedPreferences(PARAMS_PREFS, Context.MODE_PRIVATE)
                .getInt("format_filter", 0).coerceIn(0, 5)
            if (saved != null && selected.isEmpty()) {
                for (u in saved) selected.add(Uri.parse(u))
            }
            if (savedInstanceState != null) {
                val b = savedInstanceState
                val restoredOptions = StarStackParameterState.defaultOptions.mapValues { (key, default) ->
                    b.getBoolean("option_$key", default)
                }
                val restoredChoices = StarStackParameterState.defaultChoices.mapValues { (key, default) ->
                    b.getInt("choice_$key", default)
                }
                parameterState = StarStackParameterState(
                    mode = PhotographyMode.fromWorkflowId(b.getInt("mode_idx", 0)).workflowId,
                    horizon = b.getFloat("horizon", 0.5f).coerceIn(0f, 1f),
                    options = restoredOptions,
                    choices = restoredChoices,
                    // 旧 Bundle 无 SPCC 坐标键时保留持久化恢复值, 不清掉
                    spccHintRaText = b.getString("spcc_hint_ra") ?: parameterState.spccHintRaText,
                    spccHintDecText = b.getString("spcc_hint_dec") ?: parameterState.spccHintDecText
                ).sanitized()
                b.getStringArrayList("calib_dark")?.forEach { calibDark.add(Uri.parse(it)) }
                b.getStringArrayList("calib_bias")?.forEach { calibBias.add(Uri.parse(it)) }
                b.getStringArrayList("calib_flat")?.forEach { calibFlat.add(Uri.parse(it)) }
                val circles = b.getFloatArray("exclude_circles")
                if (circles != null) {
                    var i = 0
                    while (i + 2 < circles.size) {
                        excludeCircles.add(floatArrayOf(circles[i], circles[i + 1], circles[i + 2]))
                        i += 3
                    }
                }
                excludeAspect = b.getFloat("exclude_aspect", 0f)
                maskPaint.load(b.getString("paint_file") ?: "", b.getInt("paint_w"), b.getInt("paint_h"),
                    b.getInt("paint_format", 1), b.getFloat("paint_weight", 1f))
                // v68.22: 中断恢复快照含 semantic 缓存 (文件在 cacheDir,
                // 进程重建后仍可复用; lastSemanticBase 置空表示底图未知,
                // 进预览页时会按新底图重新生成, 直接堆栈则复用此缓存)
                val semPath = b.getString("semantic_file") ?: ""
                val semW = b.getInt("semantic_w")
                val semH = b.getInt("semantic_h")
                if (semPath.isNotEmpty() && semW > 0 && semH > 0 && File(semPath).isFile) {
                    lastSemanticFile = File(semPath)
                    lastSemanticW = semW
                    lastSemanticH = semH
                }
            }
            if (selected.isNotEmpty()) {
                updateCount()
                updatePreflight()
                updateModeVisibility()
            }
        } catch (_: Throwable) {
        }
        recordPanoHistoryIfPending()
        recordTimelapseHistoryIfPending()
        refreshComposeUi()

        // v3.0.3: 上次会话没正常结束 (如无声闪退), 直接展示日志尾巴供截图
        if (crashTail != null) {
            CrashLog.mark("展示上次未正常结束的日志")
            showCrashLogDialog(crashTail)
        } else if (!stackVm.isBusy) {
            showPendingTaskRecovery()
        }
    }

    /** v3.0.3: 展示诊断日志 (上次未正常结束时自动弹出, 也可截图发给开发者)。 */
    private fun showCrashLogDialog(logText: String) {
        val tv = TextView(this)
        tv.text = "上次运行没有正常结束（可能是无声闪退），最后停在这里：\n\n" +
            logText +
            "\n完整日志在 Pictures/StarField/crash-log.txt"
        tv.setTextSize(12f)
        tv.typeface = android.graphics.Typeface.MONOSPACE
        tv.setPadding(dp(16), dp(12), dp(16), dp(12))
        val sv = android.widget.ScrollView(this)
        sv.addView(tv)
        val dialog = AlertDialog.Builder(this)
            .setTitle("诊断日志")
            .setView(sv)
            .setPositiveButton("复制日志") { _, _ ->
                try {
                    val cm = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                    if (cm != null) {
                        cm.setPrimaryClip(ClipData.newPlainText("crash-log", logText))
                        Toast.makeText(this, "已复制", Toast.LENGTH_SHORT).show()
                    }
                } catch (ignored: Throwable) {
                }
            }
            .setNegativeButton("关闭", null)
            .show()
        dialog.setOnDismissListener { showPendingTaskRecovery() }
    }

    /** 显示可重启的中断任务。先在后台核对源内容，操作仍从原始照片重新计算。 */
    private fun showPendingTaskRecovery() {
        if (recoveryCheckRunning) return
        val request = pendingRecoveryRequest ?: return
        pendingRecoveryRequest = null
        if (isFinishing || isDestroyed) return
        val allUris = request.sourceUris + request.darkUris + request.biasUris + request.flatUris
        val granted = try {
            contentResolver.persistedUriPermissions
                .filter { it.isReadPermission }
                .map { it.uri.toString() }
                .toSet()
        } catch (_: Throwable) { emptySet<String>() }
        val missing = allUris.distinct().filter { it !in granted }
        if (missing.isNotEmpty()) {
            AlertDialog.Builder(this)
                .setTitle("上次任务已中断")
                .setMessage("已保存任务参数，但有 ${missing.size} 个输入文件的长期访问权限不可用。请重新选择原始照片后再处理。原任务不会自动续算。")
                .setPositiveButton("知道了", null)
                .show()
            return
        }

        val manifestFile = File(filesDir, "starstack_checkpoints/task_${request.taskId}.source")
        if (!manifestFile.isFile) {
            showRecoveryChoice(request, TaskSourceManifest.Verification.UNAVAILABLE)
            return
        }

        recoveryCheckRunning = true
        val progress = android.app.ProgressDialog(this).apply {
            setMessage("正在核对中断任务的原始照片内容，RAW 文件较大时可能需要一些时间…")
            setCancelable(false)
            show()
        }
        recoveryCheckDialog = progress
        Thread({
            val verification = try {
                stackVm.verifyInterruptedSourceManifest(request)
            } catch (_: Throwable) {
                TaskSourceManifest.Verification.UNAVAILABLE
            }
            runOnUiThread {
                recoveryCheckRunning = false
                if (recoveryCheckDialog === progress) {
                    try { if (progress.isShowing) progress.dismiss() } catch (_: Throwable) { }
                    recoveryCheckDialog = null
                }
                if (!isFinishing && !isDestroyed) showRecoveryChoice(request, verification)
            }
        }, "source-manifest-verification").start()
    }

    private fun showRecoveryChoice(
        request: TaskRequestStore.Request,
        verification: TaskSourceManifest.Verification
    ) {
        if (isFinishing || isDestroyed) return
        val title: String
        val detail: String
        when (verification) {
            TaskSourceManifest.Verification.MATCH -> {
                title = "发现上次中断的任务"
                detail = "已核对 ${request.sourceUris.size} 张照片及校准输入，内容与中断时一致。可以从头重新执行这项任务，但不会接续上次已完成的计算进度。"
            }
            TaskSourceManifest.Verification.MISMATCH -> {
                title = "原始照片内容有变化"
                detail = "至少一个输入文件与中断时记录的内容不一致，或当前无法读取。若仍继续，将按当前 URI 指向的文件从头处理，结果可能与原任务不同。"
            }
            TaskSourceManifest.Verification.UNAVAILABLE -> {
                title = "发现上次中断的任务"
                detail = "已保存 ${request.sourceUris.size} 张照片及处理参数，但没有可用的内容核验结果。可以从当前输入文件从头重新处理，不会接续上次进度。"
            }
        }
        AlertDialog.Builder(this)
            .setTitle(title)
            .setMessage(detail)
            .setPositiveButton(if (verification == TaskSourceManifest.Verification.MISMATCH) "仍从头处理" else "从头重新处理") { _, _ ->
                restartInterruptedRequest(request)
            }
            .setNegativeButton("暂不", null)
            .show()
    }

    private fun restartInterruptedRequest(request: TaskRequestStore.Request) {
        if (stackVm.isBusy) return
        try {
            val source = request.sourceUris.map { Uri.parse(it) }
            selected.clear(); selected.addAll(source)
            calibDark.clear(); calibDark.addAll(request.darkUris.map { Uri.parse(it) })
            calibBias.clear(); calibBias.addAll(request.biasUris.map { Uri.parse(it) })
            calibFlat.clear(); calibFlat.addAll(request.flatUris.map { Uri.parse(it) })
            excludeCircles.clear()
            request.excludeCircles.forEach { c -> excludeCircles.add(floatArrayOf(c[0], c[1], c[2])) }
            excludeAspect = request.excludeAspect

            val v = request.options
            maskPaint.load(v["maskPaintFile"] ?: "", v["maskPaintW"]?.toIntOrNull() ?: 0, v["maskPaintH"]?.toIntOrNull() ?: 0,
                v["maskPaintFormat"]?.toIntOrNull() ?: 1, v["maskPaintWeight"]?.toFloatOrNull() ?: 1f)
            fun bool(key: String, default: Boolean = false) = v[key]?.toBooleanStrictOrNull() ?: default
            fun int(key: String, default: Int = 0) = v[key]?.toIntOrNull() ?: default
            val mode = PhotographyMode.fromPersisted(
                v["workflowMode"]?.toIntOrNull(), int("mode")
            ).workflowId
            val savedHorizonOffset = (v["horizonOffsetFrac"]?.toFloatOrNull() ?: 0f)
                .takeIf { it.isFinite() }?.coerceIn(-0.12f, 0.12f) ?: 0f
            val tone = when (int("enhanceMode", NativeEngine.ENHANCE_NATURAL)) {
                NativeEngine.ENHANCE_NATURAL -> 0
                NativeEngine.ENHANCE_STRONG -> 1
                else -> 2
            }
            val milkyWay = when (int("mwEnhance", NativeEngine.MW_STANDARD)) {
                NativeEngine.MW_STANDARD -> 0
                NativeEngine.MW_STRONG -> 1
                else -> 2
            }
            parameterState = StarStackParameterState(
                mode = mode,
                horizon = ((savedHorizonOffset / 0.12f * 150f + 150f) / 300f).coerceIn(0f, 1f),
                options = StarStackParameterState.defaultOptions + mapOf(
                    "ground_denoise" to bool("groundDenoise"),
                    "gradient" to bool("removeGradient", true),
                    "meteor" to (mode == PhotographyMode.METEOR.workflowId || bool("meteor", true)),
                    "purity" to bool("purity", true),
                    "quality_reject" to bool("qualityReject"),
                    "quality_weight" to bool("qualityWeight"),
                    "normalize_bg" to bool("normalizeBg"),
                    "exposure_match" to bool("exposureMatch"),
                    "hdr_bracket" to bool("hdrBracket"),
                    "dark_subtract" to bool("darkSubtract"),
                    "bias_subtract" to if (request.options.containsKey("biasSubtract")) bool("biasSubtract") else true,
                    // 旧任务快照无此键 = 当时深空档未启用, 恢复时保持关, 不套用新默认开
                    "tone_deepsky" to bool("toneDeepsky"),
                    // AI 两开关随快照恢复, 不静默清零 (旧快照无键保持关)
                    "ai_denoise" to bool("aiDenoise"),
                    "star_shrink_nox" to bool("starShrinkNox"),
                    "bg_extract" to bool("bgExtract"),
                    "star_shrink_s1exceed" to bool("starShrinkS1Exceed"),
                    "fast" to bool("fastMode")
                ),
                choices = StarStackParameterState.defaultChoices + mapOf(
                    "milky_way" to milkyWay,
                    "format" to request.format,
                    "tone" to tone,
                    "trail_fade" to int("trailFade").coerceIn(0, 3),
                    "trail_gap_fill" to int("trailGapFill").coerceIn(0, 3),
                    // 旧快照无键 = 流星加强当时不存在, 恢复保持关
                    "meteor_enhance" to int("meteorEnhance").coerceIn(0, 2),
                    "chroma_nr" to if (int("chromaNr") > 0) 1 else 0,
                    "gradient_level" to int("gradientLevel", 1).coerceIn(0, 2),
                    "denoise_level" to int("denoiseLevel", 0).coerceIn(0, 2),
                    "partial_mode" to int("partialMode").coerceIn(0, 2),
                    // 旧快照无键 = drizzle 当时不存在, 保持关
                    "drizzle" to when {
                        (v["drizzleScale"]?.toFloatOrNull() ?: 0f) >= 1.75f -> 2
                        (v["drizzleScale"]?.toFloatOrNull() ?: 0f) > 1f -> 1
                        else -> 0
                    },
                    "drizzle_pixfrac" to (listOf(0.6f, 0.7f, 0.8f, 0.9f, 1.0f)
                        .indexOfFirst { kotlin.math.abs(it - (v["drizzlePixfrac"]?.toFloatOrNull() ?: 0.7f)) < 0.01f }
                        .takeIf { it >= 0 } ?: 1)
                )
            )
            parameterState = parameterState.sanitized()
            persistParameters()
            updateCount()
            updatePreflight()
            updateModeVisibility()
            refreshComposeUi()
            if (v["workflowMode"]?.toIntOrNull() == PhotographyMode.NARROWBAND.workflowId) {
                Toast.makeText(this,
                    "窄带入口已移除，该旧任务已回退为地景堆栈重新处理",
                    Toast.LENGTH_LONG).show()
            }
            val taskId = stackVm.beginTask()
            if (taskId == 0L) {
                Toast.makeText(this, "当前已有任务运行，暂时无法重新处理", Toast.LENGTH_LONG).show()
                return
            }
            DiagDump.clearLastDiag()
            stackVm.startPipeline(taskId, stackVm.optionsFrom(request), request.format, source)
            Toast.makeText(this, "已重新开始处理，计算从头进行", Toast.LENGTH_SHORT).show()
        } catch (t: Throwable) {
            Toast.makeText(this, "恢复任务信息失败：${t.message}", Toast.LENGTH_LONG).show()
        }
    }


    /**
     * v3.0.6-diag2: stack 完成回调里调用 —— 本趟若产生了诊断记录
     * (DiagDump 在 NativeEngine.stack 内落盘), 弹窗展示全文。
     * 开始堆栈时已 clearLastDiag, 故失败在 stack 之前不会误弹旧记录。
     */
    private fun maybeShowDiag() {
        val t = DiagDump.lastDiagText()
        if (t != null && !t.isEmpty()) showDiagDialog(t)
    }

    /** 诊断记录全文弹窗: 可滚动等宽文本, 带复制与分享 (发回聊天)。 */
    private fun showDiagDialog(text: String) {
        val tv = TextView(this)
        tv.text = "这是本次堆栈的完整诊断记录（参数、输入文件校验值、引擎逐帧结果）。\n" +
            "点下方「分享」把它发回聊天给开发者；弹窗关掉后，主界面" +
            "「查看上次诊断记录」可随时重开。\n\n" + text
        tv.setTextSize(11f)
        tv.typeface = android.graphics.Typeface.MONOSPACE
        tv.setTextIsSelectable(true)
        tv.setPadding(dp(16), dp(12), dp(16), dp(12))
        val sv = android.widget.ScrollView(this)
        sv.addView(tv)
        AlertDialog.Builder(this)
            .setTitle("诊断记录")
            .setView(sv)
            .setPositiveButton("分享") { _, _ -> shareDiag() }
            .setNeutralButton("复制全文") { _, _ ->
                try {
                    val cm = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                    if (cm != null) {
                        cm.setPrimaryClip(ClipData.newPlainText("诊断记录", text))
                        Toast.makeText(
                            this, "已复制，可粘贴到聊天发送",
                            Toast.LENGTH_SHORT
                        ).show()
                    }
                } catch (ignored: Throwable) {
                }
            }
            .setNegativeButton("关闭", null)
            .show()
    }

    /** 把 cache/diag/last-diag.txt 以文件流分享出去 (DiagFileProvider 暴露)。 */
    private fun shareDiag() {
        try {
            val share = Intent(Intent.ACTION_SEND)
            share.type = "text/plain"
            val f = DiagDump.diagCacheFile()
            if (f != null && f.exists()) {
                val uri = DiagFileProvider.uriFor(f.name)
                share.putExtra(Intent.EXTRA_STREAM, uri)
                share.clipData = ClipData.newRawUri("诊断记录", uri)
                share.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            } else {
                // 缓存文件不在 (极少数情况): 退回纯文本分享
                var t = DiagDump.lastDiagText()
                if (t == null) t = DiagDump.readLastDiagFromDisk()
                share.putExtra(Intent.EXTRA_TEXT, t ?: "")
            }
            startActivity(Intent.createChooser(share, "分享诊断记录"))
        } catch (t: Throwable) {
            Toast.makeText(
                this, "分享失败：" + t.message +
                    "（可用弹窗里的「复制全文」粘贴发送）", Toast.LENGTH_LONG
            ).show()
        }
    }


    /** 反馈问题：明示包内容，成图默认不带；邮件预填收件人/主题/附件，无邮件应用降级系统分享。 */
    private fun showFeedbackDialog() {
        val layout = android.widget.LinearLayout(this).apply {
            orientation = android.widget.LinearLayout.VERTICAL
            setPadding(dp(20), dp(12), dp(20), dp(4))
        }
        val desc = android.widget.EditText(this).apply {
            hint = "一句话描述问题（可选）"
            setSingleLine(true)
            filters = arrayOf(android.text.InputFilter.LengthFilter(
                FeedbackLogic.MAX_DESCRIPTION_CHARS))
        }
        val includeImage = android.widget.CheckBox(this).apply {
            text = "附带成图缩略图（默认不带）"
            isChecked = false
            isEnabled = resultBitmap != null
        }
        val note = TextView(this).apply {
            text = "反馈包默认包含：diag、summary、崩溃日志尾部、应用版本、设备型号、" +
"Android 版本与存储余量，约 150KB。不会自动发送：点「邮件发送」打开邮件应用" +
                "（收件人/主题/附件已预填，确认后发送）；无邮件应用时降级系统分享并明示。" +
                "点「本地保存反馈包」保存到 Downloads/StarStackFeedback/，不联网、不自动上传。"
            setTextSize(12f)
        }
        val saveLocal = android.widget.Button(this).apply {
            text = "本地保存反馈包"
            setOnClickListener {
                val descText = desc.text.toString()
                val withImage = includeImage.isChecked
                isEnabled = false
                Thread {
                    try {
                        val saved = FeedbackClient.buildAndSaveLocally(
                            this@MainActivity, descText, lastSummary,
                            withImage, resultBitmap)
                        CrashLog.mark("反馈包已本地保存: ${saved.displayPath} (${saved.bytes}B)")
                        runOnUiThread {
                            isEnabled = true
                            AlertDialog.Builder(this@MainActivity)
                                .setTitle("已保存到本地")
                                .setMessage("路径：${saved.displayPath}\n大小：${saved.bytes} 字节" +
                                    if (saved.imageDropped)
                                        "\n注意：成图缩略图因反馈包超上限已丢弃，包内其余内容完整。"
                                    else "")
                                .setPositiveButton("知道了", null)
                                .show()
                        }
                    } catch (t: Throwable) {
                        CrashLog.mark("反馈包本地保存失败: $t")
                        runOnUiThread {
                            isEnabled = true
                            Toast.makeText(this@MainActivity,
                                "本地保存失败：${t.message ?: t.javaClass.simpleName}",
                                Toast.LENGTH_LONG).show()
                        }
                    }
                }.start()
            }
        }
        layout.addView(desc); layout.addView(includeImage); layout.addView(note)
        layout.addView(saveLocal)
        AlertDialog.Builder(this)
            .setTitle("反馈问题")
            .setView(layout)
            .setPositiveButton("分享反馈包") { _, _ ->
                val descText = desc.text.toString()
                val withImage = includeImage.isChecked
                Thread {
                    try {
                        val shared = FeedbackClient.buildAndSaveForShare(
                            this, descText, lastSummary,
                            withImage, resultBitmap)
                        val f = shared.file
                        runOnUiThread {
                            if (shared.imageDropped) Toast.makeText(this,
                                "成图缩略图因反馈包超上限已丢弃，其余内容完整",
                                Toast.LENGTH_LONG).show()
                            val uri = DiagFileProvider.uriFor(f.name)
                            val share = Intent(Intent.ACTION_SEND).apply {
                                type = "application/zip"
                                putExtra(Intent.EXTRA_STREAM, uri)
                                clipData = ClipData.newRawUri("反馈包", uri)
                                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                            }
                            startActivity(Intent.createChooser(share, "分享反馈包"))
                        }
                    } catch (t: Throwable) {
                        runOnUiThread { Toast.makeText(this,
                            "打包失败：${t.message}", Toast.LENGTH_LONG).show() }
                    }
                }.start()
            }
            .setNeutralButton("邮件发送") { _, _ ->
                val descText = desc.text.toString()
                val withImage = includeImage.isChecked
                Thread {
                    try {
                        val shared = FeedbackClient.buildAndSaveForShare(
                            this, descText, lastSummary,
                            withImage, resultBitmap)
                        runOnUiThread {
                            if (shared.imageDropped) Toast.makeText(this,
                                "成图缩略图因反馈包超上限已丢弃，其余内容完整",
                                Toast.LENGTH_LONG).show()
                            sendFeedbackEmail(shared.file, descText, shared.imageIncluded, shared.imageDropped)
                        }
                    } catch (t: Throwable) {
                        runOnUiThread { Toast.makeText(this,
                            "打包失败：${t.message}", Toast.LENGTH_LONG).show() }
                    }
                }.start()
            }
            .setNegativeButton("取消", null)
            .show()
    }

    /**
     * 邮件 Intent: ACTION_SENDTO mailto:收件人 预填主题/正文/附件。
     * v72.3.1 修: 旧版 ACTION_SEND+selector(SENDTO) 在魅族20上选择器
     * 静默无响应 (selector 与 type=application/zip 交集为空, OEM
     * chooser 直接结束且无 toast)。改 SENDTO 直达邮件应用; 失败降级
     * 系统分享并 toast 明示, 全程不静默。
     */
    private fun sendFeedbackEmail(file: File, description: String,
        imageIncluded: Boolean = false, imageDropped: Boolean = false) {
        val uri = DiagFileProvider.uriFor(file.name)
        try {
            val mail = Intent(Intent.ACTION_SENDTO,
                Uri.parse("mailto:" + FeedbackLogic.FEEDBACK_EMAIL)).apply {
                putExtra(Intent.EXTRA_SUBJECT, FeedbackClient.emailSubject(description))
                putExtra(Intent.EXTRA_TEXT, FeedbackClient.emailBody(description, file.name, imageIncluded, imageDropped))
                putExtra(Intent.EXTRA_STREAM, uri)
                clipData = ClipData.newRawUri("反馈包", uri)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            startActivity(Intent.createChooser(mail, "邮件发送反馈"))
            return
        } catch (t: Throwable) {
            CrashLog.mark("邮件 Intent 失败降级分享: $t")
        }
        try {
            Toast.makeText(this,
                "未找到可用的邮件应用，已改为系统分享；请手动发送至 ${FeedbackLogic.FEEDBACK_EMAIL}",
                Toast.LENGTH_LONG).show()
            val share = Intent(Intent.ACTION_SEND).apply {
                type = "application/zip"
                putExtra(Intent.EXTRA_SUBJECT, FeedbackClient.emailSubject(description))
                putExtra(Intent.EXTRA_TEXT, FeedbackClient.emailBody(description, file.name, imageIncluded, imageDropped))
                putExtra(Intent.EXTRA_STREAM, uri)
                clipData = ClipData.newRawUri("反馈包", uri)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            startActivity(Intent.createChooser(share, "分享反馈包"))
        } catch (t: Throwable) {
            CrashLog.mark("反馈分享降级也失败: $t")
            Toast.makeText(this,
                "打开邮件/分享失败：${t.message}。反馈包已生成，可用「分享反馈包」重试",
                Toast.LENGTH_LONG).show()
        }
    }

    /**
     * v3.1.7 小修①: 屏显文本的单一拼接口径 —— 引擎摘要 + 自检段
     * (+ 可选尾行)。完成时的展示与保存后的重拼共用此函数, 杜绝
     * 保存动作把自检段从屏显冲掉 (RUN15 §7(c) 定案的 UX 缺陷);
     * summary.txt 本就由 lastSummary + lastSelfCheckSection 写成,
     * 三处口径自此一致。
     */
    private fun composeDisplay(tailLine: String?): String {
        var s = lastSummary + lastSelfCheckSection
        if (tailLine != null && !tailLine.isEmpty()) s += "\n" + tailLine
        return s
    }

    /**
     * v3.1.6 线三 (§4): 一键打包分享本趟。后台线程: 产物 (按用户所选
     * resultFormat 出主文件 + _view.jpg 预览; v71.2 前写死 PNG16,
     * 选 FITS/TIFF 打包里仍是 PNG, 真机抓到)
     * + summary.txt (引擎摘要+自检段) + selfcheck.json + diag.txt
     * 打成 STORED zip; 先试 MediaStore 落 Download/, 分享通道走
     * DiagFileProvider (share_ 前缀, MIUI 上可靠)。
     */
    private fun shareRun() {
        val res = lastResult
        val runId = lastRunId
        if (res == null || runId.isEmpty()) {
            Toast.makeText(this, "暂无可打包的本趟结果", Toast.LENGTH_SHORT).show()
            return
        }
        Toast.makeText(this, "正在打包本趟产物…", Toast.LENGTH_SHORT).show()
        Thread(null, Runnable {
            try {
                val shareDir = File(File(cacheDir, "share"), runId)
                //noinspection ResultOfMethodCallIgnored
                shareDir.mkdirs()
                val files = ArrayList<File>()
                val names = ArrayList<String>()
                // 产物: 按所选格式出主文件 (与保存到相册同一 exporter
                // 路径; FITS 无 16 位平面时同 doSave 降级 PNG)。
                // 选 PNG16 时主文件即 PNG16, 不再重复塞一份。
                // 批9: 保存/分享共用导出计划 (降级文案/位深粒度同口径)
                val plan = EffectiveChecklist.exportPlan(
                    resultFormat, res.lin16R != null, res.lin32R != null,
                    res.floatR != null)
                val fmt = plan.writeFmt
                val main = File(shareDir, "starfield_$runId${plan.ext}")
                // 批9: 不复用旧主文件 (同 runId 改格式/旧残留会冒充本趟产出),
                // 且必须看 writeByFormat 返回值, 失败删半截并明示。
                if (main.exists()) main.delete()
                val wroteMain = java.io.FileOutputStream(main).use { os ->
                    exporter.writeByFormat(os, fmt, resultBitmap, res)
                }
                if (!wroteMain || !main.exists() || main.length() == 0L) {
                    if (main.exists()) main.delete()
                } else {
                    files.add(main)
                    names.add(main.name)
                }
                // 打包格式对账 (Kotlin导出层): 选啥得啥三件套落diag+状态行
                val packEntry = EffectiveChecklist.packEntry(
                    resultFormat,
                    if (main.exists() && main.length() > 0) main.extension else "",
                    res.lin16R != null, res.lin32R != null, res.floatR != null)
                DiagDump.appendNote(
                    "pack_format_requested=${packEntry.requested} " +
                        "pack_format_effective=${packEntry.effective} " +
                        "pack_format_reason=${packEntry.reason}")
                CrashLog.mark("打包对账 requested=${packEntry.requested} " +
                    "effective=${packEntry.effective} reason=${packEntry.reason}")
                val argb = res.argbFile
                if (fmt != FMT_JPG && argb != null && File(argb).exists()) {
                    val view = File(shareDir, "starfield_${runId}_view.jpg")
                    if (view.exists()) view.delete()
                    val wroteView = java.io.FileOutputStream(view).use { os ->
                        exporter.writeToneJpg(os, res)
                    }
                    if (wroteView && view.exists() && view.length() > 0) {
                        files.add(view)
                        names.add(view.name)
                    }
                }
                val sumFile = File(shareDir, "summary.txt")
                java.nio.file.Files.write(
                    sumFile.toPath(),
                    (lastSummary + lastSelfCheckSection)
                        .toByteArray(java.nio.charset.StandardCharsets.UTF_8)
                )
                files.add(sumFile)
                names.add("summary.txt")
                val scJson = SelfCheck.lastFile(applicationContext)
                if (scJson.exists()) {
                    files.add(scJson)
                    names.add("selfcheck.json")
                }
                val diag = DiagDump.diagCacheFile()
                if (diag != null && diag.exists()) {
                    files.add(diag)
                    names.add("diag.txt")
                }
                val zipDir = File(cacheDir, "selfcheck")
                //noinspection ResultOfMethodCallIgnored
                zipDir.mkdirs()
                val zip = File(zipDir, "share_$runId.zip")

                SelfCheck.zipStored(files, names, zip)
                // v72.3.1: 会话内即时有界 (旧版只冷启动清, 连跑 share 累积);
                // 批12: 删了什么落日志 + 状态行明示, 不静默删旧打包/成片
                val prune = StorageGovernance.pruneShareArtifactsReport(cacheDir, runId)
                if (prune.deletedNames.isNotEmpty())
                    CrashLog.mark("打包清理旧分享产物 freed=" + prune.freedBytes +
                        "B " + prune.deletedNames)
                // MediaStore 落盘尝试 (Download/); 失败不阻塞分享
                var mediaUri: Uri? = null
                try {
                    if (android.os.Build.VERSION.SDK_INT >= 29) {
                        val cv = android.content.ContentValues()
                        cv.put(
                            android.provider.MediaStore.Files.FileColumns.DISPLAY_NAME,
                            zip.name
                        )
                        cv.put(
                            android.provider.MediaStore.Files.FileColumns.MIME_TYPE,
                            "application/zip"
                        )
                        cv.put(
                            android.provider.MediaStore.Files.FileColumns.RELATIVE_PATH,
                            android.os.Environment.DIRECTORY_DOWNLOADS
                        )
                        mediaUri = contentResolver.insert(
                            android.provider.MediaStore.Files.getContentUri("external"), cv
                        )
                        val mu = mediaUri
                        if (mu != null) {
                            contentResolver.openOutputStream(mu, "w")!!.use { os ->
                                java.io.FileInputStream(zip).use { ins ->
                                    val buf = ByteArray(1 shl 16)
                                    var n = ins.read(buf)
                                    while (n > 0) {
                                        os.write(buf, 0, n)
                                        n = ins.read(buf)
                                    }
                                }
                            }
                        }
                    }
                } catch (ignored: Throwable) {
                    mediaUri = null
                }
                val shareUri: Uri = mediaUri ?: DiagFileProvider.uriFor(zip.name)
                val savedToDownloads = mediaUri != null
                // v3.1.7 小修②: 落盘结果写常驻状态行 (含文件名与时刻),
                // 在分享框弹出前就位, 用户返回界面即可见; 不再用与
                // 分享框时序冲突的瞬态 Toast 回报成功 (run15 实测未见)。
                // PNG16 降级明示进常驻状态行, 不只落 diag
                val packNote = when {
                    packEntry.effective == "0" ->
                        "（主文件导出失败：${plan.label}，打包内仅文本/预览）"
                    packEntry.reason.isNotEmpty() -> "（${plan.label}）"
                    else -> ""
                }
                val pruneNote = prune.note().let { if (it.isEmpty()) "" else "（$it）" }
                val shareStatus = (if (savedToDownloads)
                    "打包已保存到 Download/" + zip.name + "（" +
                        SimpleDateFormat("HH:mm", Locale.US).format(Date()) + "）"
                else
                    "打包已生成 " + zip.name +
                        "（未能落盘 Download/，仅经分享发送）") + packNote + pruneNote
                ui.post {
                    currentShareStatus = shareStatus
                    refreshComposeUi()
                    try {
                        val share = Intent(Intent.ACTION_SEND)
                        share.type = "application/zip"
                        share.putExtra(Intent.EXTRA_STREAM, shareUri)
                        share.clipData = ClipData.newRawUri("本趟打包", shareUri)
                        share.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                        startActivity(Intent.createChooser(share, "分享本趟打包"))
                    } catch (t: Throwable) {
                        currentShareStatus = "打包已生成，但分享打开失败：" + t.message
                        refreshComposeUi()
                        Toast.makeText(this, "分享失败：" + t.message, Toast.LENGTH_LONG)
                            .show()
                    }
                }
            } catch (t: Throwable) {
                CrashLog.mark("打包分享失败：$t")
                val failMsg = "打包失败：" + t.message
                ui.post {
                    // v3.1.7 小修②: 失败同样落常驻状态行
                    currentShareStatus = failMsg
                    refreshComposeUi()
                    Toast.makeText(this, failMsg, Toast.LENGTH_LONG).show()
                }
            }
        }, "starfield-share", 32L * 1024 * 1024).start()
    }

    /** 轨迹清单: 勾选 = 保留; 取消勾选的轨迹从成片里去掉 (可再次打开恢复)。 */
    private fun showTrailDialog() {
        val res = lastResult ?: return
        if (editingTrails || stackVm.isBusy || res.trails.isEmpty()) return
        val trails = res.trails
        val labels = trails.map { t ->
            val kind = if (t.craft) "疑似飞机/卫星（${t.why}）" else "流星"
            "${t.index + 1}. $kind · ${t.photo} · 长 ${t.length} px" as CharSequence
        }.toTypedArray()
        val keep = BooleanArray(trails.size) { trails[it].index !in res.trailsOff }
        AlertDialog.Builder(this)
            .setTitle("勾选要保留的轨迹")
            .setMultiChoiceItems(labels, keep) { _, which, checked -> keep[which] = checked }
            .setPositiveButton("应用") { _, _ ->
                applyTrails(res, trails.indices.filter { !keep[it] }.map { trails[it].index }.toSet())
            }
            .setNeutralButton("去掉飞机/卫星") { _, _ ->
                applyTrails(res, trails.indices.filter { !keep[it] || trails[it].craft }.map { trails[it].index }.toSet())
            }
            .setNegativeButton("取消", null)
            .show()
    }

    private fun applyTrails(res: NativeEngine.Result, off: Set<Int>) {
        if (editingTrails || off == res.trailsOff || stackVm.isBusy) return
        editingTrails = true
        currentStatusText = "正在处理轨迹…"
        refreshComposeUi()
        val workDir = File(cacheDir, "starfield-v3")
        Thread({
            var preview: Bitmap? = null
            var error: String? = null
            try {
                NativeEngine.toggleTrails(workDir, res, off)
                preview = FrameIo.previewFromArgbFile(File(res.argbFile!!), res.w, res.h, 2048)
            } catch (t: Throwable) {
                error = t.message ?: t.toString()
            }
            runOnUiThread {
                editingTrails = false
                if (lastResult === res) {
                    val p = preview
                    if (p != null) {
                        resultBitmap = p
                        stackVm.updatePreview(p)
                        currentStatusText = if (off.isEmpty()) "轨迹已全部保留" else "已去掉 ${off.size} 条轨迹，保存到相册即为当前画面"
                    } else {
                        currentStatusText = "轨迹处理失败：$error"
                    }
                }
                refreshComposeUi()
            }
        }, "starfield-trails").start()
    }

    /**
     * 流星雨/星轨视频: 结果页入口, 不重跑堆栈。生成后直接存相册
     * (Movies/StarField), diag 记 requested/effective/条数/参数;
     * 失败明示不静默。连跑安全: 每次独立读 lastResult 产物,
     * 不写任何跨趟全局状态。
     */
    private fun generateTrailVideo(meteor: Boolean) {
        val res = lastResult ?: return
        if (videoBusy || editingTrails || stackVm.isBusy) return
        videoBusy = true
        videoCancelled = false
        val label = if (meteor) "流星雨视频" else "星轨视频"
        videoStatus = "正在生成$label…"
        refreshComposeUi()
        // 保活: 复用 StackService 前台服务 + 部分唤醒锁 (与全景/延时同口径),
        // 防息屏生成被冻结; 与堆栈互斥已由上方 isBusy 守卫保证。
        // 启动失败不静默: 记 CrashLog 后继续生成 (前台生成不受影响)。
        var videoWakeLock: PowerManager.WakeLock? = null
        try {
            StackService.start(this, "星野堆栈 · 正在生成$label", "正在编码…")
        } catch (t: Throwable) {
            CrashLog.mark("$label 保活服务启动失败（继续生成）: $t")
        }
        try {
            val pm = getSystemService(Context.POWER_SERVICE) as? PowerManager
            if (pm != null) {
                val wl = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "starfield:trail-video")
                wl.setReferenceCounted(false)
                wl.acquire(30L * 60 * 1000) // 30 分钟兜底, 正常终态提前释放
                videoWakeLock = wl
            }
        } catch (t: Throwable) {
            CrashLog.mark("$label 唤醒锁获取失败（继续生成）: $t")
        }
        Thread(null, Runnable {
            var msg: String
            try {
                val dir = File(cacheDir, "starfield-v3").apply { mkdirs() }
                val stamp = java.text.SimpleDateFormat(
                    "yyyyMMdd_HHmmss", java.util.Locale.US).format(java.util.Date())
                val name = (if (meteor) "meteor_shower_" else "star_trails_") + stamp + ".mp4"
                val out = File(dir, name)
                val outcome = if (meteor) {
                    TrailVideoGenerator.generateMeteorVideo(res, out,
                        { videoCancelled }) { done, total ->
                        if (done % 30 == 0 || done == total) {
                            StackService.updateProgress(this, done, total,
                                "正在生成$label：$done / $total 帧")
                            runOnUiThread {
                                videoStatus = "正在生成$label：$done / $total 帧"
                                refreshComposeUi()
                            }
                        }
                    }
                } else {
                    TrailVideoGenerator.generateStarTrailVideo(res, out,
                        { videoCancelled }) { done, total ->
                        if (done % 30 == 0 || done == total) {
                            StackService.updateProgress(this, done, total,
                                "正在生成$label：$done / $total 帧")
                            runOnUiThread {
                                videoStatus = "正在生成$label：$done / $total 帧"
                                refreshComposeUi()
                            }
                        }
                    }
                }
                CrashLog.mark("$label 生成完成 " + outcome.diag)
                DiagDump.appendNote(
                    EffectiveChecklist.diagLines(listOf(
                        EffectiveChecklist.videoEntry(meteor, true, "", outcome.diag))))
                val bytes = exporter.saveVideoFile(name, outcome.file)
                msg = "$label 已保存到相册 Movies/StarField/$name（${bytes / 1024} KB）"
            } catch (t: Throwable) {
                CrashLog.mark("$label 生成失败：$t")
                DiagDump.appendNote(
                    EffectiveChecklist.diagLines(listOf(
                        EffectiveChecklist.videoEntry(
                            meteor, false, "export_failed", t.message ?: t.toString()))))
                msg = "$label 生成失败：" + (t.message ?: t.toString())
            }
            try {
                val wl = videoWakeLock
                if (wl != null && wl.isHeld) wl.release()
            } catch (ignored: Throwable) {
            }
            try {
                StackService.stop(this)
            } catch (ignored: Throwable) {
            }
            runOnUiThread {
                videoBusy = false
                if (lastResult === res) videoStatus = msg
                refreshComposeUi()
                Toast.makeText(this, msg, Toast.LENGTH_LONG).show()
            }
        }, "starfield-trail-video", 32L * 1024 * 1024).start()
    }

    // ---------- 查看成片 / 手动涂抹蒙版 ----------

    private fun openViewer(focusY: Float? = null) {
        if (isPanoMode()) { openPanoViewer(focusY); return }
        val res = lastResult ?: return
        if (viewerBusy || editingTrails) return
        viewerBusy = true
        Toast.makeText(this, "正在载入大图…", Toast.LENGTH_SHORT).show()
        val snap = ArrayList(selected)
        Thread({
            val after: Bitmap? = try {
                // 长边不超过 4096，避免超大成片占满内存
                val maxW = if (res.w >= res.h) 4096 else maxOf(1, 4096 * res.w / res.h)
                FrameIo.previewFromArgbFile(File(res.argbFile!!), res.w, res.h, maxW)
            } catch (t: Throwable) {
                CrashLog.mark("查看大图：读取成片失败 $t")
                null
            }
            val before: Bitmap? = try {
                if (snap.isEmpty()) null
                else decodeBaseBitmap(FrameIo.sortByCaptureTime(contentResolver, snap, null)[0], 4096)
            } catch (t: Throwable) {
                CrashLog.mark("查看大图：读取原图失败 $t")
                null
            }
            runOnUiThread {
                viewerBusy = false
                val shown = after ?: resultBitmap
                if (lastResult === res && shown != null) {
                    composeUiState.value = composeUiState.value.copy(
                        viewerAfter = shown, viewerBefore = before, viewerFocusY = focusY,
                        viewerAfterLabel = "堆栈成片")
                }
            }
        }, "starfield-viewer").start()
    }

    /** 全景全屏查看: 产物 argb 载入查看图 (长边 ≤4096), 无单张对比。 */
    private fun openPanoViewer(focusY: Float? = null) {
        val (file, w, h) = panoVm.resultFile ?: return
        if (viewerBusy) return
        viewerBusy = true
        Toast.makeText(this, "正在载入大图…", Toast.LENGTH_SHORT).show()
        Thread({
            val after: Bitmap? = try {
                val maxW = if (w >= h) 4096 else maxOf(1, 4096 * w / h)
                FrameIo.previewFromArgbFile(file, w, h, maxW)
            } catch (t: Throwable) {
                CrashLog.mark("全景查看大图：读取失败 $t")
                null
            }
            runOnUiThread {
                viewerBusy = false
                val shown = after ?: panoVm.state.value?.preview
                if (shown != null && panoVm.resultFile?.first == file) {
                    composeUiState.value = composeUiState.value.copy(
                        viewerAfter = shown, viewerBefore = null,
                        viewerFocusY = focusY, viewerAfterLabel = "全景成片")
                } else {
                    Toast.makeText(this, "全景大图读取失败", Toast.LENGTH_SHORT).show()
                }
            }
        }, "starfield-pano-viewer").start()
    }

    private fun openMaskPaint() {
        val base = maskBaseBitmap ?: return
        if (stackVm.isBusy) return
        // 像素级平面 = 底图分辨率；旧网格涂抹迁移放大（满 alpha）。
        val plane = MaskPaintStore.planeFor(base.width, base.height)
        composeUiState.value = composeUiState.value.copy(
            paintBase = composeUiState.value.maskPreviewBitmap ?: base,
            paintCells = maskPaint.migrateToPlane(plane.first, plane.second)
                ?: ByteArray(plane.first * plane.second),
            paintW = plane.first,
            paintH = plane.second,
            paintWeight = maskPaint.weight
        )
    }

    private fun finishMaskPaint(cells: ByteArray, weight: Float) {
        val w = composeUiState.value.paintW
        val h = composeUiState.value.paintH
        composeUiState.value = composeUiState.value.copy(paintBase = null, paintCells = null)
        try {
            maskPaint.set(filesDir, w, h, cells, weight)
        } catch (e: IOException) {
            Toast.makeText(this, "保存涂抹失败：${e.message}", Toast.LENGTH_LONG).show()
        }
        renderMaskPreview()
        refreshComposeUi()
    }

    /** 关于页链接打开: 先落诊断 mark 区分 span/行未触发与 Intent 被吞,
     *  失败 Toast 明示不静默。 */
    private fun openAboutLink(url: String, via: String) {
        CrashLog.mark("about link click via=$via $url")
        try {
            startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)))
        } catch (t: Throwable) {
            CrashLog.mark("关于页链接打开失败 $url: $t")
            Toast.makeText(this,
                "没有可用的浏览器打开链接，可长按链接复制地址手动打开：$url",
                Toast.LENGTH_LONG).show()
        }
    }

    /** 关于页链接长按复制: 应用锁/无浏览器拦截时用户可粘贴手动打开,
     *  不阻断点击打开; mark 区分 via=span|row 长按与点击。 */
    private fun copyAboutLink(url: String, via: String) {
        CrashLog.mark("about link longpress via=$via $url")
        try {
            val cm = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                ?: throw IllegalStateException("clipboard unavailable")
            cm.setPrimaryClip(ClipData.newPlainText("about-link", url))
            Toast.makeText(this, "已复制链接：$url", Toast.LENGTH_SHORT).show()
        } catch (t: Throwable) {
            CrashLog.mark("关于页链接复制失败 $url: $t")
            Toast.makeText(this,
                "复制链接失败，可手动输入：$url",
                Toast.LENGTH_LONG).show()
        }
    }

    private fun showAbout() {
        val tv = TextView(this)
        // 关于文案中的网址显式绑定 ClickableSpan 精确 URL (不用 Linkify:
        // 真机实测其 span URL 被编码/截断 404, 且误识别 CHANGELOG.md)。
        // 批12: 链接清单单一来源 ABOUT_LINKS; 正文找不到的链接落日志
        // 明示而非静默失效; 无浏览器时点击 Toast 明示不崩; 末尾附
        // 存储占用明示 (旧版 usage 只进 diag, 界面无展示)。
        fun buildSpanned(storageSection: String): SpannableStringBuilder {
            val text = ABOUT_TEXT + "\n\n—— 存储占用 ——\n" + storageSection
            val spanned = SpannableStringBuilder(text)
            val linkRanges = aboutLinkRanges(text)
            if (linkRanges.missing.isNotEmpty())
                CrashLog.mark("关于页链接未在正文找到: " + linkRanges.missing)
            for ((url, range) in linkRanges.ranges) {
                spanned.setSpan(
                    object : ClickableSpan() {
                        override fun onClick(widget: View) = openAboutLink(url, "span")
                        // 可供性: 强调色+下划线, 与正文可区分 (旧版同色无下划线)。
                        override fun updateDrawState(ds: TextPaint) {
                            ds.color = ABOUT_LINK_COLOR
                            ds.isUnderlineText = true
                        }
                    },
                    range.first,
                    range.last + 1,
                    Spanned.SPAN_EXCLUSIVE_EXCLUSIVE,
                )
            }
            return spanned
        }
        tv.text = buildSpanned("统计中…")
        tv.movementMethod = LinkMovementMethod.getInstance()
        // 正文 span 长按复制: ClickableSpan 无长按回调, 以触点偏移定位
        // 链接区间; 长按复制后吞掉本次 ACTION_UP, 防松手又触发 span
        // 点击打开 (LinkMovementMethod 在 UP 时回调 onClick)。
        var lastTouchX = 0f
        var lastTouchY = 0f
        var longPressCopied = false
        fun linkAtTouch(): String? {
            val layout = tv.layout ?: return null
            val line = layout.getLineForVertical(
                (lastTouchY - tv.totalPaddingTop + tv.scrollY).toInt())
            val offset = layout.getOffsetForHorizontal(line,
                lastTouchX - tv.totalPaddingLeft + tv.scrollX)
            val text = tv.text?.toString().orEmpty()
            return ABOUT_LINKS.firstOrNull { url ->
                val start = text.indexOf(url)
                start >= 0 && offset >= start && offset < start + url.length
            }
        }
        tv.isLongClickable = true
        tv.setOnTouchListener { _, ev ->
            lastTouchX = ev.x
            lastTouchY = ev.y
            when (ev.actionMasked) {
                android.view.MotionEvent.ACTION_DOWN -> longPressCopied = false
                android.view.MotionEvent.ACTION_UP ->
                    if (longPressCopied) return@setOnTouchListener true
            }
            false
        }
        tv.setOnLongClickListener {
            val url = linkAtTouch() ?: return@setOnLongClickListener false
            longPressCopied = true
            copyAboutLink(url, "span")
            true
        }
        tv.setTextSize(13f)
        tv.setPadding(dp(20), dp(12), dp(20), dp(12))
        val sv = android.widget.ScrollView(this)
        sv.addView(tv)
        // 整行可点链接行: 触控高度>=48dp, 绕正文小字 span 精确点击;
        // 与正文 span 同一打开通路+诊断 mark。
        val root = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        root.addView(sv, LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.MATCH_PARENT, 0, 1f))
        for (url in ABOUT_LINKS) {
            val row = TextView(this).apply {
                text = url
                setTextSize(14f)
                setTextColor(ABOUT_LINK_COLOR)
                paintFlags = paintFlags or android.graphics.Paint.UNDERLINE_TEXT_FLAG
                minHeight = dp(48)
                gravity = android.view.Gravity.CENTER_VERTICAL
                setPadding(dp(20), dp(8), dp(20), dp(8))
                isClickable = true
                isFocusable = true
                isLongClickable = true
                contentDescription = "$url，长按复制链接"
                setOnClickListener { openAboutLink(url, "row") }
                // 长按复制返回 true 消费事件, 不再触发点击打开。
                setOnLongClickListener { copyAboutLink(url, "row"); true }
            }
            root.addView(row, LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                LinearLayout.LayoutParams.WRAP_CONTENT))
        }
        AlertDialog.Builder(this)
            .setTitle("关于")
            .setView(root)
            .setPositiveButton("关闭", null)
            .show()
        val cd = cacheDir; val fd = filesDir
        Thread {
            val section = try {
                StorageGovernance.displayLines(
                    StorageGovernance.usage(cd, fd)).joinToString("\n")
            } catch (t: Throwable) {
                "占用统计失败：${t.message ?: t.javaClass.simpleName}"
            }
            ui.post { tv.text = buildSpanned(section) }
        }.start()
    }

    /** 把现有业务参数与任务状态投影到 Compose；NativeEngine 参数仍沿用原映射。 */
    private fun refreshComposeUi() {
        if (!composeUiReady) return
        val task = if (::stackVm.isInitialized) stackVm.state else null
        val selectedText = if (selected.isEmpty()) "尚未选择照片" else
            "已选择 ${selected.size} 张照片"
        val phase = task?.phase
        val progress = if (task != null && task.total > 0) task.done.toFloat() / task.total.toFloat() else 0f
        val p = parameterState
        composeUiState.value = composeUiState.value.copy(
            versionText = nativeStatusText,
            selectedCount = selected.size,
            formatFilter = formatFilter,
            photoUris = selected.toList(),
            photoNames = photoNamesCache,
            referenceIndex = referenceIndex,
            preflightChips = preflightChips,
            recentEntryIds = recentEntryIds,
            selectionNotice = selectionNotice,
            selectedSummary = selectedText,
            mode = p.mode,
            horizon = p.horizon,
            options = p.options,
            choices = p.choices,
            spccHintRaText = p.spccHintRaText,
            spccHintDecText = p.spccHintDecText,
            calibDarkCount = calibDark.size,
            calibBiasCount = calibBias.size,
            calibFlatCount = calibFlat.size,
            excludeSummary = if (excludeCircles.isEmpty()) "排除区：未设置（默认全图参与流星融合）" else "排除区：${excludeCircles.size} 个圆形区域不做流星融合",
            isBusy = task?.isBusy == true || stackStartPending ||
                (::panoVm.isInitialized && panoVm.isBusy) ||
                (::tlVm.isInitialized && tlVm.isBusy),
            hasDarkOrBias = calibDark.isNotEmpty() || calibBias.isNotEmpty(),
            isCancelling = phase == StackViewModel.Phase.CANCELLING ||
                stackStartCancelRequested ||
                (::panoVm.isInitialized && panoVm.state.value?.cancelling == true) ||
                (::tlVm.isInitialized && tlVm.state.value?.cancelling == true),
            progress = if (stackStartPending) 0f else progress,
            statusText = when {
                // 启动准备段 (semantic 生成) 任务未开始: 不显示上一趟进度/阶段
                stackStartPending && stackStartCancelRequested ->
                    "正在放弃启动：等蒙版生成结束，本趟不会开始堆栈…"
                stackStartPending -> "准备中：生成地景识别蒙版…"
                phase == StackViewModel.Phase.RUNNING || phase == StackViewModel.Phase.CANCELLING ->
                    task?.progressText.orEmpty()
                else -> currentStatusText
            },
            resultSummary = lastSummary,
            checklist = lastResult?.checklist ?: emptyList(),
            dangerItems = EffectiveChecklist.dangerItems(
                parameterState, calibDark.size, calibBias.size, calibFlat.size,
                maskPaint.weight, maskPaint.file != null),
            historyCards = historyCards(),
            stageVisited = if (!stackStartPending && ::stackVm.isInitialized)
                stackVm.visitedStages else emptySet(),
            currentStage = if (!stackStartPending && ::stackVm.isInitialized)
                stackVm.currentStage else -1,
            progressLog = if (!stackStartPending && ::stackVm.isInitialized)
                stackVm.progressLogLines else emptyList(),
            taskStartedAtMs = if (stackStartPending) 0L else task?.startedAtMs ?: 0L,
            taskTerminal = when (phase) {
                StackViewModel.Phase.SUCCEEDED -> true
                StackViewModel.Phase.FAILED, StackViewModel.Phase.CANCELLED -> false
                else -> null
            },
            resultBeforeBitmap = resultBeforeBitmap,
            resultBeforeNote = resultBeforeNote,
            resultFormatText = if (canSaveResult) when (resultFormat) {
                FMT_PNG -> "PNG"; FMT_TIFF -> "TIFF 16 位"
                FMT_PNG16 -> "PNG 16 位"; FMT_FITS -> "FITS"; else -> "JPG"
            } else "",
            hasDiag = DiagDump.lastDiagText()?.isNotEmpty() == true ||
                DiagDump.diagCacheFile()?.exists() == true,
            // 筛片投影: 只认本趟结果 (canSaveResult), 旧结果失效后不展示旧标记
            screenFrames = if (canSaveResult) lastResult?.screenFrames ?: emptyList()
                else emptyList(),
            screenCountsText = if (canSaveResult) lastResult?.screenCountsRaw ?: "" else "",
            scoreBaselineText = if (canSaveResult) lastResult?.scoreBaselineRaw ?: "" else "",
            screenExcludeList = screenExcludeSelection,
            screenUndoList = screenUndoSelection,
            screenProtectList = screenProtectIdx(),
            screenNotice = screenNotice,
            shareStatus = currentShareStatus,
            resultBitmap = resultBitmap,
            canSave = canSaveResult && !editingTrails,
            canShare = canShareRun,
            trailCount = if (canSaveResult) lastResult?.trails?.size ?: 0 else 0,
            trailsBusy = editingTrails,
            meteorVideoCount = if (canSaveResult)
                lastResult?.trails?.count { !it.craft } ?: 0 else 0,
            starTrailVideoFrames = if (canSaveResult) lastResult?.growthFrames ?: 0 else 0,
            videoBusy = videoBusy,
            videoStatus = videoStatus,
            hasPaint = maskPaint.file != null,
            // v70 第④期全景投影 (向导第③步进度/结果页)
            panoStatus = if (::panoVm.isInitialized) panoVm.state.value?.status ?: "" else "",
            panoSummary = if (::panoVm.isInitialized) panoVm.state.value?.summary ?: "" else "",
            panoPreview = if (::panoVm.isInitialized) panoVm.state.value?.preview else null,
            panoCanSave = if (::panoVm.isInitialized) panoVm.state.value?.canSave == true else false,
            panoSaving = if (::panoVm.isInitialized) panoVm.state.value?.saving == true else false,
            panoStageVisited = if (::panoVm.isInitialized)
                panoVm.state.value?.stageVisited ?: emptySet() else emptySet(),
            panoCurrentStage = if (::panoVm.isInitialized)
                panoVm.state.value?.currentStage ?: -1 else -1,
            panoLog = if (::panoVm.isInitialized)
                panoVm.state.value?.logLines ?: emptyList() else emptyList(),
            panoStartedAtMs = if (::panoVm.isInitialized)
                panoVm.state.value?.startedAtMs ?: 0L else 0L,
            panoTerminal = if (::panoVm.isInitialized) panoVm.state.value?.terminal else null,
            panoResultSize = if (::panoVm.isInitialized) {
                val ps = panoVm.state.value
                if (ps != null && ps.resultWidth > 0) "${ps.resultWidth}×${ps.resultHeight}" else ""
            } else "",
            stackStartPending = stackStartPending,
            // 进阶延时投影 (向导第③步进度/结果页)
            tlStatus = if (::tlVm.isInitialized) tlVm.state.value?.status ?: "" else "",
            tlSummary = if (::tlVm.isInitialized) tlVm.state.value?.summary ?: "" else "",
            tlPreview = if (::tlVm.isInitialized) tlVm.state.value?.preview else null,
            tlPreviewNote = if (::tlVm.isInitialized)
                tlVm.state.value?.previewNote ?: "" else "",
            tlCanSave = if (::tlVm.isInitialized) tlVm.state.value?.canSave == true else false,
            tlSaving = if (::tlVm.isInitialized) tlVm.state.value?.saving == true else false,
            tlStageVisited = if (::tlVm.isInitialized)
                tlVm.state.value?.stageVisited ?: emptySet() else emptySet(),
            tlCurrentStage = if (::tlVm.isInitialized)
                tlVm.state.value?.currentStage ?: -1 else -1,
            tlLog = if (::tlVm.isInitialized)
                tlVm.state.value?.logLines ?: emptyList() else emptyList(),
            tlStartedAtMs = if (::tlVm.isInitialized)
                tlVm.state.value?.startedAtMs ?: 0L else 0L,
            tlTerminal = if (::tlVm.isInitialized) tlVm.state.value?.terminal else null,
            tlResultSize = if (::tlVm.isInitialized) {
                val ts = tlVm.state.value
                if (ts != null && ts.resultWidth > 0)
                    "${ts.resultWidth}×${ts.resultHeight}" else ""
            } else "",
            tlProgressFraction = if (::tlVm.isInitialized)
                tlVm.state.value?.progressFraction ?: 0f else 0f,
            tlVideoUri = if (::tlVm.isInitialized) {
                val name = tlVm.state.value?.videoFileName ?: ""
                if (name.isNotBlank() && tlVm.videoFile?.isFile == true)
                    DiagFileProvider.uriFor(name) else null
            } else null
        )
    }

    /** 堆栈参数只由 Compose/Kotlin 状态模型持有，不再与旧控件双向同步。 */

    private fun dp(v: Int): Int {
        return (v * resources.displayMetrics.density + 0.5f).toInt()
    }

    private fun currentMode(): Int =
        PhotographyMode.fromWorkflowId(parameterState.mode).engineMode ?: NativeEngine.MODE_LANDSCAPE

    private fun updateModeVisibility() {
        // 全景/延时无地景蒙版预览页 (延时蒙版在合成时按参考帧估计);
        // currentMode() 对两者回退地景值, 须先按 workflowId 排除
        if (parameterState.mode != PhotographyMode.PANORAMA.workflowId &&
            parameterState.mode != PhotographyMode.TIMELAPSE.workflowId &&
            currentMode() == NativeEngine.MODE_LANDSCAPE) ensureMaskPreview()
        refreshComposeUi()
    }

    private fun isPanoMode(): Boolean =
        parameterState.mode == PhotographyMode.PANORAMA.workflowId

    private fun isTimelapseMode(): Boolean =
        parameterState.mode == PhotographyMode.TIMELAPSE.workflowId

    /** 延时成功一趟记入历史卡片 (同一存储/缩略图/重跑口径, workflowId=7)。 */
    private fun recordTimelapseHistoryIfPending() {
        if (!::tlVm.isInitialized || !::stackVm.isInitialized) return
        val pending = tlVm.consumePendingHistory() ?: return
        stackVm.recordExternalHistory(
            pending.runId, pending.summary, pending.preview,
            PhotographyMode.TIMELAPSE.workflowId, pending.sourceUris
        )
        CrashLog.mark("延时已记入历史: ${pending.runId}")
    }

    /** 延时保存: API<29 先要存储权限 (与全景同口径, 保存时请求)。 */
    private fun saveTimelapse() {
        if (Build.VERSION.SDK_INT < 29 &&
            checkSelfPermission(android.Manifest.permission.WRITE_EXTERNAL_STORAGE) !=
                PackageManager.PERMISSION_GRANTED
        ) {
            requestPermissions(
                arrayOf(android.Manifest.permission.WRITE_EXTERNAL_STORAGE), REQ_PERM_TL)
            Toast.makeText(this, "需要存储权限保存延时视频，授权后再点保存", Toast.LENGTH_LONG).show()
            return
        }
        tlVm.save()
        refreshComposeUi()
    }

    /** 分享延时 MP4 (DiagFileProvider 只读暴露 cache/share/timelapse_*.mp4)。 */
    private fun shareTimelapse() {
        val file = tlVm.videoFile
        if (file == null || !file.isFile) {
            Toast.makeText(this, "延时成片文件不可用，请重新合成", Toast.LENGTH_LONG).show()
            return
        }
        val uri = DiagFileProvider.uriFor(file.name)
        val share = Intent(Intent.ACTION_SEND)
        share.type = "video/mp4"
        share.putExtra(Intent.EXTRA_STREAM, uri)
        share.clipData = ClipData.newRawUri("延时视频", uri)
        share.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        try {
            startActivity(Intent.createChooser(share, "分享延时视频"))
        } catch (t: Throwable) {
            Toast.makeText(this, "分享打开失败：${t.message}。可先保存到相册再分享",
                Toast.LENGTH_LONG).show()
        }
    }

    /** 用系统播放器打开延时成片 (结果页 VideoView 预览的兜底)。 */
    private fun playTimelapse() {
        val file = tlVm.videoFile
        if (file == null || !file.isFile) {
            Toast.makeText(this, "延时成片文件不可用，请重新合成", Toast.LENGTH_LONG).show()
            return
        }
        val uri = DiagFileProvider.uriFor(file.name)
        val intent = Intent(Intent.ACTION_VIEW)
        intent.setDataAndType(uri, "video/mp4")
        intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        try {
            startActivity(intent)
        } catch (t: Throwable) {
            Toast.makeText(this, "没有可用的视频播放器：$t", Toast.LENGTH_LONG).show()
        }
    }

    /** 全景成功一趟记入历史卡片 (同一存储/缩略图/重跑口径)。 */
    private fun recordPanoHistoryIfPending() {
        if (!::panoVm.isInitialized || !::stackVm.isInitialized) return
        val pending = panoVm.consumePendingHistory() ?: return
        stackVm.recordExternalHistory(
            pending.runId, pending.summary, pending.preview,
            PhotographyMode.PANORAMA.workflowId, pending.sourceUris
        )
        CrashLog.mark("全景已记入历史: ${pending.runId}")
    }

    /** 全景保存: API<29 先要存储权限 (与并入前选图前要权限同因, 改到保存时)。 */
    private fun savePano(png: Boolean) {
        if (Build.VERSION.SDK_INT < 29 &&
            checkSelfPermission(android.Manifest.permission.WRITE_EXTERNAL_STORAGE) !=
                PackageManager.PERMISSION_GRANTED
        ) {
            requestPermissions(
                arrayOf(android.Manifest.permission.WRITE_EXTERNAL_STORAGE), REQ_PERM_PANO)
            Toast.makeText(this, "需要存储权限保存全景，授权后再点保存", Toast.LENGTH_LONG).show()
            return
        }
        panoVm.save(png)
        refreshComposeUi()
    }

    /** 准备段取消: 放弃启动 (semantic 生成结束后不 launch)。 */
    private fun requestCancelStackStart() {
        if (!stackStartPending || stackStartCancelRequested) return
        stackStartCancelRequested = true
        CrashLog.mark("用户在准备段点了取消: 放弃启动堆栈")
        Toast.makeText(this, "已取消启动：蒙版生成结束后不会开始堆栈", Toast.LENGTH_LONG).show()
        refreshComposeUi()
    }

    /** 滑杆值 -> 地平线偏移 (画高比例): progress 150 居中, ±150 对应 ∓/± 12% 画高。 */
    private fun horizonOffsetFrac(): Float {
        return (parameterState.horizon.coerceIn(0f, 1f) * 300f - 150f) / 150f * 0.12f
    }

    // ---------- 选图 ----------

    private fun pickImages(append: Boolean) {
        if (paramsLocked()) {
            Toast.makeText(this, "运行中选图已锁定，本趟结束后可调整", Toast.LENGTH_SHORT).show()
            return
        }
        pickAppend = append
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT)
        intent.addCategory(Intent.CATEGORY_OPENABLE)
                intent.type = "*/*"
        // 格式筛选的 MIME 侧: JPG/TIFF/FITS 可安全收窄; DNG/RAW 的
        // MIME 在小米上可能报 octet-stream, 收窄会筛没, 故保持宽口径
        // 并在返回后按扩展名过滤 (筛掉张数明示)。
        val mimeTypes = when (formatFilter) {
            1 -> arrayOf("image/jpeg")
            4 -> arrayOf("image/tiff", "image/x-tiff")
            5 -> arrayOf("image/fits", "application/fits", "application/x-fits")
            else -> arrayOf(
                "image/*", "image/x-adobe-dng", "image/x-sony-arw",
                "image/x-nikon-nef", "image/x-canon-cr2", "image/x-canon-cr3",
                "image/x-fuji-raf", "image/x-olympus-orf",
                "image/x-panasonic-rw2", "image/x-pentax-pef",
                "image/fits", "application/fits", "application/x-fits", "image/tiff", "image/x-tiff"
            )
        }
        intent.putExtra(Intent.EXTRA_MIME_TYPES, mimeTypes)
        intent.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
        intent.addFlags(
            Intent.FLAG_GRANT_READ_URI_PERMISSION or
                Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION
        )
        startActivityForResult(intent, REQ_PICK)
    }

    /** 文件夹导入: 单层 (子文件夹明示跳过数, 不递归), 与追加选图
     *  同口径累积去重 + 格式筛选 + TIFF/FITS 整组校验。 */
    private fun pickFolder() {
        if (paramsLocked()) {
            Toast.makeText(this, "运行中选图已锁定，本趟结束后可调整", Toast.LENGTH_SHORT).show()
            return
        }
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT_TREE)
        intent.addFlags(
            Intent.FLAG_GRANT_READ_URI_PERMISSION or
                Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION
        )
        startActivityForResult(intent, REQ_PICK_FOLDER)
    }

    private fun onFolderPicked(treeUri: Uri) {
        try {
            contentResolver.takePersistableUriPermission(
                treeUri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
        } catch (_: Exception) {}
        Thread(null, Runnable {
            var error: String? = null
            val names = ArrayList<String>()
            val uris = ArrayList<Uri>()
            var subFolders = 0
            try {
                val docId = android.provider.DocumentsContract.getTreeDocumentId(treeUri)
                val childrenUri = android.provider.DocumentsContract
                    .buildChildDocumentsUriUsingTree(treeUri, docId)
                contentResolver.query(
                    childrenUri,
                    arrayOf(
                        android.provider.DocumentsContract.Document.COLUMN_DOCUMENT_ID,
                        android.provider.DocumentsContract.Document.COLUMN_DISPLAY_NAME,
                        android.provider.DocumentsContract.Document.COLUMN_MIME_TYPE
                    ), null, null, null
                )?.use { c ->
                    while (c.moveToNext()) {
                        val id = c.getString(0) ?: continue
                        val name = c.getString(1) ?: continue
                        val mime = c.getString(2) ?: ""
                        if (mime == android.provider.DocumentsContract
                                .Document.MIME_TYPE_DIR) {
                            subFolders++
                            continue
                        }
                        names.add(name)
                        uris.add(android.provider.DocumentsContract
                            .buildDocumentUriUsingTree(treeUri, id))
                    }
                } ?: throw java.io.IOException("无法读取文件夹内容")
            } catch (t: Throwable) {
                error = t.message ?: t.toString()
            }
            runOnUiThread {
                if (error != null) {
                    selectionNotice = "文件夹导入失败：$error"
                    Toast.makeText(this, selectionNotice, Toast.LENGTH_LONG).show()
                    refreshComposeUi()
                    return@runOnUiThread
                }
                val filtered = PhotoFormatFilter.filterFolder(names, formatFilter)
                val keptUris = uris.filterIndexed { i, _ ->
                    PhotoFormatFilter.isPhoto(names[i]) &&
                        PhotoFormatFilter.matches(names[i], formatFilter)
                }
                val groupNames = selected.map {
                    queryDisplayName(it) ?: it.toString()
                } + filtered.kept
                SelectionMerge.mixedGroupError(groupNames)?.let { err ->
                    selectionNotice = err
                    Toast.makeText(this, err, Toast.LENGTH_LONG).show()
                    refreshComposeUi()
                    return@runOnUiThread
                }
                if (keptUris.isEmpty()) {
                    selectionNotice = "文件夹内没有符合条件的照片" +
                        "（非照片跳过 ${filtered.skippedNonPhoto} 个" +
                        (if (filtered.filteredOut > 0)
                            "，格式筛选筛掉 ${filtered.filteredOut} 张" else "") +
                        (if (subFolders > 0) "，子文件夹 $subFolders 个未递归" else "") + "）。"
                    Toast.makeText(this, selectionNotice, Toast.LENGTH_LONG).show()
                    refreshComposeUi()
                    return@runOnUiThread
                }
                val byString = HashMap<String, Uri>()
                selected.forEach { byString[it.toString()] = it }
                keptUris.forEach { byString.putIfAbsent(it.toString(), it) }
                val result = SelectionMerge.append(
                    selected.map { it.toString() }, keptUris.map { it.toString() })
                val hadResult = lastResult != null || canSaveResult
                val hadPaint = maskPaint.file != null
                selected.clear()
                result.merged.forEach { uriText -> byString[uriText]?.let { addUri(it) } }
                warnIfCameraRaw()
                onSelectionChanged(buildString {
                    append("文件夹导入：新增 ${result.added} 张，共 ${selected.size} 张")
                    if (result.skippedDuplicates > 0) {
                        append("，重复 ${result.skippedDuplicates} 张已跳过")
                    }
                    if (filtered.skippedNonPhoto > 0) {
                        append("，非照片文件跳过 ${filtered.skippedNonPhoto} 个")
                    }
                    if (filtered.filteredOut > 0) {
                        append("，格式筛选筛掉 ${filtered.filteredOut} 张")
                    }
                    if (subFolders > 0) append("，子文件夹 $subFolders 个未递归导入")
                    append("。")
                    if (hadPaint && !isPanoMode()) append("手动涂抹已保留；若基准帧变化请在参数页复核蒙版。")
                    if (hadResult) append("上一趟结果已失效，不能再保存。")
                    if (isTimelapseMode() && selected.size > TimelapseRules.MAX_FRAMES) {
                        append("注意：延时上限 ${TimelapseRules.MAX_FRAMES} 张，当前 ${selected.size} 张，超出将明确报错，请删减。")
                    }
                    if (isPanoMode()) PanoRules.overLimitNotice(selected.size)?.let { append(it) }
                }, clearPaint = false)
                CrashLog.mark("文件夹导入：新增 ${result.added}，共 ${selected.size} 张")
            }
        }, "starfield-folder", 32L * 1024 * 1024).start()
    }

    private fun applyRecommended() = applyPreset(QuickPreset.STANDARD, "已恢复推荐设置")

    private fun applyScenePreset(preset: ScenePreset) {
        if (paramsLocked()) return
        parameterState = parameterState.withScenePreset(preset).sanitized()
        persistParameters()
        refreshComposeUi()
        Toast.makeText(this, "已应用场景预设：${preset.label}（${preset.hint}）", Toast.LENGTH_SHORT).show()
    }

    private fun applyPreset(preset: QuickPreset, toast: String = "已应用预设：${preset.label}（${preset.hint}）") {
        if (paramsLocked()) return
        parameterState = parameterState.withPreset(preset).sanitized()
        persistParameters()
        refreshComposeUi()
        Toast.makeText(this, toast, Toast.LENGTH_SHORT).show()
    }

    private fun updateExcludeText() {
        refreshComposeUi()
    }

    private fun showExcludeDialog() {
        if (selected.isEmpty()) {
            Toast.makeText(this, "请先选择照片", Toast.LENGTH_SHORT).show()
            return
        }
        val snap = ArrayList(selected)
        Toast.makeText(this, "正在读取底图…", Toast.LENGTH_SHORT).show()
        Thread(null, Runnable {
            val bmp: Bitmap? = try {
                val baseUri = FrameIo.sortByCaptureTime(contentResolver, snap, null)[0]
                decodeBaseBitmap(baseUri, PREVIEW_DIM)
            } catch (t: Throwable) {
                CrashLog.mark("排除区预览：失败 $t")
                null
            }
            ui.post {
                if (bmp == null) {
                    Toast.makeText(this, "无法读取底图", Toast.LENGTH_SHORT).show()
                } else {
                    openExcludeDialog(bmp)
                }
            }
        }, "exclude-preview", 32L * 1024 * 1024).start()
    }

    private fun openExcludeDialog(base: Bitmap) {
        val initial = excludeCircles.map { c -> listOf(c[0], c[1], c[2]) }
        composeUiState.value = composeUiState.value.copy(
            excludeEditorBitmap = base,
            excludeEditorCircles = initial
        )
    }

    private fun pickCalib(req: Int) {
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT)
        intent.addCategory(Intent.CATEGORY_OPENABLE)
                intent.type = "image/*"
        intent.putExtra(
            Intent.EXTRA_MIME_TYPES,
            arrayOf(
                "image/*", "image/x-adobe-dng", "image/x-sony-arw",
                "image/x-nikon-nef", "image/x-canon-cr2", "image/x-canon-cr3",
                "image/x-fuji-raf", "image/x-olympus-orf",
                "image/x-panasonic-rw2", "image/x-pentax-pef"
            )
        )
        intent.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
        intent.addFlags(
            Intent.FLAG_GRANT_READ_URI_PERMISSION or
                Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION
        )
        startActivityForResult(intent, req)
    }

    private fun updateCalibText() {
        refreshComposeUi()
    }

    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode == REQ_PICK_FOLDER) {
            if (resultCode == RESULT_OK) data?.data?.let { onFolderPicked(it) }
            return
        }
        if (requestCode == REQ_CALIB_DARK || requestCode == REQ_CALIB_BIAS || requestCode == REQ_CALIB_FLAT) {
            if (resultCode != RESULT_OK || data == null) return
            val target = when (requestCode) {
                REQ_CALIB_DARK -> calibDark
                REQ_CALIB_BIAS -> calibBias
                else -> calibFlat
            }
            // 校准帧同样分批累积 + 按 URI 去重 (突破单次 100 张上限);
            // 清空走校准区「清除」按钮, 选图不再整组替换。
            val before = target.size
            val seen = target.map { it.toString() }.toMutableSet()
            val cd = data.clipData
            val pickedCalib = ArrayList<Uri>()
            if (cd != null) {
                for (i in 0 until cd.itemCount) pickedCalib.add(cd.getItemAt(i).uri)
            } else {
                data.data?.let { pickedCalib.add(it) }
            }
            for (u in pickedCalib) {
                if (seen.add(u.toString())) addCalibUri(target, u)
            }
            updateCalibText()
            Toast.makeText(this,
                "校准帧已累积 ${target.size} 张（新增 ${target.size - before}，重复已跳过）",
                Toast.LENGTH_SHORT).show()
            CrashLog.mark("校正帧选择返回：暗场 ${calibDark.size} / 偏置 ${calibBias.size} / 平场 ${calibFlat.size}")
            return
        }
        if (requestCode != REQ_PICK || resultCode != RESULT_OK || data == null) return
        val picked = ArrayList<Uri>()
        val cd = data.clipData
        if (cd != null) {
            for (i in 0 until cd.itemCount) picked.add(cd.getItemAt(i).uri)
        } else {
            data.data?.let { picked.add(it) }
        }
        if (picked.isEmpty()) return
        // 格式筛选 (按扩展名): 筛掉的张数明示, 不静默丢弃
        var filteredOut = 0
        if (formatFilter != 0) {
            val kept = picked.filter {
                PhotoFormatFilter.matches(queryDisplayName(it) ?: it.toString(), formatFilter)
            }
            filteredOut = picked.size - kept.size
            if (kept.isEmpty()) {
                selectionNotice = "本批 ${picked.size} 张均不符合格式筛选" +
                    "（只选 ${PhotoFormatFilter.LABELS[formatFilter]}），未加入任何照片。"
                Toast.makeText(this, selectionNotice, Toast.LENGTH_LONG).show()
                refreshComposeUi()
                return
            }
            picked.clear(); picked.addAll(kept)
        }
        // 跨批混选拦截: 累积后的整组做 TIFF/FITS 整组校验, 不合法整批不加入
        val pickedNames = picked.map { queryDisplayName(it) ?: it.toString() }
        val groupNames = if (pickAppend && selected.isNotEmpty()) {
            selected.map { queryDisplayName(it) ?: it.toString() } + pickedNames
        } else pickedNames
        SelectionMerge.mixedGroupError(groupNames)?.let { err ->
            selectionNotice = err
            Toast.makeText(this, err, Toast.LENGTH_LONG).show()
            refreshComposeUi()
            return
        }
        if (pickAppend && selected.isNotEmpty()) {
            // 追加: 按 URI 去重接在末尾; 涂抹保留并明示, 旧结果失效并明示。
            val byString = HashMap<String, Uri>()
            selected.forEach { byString[it.toString()] = it }
            picked.forEach { byString.putIfAbsent(it.toString(), it) }
            val result = SelectionMerge.append(
                selected.map { it.toString() }, picked.map { it.toString() })
            if (result.added == 0) {
                selectionNotice = "追加的 ${result.skippedDuplicates} 张与已选重复，未做任何改动。"
                refreshComposeUi()
                return
            }
            val hadResult = lastResult != null || canSaveResult ||
                (::panoVm.isInitialized && panoVm.state.value?.canSave == true) ||
                (::tlVm.isInitialized && tlVm.state.value?.canSave == true)
            val hadPaint = maskPaint.file != null
            selected.clear()
            result.merged.forEach { uriText -> byString[uriText]?.let { addUri(it) } }
            warnIfCameraRaw()
            onSelectionChanged(buildString {
                append("已追加 ${result.added} 张")
                if (filteredOut > 0) append("，格式筛选筛掉 $filteredOut 张")
                if (result.skippedDuplicates > 0) append("，重复 ${result.skippedDuplicates} 张已跳过")
                append("。")
                if (hadPaint && !isPanoMode()) append("手动涂抹已保留；若基准帧变化请在参数页复核蒙版。")
                if (hadResult) append("上一趟结果已失效，不能再保存。")
                if (isTimelapseMode() && selected.size > TimelapseRules.MAX_FRAMES) {
                    append("注意：延时上限 ${TimelapseRules.MAX_FRAMES} 张，当前 ${selected.size} 张，超出部分处理时将明确报错，请删减。")
                }
                if (isPanoMode()) PanoRules.overLimitNotice(selected.size)?.let { append(it) }
            }, clearPaint = false)
            CrashLog.mark("追加选图返回：新增 ${result.added}，共 ${selected.size} 张")
            return
        }
        // 整组替换 (界面已弹窗明示涂抹清除/结果失效后才走到这里; 取消选图不清除任何东西)
        val hadResult = lastResult != null || canSaveResult ||
                (::panoVm.isInitialized && panoVm.state.value?.canSave == true) ||
                (::tlVm.isInitialized && tlVm.state.value?.canSave == true)
        val hadPaint = maskPaint.file != null
        selected.clear()
        picked.forEach { addUri(it) }
        warnIfCameraRaw()
        onSelectionChanged(buildString {
            append("已重新选择 ${selected.size} 张。")
            if (filteredOut > 0) append("格式筛选筛掉 $filteredOut 张。")
            if (hadPaint) append("底图已变，手动涂抹已清除。")
            if (hadResult) append("上一趟结果已失效，不能再保存。")
        }, clearPaint = true)
        CrashLog.mark("选图返回：${selected.size} 张")
    }

    /** 单删一张: 涂抹保留并明示, 旧结果失效并明示; 删基准帧时自动改选下一最早。 */
    private fun removePhotoAt(index: Int) {
        if (paramsLocked()) {
            Toast.makeText(this, "运行中选图已锁定，本趟结束后可调整", Toast.LENGTH_SHORT).show()
            return
        }
        if (index !in selected.indices) return
        val name = photoNamesCache.getOrElse(index) { "第 ${index + 1} 张" }
        val wasReference = index == referenceIndex
        val hadResult = lastResult != null || canSaveResult ||
                (::panoVm.isInitialized && panoVm.state.value?.canSave == true) ||
                (::tlVm.isInitialized && tlVm.state.value?.canSave == true)
        val hadPaint = maskPaint.file != null
        selected.removeAt(index)
        onSelectionChanged(buildString {
            append("已删除「$name」，剩 ${selected.size} 张。")
            if (!isPanoMode() && !isTimelapseMode() && wasReference && selected.isNotEmpty()) append("删的是基准帧，将自动改选拍摄次早的一张。")
            if (!isPanoMode() && hadPaint && selected.isNotEmpty()) append("手动涂抹已保留；基准帧变化时请在参数页复核蒙版。")
            if (hadPaint && selected.isEmpty()) append("照片已删完，手动涂抹已清除。")
            if (hadResult) append("上一趟结果已失效，不能再保存。")
        }, clearPaint = selected.isEmpty())
    }

    /** 清空选图 (界面已弹窗明示): 涂抹清除, 旧结果失效。 */
    private fun clearPhotos() {
        if (paramsLocked()) {
            Toast.makeText(this, "运行中选图已锁定，本趟结束后可调整", Toast.LENGTH_SHORT).show()
            return
        }
        if (selected.isEmpty()) return
        val hadResult = lastResult != null || canSaveResult ||
                (::panoVm.isInitialized && panoVm.state.value?.canSave == true) ||
                (::tlVm.isInitialized && tlVm.state.value?.canSave == true)
        val hadPaint = maskPaint.file != null
        selected.clear()
        onSelectionChanged(
            "已清空选图。" + (if (hadPaint) "手动涂抹已清除。" else "") +
                if (hadResult) "上一趟结果已失效，不能再保存。" else "",
            clearPaint = true)
    }

    /**
     * 选图集合变更后的统一收尾: 旧结果失效 (防旧产物误存, REPORT §14)、
     * 蒙版预览/semantic 作废重估、体检重算。涂抹按 clearPaint 明示清/留,
     * 不再静默。notice 直接显示在选图页。
     */
    private fun onSelectionChanged(notice: String, clearPaint: Boolean) {
        if (clearPaint) maskPaint.clear()
        // 旧全景/延时结果与堆栈结果同口径失效, 防选图变更后误存旧产物
        if (::panoVm.isInitialized) panoVm.clearResultIfIdle()
        if (::tlVm.isInitialized) tlVm.clearResultIfIdle()
        val lr = lastResult
        if (lr != null) {
            lr.deleteTempFiles()
            lastResult = null
        }
        canSaveResult = false
        canShareRun = false
        if (::stackVm.isInitialized) stackVm.clearResult()
        resultBitmap = null
        resultBeforeBitmap = null
        resultBeforeNote = ""
        resultBeforeRunId = ""
        lastSummary = ""
        // 选图已变: 筛片名单的引擎帧序失效, 一并清掉防误排新组帧
        screenExcludeSelection = emptyList()
        screenUndoSelection = emptyList()
        screenNotice = ""
        currentStatusText = ""
        currentShareStatus = ""
        val mbPrev = maskBaseBitmap
        if (mbPrev != null) {
            mbPrev.recycle()
            maskBaseBitmap = null
        }
        lastSemanticBase = null
        lastSemanticFile = null
        lastSemanticW = 0
        lastSemanticH = 0
        maskModelFile = null
        preflightToken++
        preflightChips = emptyList()
        photoNamesCache = emptyList()
        referenceIndex = -1
        selectionNotice = notice
        composeUiState.value = composeUiState.value.copy(
            maskPreviewBitmap = null,
            tiffPreviewBitmap = null,
            tiffDomainNote = "",
            maskInfoText = if (selected.isEmpty()) "选择照片后生成天空蒙版预览" else "正在估计天空范围…"
        )
        updateTiffPreview()
        updateCount()
        updatePreflight()
        updateModeVisibility()
    }

    // ---------- 体检 (阶段 1 第一步: 只读, 不影响处理) ----------

    private var preflightToken = 0

    private fun querySizeBytes(uri: Uri): Long {
        try {
            val cur = contentResolver.query(
                uri, arrayOf(android.provider.OpenableColumns.SIZE), null, null, null
            )
            if (cur != null) {
                try {
                    if (cur.moveToFirst()) {
                        val i = cur.getColumnIndex(android.provider.OpenableColumns.SIZE)
                        if (i >= 0 && !cur.isNull(i)) return cur.getLong(i)
                    }
                } finally {
                    cur.close()
                }
            }
        } catch (ignored: Throwable) {
        }
        return -1L
    }

    /** 图片尺寸 (只读文件头); RAW/DNG 系统读不到时返回 null, 芯片明示待引擎读取。 */
    private fun queryDimensions(uri: Uri): Pair<Int, Int>? {
        return try {
            val opts = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            contentResolver.openInputStream(uri)?.use { BitmapFactory.decodeStream(it, null, opts) }
            if (opts.outWidth <= 0 || opts.outHeight <= 0) return null
            // EXIF 方向 90/270 时宽高互换, 横竖混组芯片才判得准
            val orientation = try {
                contentResolver.openInputStream(uri)?.use {
                    android.media.ExifInterface(it).getAttributeInt(
                        android.media.ExifInterface.TAG_ORIENTATION,
                        android.media.ExifInterface.ORIENTATION_NORMAL)
                } ?: android.media.ExifInterface.ORIENTATION_NORMAL
            } catch (_: Throwable) {
                android.media.ExifInterface.ORIENTATION_NORMAL
            }
            if (orientation == android.media.ExifInterface.ORIENTATION_ROTATE_90 ||
                orientation == android.media.ExifInterface.ORIENTATION_ROTATE_270 ||
                orientation == android.media.ExifInterface.ORIENTATION_TRANSPOSE ||
                orientation == android.media.ExifInterface.ORIENTATION_TRANSVERSE)
                opts.outHeight to opts.outWidth
            else opts.outWidth to opts.outHeight
        } catch (_: Throwable) {
            null
        }
    }

    /**
     * 选图体检 (后台): 文件名、基准帧 (拍摄最早)、体积/缓存/耗时粗估、尺寸混组、拍摄间隔。
     * 结果以芯片列表投影到选图页, 警告芯片异色, 不再拼一段文本。
     */
    private fun updatePreflight() {
        if (selected.isEmpty()) return
        val snap = ArrayList(selected)
        val token = ++preflightToken
        Thread(Runnable {
            try {
                val names = snap.mapIndexed { i, u -> queryDisplayName(u) ?: "第 ${i + 1} 张" }
                var total = 0L
                var known = 0
                val dims = ArrayList<Pair<Int, Int>>()
                val times = LongArray(snap.size) { -1L }
                for ((i, u) in snap.withIndex()) {
                    val sz = querySizeBytes(u)
                    if (sz > 0) { total += sz; known++ }
                    queryDimensions(u)?.let { dims.add(it) }
                    times[i] = FrameIo.captureTimeOf(contentResolver, u)
                }
                // 基准帧与引擎 sortByCaptureTime 同口径: 有时间取最早, 全无时间取第一张。
                var ref = 0
                var best = Long.MAX_VALUE
                for ((i, t) in times.withIndex()) {
                    if (t > 0 && t < best) { best = t; ref = i }
                }
                val n = snap.size
                var stats = PreflightStats(count = n, dimensions = dims)
                if (known > 0) {
                    val avg = total.toDouble() / known
                    val estTotal = (avg * n).toLong()
                    // 参考: 66 张 × 约 9.1 MB 的 RAW (3072×4096), 处理临时约 600 MB, 约 5 秒/帧
                    val scale = (avg / 9.1e6).coerceIn(0.3, 8.0)
                    // 大批量: argb 解码缓存随张数线性增长, 固定 600MB
                    // 口径会严重低估; 已知尺寸时取两者较大者。
                    val estTemp = maxOf((6.0e8 * scale).toLong(),
                        SelectionSpaceEstimate.estimateBytes(dims, n, 3000))
                    stats = stats.copy(
                        totalBytes = estTotal, knownSizeCount = known,
                        needBytes = estTotal + estTemp, freeBytes = cacheDir.freeSpace,
                        estMinutes = 5.0 * n * scale / 60.0
                    )
                }
                val ts = times.filter { it > 0 }.sorted()
                if (ts.size >= 3) {
                    val gaps = (1 until ts.size).map { (ts[it] - ts[it - 1]) / 1000.0 }
                    val med = gaps.sorted()[gaps.size / 2]
                    stats = stats.copy(
                        spanMinutes = (ts[ts.size - 1] - ts[0]) / 60000.0,
                        medianGapSeconds = med,
                        badGapCount = if (med > 0.0) gaps.count { it > med * 1.5 + 2.0 } else 0,
                        missingTimeCount = n - ts.size
                    )
                }
                val chips = PreflightChips.build(
                    stats, panorama = isPanoMode(), timelapse = isTimelapseMode())
                runOnUiThread {
                    if (token == preflightToken && selected.isNotEmpty()) {
                        preflightChips = chips
                        photoNamesCache = names
                        referenceIndex = ref
                        refreshComposeUi()
                    }
                }
            } catch (ignored: Throwable) {
            }
        }).start()
    }

    private fun addCalibUri(target: ArrayList<Uri>, uri: Uri) {
        try {
            contentResolver.takePersistableUriPermission(uri, Intent.FLAG_GRANT_READ_URI_PERMISSION)
        } catch (ignored: Exception) {
        }
        target.add(uri)
    }

    private fun queryDisplayName(uri: Uri): String? = try {
        contentResolver.query(uri, arrayOf(android.provider.OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
            if (c.moveToFirst()) c.getString(0) else null
        }
    } catch (_: Throwable) {
        null
    }

    /** 相机原生 RAW (CR3/NEF/ARW…) 直读线性管线: 选图后提示口径, 不阻止继续。 */
    private fun warnIfCameraRaw() {
        val bad = selected.mapNotNull { queryDisplayName(it) }.filter { RawFormatHint.isCameraRawNotDng(it) }
        if (bad.isNotEmpty()) {
            Toast.makeText(this, RawFormatHint.message(bad), Toast.LENGTH_LONG).show()
            CrashLog.mark("选图含相机 RAW（直读）：${bad.size} 张")
        }
    }

    /**
     * 底图预览: 系统解码器优先; DNG / 相机 RAW 系统解不了时复制到缓存,
     * 由引擎直读渲染 (render_preview)。失败返回 null。
     */
    private fun decodeBaseBitmap(uri: Uri, maxDim: Int): android.graphics.Bitmap? {
        FrameIo.decodeUpright(contentResolver, uri, maxDim)?.let { return it }
        return try {
            val dir = File(cacheDir, "starfield-v3")
            if (!dir.exists()) dir.mkdirs()
            val src = File(dir, "base-preview.src")
            val input = contentResolver.openInputStream(uri) ?: return null
            input.use { inp -> src.outputStream().use { out -> inp.copyTo(out) } }
            val outFile = File(dir, "base-preview.argb")
            val (w, h) = NativeEngine.renderPreview(dir, src, maxDim, outFile)
            FrameIo.bitmapFromArgbFile(outFile, w, h)
        } catch (t: Throwable) {
            CrashLog.mark("底图引擎渲染失败：$t")
            null
        }
    }

    private fun addUri(uri: Uri) {
        try {
            contentResolver.takePersistableUriPermission(
                uri, Intent.FLAG_GRANT_READ_URI_PERMISSION
            )
        } catch (ignored: Exception) {
        }
        selected.add(uri)
    }

    private fun updateCount() {
        if (selected.isEmpty()) {
            preflightChips = emptyList()
            photoNamesCache = emptyList()
            referenceIndex = -1
        }
        refreshComposeUi()
    }

    // ---------- TIFF 口径预览 ----------

    /** 已选是否整组 TIFF (扩展名/MIME, 与 StackViewModel 分发口径一致)。 */
    private fun isTiffGroupSelected(): Boolean {
        if (selected.isEmpty()) return false
        return selected.all { uri ->
            val ext = queryDisplayName(uri)?.substringAfterLast('.', "")?.lowercase() ?: ""
            val mime = contentResolver.getType(uri)?.lowercase() ?: ""
            ext == "tif" || ext == "tiff" || mime == "image/tiff" || mime == "image/x-tiff"
        }
    }

    /**
     * 生成 TIFF 口径预览: 首帧按当前口径经引擎解码显示。
     * 非 TIFF 组直接清空; 失败明示原因不假装有预览。
     */
    private fun updateTiffPreview() {
        val token = ++tiffPreviewToken
        if (!isTiffGroupSelected()) {
            composeUiState.value = composeUiState.value.copy(
                tiffPreviewBitmap = null, tiffDomainNote = "")
            return
        }
        val uri = selected[0]
        val domain = (parameterState.choices["tiff_domain"] ?: 0).coerceIn(0, 2)
        composeUiState.value = composeUiState.value.copy(
            tiffDomainNote = "正在按口径生成预览…")
        Thread(null, Runnable {
            val pfds = ArrayList<android.os.ParcelFileDescriptor>()
            try {
                val workDir = File(cacheDir, "starfield-v3")
                if (!workDir.exists()) workDir.mkdirs()
                val src = FrameIo.openFrameForNative(
                    contentResolver, uri, File(workDir, "tiff-preview.src"), pfds)
                val outFile = File(workDir, "tiff-preview.argb")
                val (w, h, note) = NativeEngine.renderTiffPreview(
                    workDir, src, PREVIEW_DIM, outFile, domain)
                val bmp = FrameIo.previewFromArgbFile(outFile, w, h, PREVIEW_DIM)
                ui.post {
                    if (token != tiffPreviewToken) {
                        bmp.recycle()
                        return@post
                    }
                    composeUiState.value = composeUiState.value.copy(
                        tiffPreviewBitmap = bmp,
                        tiffDomainNote = "判定：$note（预览亮度随口径切换变化）")
                    refreshComposeUi()
                }
            } catch (t: Throwable) {
                CrashLog.mark("TIFF 口径预览失败: $t")
                ui.post {
                    if (token != tiffPreviewToken) return@post
                    composeUiState.value = composeUiState.value.copy(
                        tiffPreviewBitmap = null,
                        tiffDomainNote = "TIFF 预览生成失败：${t.message}（堆栈时引擎仍会按口径处理并在 diag 明示）")
                    refreshComposeUi()
                }
            } finally {
                for (pfd in pfds) try { pfd.close() } catch (_: Throwable) {}
            }
        }, "tiff-preview", 32L * 1024 * 1024).start()
    }

    // ---------- 蒙版预览 ----------

    private fun ensureMaskPreview() {
        if (selected.isEmpty() || maskModelFile != null || maskBusy) return
        maskBusy = true
        composeUiState.value = composeUiState.value.copy(maskInfoText = "正在估计天空范围…")
        val selSnap = ArrayList(selected)
        // v3.0.3: 大栈线程 (32MB) 跑原生调用, 规避小栈溢出段错误
        Thread(null, Runnable {
            CrashLog.mark("蒙版预览：开始（排序/解码底图）")
            try {
                // 与正式处理同一口径: 按拍摄时间排序后的第一张 (最早) 作底图
                // V6.2: 排序 helper 已迁 FrameIo（页面侧原实现已删除）
                val baseUri = FrameIo.sortByCaptureTime(contentResolver, selSnap, null)[0]
                val b = decodeBaseBitmap(baseUri, PREVIEW_DIM)
                    ?: throw IOException("无法读取底图")
                val w = b.width
                val h = b.height
                val px = IntArray(w * h)
                b.getPixels(px, 0, w, 0, 0, w, h)
                // v3.0: 星点检测 + 天空估计在 Rust 引擎中完成 (灰度走临时文件)
                val workDir = File(cacheDir, "starfield-v3")
                // v3.0.6-diag2: 预览可能先于任何堆栈发生, 工作目录尚不存在;
                // 不建目录直接写 mask-gray.f32 会 ENOENT (真机已复现)
                if (!workDir.exists()) workDir.mkdirs()
                val grayFile = File(workDir, "mask-gray.f32")
                MaskFiles.writeGray(grayFile, px)
                val modelFile = File(workDir, "mask-model.bin")
                CrashLog.mark("蒙版预览：调用 native maskModel 前")
                val kv = NativeEngine.maskModel(workDir, grayFile, w, h, modelFile)
                CrashLog.mark("蒙版预览：maskModel 返回")
                val allSky = "1" == kv["all_sky"]
                val medHorizon =
                    java.lang.Float.parseFloat(kv["median_horizon"] ?: "0")
                ui.post {
                    maskBusy = false
                    val mb = maskBaseBitmap
                    if (mb != null && mb !== b) mb.recycle()
                    maskBaseBitmap = b
                    maskModelFile = modelFile
                    val info = if (allSky)
                        "未检测到地平线：将按纯天空处理（全图对齐堆栈）。"
                    else String.format(Locale.US,
                        "已估计地平线：约在画面高度 %.0f%% 处（处理时按全分辨率重新估计，此为预览）。",
                        100.0 * medHorizon / h)
                    composeUiState.value = composeUiState.value.copy(maskInfoText = info)
                    renderMaskPreview()
                    refreshComposeUi()
                }
            } catch (t: Throwable) {

                CrashLog.mark("蒙版预览：失败 $t")
                ui.post {
                    maskBusy = false
                    composeUiState.value = composeUiState.value.copy(
                        maskInfoText = "蒙版估计失败：" + t.message + "（处理时将重新估计）")
                    refreshComposeUi()
                }
            }
        }, "mask-preview", 32L * 1024 * 1024).start()
    }

    // R55: 端侧 skyseg-ncnn 语义分割器与单帧缓存（拖滑块时直接复用，不重复推理）
    private val skySemanticSegmenter by lazy { NcnnSkySemanticSegmenter(applicationContext, useVulkan = false) }
    private var lastSemanticBase: Bitmap? = null
    private var lastSemanticFile: File? = null
    private var lastSemanticW: Int = 0
    private var lastSemanticH: Int = 0

    /**
     * v68.22: 生成/复用 AI semantic 先验缓存。预览页与堆栈入口共用:
     * 不进蒙版页直接堆栈时, startStacking 也会调用本函数生成, AI 不再
     * 依赖预览页。失败/未加载时清空缓存, 调用方回退 DP 山脊线。
     * 须在后台线程调用 (推理 + 写文件)。
     */
    private fun ensureSemanticPrior(base: Bitmap): Boolean {
        if (lastSemanticBase === base && lastSemanticFile != null &&
            lastSemanticW > 0 && lastSemanticH > 0) return true
        val workDir = File(cacheDir, "starfield-v3")
        if (!workDir.exists()) workDir.mkdirs()
        val semFile = File(workDir, "mask-semantic.f32")
        lastSemanticBase = base
        lastSemanticFile = null
        lastSemanticW = 0
        lastSemanticH = 0
        return try {
            CrashLog.mark("AI 语义分割调用前")
            val prior = skySemanticSegmenter.segmentSky(base)
            if (prior != null) {
                prior.writeLittleEndianTo(semFile)
                lastSemanticFile = semFile
                lastSemanticW = prior.width
                lastSemanticH = prior.height
                CrashLog.mark("AI 语义分割完成 ${prior.width}x${prior.height}")
                true
            } else {
                CrashLog.mark("AI 未启用，使用 DP 山脊线")
                false
            }
        } catch (e: Throwable) {
            CrashLog.mark("AI 推理异常，回退 DP: $e")
            false
        }
    }

    /** 把蒙版以蓝色半透明染色叠加到底图预览上。 */
    private fun renderMaskPreview() {
        val base = maskBaseBitmap ?: return
        val model = maskModelFile ?: return
        val w = base.width
        val h = base.height
        val offsetPx = Math.round(horizonOffsetFrac() * h)
        val px = IntArray(w * h)
        base.getPixels(px, 0, w, 0, 0, w, h)
        var aiActive = false
        // v3.0 + R55: DP 山脊线 + 可选 AI 语义分割 (skyseg-ncnn) + Guided Filter 在 Rust 中完成融合
        val mask: FloatArray = try {
            val workDir = File(cacheDir, "starfield-v3")
            if (!workDir.exists()) workDir.mkdirs()
            val argbFile = File(workDir, "mask-base.argb")
            FrameIo.writeArgbFile(argbFile, px)
            ensureSemanticPrior(base)
            aiActive = lastSemanticFile != null && lastSemanticW > 0 && lastSemanticH > 0
            val maskFile = File(workDir, "mask-preview.f32")
            CrashLog.mark("蒙版渲染：调用 native maskRender 前 (ai=$aiActive)")
            val renderKv = NativeEngine.maskRender(
                workDir, model, argbFile, w, h, offsetPx, maskFile,
                maskPaint.file, maskPaint.width, maskPaint.height,
                maskPaint.format, maskPaint.weight,
                lastSemanticFile, lastSemanticW, lastSemanticH, SEMANTIC_WEIGHT
            )
            if (renderKv["mask_paint_ignored"] == "1") {
                paintIgnoredNote = "（涂抹方向与画面不一致，已忽略）"
            } else {
                paintIgnoredNote = ""
            }
            CrashLog.mark("蒙版渲染：maskRender 返回")
            MaskFiles.readFloats(maskFile, w * h)
        } catch (e: Exception) {
            CrashLog.mark("蒙版渲染：失败 $e")
            return
        }
        for (j in px.indices) {
            val mk = mask[j] * 0.45f
            if (mk <= 0) continue
            val p = px[j]
            val r = Math.round(((p shr 16) and 0xFF) * (1 - mk) + 70 * mk)
            val g = Math.round(((p shr 8) and 0xFF) * (1 - mk) + 140 * mk)
            val b = Math.round((p and 0xFF) * (1 - mk) + 255 * mk)
            px[j] = 0xFF000000.toInt() or (r shl 16) or (g shl 8) or b
        }
        val out = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
        out.setPixels(px, 0, w, 0, 0, w, h)
        val statusTag = (if (aiActive) "AI+DP 混合识别已启用" else "DP 山脊识别（AI 未加载）") +
            paintIgnoredNote
        composeUiState.value = composeUiState.value.copy(
            maskPreviewBitmap = out,
            maskInfoText = statusTag
        )
    }

    // ---------- 堆栈 ----------

    /**
     * 筛片流星帧免疫名单: reason=protected 的帧 + 本趟保留的非飞行器
     * 轨迹所在帧 (Trail.frame 为引擎帧序, 与 frame_score idx 同口径)。
     */
    private fun screenProtectIdx(): List<Int> {
        val res = lastResult ?: return emptyList()
        val trailFrames = res.trails.filter { !it.craft && it.frame >= 0 }.map { it.frame }
        return ScreenLogic.protectedList(res.screenFrames, trailFrames)
    }

    /** 结果页一键排除: 只排入下一趟 (screen_exclude + screen_apply), 本趟成片不变。 */
    private fun applyScreenExclude(idxList: List<Int>) {
        if (paramsLocked()) return
        val normalized = ScreenLogic.normalizedExcludeList(idxList, screenProtectIdx())
        if (normalized.isEmpty()) {
            screenNotice = "没有可一键排除的帧（参考帧/受保护帧不排除）。"
            refreshComposeUi()
            return
        }
        screenExcludeSelection = normalized
        screenUndoSelection = emptyList()
        screenNotice = "已排入一键排除 ${normalized.size} 张，下趟堆栈生效（本趟成片不变）。"
        CrashLog.mark("筛片一键排除排入: ${normalized.joinToString(",")}")
        refreshComposeUi()
    }

    /** 撤销一键排除: 清排除名单, 下趟以 screen_undo 下发恢复名单内帧。 */
    private fun undoScreenExclude() {
        if (paramsLocked()) return
        if (screenExcludeSelection.isEmpty()) return
        screenUndoSelection = ScreenLogic.undoList(screenExcludeSelection)
        screenExcludeSelection = emptyList()
        screenNotice = "已撤销一键排除 ${screenUndoSelection.size} 张，下趟恢复这些帧参与堆栈。"
        CrashLog.mark("筛片撤销排入: ${screenUndoSelection.joinToString(",")}")
        refreshComposeUi()
    }

    /** V6.1: 把 ViewModel 中的成功产物绑到当前页面（正常完成与旋转恢复共用）。 */
    private fun bindResultUi() {
        val rd = stackVm.resultData ?: return
        // 旧产物文件只在被新结果顶替时清；旋转恢复时两边是同一 Result 引用
        val lr = lastResult
        if (lr != null && lr !== rd.encoded) lr.deleteTempFiles()
        resultBitmap = rd.preview
        resultFormat = rd.format
        lastResult = rd.encoded
        lastSummary = if (rd.skipNote.isBlank()) rd.summary else rd.summary + "\n\n" + rd.skipNote
        lastRunId = rd.runId
        lastSelfCheckSection = rd.selfCheckSection
        canSaveResult = true
        canShareRun = true
        currentShareStatus = ""
        currentStatusText = composeDisplay(null)
        // v70 第③期: 完成不再自动弹 diag 全文盖成片, 改结果页诊断卡点开/导出。
        loadResultBefore(rd)
        refreshComposeUi()
    }

    /**
     * 结果页单张对比图: 基准帧 (拍摄最早一张, 与引擎口径一致) 解码到与
     * 成片预览同上限, 后台加载; 失败/无原图时明示原因, 不假装可对比。
     */
    private fun loadResultBefore(rd: StackViewModel.ResultData) {
        if (resultBeforeRunId == rd.runId && resultBeforeBitmap != null) return
        resultBeforeRunId = rd.runId
        resultBeforeBitmap = null
        val uris = rd.sourceUris.map { Uri.parse(it) }
            .ifEmpty { ArrayList(selected) }
        if (uris.isEmpty()) {
            resultBeforeNote = "单张对比不可用：本趟原图未保留（旋转/重启后恢复的成片）。"
            return
        }
        resultBeforeNote = "单张对比图加载中…"
        Thread({
            val before: Bitmap? = try {
                decodeBaseBitmap(
                    FrameIo.sortByCaptureTime(contentResolver, uris, null)[0], 2048)
            } catch (t: Throwable) {
                CrashLog.mark("结果页单张对比图读取失败 $t")
                null
            }
            runOnUiThread {
                if (resultBeforeRunId == rd.runId) {
                    resultBeforeBitmap = before
                    resultBeforeNote = if (before == null)
                        "单张对比不可用：基准帧原图读取失败（权限或文件已移动）。"
                    else ""
                    refreshComposeUi()
                }
            }
        }, "starfield-result-before").start()
    }

    /**
     * 历史重跑: 恢复该趟原照片与模式, 跳参数步由用户确认后开始。
     * 参数用当前设置 (历史未存参数快照), 明示不假装恢复当趟参数。
     * 返回是否成功载入 (界面据此跳步)。
     */
    private fun rerunFromHistory(runId: String): Boolean {
        if (paramsLocked()) {
            Toast.makeText(this, "处理中不能重跑，等本趟结束", Toast.LENGTH_SHORT).show()
            return false
        }
        val entry = stackVm.historyEntries.firstOrNull { it.runId == runId }
        if (entry == null || entry.sourceUris.isEmpty()) {
            Toast.makeText(this, "旧记录未保存原照片，不能重跑", Toast.LENGTH_LONG).show()
            return false
        }
        val uris = entry.sourceUris.map { Uri.parse(it) }
        // 先验可读性: 任一原图打不开就明示, 不载入半组照片
        val unreadable = uris.count { uri ->
            try {
                contentResolver.openInputStream(uri)?.use { it.read() >= 0 } != true
            } catch (_: Throwable) {
                true
            }
        }
        if (unreadable > 0) {
            Toast.makeText(this,
                "有 $unreadable 张原图已不可读（被移动/删除或权限失效），未载入重跑",
                Toast.LENGTH_LONG).show()
            return false
        }
        if (entry.workflowId >= 0) {
            val mode = PhotographyMode.fromWorkflowId(entry.workflowId)
            var options = parameterState.options
            if (mode == PhotographyMode.SKY) {
                options = options + ("tone_deepsky" to entry.toneDeepsky)
            }
            if (mode == PhotographyMode.METEOR) options = options + ("meteor" to true)
            parameterState = parameterState.copy(mode = mode.workflowId, options = options)
                .sanitized()
            persistParameters()
        }
        selected.clear()
        selected.addAll(uris)
        onSelectionChanged(
            if (entry.workflowId == PhotographyMode.PANORAMA.workflowId)
                "已载入历史全景原图 ${uris.size} 张，确认后开始拼接。"
            else if (entry.workflowId == PhotographyMode.TIMELAPSE.workflowId)
                "已载入历史延时原图 ${uris.size} 张；延时参数为当前设置（历史未存参数快照），确认后开始合成。"
            else
                "已载入历史原图 ${uris.size} 张与当趟模式；参数为当前设置（历史未存参数快照），确认后开始。",
            clearPaint = true
        )
        updateCount()
        updatePreflight()
        updateModeVisibility()
        refreshComposeUi()
        return true
    }

    /** 历史卡片投影: 缩略图走缓存解码, 旧记录明示占位。 */
    private fun historyCards(): List<HistoryCardUi> {
        if (!::stackVm.isInitialized) return emptyList()
        val formatter = SimpleDateFormat("MM-dd HH:mm", java.util.Locale.getDefault())
        return stackVm.historyEntries.map { entry ->
            val thumb = if (historyThumbCache.containsKey(entry.runId)) {
                historyThumbCache[entry.runId]
            } else {
                val file = stackVm.historyThumbFile(entry)
                val decoded = file?.let {
                    try { BitmapFactory.decodeFile(it.absolutePath) } catch (_: Throwable) { null }
                }
                historyThumbCache[entry.runId] = decoded
                decoded
            }
            HistoryCardUi(
                runId = entry.runId,
                timeText = formatter.format(Date(entry.timestamp)),
                modeTitle = HistoryCardFacts.modeTitle(
                    entry.workflowId, entry.toneDeepsky, entry.summary),
                countText = HistoryCardFacts.countText(entry.summary),
                detailText = HistoryCardFacts.detailText(entry.summary),
                workflowId = entry.workflowId,
                thumb = thumb,
                thumbNote = when {
                    thumb != null -> ""
                    entry.thumbFileName.isBlank() -> "无缩略图（旧记录）"
                    else -> "缩略图已丢失"
                },
                canRerun = entry.sourceUris.isNotEmpty(),
                isCurrentResult = (entry.runId == lastRunId && canSaveResult) ||
                    (::panoVm.isInitialized && entry.runId.isNotEmpty() &&
                        entry.runId == panoVm.state.value?.runId &&
                        panoVm.state.value?.canSave == true) ||
                    (::tlVm.isInitialized && entry.runId.isNotEmpty() &&
                        entry.runId == tlVm.state.value?.runId &&
                        tlVm.state.value?.canSave == true),
                summary = entry.summary
            )
        }
    }

    /**
     * 底栏主按钮: 运行中为取消 (堆栈/拼接/准备段放弃启动按当前任务路由),
     * 空闲时按模式开始堆栈或开始拼接 (全景 workflowId=4 不走堆栈管线)。
     */
    private fun onStackButtonClick() {
        if (editingTrails) return
        when {
            tlVm.isBusy -> { CrashLog.mark("用户点了“取消延时合成”"); tlVm.cancel() }
            panoVm.isBusy -> { CrashLog.mark("用户点了“取消拼接”"); panoVm.cancel() }
            stackStartPending -> requestCancelStackStart()
            stackVm.isBusy -> { CrashLog.mark("用户点了“取消堆栈”"); stackVm.requestCancel() }
            isPanoMode() -> startPano()
            isTimelapseMode() -> startTimelapse()
            else -> startStacking()
        }
        refreshComposeUi()
    }

    /** 开始延时合成: 用向导已选序列, 张数/抽帧门槛明示拦截。 */
    private fun startTimelapse() {
        if (tlVm.isBusy) {
            Toast.makeText(this, "延时合成正在进行，请等它结束或先取消", Toast.LENGTH_SHORT).show()
            return
        }
        if (stackVm.isBusy || stackStartPending || panoVm.isBusy) {
            Toast.makeText(this, "其它任务正在进行，请等它结束", Toast.LENGTH_SHORT).show()
            return
        }
        val params = TimelapseRules.paramsFrom(parameterState)
        TimelapseRules.clampedChoices(parameterState).takeIf { it.isNotEmpty() }?.let {
            CrashLog.mark("延时档位钳制明示：" + it.joinToString(" "))
        }
        val decision = ModeStartRules.decision(
            StackModeEntry.TIMELAPSE, selected.size, params)
        CrashLog.mark(decision.diagLine(selected.size))
        if (decision.message != null) {
            Toast.makeText(this, decision.message, Toast.LENGTH_LONG).show()
            return
        }
        // 延时合成已复用堆栈保活前台服务, 进度通知同样需要通知权限
        // (API 33+); 不授予也不阻塞合成, 只是通知栏不显示 (与全景同口径)。
        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) !=
                PackageManager.PERMISSION_GRANTED
        ) {
            try {
                requestPermissions(
                    arrayOf(android.Manifest.permission.POST_NOTIFICATIONS),
                    REQ_PERM_NOTIF
                )
            } catch (ignored: Throwable) {
            }
        }
        CrashLog.mark(
            "点开始延时合成：${selected.size} 张 fps=${params.fps} " +
                "res=${params.resTier} stride=${params.stride} " +
                "align=${params.align} ground=${params.groundFreeze} " +
                "deflicker=${params.deflicker}")
        tlVm.start(
            ArrayList(selected), params, horizonOffsetFrac(),
            maskPaint.file, maskPaint.width, maskPaint.height,
            maskPaint.format, maskPaint.weight
        )
    }

    /** 开始全景拼接: 用向导已选照片 (不再重选), 张数门槛明示拦截。 */
    private fun startPano() {
        if (panoVm.isBusy) {
            Toast.makeText(this, "全景拼接正在进行，请等它结束或先取消", Toast.LENGTH_SHORT).show()
            return
        }
        if (stackVm.isBusy || stackStartPending || tlVm.isBusy) {
            Toast.makeText(this, "堆栈正在进行，请等它结束", Toast.LENGTH_SHORT).show()
            return
        }
        val decision = ModeStartRules.decision(
            StackModeEntry.PANORAMA, selected.size)
        CrashLog.mark(decision.diagLine(selected.size))
        if (decision.message != null) {
            Toast.makeText(this, decision.message, Toast.LENGTH_LONG).show()
            return
        }
        CrashLog.mark("点开始拼接：${selected.size} 张")
        // 全景已复用堆栈保活前台服务, 进度通知同样需要通知权限 (API 33+);
        // 不授予也不阻塞拼接, 只是通知栏不显示进度 (与堆栈同口径)。
        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) !=
                PackageManager.PERMISSION_GRANTED
        ) {
            try {
                requestPermissions(
                    arrayOf(android.Manifest.permission.POST_NOTIFICATIONS),
                    REQ_PERM_NOTIF
                )
            } catch (ignored: Throwable) {
            }
        }
        panoVm.start(ArrayList(selected))
    }

    /** StackViewModel 状态 -> Compose 页面状态（主线程回调）。 */
    private fun applyStackState(s: StackViewModel.TaskState) {
        when (s.phase) {
            StackViewModel.Phase.RUNNING -> {
                canSaveResult = false
                canShareRun = false
                currentShareStatus = ""
                currentStatusText = s.progressText
            }
            StackViewModel.Phase.CANCELLING -> currentStatusText = s.progressText
            StackViewModel.Phase.SUCCEEDED -> {
                currentStatusText = s.message
                bindResultUi()
            }
            StackViewModel.Phase.FAILED -> {
                currentStatusText = "处理失败：" + s.message
                val lr = lastResult
                if (lr != null) { lr.deleteTempFiles(); lastResult = null }
                canSaveResult = false
                canShareRun = false
                currentShareStatus = ""
                if (stackVm.markFailureShown(s.taskId)) {
                    Toast.makeText(this, "处理失败：" + s.message, Toast.LENGTH_LONG).show()
                    maybeShowDiag()
                }
            }
            StackViewModel.Phase.CANCELLED -> {
                currentStatusText = s.progressText
                val lr = lastResult
                if (lr != null) { lr.deleteTempFiles(); lastResult = null }
                canSaveResult = false
                canShareRun = false
                currentShareStatus = ""
            }
            StackViewModel.Phase.IDLE -> Unit
        }
        refreshComposeUi()
    }

    private fun startStacking() {
        if (isPanoMode()) { startPano(); return } // 防线: 全景永不走堆栈管线
        if (isTimelapseMode()) { startTimelapse(); return } // 防线: 延时永不走堆栈管线
        if (stackVm.isBusy || stackStartPending) {
            Toast.makeText(this, "堆栈正在进行，请等它结束或先取消", Toast.LENGTH_SHORT).show()
            return
        }
        if (panoVm.isBusy || tlVm.isBusy) {
            Toast.makeText(this, "全景拼接正在进行，请等它结束", Toast.LENGTH_SHORT).show()
            return
        }
        // 批11 六模式统一启动判定: 彗星至少 3 张在此拦截 (此前选 2 张
        // 界面放行、引擎才报 insufficient_frames), 三元组落 CrashLog。
        val startDecision = ModeStartRules.decision(
            StackModeEntry.fromParameterState(parameterState), selected.size)
        CrashLog.mark(startDecision.diagLine(selected.size))
        if (startDecision.message != null) {
            Toast.makeText(this, startDecision.message, Toast.LENGTH_LONG).show()
            return
        }
        // 静默防线: 手动蒙版权重<=1% 涂抹几乎不生效, 开跑拦截确认
        if (EffectiveChecklist.maskWeightBlocksStart(maskPaint.weight, maskPaint.file != null) &&
            !maskWeightConfirmed) {
            AlertDialog.Builder(this)
                .setTitle("手动蒙版权重过低")
                .setMessage("手动涂抹权重为 ${"%.0f".format(maskPaint.weight * 100)}%，涂抹几乎不生效。" +
                    "仍要按此权重开跑吗？")
                .setPositiveButton("仍要开跑") { _, _ ->
                    maskWeightConfirmed = true
                    startStacking()
                }
                .setNegativeButton("取消", null)
                .show()
            return
        }
        maskWeightConfirmed = false
        // P1 主修: 16 位格式 (TIFF/PNG16/FITS) 与 AI 任一开时启动前拦截,
        // 不再三段白跑后由引擎 conflict_disp16 丢弃; 不静默改格式或关 AI。
        val fmt0 = (parameterState.choices["format"] ?: 0).coerceIn(0, 4)
        val eff0 = PhotographyWorkflowPolicy.resolve(parameterState)
        if ((fmt0 == FMT_TIFF || fmt0 == FMT_PNG16 || fmt0 == FMT_FITS)
            && (eff0.aiDenoise || eff0.starShrinkNox || eff0.starShrinkS1Exceed)
            && disp16ConflictChoice == 0) {
            AlertDialog.Builder(this)
                .setTitle("16 位导出与 AI 冲突")
                .setMessage("AI 降噪/缩星当前只支持 JPG 显示域, 与 TIFF/PNG 16 位/FITS " +
                    "16 位导出冲突, 同时开启 AI 将无法生效。请选择:")
                .setPositiveButton("保留16位导出，关闭AI后开始") { _, _ ->
                    disp16ConflictChoice = 1; startStacking()
                }
                .setNeutralButton("改JPG，保留AI后开始") { _, _ ->
                    disp16ConflictChoice = 2; startStacking()
                }
                .setNegativeButton("取消", null)
                .show()
            return
        }
        // 窄带入口已移除: parameterState.mode 经 fromWorkflowId 归一化,
        // 旧快照 workflowId=5 在此已回退 LANDSCAPE, 不会按窄带 (job=sho) 跑。
        val opt = NativeEngine.Options()
        val workflow = PhotographyMode.fromWorkflowId(parameterState.mode)
        if (workflow == PhotographyMode.COMET) {
            opt.jobKind = "comet"
            opt.cometAuto = true
        }
        opt.workflowMode = workflow.workflowId
        opt.mode = workflow.engineMode ?: NativeEngine.MODE_LANDSCAPE
        val effective = PhotographyWorkflowPolicy.resolve(parameterState)
        opt.groundDenoise = effective.groundDenoise
        opt.removeGradient = parameterState.options["gradient"] ?: false
        opt.meteor = effective.meteor
        opt.meteorEnhance = effective.meteorEnhance
        opt.meteorEnhanceRequested = effective.meteorEnhanceRequested
        opt.drizzleRequestedScale = effective.drizzleRequestedScale
        opt.purity = parameterState.options["purity"] ?: false
        // interp_cubic 不再由界面/快照下发 (批8残留链已清): NativeEngine
        // 不写旧键, 引擎按模式取默认
        // (v70 策略 A: 深空档 lanczos3、地景/纯天空非深空档 bilinear;
        // 实际核由引擎 summary/diag interp_kernel 明示)。
        opt.chromaNr = if ((parameterState.choices["chroma_nr"] ?: 0) > 0) 2 else 0
        opt.tiffDomain = (parameterState.choices["tiff_domain"] ?: 0).coerceIn(0, 2)
        opt.gradientLevel = (parameterState.choices["gradient_level"] ?: 1).coerceIn(0, 2)
        opt.denoiseLevel = (parameterState.choices["denoise_level"] ?: 0).coerceIn(0, 2)
        opt.qualityReject = effective.qualityReject
        opt.qualityWeight = effective.qualityWeight
        opt.normalizeBg = effective.normalizeBg
        opt.exposureMatch = effective.exposureMatch
        opt.hdrBracket = effective.hdrBracket
        opt.darkSubtract = effective.darkSubtract
        opt.toneDeepsky = effective.toneDeepsky
        opt.toneDeepskyRequested = parameterState.options["tone_deepsky"] ?: true
        opt.rejectWinsor = effective.rejectWinsor
        opt.bgExtract = effective.bgExtract
        opt.starShrinkNox = effective.starShrinkNox
        opt.starShrinkS1Exceed = effective.starShrinkS1Exceed
        opt.aiDenoise = effective.aiDenoise
        if (effective.aiDenoise || effective.starShrinkNox) {
            // AI链 provider (副本): denoise fp16 内置 assets
            // (2.19MB, sigma MAD 口径 AiChainProvider), nox
            // fp16 可选包 109MB (NoxPack manifest/sha/原子)。
            // 标准 ORT 运行时已接线 (OrtAiRuntime, AAR
            // 四 ABI abiFilters 仅 arm64, APK 增量 stored
            // .so 口径 38,589,990B+对齐填充, CPU EP 默认/XNNPACK
            // opt-in/NNAPI 不加); 二趟编排已硬接
            // (StackViewModel.stackWithAi: 首趟 AI 关 ->
            // provider starless/denoised 文件 -> 第二趟
            // 下发), 主机双开 eff1/1 已测、魅族真机未验;
            // 无包/失败 effective=0 reason 明示并降级
            // 回首趟, 不假装生效;
            // 双关时不查包不读模型不探运行时, 逐字节不变。
            val pack = if (effective.starShrinkNox)
                NoxPack.status(filesDir) else null
            val plan = AiChainProvider.stagePlan(
                effective.aiDenoise, effective.starShrinkNox,
                pack, runtimeAvailable = false, // AI二期 ORT已砍
                landscape = parameterState.mode ==
                    PhotographyMode.LANDSCAPE.workflowId)
            if (effective.aiDenoise)
                opt.aiDenoiseProviderReason = plan.denoiseReason
            if (effective.starShrinkNox) {
                opt.starShrinkProviderReason = plan.shrinkReason
                opt.starShrinkPackVersion =
                    pack?.manifest?.packVersion?.toString() ?: ""
                opt.starShrinkModelSha256 =
                    pack?.manifest?.modelSha256 ?: ""
            }
        }
        // v71: CFA 默认开但只在选了校准帧时触发; 无帧自动跳过
        // (spec 仍恒写 calib_cfa=0, 不报错、不静默假装校准)。
        opt.calibCfaRequested = effective.calibCfa
        opt.calibCfa = effective.calibCfa &&
            (calibDark.isNotEmpty() || calibBias.isNotEmpty() || calibFlat.isNotEmpty())
        opt.biasSubtract = effective.biasSubtract
        opt.drizzleScale = effective.drizzleScale
        opt.drizzlePixfrac = effective.drizzlePixfrac
        if (effective.spcc) {
            // SPCC 已开启: hint/星表包任一不可用都在启动前拦截,
            // 不静默降级成未校准堆栈 (真机证据: 开关开但 RA/Dec
            // 空时旧版仅 CrashLog, diag/summary 无 SPCC, 无法判断
            // 解包是否成功)。原因码与引擎 summary/diag 口径一致:
            // missing_hint / invalid_hint / catalog_unavailable。
            opt.spccRequested = true
            val raText = parameterState.spccHintRaText.trim()
            val decText = parameterState.spccHintDecText.trim()
            val ra = SpccPack.parseRaDeg(raText)
            val dec = SpccPack.parseDecDeg(decText)
            val reason = when {
                raText.isEmpty() || decText.isEmpty() -> "missing_hint"
                ra == null || dec == null -> "invalid_hint"
                else -> null
            }
            if (reason != null) {
                CrashLog.mark("SPCC 拦截启动: requested=1 effective=0 reason=$reason")
                Toast.makeText(this,
                    if (reason == "missing_hint")
                        "SPCC 已开启但目标中心 RA/Dec 为空：请填写中心坐标，或关闭 SPCC 后再堆栈"
                    else
                        "SPCC 目标中心 RA/Dec 格式无效：请按度（如 83.82 / -5.39）或时分秒填写，或关闭 SPCC",
                    Toast.LENGTH_LONG).show()
                return
            }
            val catalog = SpccPack.readyFile(this) ?: SpccPack.ensureCatalog(this)
            if (catalog == null) {
                CrashLog.mark("SPCC 拦截启动: requested=1 effective=0 reason=catalog_unavailable")
                Toast.makeText(this,
                    "SPCC 星表包解包/校验失败：请重试，或关闭 SPCC 后再堆栈",
                    Toast.LENGTH_LONG).show()
                return
            }
            opt.spcc = true
            opt.spccCatalogFile = catalog.absolutePath
            opt.spccHintRaDeg = ra!!
            opt.spccHintDecDeg = dec!!
        }
        opt.partialMode = effective.partialMode
        opt.fastMode = parameterState.options["fast"] ?: false
        opt.trailFade = effective.trailFade
        opt.trailGrowth = opt.mode == NativeEngine.MODE_TRAILS
        opt.trailGapFill = effective.trailGapFill
        opt.clipChromaGuard = effective.clipChromaGuard
        // 筛片: 恒评分标记 (screen=1); 只有用户在结果页点过一键排除
        // 才应用降权/排除 (screen_apply=1), 否则不自动删。撤销名单与
        // 流星帧免疫名单随趟下发, 名单为空时 NativeEngine 不写键。
        opt.screen = true
        opt.screenApply = screenExcludeSelection.isNotEmpty()
        opt.screenExclude = screenExcludeSelection
        opt.screenUndo = screenUndoSelection
        opt.screenProtect = screenProtectIdx()
        opt.excludeCircles = ArrayList(excludeCircles)
        opt.excludeAspect = excludeAspect
        opt.enhanceMode = if ((parameterState.choices["tone"] ?: 0) == 0)
            NativeEngine.ENHANCE_NATURAL
        else if ((parameterState.choices["tone"] ?: 0) == 1)
            NativeEngine.ENHANCE_STRONG
        else NativeEngine.ENHANCE_OFF
        opt.mwEnhance = if ((parameterState.choices["milky_way"] ?: 0) == 0)
            NativeEngine.MW_STANDARD
        else if ((parameterState.choices["milky_way"] ?: 0) == 1)
            NativeEngine.MW_STRONG
        else NativeEngine.MW_OFF
        var fmt = (parameterState.choices["format"] ?: 0).coerceIn(0, 4)
        // P1 消费三选一: 1 保16位关AI (含 provider reason 清理); 2 改JPG续AI
        if (disp16ConflictChoice == 1) {
            opt.aiDenoise = false; opt.starShrinkNox = false; opt.starShrinkS1Exceed = false
            opt.aiDenoiseProviderReason = ""; opt.starShrinkProviderReason = ""
        } else if (disp16ConflictChoice == 2) fmt = FMT_JPG
        disp16ConflictChoice = 0 // 本趟消费后复位, 下趟重新判定
        opt.exportFloat = fmt == FMT_TIFF || fmt == FMT_PNG16 || fmt == FMT_FITS
        opt.exportFits32 = fmt == FMT_FITS
        opt.horizonOffsetFrac = if (workflow.usesHorizonMask) horizonOffsetFrac() else 0f
        val paintFile = maskPaint.file
        if (opt.partialMode > 0 && paintFile != null) {
            // 部分冻结开启时涂抹区即选区, 不再兼作天空/地景覆盖层。
            opt.partialMaskFile = paintFile.absolutePath
            opt.partialMaskW = maskPaint.width
            opt.partialMaskH = maskPaint.height
            opt.partialMaskFormat = maskPaint.format
            opt.partialMaskWeight = maskPaint.weight
        } else if (workflow.usesHorizonMask && paintFile != null) {
            opt.maskPaintFile = paintFile.absolutePath
            opt.maskPaintW = maskPaint.width
            opt.maskPaintH = maskPaint.height
            opt.maskPaintFormat = maskPaint.format
            opt.maskPaintWeight = maskPaint.weight
        }
        opt.calibDarkUris = ArrayList(calibDark)
        opt.calibBiasUris = ArrayList(calibBias)
        opt.calibFlatUris = ArrayList(calibFlat)
        val semFile = lastSemanticFile
        if (workflow.usesHorizonMask && semFile != null && lastSemanticW > 0 && lastSemanticH > 0) {
            opt.semanticMaskFile = semFile.absolutePath
            opt.semanticMaskW = lastSemanticW
            opt.semanticMaskH = lastSemanticH
            opt.semanticWeight = SEMANTIC_WEIGHT
        } else if (workflow.usesHorizonMask) {
            // v68.22: 没进过蒙版预览页时 lastSemanticFile 为空, 此前 AI
            // 静默不进堆栈。改为堆栈前后台解底图 (与预览同一口径:
            // 按拍摄时间排序第一张) 生成 semantic, 再继续启动管线;
            // 生成失败回退 DP, 不阻塞堆栈。
            val selSnap = ArrayList(selected)
            // 参数已快照进 opt: 准备段起锁定参数, launchStacking 时解除
            // (任务 isBusy 接管锁定), 防准备段改参数与本趟不一致。
            stackStartPending = true
            stackStartCancelRequested = false
            refreshComposeUi()
            CrashLog.mark("堆栈前生成 AI semantic (未进预览页)")
            Thread(null, Runnable {
                try {
                    val baseUri = FrameIo.sortByCaptureTime(contentResolver, selSnap, null)[0]
                    val base = decodeBaseBitmap(baseUri, PREVIEW_DIM)
                    if (base != null && ensureSemanticPrior(base)) {
                        opt.semanticMaskFile = lastSemanticFile!!.absolutePath
                        opt.semanticMaskW = lastSemanticW
                        opt.semanticMaskH = lastSemanticH
                        opt.semanticWeight = SEMANTIC_WEIGHT
                    }
                } catch (t: Throwable) {
                    CrashLog.mark("堆栈前 AI semantic 生成失败，回退 DP: $t")
                }
                ui.post {
                    if (stackStartCancelRequested) {
                        // 准备段已取消: 不启动, 状态明示, 参数解锁
                        stackStartPending = false
                        stackStartCancelRequested = false
                        currentStatusText = "已取消启动：蒙版已生成，但本趟没有开始堆栈。"
                        CrashLog.mark("准备段取消生效: 未启动堆栈")
                        refreshComposeUi()
                    } else {
                        launchStacking(opt, fmt)
                    }
                }
            }, "semantic-prep", 32L * 1024 * 1024).start()
            return
        }
        launchStacking(opt, fmt)
    }

    /** v68.22: startStacking 后半段 (semantic 备好后调用)。 */
    private fun launchStacking(opt: NativeEngine.Options, fmt: Int) {
        stackStartPending = false
        stackStartCancelRequested = false
        val selCopy = ArrayList(selected)
        CrashLog.mark("点开始堆栈：${selCopy.size} 张")
        DiagDump.clearLastDiag() // v3.0.6-diag2: 防完成回调误弹上一趟记录
        val taskId = stackVm.beginTask() // V6: 状态/进度/取消统一进 ViewModel
        if (taskId == 0L) {
            android.widget.Toast.makeText(this, "已有堆栈任务在运行，请等它结束或先取消", android.widget.Toast.LENGTH_LONG).show()
            refreshComposeUi()
            return
        }
        // v3.0.1: 前台服务的进度通知需要通知权限 (API 33+); 不授予
        // 也不阻塞堆栈, 只是通知栏不显示进度。
        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(android.Manifest.permission.POST_NOTIFICATIONS) !=
                PackageManager.PERMISSION_GRANTED
        ) {
            try {
                requestPermissions(
                    arrayOf(android.Manifest.permission.POST_NOTIFICATIONS),
                    REQ_PERM_NOTIF
                )
            } catch (ignored: Throwable) {
            }
        }
        // V6.2: 执行管线整体迁入 ViewModel（排序/复制/probe/组帧/stack/预览/
        // 自检/保活/清帧全在 VM 内 32MB 大栈线程跑，完成/失败/取消经
        // applyStackState 状态分发回当前页面）
        stackVm.startPipeline(taskId, opt, fmt, selCopy)
    }

    override fun onPause() {
        super.onPause()
        // 防抖中的参数改动 (地平线/SPCC 输入) 切后台前立即落盘
        ui.removeCallbacks(persistParamsRunnable)
        persistParameters()
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        try {
            if (selected.isNotEmpty()) {
                outState.putStringArrayList("sel_uris", ArrayList(selected.map { it.toString() }))
            }
            outState.putInt("mode_idx", parameterState.mode)
            outState.putFloat("horizon", parameterState.horizon)
            parameterState.options.forEach { (key, value) -> outState.putBoolean("option_$key", value) }
            parameterState.choices.forEach { (key, value) -> outState.putInt("choice_$key", value) }
            outState.putString("spcc_hint_ra", parameterState.spccHintRaText)
            outState.putString("spcc_hint_dec", parameterState.spccHintDecText)
            outState.putStringArrayList("calib_dark", ArrayList(calibDark.map { it.toString() }))
            outState.putStringArrayList("calib_bias", ArrayList(calibBias.map { it.toString() }))
            outState.putStringArrayList("calib_flat", ArrayList(calibFlat.map { it.toString() }))
            val flattenedCircles = ArrayList<Float>()
            excludeCircles.forEach { c -> if (c.size >= 3) { flattenedCircles.add(c[0]); flattenedCircles.add(c[1]); flattenedCircles.add(c[2]) } }
            outState.putFloatArray("exclude_circles", flattenedCircles.toFloatArray())
            outState.putFloat("exclude_aspect", excludeAspect)
            outState.putString("paint_file", maskPaint.file?.absolutePath ?: "")
            outState.putString("semantic_file", lastSemanticFile?.absolutePath ?: "")
            outState.putInt("semantic_w", lastSemanticW)
            outState.putInt("semantic_h", lastSemanticH)
            outState.putInt("paint_w", maskPaint.width)
            outState.putInt("paint_h", maskPaint.height)
            outState.putInt("paint_format", maskPaint.format)
            outState.putFloat("paint_weight", maskPaint.weight)
        } catch (_: Throwable) {
        }
    }

    @Deprecated("Deprecated in Java")
    override fun onBackPressed() {
        // 堆栈运行中返回键只切到后台, 不销毁页面 (避免产生第二个页面/任务)
        if (stackVm.isBusy || (::panoVm.isInitialized && panoVm.isBusy) ||
            (::tlVm.isInitialized && tlVm.isBusy))
            moveTaskToBack(true) else @Suppress("DEPRECATION") super.onBackPressed()
    }

    override fun onDestroy() {
        // v3.0.3: 正常退出才记得到这一行; 原生段错误/被杀时记不到,
        // 下次启动据此判断上次是否无声结束。
        // 任务还在跑时不记“正常结束”, 否则随后进程被杀就查不出来了。
        if (stackVm.isBusy) {
            CrashLog.mark("页面销毁（任务仍在运行，isFinishing=$isFinishing，配置变更=$isChangingConfigurations）")
        } else {
            CrashLog.sessionEnd()
        }
        stackVm.setListener(null) // V6: 解绑，避免监听持有已销毁 Activity
        if (::panoVm.isInitialized) panoVm.onChanged = null
        if (::tlVm.isInitialized) tlVm.onChanged = null
        try { recoveryCheckDialog?.dismiss() } catch (_: Throwable) { }
        recoveryCheckDialog = null
        // V6.1: 仅真正退出才清产物；配置变更（旋转）保留文件供恢复
        val lr = lastResult
        if (lr != null && !isChangingConfigurations) lr.deleteTempFiles()
        super.onDestroy()
    }

    // ---------- 保存 ----------

    private fun saveResult() {
        if (resultBitmap == null) {
            // 无结果点保存不得静默无反馈 (批6核查)
            Toast.makeText(this, "暂无可保存的结果，请先完成堆栈", Toast.LENGTH_LONG).show()
            currentStatusText = "暂无可保存的结果，请先完成堆栈"
            refreshComposeUi()
            return
        }
        if (Build.VERSION.SDK_INT < 29 &&
            checkSelfPermission(android.Manifest.permission.WRITE_EXTERNAL_STORAGE) !=
                PackageManager.PERMISSION_GRANTED
        ) {
            requestPermissions(
                arrayOf(android.Manifest.permission.WRITE_EXTERNAL_STORAGE),
                REQ_PERM_SAVE
            )
            return
        }
        doSave()
    }

    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<String>,
        grantResults: IntArray
    ) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode == REQ_PERM_SAVE) {
            if (grantResults.isNotEmpty() &&
                grantResults[0] == PackageManager.PERMISSION_GRANTED
            ) {
                doSave()
            } else {
                Toast.makeText(this, "没有存储权限，无法保存", Toast.LENGTH_SHORT).show()
            }
        }
    }

    private fun doSave() {
        val bmp = resultBitmap
        val res = lastResult
        // 批9: 与分享共用导出计划; FITS 无线性平面降级 PNG 必须在
        // 保存文案明示, 不得只写「PNG（无损）」静默降级。
        val plan = EffectiveChecklist.exportPlan(
            resultFormat, res?.lin16R != null, res?.lin32R != null,
            res?.floatR != null)
        val fmt = plan.writeFmt
        // v3.0.7-diag3: 保存前先验产物归属 (REPORT §14: 旧版曾把上一趟
        // lin16 平面写成新 PNG)。校验不过明确报错、不写任何文件, 并把
        // 原因记进诊断记录, 方便随记录一并发回。
        if (res != null) {
            val bad = exporter.validateResultFiles(res)
            if (bad != null) {
                DiagDump.appendNote("保存前归属校验失败，已拦截保存：" + bad)
                Toast.makeText(this, "保存已拦截：" + bad, Toast.LENGTH_LONG).show()
                currentStatusText = "保存已拦截：" + bad
                refreshComposeUi()
                return
            }
        }
        // v3.0.3: 大栈线程 (32MB), 保存时 16 位导出也会调原生
        Thread(null, Runnable {
            val ext = plan.ext
            val mime = if (fmt == FMT_TIFF) "image/tiff"
            else if (fmt == FMT_JPG) "image/jpeg"
            else if (fmt == FMT_FITS) "image/fits" else "image/png"
            val fmtName = plan.label
            val name = "starfield_" +
                SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US).format(Date()) + ext
            var bytes = -1L
            var oomSave = false
            var companionName: String? = null
            var companionBytes = -1L
            try {
                bytes = exporter.saveOneFile(
                    name, if (fmt == FMT_FITS) "application/octet-stream" else mime,
                    fmt == FMT_FITS
                ) { os -> exporter.writeByFormat(os, fmt, bmp, res) }
                // v2.0.2: 16 位线性导出附带一份调性 JPG 成品。16 位文件
                // 是调性前的线性数据, 相册直接打开必然近黑 (v2.0.1 真机
                // "死黑"反馈即此); 附带成品并写明分工, 避免误解。
                if ((fmt == FMT_TIFF || fmt == FMT_FITS)
                    && res != null && res.linearPipeline && res.argbFile != null
                ) {
                    val cn = name.substring(0, name.length - ext.length) + "_view.jpg"
                    try {
                        companionBytes = exporter.saveOneFile(cn, "image/jpeg") { os ->
                            exporter.writeToneJpg(os, res)
                        }
                        companionName = cn
                    } catch (th2: Throwable) {
                        companionName = null
                        try {
                            DiagDump.appendNote("调性成品附带保存失败：" + th2)
                        } catch (ignored: Throwable) {
                        }
                    }
                }

            } catch (th: Throwable) {
                oomSave = th is OutOfMemoryError
                bytes = -1L
                try {
                    DiagDump.appendNote("保存失败（" + fmtName + "）：" + th)
                    CrashLog.mark("保存失败：$th")
                } catch (ignored: Throwable) {
                }
            }
            val success = bytes >= 0
            val saveOom = oomSave
            val sizeStr =
                String.format(Locale.US, "%.1f", Math.max(0L, bytes) / 1048576.0)
            val fname = name
            val compName = companionName
            val compSizeStr = String.format(
                Locale.US, "%.1f", Math.max(0L, companionBytes) / 1048576.0
            )
            ui.post {
                if (success && compName != null) {
                    val text = "已保存：" + fname + "（" + fmtName + "，供电脑后期，" +
                        sizeStr + " MB）+ " + compName +
                        "（调性成品，可直接查看，" + compSizeStr +
                        (if (fmt == FMT_FITS)
                            " MB）。FITS 在 Download/StarField，调性成品在 Pictures/StarField"
                        else " MB）到 Pictures/StarField")
                    Toast.makeText(this, text, Toast.LENGTH_LONG).show()
                    // v3.1.7 小修①: 重拼走 composeDisplay, 自检段保留
                    currentStatusText = composeDisplay(text)
                    refreshComposeUi()
                } else if (success) {
                    val text = "已保存：" + fname + "（" + fmtName + "，" +
                        sizeStr + " MB）到 Pictures/StarField"
                    Toast.makeText(
                        this,
                        "已保存到相册 Pictures/StarField：" + fname +
                            "（" + fmtName + "，" + sizeStr + " MB）",
                        Toast.LENGTH_LONG
                    ).show()
                    currentStatusText = composeDisplay(text)
                    refreshComposeUi()
                } else if (saveOom) {
                    Toast.makeText(
                        this, "保存失败：内存不足，请关闭其他应用后重试",
                        Toast.LENGTH_LONG
                    ).show()
                } else {
                    Toast.makeText(this, "保存失败", Toast.LENGTH_SHORT).show()
                }
            }
        }, "starfield-save", 32L * 1024 * 1024).start()
    }
}
