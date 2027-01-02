package com.muse.starfieldstacker

import android.app.Application
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.ColorMatrix
import android.graphics.ColorMatrixColorFilter
import android.graphics.Matrix
import android.graphics.Paint
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaFormat
import android.media.MediaMuxer
import android.net.Uri
import android.os.Handler
import android.os.PowerManager
import android.os.Looper
import androidx.compose.runtime.mutableStateOf
import androidx.lifecycle.AndroidViewModel
import java.io.File
import java.io.IOException
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import kotlin.math.abs
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/**
 * 进阶延时摄影界面状态 (与全景同骨架投影到向导第③步)。
 * terminal: null=未结束/无任务, true=成功, false=失败/取消。
 */
data class TimelapseUiState(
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
    val sourceCount: Int = 0,
    /** 0..1 总进度 (两遍逐帧处理加权), 界面明示为帧计数口径。 */
    val progressFraction: Float = 0f,
    /** 成片文件名 (cache/share 下, DiagFileProvider 分享/播放)。 */
    val videoFileName: String = "",
    /** 预览降级明示 (参考帧不可用等); 空=正常。 */
    val previewNote: String = ""
)

/**
 * 进阶延时摄影任务 (workflowId=7): 星点对齐稳像 + 地面冻结合成 +
 * 去闪烁 + MediaCodec 硬编 MP4。逐帧流式处理, 不全载序列:
 * 第一遍小图检测星点, 地面合成后在最终画布上逐帧测视觉亮度
 * 求去闪烁增益 (LRT 口径), 最后一遍逐帧合成编码。合成/保存期间
 * 复用 StackService 前台服务 + 部分唤醒锁保活 (与堆栈/全景互斥,
 * MainActivity 启动门保证不双占)。内存峰值约
 * 画布帧 + 地面合成图 + 蒙版平面 + 地面截尾均值累加器。
 *
 * 复用既有链: FrameIo 逐帧解码 (JPG/DNG 系统解码含 EXIF 方向,
 * 相机 RAW 走引擎 renderPreview), 引擎 maskModel/maskRender +
 * AI semantic 先验 + 手动涂抹蒙版 (天空=1)。星点检测/匹配为
 * Kotlin 等价实现 (引擎不暴露逐帧变换, 见 TimelapseLogic 说明)。
 * 失败不静默: 编码器不可用/解码失败逐帧计数/对齐失败帧数/
 * 蒙版失败回退口径全部写入状态与诊断摘要。
 */
class TimelapseViewModel(app: Application) : AndroidViewModel(app) {
    val state = mutableStateOf<TimelapseUiState?>(null)
    private val ui = Handler(Looper.getMainLooper())
    @Volatile private var cancelled = false
    private var resultFile: File? = null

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

    // v71: AI semantic 先验缓存 (参考帧 uri + 画布尺寸为键)。同序列
    // 连跑第二趟直接复用, 不再二次调用 ncnn 推理 (同进程第二次
    // segmentSky 为真机必崩点, 见 skyseg_jni.cpp 说明)。
    private var lastPriorKey: String? = null
    private var lastPrior: SemanticSkyPrior? = null

    fun consumePendingHistory(): PendingHistory? {
        val pending = pendingHistory
        pendingHistory = null
        return pending
    }

    val isBusy: Boolean get() = state.value?.busy == true

    /** 当前成片文件 (分享/播放/保存用); 无结果时 null。 */
    val videoFile: File? get() = resultFile

    private val workDir: File
        get() = File(getApplication<Application>().cacheDir, "starfield-timelapse")
    private val shareDir: File
        get() = File(getApplication<Application>().cacheDir, "share")

    private fun publish(next: TimelapseUiState?) {
        state.value = next
        onChanged?.invoke()
    }

    /**
     * 启动延时合成。horizonOffsetPxFrac 为地平线滑杆偏移 (画高比例,
     * 与地景堆栈 horizonOffsetFrac 同口径); paint* 为手动涂抹蒙版
     * (可空, 与地景堆栈共用同一涂抹)。
     */
    fun start(
        uris: List<Uri>,
        params: TimelapseParams,
        horizonOffsetFrac: Float,
        paintFile: File?,
        paintW: Int,
        paintH: Int,
        paintFormat: Int,
        paintWeight: Float
    ) {
        if (isBusy) return
        val block = TimelapseRules.startBlockReason(uris.size, params)
        if (block != null) {
            publish(
                TimelapseUiState(
                    status = block, terminal = false, sourceCount = uris.size
                )
            )
            return
        }
        cancelled = false
        resultFile = null
        val runId = "timelapse-" + System.currentTimeMillis()
        val sourceUris = uris.map { it.toString() }
        publish(
            TimelapseUiState(
                busy = true, status = "正在读取序列…",
                startedAtMs = System.currentTimeMillis(),
                runId = runId, sourceCount = uris.size,
                currentStage = TimelapseStage.READ.ordinal,
                stageVisited = setOf(TimelapseStage.READ.ordinal),
                logLines = listOf("正在读取序列…")
            )
        )
        val app = getApplication<Application>()
        // 保活须在应用前台时启动 (本函数由界面按钮调用), 不等工作线程;
        // 启动失败不阻塞合成, 只是退回无保活 (与全景/堆栈同口径)。
        beginKeepAlive("星野堆栈 · 正在合成延时", "正在读取序列…")
        Thread(null, {
            val startedMs = System.currentTimeMillis()
            var outFile: File? = null
            try {
                val outcome = runPipeline(
                    app, uris, params, horizonOffsetFrac,
                    paintFile, paintW, paintH, paintFormat, paintWeight, runId
                )
                outFile = outcome.file
                // v72.3.1: 延时成片只留最新 1 个 (会话内即时有界);
                // 批12: 按本趟 runId 保留 + 删了什么落日志明示
                val prune = StorageGovernance.pruneShareArtifactsReport(
                    app.cacheDir, runId)
                if (prune.deletedNames.isNotEmpty())
                    CrashLog.mark("延时完成清理旧分享产物 freed=" +
                        prune.freedBytes + "B " + prune.deletedNames)
                val elapsed = (System.currentTimeMillis() - startedMs) / 1000.0
                val summary = DiagDump.withVersionHeader(
                    outcome.summary(elapsed), null
                )
                ui.post {
                    resultFile = outcome.file
                    val s = state.value
                    if (s != null) {
                        pendingHistory = PendingHistory(
                            runId, summary, outcome.preview, sourceUris
                        )
                        publish(
                            s.copy(
                                busy = false, cancelling = false,
                                status = "延时合成完成",
                                summary = summary,
                                preview = outcome.preview,
                                canSave = true, terminal = true,
                                resultWidth = outcome.canvasW,
                                resultHeight = outcome.canvasH,
                                progressFraction = 1f,
                                videoFileName = outcome.file.name,
                                previewNote = outcome.previewNote,
                                logLines = (s.logLines + "延时合成完成").takeLast(80)
                            )
                        )
                    }
                }
            } catch (t: Throwable) {
                // 失败/取消不留半截成片冒充结果
                try { outFile?.delete() } catch (_: Throwable) {}
                CrashLog.mark("延时合成失败：$t")
                val msg = when {
                    cancelled -> "已取消延时合成"
                    t is OutOfMemoryError ->
                        "内存不足：请降低分辨率档或减少张数后重试"
                    else -> t.message ?: t.toString()
                }
                ui.post {
                    val s = state.value
                    if (s != null) {
                        publish(
                            s.copy(
                                busy = false, cancelling = false, status = msg,
                                terminal = false,
                                logLines = (s.logLines + msg).takeLast(80)
                            )
                        )
                    }
                }
            } finally {
                // 完成/失败/取消都释放保活, 不留常驻通知与唤醒锁
                endKeepAlive()
            }
        }, "starfield-timelapse", 32L * 1024 * 1024).start()
    }

    fun cancel() {
        if (!isBusy || state.value?.saving == true) return
        cancelled = true
        try {
            StackService.updateProgress(
                getApplication<Application>(), 0, 0, "正在取消延时合成…"
            )
        } catch (_: Throwable) {
        }
        val s = state.value ?: return
        publish(s.copy(cancelling = true, status = "正在取消延时合成…"))
    }

    /** 选图集合变更后清掉旧延时结果 (与堆栈/全景同口径防误存)。 */
    fun clearResultIfIdle() {
        if (isBusy) return
        if (state.value == null && resultFile == null) return
        resultFile = null
        pendingHistory = null
        publish(null)
    }

    /** 保存 MP4 到相册 Movies/StarField; 失败明示原因。 */
    fun save() {
        val file = resultFile
        if (file == null) {
            publish((state.value ?: TimelapseUiState()).copy(
                status = "没有可保存的延时视频，请先完成合成", terminal = false))
            return
        }
        val s = state.value ?: TimelapseUiState(canSave = true)
        if (s.busy) return
        publish(s.copy(busy = true, saving = true, status = "正在保存…", canSave = false))
        val app = getApplication<Application>()
        beginKeepAlive("星野堆栈 · 正在保存延时视频", "正在保存…")
        Thread({
          try {
            val message = try {
                val name = "starfield_timelapse_" +
                    SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US).format(Date()) + ".mp4"
                val bytes = ResultExporter(app).saveVideoFile(name, file)
                String.format(
                    Locale.US, "已保存到相册 Movies/StarField：%s（%.2f MB）",
                    name, bytes / 1048576.0
                )
            } catch (t: Throwable) {
                CrashLog.mark("延时保存失败：$t")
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
        }, "starfield-timelapse-save").start()
    }

    // ---------- 管线 ----------

    private class Outcome(
        val file: File,
        val preview: Bitmap,
        val canvasW: Int,
        val canvasH: Int,
        val previewNote: String = "",
        val summary: (Double) -> String
    )

    private fun checkCancelled() {
        if (cancelled) throw IOException("已取消")
    }

    private fun post(text: String, stage: TimelapseStage, fraction: Float) {
        // 通知栏与界面同一文案/进度 (工作线程直调, 不经 UI 队列)
        try {
            StackService.updateProgress(
                getApplication<Application>(),
                (fraction.coerceIn(0f, 1f) * 1000).toInt(), 1000, text
            )
        } catch (_: Throwable) {
        }
        ui.post {
            val s = state.value
            if (s != null && s.busy) {
                publish(
                    s.copy(
                        status = text,
                        currentStage = stage.ordinal,
                        stageVisited = s.stageVisited + stage.ordinal,
                        progressFraction = fraction.coerceIn(0f, 1f),
                        logLines = if (text.isNotBlank() && s.logLines.lastOrNull() != text)
                            (s.logLines + text).takeLast(80) else s.logLines
                    )
                )
            }
        }
    }

    private fun runPipeline(
        app: Application,
        uris: List<Uri>,
        params: TimelapseParams,
        horizonOffsetFrac: Float,
        paintFile: File?,
        paintW: Int,
        paintH: Int,
        paintFormat: Int,
        paintWeight: Float,
        runId: String
    ): Outcome {
        val dir = workDir
        dir.deleteRecursively()
        if (!dir.mkdirs()) throw IOException("无法创建工作目录")
        // 按拍摄时间排序 (与堆栈同口径), 再按抽帧间隔取样
        val sorted = FrameIo.sortByCaptureTime(app.contentResolver, uris, null)
        val sampled = sorted.filterIndexed { i, _ -> i % params.stride == 0 }
        val n = sampled.size
        val refIndex = n / 2

        // 基准画布: 第一张可读帧的转正尺寸定宽高比 (横竖混组 cover 裁切)
        var baseW = 0
        var baseH = 0
        for (uri in sampled) {
            val dims = probeDims(app, uri)
            if (dims != null) { baseW = dims.first; baseH = dims.second; break }
        }
        if (baseW <= 0 || baseH <= 0) {
            throw IOException("所有照片都无法读取尺寸，请确认文件未损坏后重试")
        }
        val (canvasW, canvasH) = TimelapseRules.canvasSize(baseW, baseH, params.resTier)
        val canvasLong = max(canvasW, canvasH)
        post(
            "画布 ${canvasW}×${canvasH}（基准帧 ${baseW}×${baseH}，共 $n 帧）",
            TimelapseStage.READ, 0.02f
        )

        // ---- 地景蒙版 (参考帧, 画布分辨率; 引擎 maskModel/maskRender) ----
        var skyMask: FloatArray? = null
        var groundNote = ""
        var groundApplied = false
        var refCover: Bitmap? = null
        if (params.groundFreeze || params.align) {
            post("正在估计地景蒙版（参考帧）…", TimelapseStage.MASK, 0.05f)
            refCover = decodeCover(app, sampled[refIndex], canvasW, canvasH)
            if (refCover == null) {
                groundNote = "参考帧解码失败，无蒙版"
            } else {
                val maskResult = estimateSkyMask(
                    app, dir, refCover, horizonOffsetFrac,
                    paintFile, paintW, paintH, paintFormat, paintWeight,
                    priorKey = run {
                        val (sizeBytes, modifiedMs) = querySizeAndMtime(app, sampled[refIndex])
                        TimelapseRules.priorKey(
                            sampled[refIndex].toString(), sizeBytes, modifiedMs, canvasW, canvasH)
                    }
                )
                skyMask = maskResult.first
                groundNote = maskResult.second
            }
        }
        val groundFrac = skyMask?.let { mask ->
            var ground = 0.0
            for (v in mask) ground += 1.0 - v.coerceIn(0f, 1f)
            ground / mask.size
        } ?: 0.0
        if (params.groundFreeze) {
            when {
                skyMask == null ->
                    groundNote = "蒙版不可用（$groundNote），地面未冻结"
                groundFrac < 0.005 ->
                    groundNote = "未检测到地景（地面占比 <0.5%，按纯天空处理），地面未冻结"
                else -> groundApplied = true
            }
        }

        // 检测图蒙版: 画布蒙版降采样到检测尺寸 (星点排除地面灯光)
        // 检测尺寸以参考帧小图为准, 第一遍逐帧同口径缩放。
        var detectW = 0
        var detectH = 0
        var detectMask: FloatArray? = null

        // ---- 第一遍: 逐帧小图解码 + 星点 (亮度改在最终画布测, 见去闪烁段) ----
        val starsPerFrame = ArrayList<List<StarPoint>>(n)
        var decodeFailed = 0
        var croppedFrames = 0
        for (i in 0 until n) {
            checkCancelled()
            post(
                "正在读取第 ${i + 1} / $n 张…", TimelapseStage.READ,
                0.05f + 0.35f * (i + 1) / n
            )
            val bmp = decodeFrame(app, sampled[i], StarDetect.MAX_DIM)
            if (bmp == null) {
                decodeFailed++
                starsPerFrame.add(emptyList())
                continue
            }
            try {
                if (TimelapseRules.isCroppedFrame(bmp.width, bmp.height, canvasW, canvasH)) {
                    croppedFrames++
                }
                val gray = grayOf(bmp)
                if (detectW == 0) {
                    detectW = bmp.width
                    detectH = bmp.height
                    if (skyMask != null) {
                        detectMask = downscaleMask(
                            skyMask, canvasW, canvasH, detectW, detectH
                        )
                    }
                }
                starsPerFrame.add(if (params.align) {
                    StarDetect.detect(
                        gray, bmp.width, bmp.height,
                        if (bmp.width == detectW && bmp.height == detectH) detectMask else null
                    )
                } else emptyList())
            } finally {
                bmp.recycle()
            }
        }
        if (decodeFailed >= n) {
            throw IOException("全部 $n 帧解码失败，无法合成延时视频")
        }
        if (decodeFailed > n / 2) {
            throw IOException(
                "解码失败 $decodeFailed / $n 帧（超过一半），已停止合成；" +
                    "请检查照片格式后重试"
            )
        }
        // ---- 星点对齐: 相对参考帧变换 + 轨迹平滑 ----
        val corrections = ArrayList<Similarity>(n)
        var alignFailed = 0
        var alignResidualMedian: Double? = null
        var jitterBefore: Double? = null
        var correctionChange: Double? = null
        if (params.align) {
            post("正在做星点对齐（相对参考帧）…", TimelapseStage.ALIGN, 0.45f)
            val refStars = starsPerFrame.getOrElse(refIndex) { emptyList() }
            val transforms = ArrayList<Similarity>(n)
            val valid = ArrayList<Boolean>(n)
            val residuals = ArrayList<Double>()
            for (i in 0 until n) {
                checkCancelled()
                if (i == refIndex) {
                    transforms += Similarity.IDENTITY
                    valid += refStars.size >= StarAlign.MIN_INLIERS
                    continue
                }
                val match = if (detectW > 0) {
                    StarAlign.match(refStars, starsPerFrame[i], detectW, detectH)
                } else null
                if (match == null) {
                    transforms += Similarity.IDENTITY
                    valid += false
                    alignFailed++
                } else {
                    transforms += match.transform
                    valid += true
                    residuals += match.residualMedianPx
                }
            }
            if (valid.none { it }) {
                throw IOException(
                    "星点对齐全部失败（参考帧星点 ${refStars.size} 颗）：" +
                        "请换星点更明显的序列，或关闭星点对齐后重试"
                )
            }
            // 固定星表跟踪精修 (抽动修复): 平滑轨迹预测位置, 同一参考
            // 星集逐帧质心跟踪重拟合; 小图重解码一遍, 失败回退初估。
            val smoothed0 = StarAlign.smoothTrajectory(transforms, valid)
            var trackFailed = 0
            for (i in 0 until n) {
                checkCancelled()
                if (i == refIndex || !valid[i]) continue
                post(
                    "正在跟踪星点精修对齐 ${i + 1} / $n…",
                    TimelapseStage.ALIGN, 0.45f + 0.08f * (i + 1) / n
                )
                val bmp = decodeFrame(app, sampled[i], StarDetect.MAX_DIM)
                val tracked = if (bmp == null) null else try {
                    if (bmp.width == detectW && bmp.height == detectH) {
                        StarAlign.trackRefine(
                            grayOf(bmp), bmp.width, bmp.height,
                            refStars, smoothed0[i]
                        )
                    } else null
                } finally {
                    bmp.recycle()
                }
                if (tracked == null) {
                    trackFailed++
                } else {
                    transforms[i] = tracked.transform
                    residuals += tracked.residualMedianPx
                }
            }
            if (residuals.isNotEmpty()) {
                alignResidualMedian = residuals.sorted()[residuals.size / 2]
            }
            val smoothed = StarAlign.smoothTrajectory(transforms, valid)
            val rawCorrections = StarAlign.smoothCorrections(
                (0 until n).map { StarAlign.correction(transforms[it], smoothed[it]) },
                detectW, detectH
            )
            // 抖动: 参考帧中心点映射回各帧位置的轨迹高频分量 (检测图 px)
            val cx = detectW / 2.0
            val cy = detectH / 2.0
            val rawPos = ArrayList<Pair<Double, Double>>(n)
            for (i in 0 until n) {
                val inv = transforms[i].inverse()
                rawPos += inv.applyX(cx, cy) to inv.applyY(cx, cy)
                val w = rawCorrections[i]
                // 校正变换换算到画布坐标: 相似变换共轭均匀缩放只缩放平移
                val s = if (detectW > 0) canvasW.toDouble() / detectW else 1.0
                corrections += Similarity(w.a, w.b, w.tx * s, w.ty * s)
            }
            jitterBefore = trajectoryJitter(rawPos)
            // 诚实指标: 校正变换四角位移的帧间变化均值 (检测图 px)。
            // 旧口径 W(T^-1 c)=S^-1 c 是平滑轨迹自身平滑度, 自证无效。
            val cornerPts = listOf(
                detectW * 0.08 to detectH * 0.06,
                detectW * 0.92 to detectH * 0.06,
                detectW * 0.08 to detectH * 0.75,
                detectW * 0.92 to detectH * 0.75
            )
            var changeSum = 0.0
            var changeCount = 0
            for (i in 1 until n) {
                for ((px, py) in cornerPts) {
                    val dx = rawCorrections[i].applyX(px, py) -
                        rawCorrections[i - 1].applyX(px, py)
                    val dy = rawCorrections[i].applyY(px, py) -
                        rawCorrections[i - 1].applyY(px, py)
                    changeSum += kotlin.math.hypot(dx, dy)
                    changeCount++
                }
            }
            correctionChange = if (changeCount > 0) changeSum / changeCount else null
            if (trackFailed > 0) {
                post(
                    "星点跟踪精修 $trackFailed 帧未通过，回退初估变换",
                    TimelapseStage.ALIGN, 0.54f
                )
            }
            post(
                "星点对齐完成：失败 $alignFailed 帧" +
                    (alignResidualMedian?.let {
                        String.format(Locale.US, "，残差中位 %.2f px", it)
                    } ?: ""),
                TimelapseStage.ALIGN, 0.55f
            )
        } else {
            repeat(n) { corrections += Similarity.IDENTITY }
        }

        // ---- 地面时序合成 (去闪烁测光须在地面冻结合成之后) ----
        var groundBitmap: Bitmap? = null
        if (groundApplied && skyMask != null) {
            post("正在合成冻结地面（时序截尾均值）…", TimelapseStage.DEFLICKER, 0.58f)
            groundBitmap = buildGroundBitmap(
                app, sampled, canvasW, canvasH, skyMask
            )
            if (groundBitmap == null) {
                groundApplied = false
                groundNote = "地面合成帧全部解码失败，地面未冻结"
            } else {
                groundNote = String.format(
                    Locale.US, "地面占比 %.1f%%，%s", groundFrac * 100, groundNote
                )
            }
        }

        // ---- 去闪烁: 最终画布测视觉亮度 + log 均值窗 21 多遍迭代 ----
        // 旧口径 (检测小图天空均值 + 中值窗目标) 把平稳序列弄出帧间
        // 台阶; 新口径合成后测光、死区不动 (见 Deflicker 说明)。
        var gains = DoubleArray(n) { 1.0 }
        var deflickerApplied = false
        var lumaDiffBefore: Double? = null
        var lumaDiffAfter: Double? = null
        if (params.deflicker) {
            post(
                "正在测最终画布亮度（去闪烁）…", TimelapseStage.DEFLICKER, 0.60f
            )
            try {
                val (brightness, skyContribution) = measureFinalCanvasBrightness(
                    app, sampled, canvasW, canvasH, corrections, groundBitmap
                ) { done ->
                    post(
                        "正在测最终画布亮度 $done / $n…",
                        TimelapseStage.DEFLICKER,
                        0.60f + 0.05f * done / max(1, n)
                    )
                }
                val result = Deflicker.solve(brightness, skyContribution, true)
                gains = result.gains
                deflickerApplied = result.applied
                lumaDiffBefore = result.diffBefore
                lumaDiffAfter = result.diffAfter
                post(
                    if (result.applied) {
                        String.format(
                            Locale.US,
                            "去闪烁增益已求解：帧间亮度差 %.3f → %.3f",
                            result.diffBefore, result.diffAfter
                        )
                    } else {
                        String.format(
                            Locale.US,
                            "曝光平稳，未校正（帧间亮度差 %.3f < 死区 %.2f）",
                            result.diffBefore, Deflicker.DEAD_ZONE_DIFF
                        )
                    },
                    TimelapseStage.DEFLICKER, 0.65f
                )
            } catch (t: Throwable) {
                groundBitmap?.recycle()
                throw t
            }
        }

        // ---- 最后一遍: 逐帧合成 + MediaCodec 编码 ----
        if (!shareDir.exists()) shareDir.mkdirs()
        val outFile = File(shareDir, "timelapse_" + runId.removePrefix("timelapse-") + ".mp4")
        var encodedFrames = 0
        var encodeDecodeFailed = 0
        try {
            val encodeResult = encodeVideo(
                app, sampled, params, canvasW, canvasH, corrections, gains,
                groundBitmap, outFile
            ) { done, _ ->
                post(
                    "正在编码第 $done / $n 帧…", TimelapseStage.ENCODE,
                    0.65f + 0.35f * done / max(1, n)
                )
            }
            encodedFrames = encodeResult.first
            encodeDecodeFailed = encodeResult.second
        } finally {
            groundBitmap?.recycle()
        }
        val totalDecodeFailed = decodeFailed + encodeDecodeFailed
        if (encodedFrames < 2) {
            outFile.delete()
            throw IOException("成功编码的帧太少（$encodedFrames 帧），已停止并删除半截文件")
        }

        // 预览: 参考帧画布图缩到 <=720 长边
        val previewSource = refCover ?: decodeCover(app, sampled[refIndex], canvasW, canvasH)
        val preview = if (previewSource != null) {
            val scale = min(1.0, 720.0 / max(previewSource.width, previewSource.height))
            if (scale < 1.0) {
                val scaled = Bitmap.createScaledBitmap(
                    previewSource,
                    max(1, (previewSource.width * scale).roundToInt()),
                    max(1, (previewSource.height * scale).roundToInt()), true
                )
                if (scaled !== previewSource) previewSource.recycle()
                scaled
            } else previewSource
        } else {
            // 批12: 参考帧不可用不静默黑图冒充预览, 尺寸封顶防 OOM
            // 把已编码成片整趟判失败; 明示经 previewNote 到界面。
            val (pw, ph) = TimelapsePreview.dims(canvasW, canvasH)
            Bitmap.createBitmap(pw, ph, Bitmap.Config.ARGB_8888)
        }
        val previewNote = if (previewSource == null)
            "参考帧预览不可用（解码失败），上方为占位图；成片文件本身已生成，可点按播放或保存后查看。"
        else ""

        val fileBytes = outFile.length()
        return Outcome(outFile, preview, canvasW, canvasH, previewNote) { elapsed ->
            TimelapseDiag.summary(
                params = params,
                selectedCount = uris.size,
                outputFrames = encodedFrames,
                canvasW = canvasW, canvasH = canvasH,
                decodeFailed = totalDecodeFailed,
                croppedFrames = croppedFrames,
                alignRequested = params.align,
                alignFailed = alignFailed,
                alignResidualMedianPx = alignResidualMedian,
                jitterBeforePx = jitterBefore,
                correctionChangePx = correctionChange,
                groundRequested = params.groundFreeze,
                groundApplied = groundApplied,
                groundNote = groundNote,
                gains = gains,
                deflickerApplied = deflickerApplied,
                lumaDiffBefore = lumaDiffBefore,
                lumaDiffAfter = lumaDiffAfter,
                fileBytes = fileBytes,
                elapsedSeconds = elapsed
            )
        }
    }

    /**
     * 参考帧内容标识: 文件大小 (OpenableColumns.SIZE) + mtime
     * (MediaStore DATE_MODIFIED 秒 / SAF last_modified 毫秒, 两列
     * 都试)。provider 不支持或查不到时对应项 -1 (键仍含 uri+
     * 画布, 同 uri 替换且无大小/mtime 的极端情形残留风险如实)。
     */
    private fun querySizeAndMtime(app: Application, uri: Uri): Pair<Long, Long> {
        var size = -1L
        var mtime = -1L
        val projections = listOf(
            arrayOf(
                android.provider.OpenableColumns.SIZE,
                android.provider.MediaStore.MediaColumns.DATE_MODIFIED
            ),
            arrayOf(
                android.provider.OpenableColumns.SIZE,
                android.provider.DocumentsContract.Document.COLUMN_LAST_MODIFIED
            ),
            arrayOf(android.provider.OpenableColumns.SIZE)
        )
        for (proj in projections) {
            try {
                app.contentResolver.query(uri, proj, null, null, null)?.use { c ->
                    if (c.moveToFirst()) {
                        val si = c.getColumnIndex(android.provider.OpenableColumns.SIZE)
                        if (si >= 0 && !c.isNull(si)) size = c.getLong(si)
                        val di = c.getColumnIndex(
                            android.provider.MediaStore.MediaColumns.DATE_MODIFIED)
                        if (di >= 0 && !c.isNull(di)) mtime = c.getLong(di) * 1000L
                        val li = c.getColumnIndex(
                            android.provider.DocumentsContract.Document.COLUMN_LAST_MODIFIED)
                        if (li >= 0 && !c.isNull(li)) mtime = c.getLong(li)
                    }
                }
            } catch (ignored: Throwable) {
            }
            if (size >= 0 && mtime >= 0) break
        }
        return size to mtime
    }

    /**
     * 引擎地景蒙版 (画布分辨率): maskModel + maskRender, 带 AI semantic
     * 先验与手动涂抹 (与地景堆栈同一链)。失败时回退地平线直线蒙版并
     * 在 note 明示, 不静默。返回 (天空蒙版 天空=1, 口径说明)。
     */
    private fun estimateSkyMask(
        app: Application,
        dir: File,
        refCover: Bitmap,
        horizonOffsetFrac: Float,
        paintFile: File?,
        paintW: Int,
        paintH: Int,
        paintFormat: Int,
        paintWeight: Float,
        priorKey: String = ""
    ): Pair<FloatArray?, String> {
        val w = refCover.width
        val h = refCover.height
        return try {
            val px = IntArray(w * h)
            refCover.getPixels(px, 0, w, 0, 0, w, h)
            val grayFile = File(dir, "tl-mask-gray.f32")
            MaskFiles.writeGray(grayFile, px)
            val modelFile = File(dir, "tl-mask-model.bin")
            val kv = NativeEngine.maskModel(dir, grayFile, w, h, modelFile)
            val allSky = kv["all_sky"] == "1"
            val argbFile = File(dir, "tl-mask-base.argb")
            FrameIo.writeArgbFile(argbFile, px)
            // AI semantic 先验 (与地景堆栈同权重 0.35; 未加载时回退 DP 并明示)
            var semFile: File? = null
            var semW = 0
            var semH = 0
            try {
                val cached = if (TimelapseRules.priorCacheHit(priorKey, lastPriorKey, lastPrior != null)) lastPrior else null
                val prior = cached ?: run {
                    CrashLog.mark("延时 AI 语义分割调用前")
                    val p = NcnnSkySemanticSegmenter(app, useVulkan = false)
                        .segmentSky(refCover)
                    CrashLog.mark("延时 AI 语义分割返回 prior=${p != null}")
                    if (p != null && priorKey.isNotEmpty()) {
                        lastPriorKey = priorKey
                        lastPrior = p
                    }
                    p
                }
                if (cached != null) CrashLog.mark("延时 AI 语义先验复用缓存")
                if (prior != null) {
                    semFile = File(dir, "tl-mask-semantic.f32")
                    prior.writeLittleEndianTo(semFile)
                    semW = prior.width
                    semH = prior.height
                }
            } catch (t: Throwable) {
                CrashLog.mark("延时 AI 语义分割失败，回退 DP: $t")
            }
            val maskFile = File(dir, "tl-mask.f32")
            val offsetPx = (horizonOffsetFrac * h).roundToInt()
            NativeEngine.maskRender(
                dir, modelFile, argbFile, w, h, offsetPx, maskFile,
                paintFile, paintW, paintH, paintFormat, paintWeight,
                semFile, semW, semH, 0.35f
            )
            val mask = MaskFiles.readFloats(maskFile, w * h)
            val note = buildString {
                append(if (semFile != null) "引擎蒙版（AI+DP）" else "引擎蒙版（DP，AI 未加载）")
                if (paintFile != null) append(" + 手动涂抹")
                if (allSky) append("，引擎判定纯天空")
            }
            mask to note
        } catch (t: Throwable) {
            CrashLog.mark("延时蒙版估计失败，回退地平线直线: $t")
            // 回退: 地平线滑杆位置直线蒙版 (羽化 2% 画高), 明示口径
            val horizonY = ((0.5f + horizonOffsetFrac) * h).roundToInt()
                .coerceIn(0, h)
            val feather = max(2, (h * 0.02f).roundToInt())
            val mask = FloatArray(w * h)
            for (y in 0 until h) {
                val v = when {
                    y < horizonY - feather -> 1f
                    y > horizonY + feather -> 0f
                    else -> 0.5f - (y - horizonY).toFloat() / (2 * feather)
                }
                for (x in 0 until w) mask[y * w + x] = v
            }
            mask to "蒙版估计失败（${t.message ?: t}），回退地平线直线蒙版"
        }
    }

    /**
     * 地面时序合成: 至多 9 帧均匀取样, 逐像素逐通道截尾均值
     * (去最高/最低后平均, 抗车灯/人影离群), alpha = 1 - 天空蒙版。
     * 全部取样帧解码失败返回 null (调用方明示未冻结)。
     */
    private fun buildGroundBitmap(
        app: Application,
        sampled: List<Uri>,
        canvasW: Int,
        canvasH: Int,
        skyMask: FloatArray
    ): Bitmap? {
        val sampleCount = min(9, sampled.size)
        val indices = (0 until sampleCount).map {
            if (sampleCount == 1) 0
            else (it.toDouble() * (sampled.size - 1) / (sampleCount - 1)).roundToInt()
        }.distinct()
        val pixels = canvasW * canvasH
        val sum = IntArray(pixels * 3)
        val minV = ByteArray(pixels * 3) { 127 }
        val maxV = ByteArray(pixels * 3) { -128 }
        var used = 0
        for (index in indices) {
            checkCancelled()
            val bmp = decodeCover(app, sampled[index], canvasW, canvasH) ?: continue
            try {
                val px = IntArray(pixels)
                bmp.getPixels(px, 0, canvasW, 0, 0, canvasW, canvasH)
                for (i in 0 until pixels) {
                    val p = px[i]
                    val base = i * 3
                    val r = (p shr 16) and 0xFF
                    val g = (p shr 8) and 0xFF
                    val b = p and 0xFF
                    sum[base] += r; sum[base + 1] += g; sum[base + 2] += b
                    if (r < (minV[base].toInt() and 0xFF)) minV[base] = r.toByte()
                    if (g < (minV[base + 1].toInt() and 0xFF)) minV[base + 1] = g.toByte()
                    if (b < (minV[base + 2].toInt() and 0xFF)) minV[base + 2] = b.toByte()
                    if (r > (maxV[base].toInt() and 0xFF)) maxV[base] = r.toByte()
                    if (g > (maxV[base + 1].toInt() and 0xFF)) maxV[base + 1] = g.toByte()
                    if (b > (maxV[base + 2].toInt() and 0xFF)) maxV[base + 2] = b.toByte()
                }
                used++
            } finally {
                bmp.recycle()
            }
        }
        if (used == 0) return null
        val out = IntArray(pixels)
        for (i in 0 until pixels) {
            val base = i * 3
            fun channel(c: Int): Int {
                val total = sum[base + c]
                return if (used >= 3) {
                    val trimmed = total - (minV[base + c].toInt() and 0xFF) -
                        (maxV[base + c].toInt() and 0xFF)
                    (trimmed.toDouble() / (used - 2)).roundToInt().coerceIn(0, 255)
                } else {
                    (total.toDouble() / used).roundToInt().coerceIn(0, 255)
                }
            }
            val alpha = ((1f - skyMask[i].coerceIn(0f, 1f)) * 255f)
                .roundToInt().coerceIn(0, 255)
            out[i] = (alpha shl 24) or (channel(0) shl 16) or
                (channel(1) shl 8) or channel(2)
        }
        val bmp = Bitmap.createBitmap(canvasW, canvasH, Bitmap.Config.ARGB_8888)
        bmp.setPixels(out, 0, canvasW, 0, 0, canvasW, canvasH)
        return bmp
    }

    /**
     * 单帧最终画布合成 (测光遍与编码遍共用同一合成, 保证测光口径
     * 与成片一致): 黑底 + cover 裁切 + 星点对齐校正 + 天空层增益,
     * 再叠地面冻结层 (alpha=1-天空蒙版, 不随帧/增益变化)。
     */
    private fun drawComposedFrame(
        frameCanvas: Canvas,
        bmp: Bitmap,
        canvasW: Int,
        canvasH: Int,
        correction: Similarity,
        gain: Double,
        groundBitmap: Bitmap?,
        paint: Paint
    ) {
        frameCanvas.drawColor(Color.BLACK)
        paint.colorFilter = if (abs(gain - 1.0) > 0.001) {
            val cm = ColorMatrix()
            cm.setScale(gain.toFloat(), gain.toFloat(), gain.toFloat(), 1f)
            ColorMatrixColorFilter(cm)
        } else null
        val fit = TimelapseRules.fitCover(bmp.width, bmp.height, canvasW, canvasH)
        val matrix = Matrix()
        matrix.setScale(fit[0].toFloat() / bmp.width, fit[1].toFloat() / bmp.height)
        matrix.postTranslate(fit[2].toFloat(), fit[3].toFloat())
        if (correction != Similarity.IDENTITY) {
            val warp = Matrix()
            warp.setValues(
                floatArrayOf(
                    correction.a.toFloat(), (-correction.b).toFloat(),
                    correction.tx.toFloat(),
                    correction.b.toFloat(), correction.a.toFloat(),
                    correction.ty.toFloat(),
                    0f, 0f, 1f
                )
            )
            matrix.postConcat(warp)
        }
        frameCanvas.drawBitmap(bmp, matrix, paint)
        if (groundBitmap != null) {
            paint.colorFilter = null
            frameCanvas.drawBitmap(groundBitmap, 0f, 0f, paint)
        }
    }

    /**
     * 最终画布视觉亮度测光遍 (去闪烁开时): 逐帧按编码遍同一合成
     * (对齐校正 + 地面冻结, 增益=1) 画到画布, 全帧 luma 均值即
     * 视觉亮度 (抽样步长使短边约 360 个采样点, 均值口径不变)。
     * 返回 (逐帧亮度, 逐帧天空层亮度贡献): 天空贡献 = 亮度 − 地面
     * 冻结层固定贡献 (地面层 alpha 加权 luma 均值, 全程恒定),
     * 供 Deflicker 按天空层增益模型求解。解码失败帧亮度 NaN 后
     * 线性插值占位 (编码遍同样跳过该帧)。
     */
    private fun measureFinalCanvasBrightness(
        app: Application,
        sampled: List<Uri>,
        canvasW: Int,
        canvasH: Int,
        corrections: List<Similarity>,
        groundBitmap: Bitmap?,
        onProgress: (done: Int) -> Unit
    ): Pair<DoubleArray, DoubleArray> {
        val n = sampled.size
        val brightness = DoubleArray(n) { Double.NaN }
        val step = max(1, min(canvasW, canvasH) / 360)
        // 地面冻结层固定亮度贡献 (alpha 加权, 与测光同抽样步长)
        var groundContribution = 0.0
        if (groundBitmap != null) {
            val px = IntArray(canvasW * canvasH)
            groundBitmap.getPixels(px, 0, canvasW, 0, 0, canvasW, canvasH)
            var sum = 0.0
            var count = 0
            var y = 0
            while (y < canvasH) {
                var x = 0
                while (x < canvasW) {
                    val p = px[y * canvasW + x]
                    val alpha = ((p ushr 24) and 0xFF) / 255.0
                    sum += alpha * lumaOf(p)
                    count++
                    x += step
                }
                y += step
            }
            if (count > 0) groundContribution = sum / count
        }
        val frameBitmap = Bitmap.createBitmap(canvasW, canvasH, Bitmap.Config.ARGB_8888)
        val frameCanvas = Canvas(frameBitmap)
        val framePixels = IntArray(canvasW * canvasH)
        val paint = Paint(Paint.FILTER_BITMAP_FLAG)
        try {
            for (i in 0 until n) {
                checkCancelled()
                val bmp = decodeFrame(app, sampled[i], max(canvasW, canvasH))
                if (bmp != null) {
                    try {
                        drawComposedFrame(
                            frameCanvas, bmp, canvasW, canvasH,
                            corrections.getOrElse(i) { Similarity.IDENTITY },
                            1.0, groundBitmap, paint
                        )
                    } finally {
                        bmp.recycle()
                    }
                    frameBitmap.getPixels(
                        framePixels, 0, canvasW, 0, 0, canvasW, canvasH
                    )
                    var sum = 0.0
                    var count = 0
                    var y = 0
                    while (y < canvasH) {
                        var x = 0
                        while (x < canvasW) {
                            sum += lumaOf(framePixels[y * canvasW + x])
                            count++
                            x += step
                        }
                        y += step
                    }
                    if (count > 0) brightness[i] = sum / count
                }
                onProgress(i + 1)
            }
        } finally {
            frameBitmap.recycle()
        }
        interpolateNaN(brightness)
        val skyContribution = DoubleArray(n) {
            max(brightness[it] - groundContribution, 0.0)
        }
        return brightness to skyContribution
    }

    private fun lumaOf(p: Int): Double =
        0.299 * ((p shr 16) and 0xFF) +
            0.587 * ((p shr 8) and 0xFF) + 0.114 * (p and 0xFF)

    /**
     * MediaCodec 硬编 H.264 MP4: 字节缓冲 YUV420Flexible 输入 +
     * 显式 PTS (帧序号/fps)。不用输入 Surface: Canvas 绘制的时间戳
     * 是系统时钟, 成片时长会变成处理耗时而非帧率口径。
     * 返回 (成功编码帧数, 解码失败跳过帧数)。
     */
    private fun encodeVideo(
        app: Application,
        sampled: List<Uri>,
        params: TimelapseParams,
        canvasW: Int,
        canvasH: Int,
        corrections: List<Similarity>,
        gains: DoubleArray,
        groundBitmap: Bitmap?,
        outFile: File,
        onProgress: (done: Int, decodeFailed: Int) -> Unit
    ): Pair<Int, Int> {
        val mime = MediaFormat.MIMETYPE_VIDEO_AVC
        val format = MediaFormat.createVideoFormat(mime, canvasW, canvasH).apply {
            setInteger(
                MediaFormat.KEY_COLOR_FORMAT,
                MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible
            )
            val bitrate = (canvasW.toLong() * canvasH * params.fps * 0.12)
                .toLong().coerceIn(2_000_000L, 20_000_000L)
            setInteger(MediaFormat.KEY_BIT_RATE, bitrate.toInt())
            setInteger(MediaFormat.KEY_FRAME_RATE, params.fps)
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2)
        }
        val codec = try {
            MediaCodec.createEncoderByType(mime)
        } catch (t: Throwable) {
            throw IOException("编码器不可用：本机没有可用的 H.264 硬件编码器（$t）")
        }
        var muxer: MediaMuxer? = null
        try {
            try {
                codec.configure(format, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
            } catch (t: Throwable) {
                throw IOException(
                    "编码器配置失败（${canvasW}×${canvasH} @${params.fps}fps）：" +
                        "本机编码器可能不支持该分辨率，请降低分辨率档重试（$t）"
                )
            }
            codec.start()
            muxer = MediaMuxer(
                outFile.absolutePath, MediaMuxer.OutputFormat.MUXER_OUTPUT_MPEG_4
            )
            var trackIndex = -1
            var muxerStarted = false
            val bufferInfo = MediaCodec.BufferInfo()

            fun drain(endOfStream: Boolean) {
                val deadlineMs = System.currentTimeMillis() + 15_000L
                while (true) {
                    val index = codec.dequeueOutputBuffer(
                        bufferInfo, if (endOfStream) 10_000L else 0L
                    )
                    when {
                        index == MediaCodec.INFO_TRY_AGAIN_LATER -> {
                            if (!endOfStream || cancelled) return
                            if (System.currentTimeMillis() > deadlineMs) {
                                throw IOException("编码器收尾超时（15 秒无输出），已停止合成")
                            }
                        }
                        index == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                            if (muxerStarted) throw IOException("编码器输出格式重复变更")
                            trackIndex = muxer!!.addTrack(codec.outputFormat)
                            muxer!!.start()
                            muxerStarted = true
                        }
                        index >= 0 -> {
                            val buffer = codec.getOutputBuffer(index)
                                ?: throw IOException("编码器输出缓冲为空")
                            if (bufferInfo.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG != 0) {
                                bufferInfo.size = 0
                            }
                            if (bufferInfo.size > 0) {
                                if (!muxerStarted) {
                                    throw IOException("编码器在格式就绪前输出数据")
                                }
                                buffer.position(bufferInfo.offset)
                                buffer.limit(bufferInfo.offset + bufferInfo.size)
                                muxer!!.writeSampleData(trackIndex, buffer, bufferInfo)
                            }
                            codec.releaseOutputBuffer(index, false)
                            if (bufferInfo.flags and
                                MediaCodec.BUFFER_FLAG_END_OF_STREAM != 0
                            ) return
                        }
                    }
                }
            }

            val paint = Paint(Paint.FILTER_BITMAP_FLAG)
            val frameBitmap = Bitmap.createBitmap(
                canvasW, canvasH, Bitmap.Config.ARGB_8888
            )
            val frameCanvas = Canvas(frameBitmap)
            val framePixels = IntArray(canvasW * canvasH)
            var encoded = 0
            var decodeFailed = 0
            try {
                for (i in sampled.indices) {
                    checkCancelled()
                    val bmp = decodeFrame(app, sampled[i], max(canvasW, canvasH))
                    if (bmp == null) {
                        decodeFailed++
                        onProgress(i + 1, decodeFailed)
                        continue
                    }
                    try {
                        drawComposedFrame(
                            frameCanvas, bmp, canvasW, canvasH,
                            corrections.getOrElse(i) { Similarity.IDENTITY },
                            gains.getOrElse(i) { 1.0 }, groundBitmap, paint
                        )
                    } finally {
                        bmp.recycle()
                    }
                    frameBitmap.getPixels(
                        framePixels, 0, canvasW, 0, 0, canvasW, canvasH
                    )
                    // 取输入缓冲 (编码器忙时先排空输出再重试, 取消可中断)
                    var inputIndex = codec.dequeueInputBuffer(10_000L)
                    while (inputIndex < 0) {
                        checkCancelled()
                        drain(false)
                        inputIndex = codec.dequeueInputBuffer(10_000L)
                    }
                    val image = codec.getInputImage(inputIndex)
                        ?: throw IOException("编码器输入缓冲不可用（本机编码器异常）")
                    fillYuv420(image, framePixels, canvasW, canvasH)
                    val ptsUs = encoded.toLong() * 1_000_000L / params.fps
                    codec.queueInputBuffer(
                        inputIndex, 0, canvasW * canvasH * 3 / 2, ptsUs, 0
                    )
                    encoded++
                    onProgress(i + 1, decodeFailed)
                    drain(false)
                }
                // EOS
                var eosIndex = codec.dequeueInputBuffer(10_000L)
                while (eosIndex < 0) {
                    checkCancelled()
                    drain(false)
                    eosIndex = codec.dequeueInputBuffer(10_000L)
                }
                codec.queueInputBuffer(
                    eosIndex, 0, 0,
                    encoded.toLong() * 1_000_000L / params.fps,
                    MediaCodec.BUFFER_FLAG_END_OF_STREAM
                )
                drain(true)
            } finally {
                frameBitmap.recycle()
            }
            if (!muxerStarted) {
                throw IOException("编码器没有输出任何数据（本机编码器异常）")
            }
            if (!outFile.isFile || outFile.length() == 0L) {
                throw IOException("编码完成但文件为空（存储空间可能不足）")
            }
            return encoded to decodeFailed
        } catch (t: Throwable) {
            try { outFile.delete() } catch (_: Throwable) {}
            throw t
        } finally {
            try { codec.stop() } catch (_: Throwable) {}
            try { codec.release() } catch (_: Throwable) {}
            try { muxer?.stop() } catch (_: Throwable) {}
            try { muxer?.release() } catch (_: Throwable) {}
        }
    }

    /**
     * ARGB -> YUV420 (BT.601 有限范围) 填入编码器输入 Image,
     * 尊重各平面 rowStride/pixelStride (平面/半平面都兼容)。
     * 色度按 2x2 块平均 RGB 后换算。
     */
    private fun fillYuv420(
        image: android.media.Image, pixels: IntArray, w: Int, h: Int
    ) {
        val planes = image.planes
        if (planes.size < 3) throw IOException("编码器输入平面异常（${planes.size} 平面）")
        val yPlane = planes[0]
        val uPlane = planes[1]
        val vPlane = planes[2]
        val yBuf = yPlane.buffer
        val uBuf = uPlane.buffer
        val vBuf = vPlane.buffer
        for (y in 0 until h) {
            var rowBase = y * w
            var outBase = y * yPlane.rowStride
            for (x in 0 until w) {
                val p = pixels[rowBase + x]
                val r = (p shr 16) and 0xFF
                val g = (p shr 8) and 0xFF
                val b = p and 0xFF
                val yy = ((66 * r + 129 * g + 25 * b + 128) shr 8) + 16
                yBuf.put(outBase + x * yPlane.pixelStride, yy.coerceIn(0, 255).toByte())
            }
        }
        var cy = 0
        while (cy < h / 2) {
            var cx = 0
            while (cx < w / 2) {
                var rSum = 0
                var gSum = 0
                var bSum = 0
                for (dy in 0..1) {
                    for (dx in 0..1) {
                        val p = pixels[(cy * 2 + dy) * w + cx * 2 + dx]
                        rSum += (p shr 16) and 0xFF
                        gSum += (p shr 8) and 0xFF
                        bSum += p and 0xFF
                    }
                }
                val r = rSum / 4
                val g = gSum / 4
                val b = bSum / 4
                val u = ((-38 * r - 74 * g + 112 * b + 128) shr 8) + 128
                val v = ((112 * r - 94 * g - 18 * b + 128) shr 8) + 128
                uBuf.put(
                    cy * uPlane.rowStride + cx * uPlane.pixelStride,
                    u.coerceIn(0, 255).toByte()
                )
                vBuf.put(
                    cy * vPlane.rowStride + cx * vPlane.pixelStride,
                    v.coerceIn(0, 255).toByte()
                )
                cx++
            }
            cy++
        }
    }

    // ---------- 帧解码 (复用 FrameIo 链) ----------

    /**
     * 逐帧解码转正: JPG/PNG/DNG 走 FrameIo.decodeUpright (逐帧 EXIF
     * 方向), 相机 RAW 系统解不了时复制到缓存走引擎 renderPreview。
     * 失败返回 null 由调用方逐帧计数明示。
     */
    private fun decodeFrame(app: Application, uri: Uri, maxDim: Int): Bitmap? {
        FrameIo.decodeUpright(app.contentResolver, uri, maxDim)?.let { return it }
        return try {
            val dir = workDir
            if (!dir.exists()) dir.mkdirs()
            val src = File(dir, "tl-frame.src")
            val input = app.contentResolver.openInputStream(uri) ?: return null
            input.use { inp -> src.outputStream().use { out -> inp.copyTo(out) } }
            val outFile = File(dir, "tl-frame.argb")
            val (w, h) = NativeEngine.renderPreview(dir, src, maxDim, outFile)
            FrameIo.bitmapFromArgbFile(outFile, w, h)
        } catch (t: Throwable) {
            CrashLog.mark("延时帧引擎渲染失败：$t")
            null
        }
    }

    /** 解码并 cover 裁切到画布尺寸 (地面合成/参考帧用)。 */
    private fun decodeCover(
        app: Application, uri: Uri, canvasW: Int, canvasH: Int
    ): Bitmap? {
        val bmp = decodeFrame(app, uri, max(canvasW, canvasH)) ?: return null
        if (bmp.width == canvasW && bmp.height == canvasH) return bmp
        val fit = TimelapseRules.fitCover(bmp.width, bmp.height, canvasW, canvasH)
        val out = Bitmap.createBitmap(canvasW, canvasH, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(out)
        canvas.drawColor(Color.BLACK)
        val matrix = Matrix()
        matrix.setScale(fit[0].toFloat() / bmp.width, fit[1].toFloat() / bmp.height)
        matrix.postTranslate(fit[2].toFloat(), fit[3].toFloat())
        canvas.drawBitmap(bmp, matrix, Paint(Paint.FILTER_BITMAP_FLAG))
        bmp.recycle()
        return out
    }

    /** 转正后尺寸探测 (只读文件头 + EXIF 方向; RAW 回退引擎渲染尺寸)。 */
    private fun probeDims(app: Application, uri: Uri): Pair<Int, Int>? {
        try {
            val opts = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            app.contentResolver.openInputStream(uri)?.use {
                BitmapFactory.decodeStream(it, null, opts)
            }
            if (opts.outWidth > 0 && opts.outHeight > 0) {
                val orientation = FrameIo.exifOrientation(app.contentResolver, uri)
                val transposed = orientation in intArrayOf(5, 6, 7, 8)
                return if (transposed) opts.outHeight to opts.outWidth
                else opts.outWidth to opts.outHeight
            }
        } catch (_: Throwable) {
        }
        val bmp = decodeFrame(app, uri, 4096) ?: return null
        val dims = bmp.width to bmp.height
        bmp.recycle()
        return dims
    }

    private fun grayOf(bmp: Bitmap): FloatArray {
        val px = IntArray(bmp.width * bmp.height)
        bmp.getPixels(px, 0, bmp.width, 0, 0, bmp.width, bmp.height)
        return FloatArray(px.size) { i ->
            val p = px[i]
            0.299f * ((p shr 16) and 0xFF) +
                0.587f * ((p shr 8) and 0xFF) + 0.114f * (p and 0xFF)
        }
    }

    /** 蒙版盒式降采样 (画布 -> 检测尺寸)。 */
    private fun downscaleMask(
        mask: FloatArray, w: Int, h: Int, tw: Int, th: Int
    ): FloatArray {
        if (w == tw && h == th) return mask
        val out = FloatArray(tw * th)
        for (y in 0 until th) {
            val y0 = y * h / th
            val y1 = max(y0 + 1, (y + 1) * h / th)
            for (x in 0 until tw) {
                val x0 = x * w / tw
                val x1 = max(x0 + 1, (x + 1) * w / tw)
                var sum = 0.0
                var count = 0
                for (yy in y0 until min(y1, h)) {
                    for (xx in x0 until min(x1, w)) {
                        sum += mask[yy * w + xx]
                        count++
                    }
                }
                out[y * tw + x] = if (count > 0) (sum / count).toFloat() else 1f
            }
        }
        return out
    }

    private fun interpolateNaN(values: DoubleArray) {
        val validIdx = values.indices.filter { !values[it].isNaN() }
        if (validIdx.isEmpty()) {
            values.fill(1.0)
            return
        }
        for (i in values.indices) {
            if (!values[i].isNaN()) continue
            val before = validIdx.lastOrNull { it < i }
            val after = validIdx.firstOrNull { it > i }
            values[i] = when {
                before == null -> values[after!!]
                after == null -> values[before]
                else -> {
                    val f = (i - before).toDouble() / (after - before)
                    values[before] * (1 - f) + values[after] * f
                }
            }
        }
    }

    /** 轨迹抖动: 位置序列相对其 5 窗中值+均值平滑轨迹的平均偏差 (px)。 */
    private fun trajectoryJitter(positions: List<Pair<Double, Double>>): Double? {
        if (positions.size < 3) return null
        val xs = DoubleArray(positions.size) { positions[it].first }
        val ys = DoubleArray(positions.size) { positions[it].second }
        val sx = Deflicker.rollingMean(Deflicker.rollingMedian(xs, 5), 5)
        val sy = Deflicker.rollingMean(Deflicker.rollingMedian(ys, 5), 5)
        var sum = 0.0
        for (i in positions.indices) {
            sum += kotlin.math.hypot(xs[i] - sx[i], ys[i] - sy[i])
        }
        return sum / positions.size
    }

    // ---------- 保活 (复用堆栈 StackService + 部分唤醒锁, 与全景同口径) ----------

    private var tlWakeLock: PowerManager.WakeLock? = null

    private fun beginKeepAlive(title: String, text: String) {
        val app = getApplication<Application>()
        try {
            StackService.start(app, title, text)
        } catch (ignored: Throwable) {
        }
        try {
            val pm = app.getSystemService(Context.POWER_SERVICE) as? PowerManager
            if (pm != null) {
                val wl = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "starfield:timelapse")
                wl.setReferenceCounted(false)
                // 6 小时兜底上限 (至多 600 帧多遍逐帧处理; 与 dataSync
                // 前台服务累计上限同档), 正常路径在终态 finally 提前释放
                wl.acquire(6L * 60 * 60 * 1000)
                tlWakeLock = wl
            }
        } catch (ignored: Throwable) {
        }
    }

    private fun endKeepAlive() {
        try {
            val wl = tlWakeLock
            if (wl != null && wl.isHeld) wl.release()
        } catch (ignored: Throwable) {
        }
        tlWakeLock = null
        try {
            StackService.stop(getApplication<Application>())
        } catch (ignored: Throwable) {
        }
    }
}
