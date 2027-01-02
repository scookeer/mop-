package com.muse.starfieldstacker

import java.io.File

/**
 * 占用空间治理: 中间产物自动清理 + 占用统计。
 *
 * 原则: 用户成片 (MediaStore Pictures/Download/Movies) 永不自动删;
 * 模型/星表固定解包 (spcc/skyseg_ncnn) 与缩星可选包 (nox_pack) 只统计不清理 (nox_pack 可用户手动删除);
 * 中间产物 (工作目录/分享打包/diag/检查点/历史缩略图/mask)
 * 有上限与过期, 冷启动无任务在跑时清理崩溃/取消残留,
 * 连跑多趟占用有界不无限增长。
 */
object StorageGovernance {

    const val SHARE_TTL_MS = 24L * 60 * 60 * 1000
    const val CHECKPOINT_TTL_MS = 7L * 24 * 60 * 60 * 1000
    /** 中间产物总量上限: 超限触发清理 (checkpoint 实测 51B/px,
     * 12MP 约 612MB/趟, 是占用暴涨主凶)。 */
    const val INTERMEDIATE_CAP_BYTES = 512L * 1024 * 1024
    const val DIAG_CAP_BYTES = 5L * 1024 * 1024
    const val HISTORY_THUMB_KEEP = 20

    data class Category(val name: String, val bytes: Long, val files: Int)
    data class Report(val categories: List<Category>, val freedBytes: Long) {
        val totalBytes: Long get() = categories.sumOf { it.bytes }
        fun summary(): String = categories.joinToString(";") {
            "${it.name}=${it.bytes}B/${it.files}"
        } + ";freed=${freedBytes}B"
    }

    private fun dirStats(dir: File, name: String = dir.name): Category {
        var bytes = 0L; var files = 0
        if (dir.exists()) dir.walkTopDown().forEach {
            if (it.isFile) { bytes += it.length(); files++ }
        }
        return Category(name, bytes, files)
    }

    private fun fileStats(name: String, vararg files: File): Category {
        var bytes = 0L; var count = 0
        for (f in files) if (f.isFile) { bytes += f.length(); count++ }
        return Category(name, bytes, count)
    }

    /** files 根 mask-paint-* (不在固定子目录内, 旧 usage 漏统计)。 */
    private fun maskPaintFiles(filesDir: File): List<File> =
        filesDir.listFiles { f -> f.isFile && f.name.startsWith("mask-paint-") }
            ?.toList() ?: emptyList()

    /**
     * 中间产物帽口径排除集 (冷/会话统一): 固定解包/可选包/导入临时/
     * 任务状态只统计不清理, 不触发删 checkpoint (批5 nox 口径反例:
     * 会话旧排除集漏 nox_pack, ~108.9MB 计入帽提前删可续跑 checkpoint)。
     * nox_import_tmp 会话内可能正在导入, 同样不计帽; 冷启动清残留。
     */
    private val CAP_EXCLUDED = setOf(
        "spcc", "skyseg_ncnn", "nox_pack", "nox_import_tmp", "task_state"
    )

    private fun intermediateBytes(cacheDir: File, filesDir: File): Long =
        usage(cacheDir, filesDir).filter { it.name !in CAP_EXCLUDED }
            .sumOf { it.bytes }

    /** 占用统计 (设置页/日志共用口径)。根级大文件一并统计 (批5漏统计反例)。 */
    fun usage(cacheDir: File, filesDir: File): List<Category> = listOf(
        dirStats(File(cacheDir, "starfield-v3")),
        dirStats(File(cacheDir, "starfield-pano")),
        dirStats(File(cacheDir, "starfield-timelapse")),
        dirStats(File(cacheDir, "share")),
        dirStats(File(cacheDir, "selfcheck"), "selfcheck_cache"),
        dirStats(File(cacheDir, "diag")),
        fileStats("nox_import_tmp", File(cacheDir, "nox_import_tmp.onnx")),
        dirStats(File(filesDir, "starstack_checkpoints")),
        dirStats(File(filesDir, "history_thumbs")),
        dirStats(File(filesDir, "spcc")),
        dirStats(File(filesDir, "skyseg_ncnn")),
        dirStats(File(filesDir, "nox_pack")),
        dirStats(File(filesDir, "selfcheck"), "selfcheck_files"),
        fileStats("mask_paint", *maskPaintFiles(filesDir).toTypedArray()),
        fileStats(
            "task_state",
            File(filesDir, "starstack_task_journal.bin"),
            File(filesDir, "starstack_task_request.bin")
        )
    )

    private fun deleteTree(f: File): Long {
        var freed = 0L
        if (!f.exists()) return 0L
        f.walkBottomUp().forEach {
            val len = if (it.isFile) it.length() else 0L
            if (it.delete()) freed += len
        }
        return freed
    }

    private fun purgeDirContents(dir: File): Long {
        var freed = 0L
        dir.listFiles()?.forEach { freed += deleteTree(it) }
        return freed
    }

    /** 任务终态立即删本任务 checkpoint 全目录 (成功/失败/取消)。 */
    fun purgeTaskCheckpoint(filesDir: File, taskId: Long): Long {
        var freed = deleteTree(File(filesDir, "starstack_checkpoints/task_$taskId"))
        // .source 与 .source.part 一并删 (旧版 part 靠调用方补删, API 不完整)
        for (suffix in listOf(".source", ".source.part")) {
            val manifest = File(filesDir, "starstack_checkpoints/task_$taskId$suffix")
            if (manifest.exists()) { val l = manifest.length(); if (manifest.delete()) freed += l }
        }
        return freed
    }

    /** 目录内文件最新 mtime (目录 mtime 会被建子目录刷新, 不代表任务新旧)。 */
    private fun newestMtime(dir: File): Long =
        dir.walkTopDown().filter { it.isFile }
            .maxOfOrNull { it.lastModified() } ?: dir.lastModified()

    /** checkpoint 任务目录 (task_<id>), 按内含文件最新 mtime 新到旧。 */
    fun checkpointDirs(filesDir: File): List<File> =
        File(filesDir, "starstack_checkpoints").listFiles()
            ?.filter { it.isDirectory && it.name.startsWith("task_") }
            ?.sortedByDescending { newestMtime(it) } ?: emptyList()

    /** 已有 checkpoint 目录中的最大 taskId (跨进程 taskId 种子, 防目录碰撞)。 */
    fun maxCheckpointTaskId(filesDir: File): Long =
        checkpointDirs(filesDir).mapNotNull {
            it.name.removePrefix("task_").toLongOrNull()
        }.maxOrNull() ?: 0L

    /**
     * checkpoint 只留最近 1 个 (中断可续算), 其余全清 + 孤儿 .source 清理。
     * cutoffMs 之后新建/更新的目录视为竞态中的新任务, 不删不计数
     * (冷启动 purge 异步线程与用户立即开新任务的竞态保护)。
     */
    fun purgeCheckpointsKeepLatest(
        filesDir: File, nowMs: Long, cutoffMs: Long = Long.MAX_VALUE
    ): Long {
        var freed = 0L
        val ckpts = checkpointDirs(filesDir).filter { newestMtime(it) <= cutoffMs }
        ckpts.drop(1).forEach { freed += deleteTree(it) }
        ckpts.firstOrNull()?.let {
            if (nowMs - newestMtime(it) > CHECKPOINT_TTL_MS) freed += deleteTree(it)
        }
        File(filesDir, "starstack_checkpoints").listFiles()
            ?.filter { it.isFile && it.name.endsWith(".source") &&
                it.lastModified() <= cutoffMs }
            ?.forEach { f ->
                val taskDir = File(f.parentFile, f.name.removeSuffix(".source"))
                if (!taskDir.exists()) { val l = f.length(); if (f.delete()) freed += l }
            }
        return freed
    }

    /**
     * 会话内有界 (每趟终态调用): 旧版总量上限只在冷启动 purge 检查,
     * 连跑不重启时中断残留 checkpoint 永远不清 (终态只删本趟)。
     * 本函数: checkpoint 只留最近 1 个、result 只留最近 1 趟、
     * share 只留最近 1 个; 中间产物仍超上限时连最近 checkpoint 一并清
     * (与冷启动口径一致; 单个 24MP checkpoint 约 1.24GB 本身超上限,
     * 保留它与 512MiB 上限不可兼得, 上限优先)。
     */
    /**
     * diag 帽: 最旧先删 (feedback zip 与 diag 共池); last-diag 单文件
     * 超帽时截断保留头部 (摘要在前) 至帽内, 否则冷/会话均不收敛。
     */
    private fun purgeDiagCap(cacheDir: File): Long {
        var freed = 0L
        val diagFiles = File(cacheDir, "diag").listFiles()
            ?.filter { it.isFile }?.sortedBy { it.lastModified() } ?: return 0L
        var diagBytes = diagFiles.sumOf { it.length() }
        for (f in diagFiles) {
            if (diagBytes <= DIAG_CAP_BYTES) break
            if (f.name == "last-diag.txt") continue
            val len = f.length()
            if (f.delete()) { freed += len; diagBytes -= len }
        }
        val last = File(cacheDir, "diag/last-diag.txt")
        if (diagBytes > DIAG_CAP_BYTES && last.isFile &&
            last.length() > DIAG_CAP_BYTES
        ) {
            val excess = last.length() - DIAG_CAP_BYTES
            try {
                java.io.RandomAccessFile(last, "rw").use {
                    it.setLength(DIAG_CAP_BYTES)
                }
                freed += excess
            } catch (_: Throwable) {
            }
        }
        return freed
    }

    /** history 缩略图留最新 HISTORY_THUMB_KEEP (冷/会话共用)。 */
    private fun purgeHistoryThumbs(filesDir: File): Long {
        var freed = 0L
        val thumbs = File(filesDir, "history_thumbs").listFiles()
            ?.filter { it.isFile }?.sortedByDescending { it.lastModified() }
            ?: return 0L
        thumbs.drop(HISTORY_THUMB_KEEP).forEach { f ->
            val len = f.length(); if (f.delete()) freed += len
        }
        return freed
    }

    /** mask-paint 只留最新 1 (冷/会话共用)。 */
    private fun purgeMaskPaint(filesDir: File): Long {
        var freed = 0L
        maskPaintFiles(filesDir).sortedByDescending { it.lastModified() }
            .drop(1).forEach { f ->
                val len = f.length(); if (f.delete()) freed += len
            }
        return freed
    }

    fun enforceSessionBound(cacheDir: File, filesDir: File): Long {
        var freed = 0L
        try {
            val now = System.currentTimeMillis()
            freed += purgeCheckpointsKeepLatest(filesDir, now)
            freed += purgeResultTemps(cacheDir, keepRuns = 1)
            freed += pruneShareArtifacts(cacheDir, null)
            // 会话覆盖补齐 (批5覆盖窄反例): diag 帽/history/mask
            // 旧版只在冷启动清, 长会话不重启永不收敛; 终态无任务
            // 在跑, 与冷 purge 同口径即时有界。
            freed += purgeDiagCap(cacheDir)
            freed += purgeHistoryThumbs(filesDir)
            freed += purgeMaskPaint(filesDir)
            if (intermediateBytes(cacheDir, filesDir) > INTERMEDIATE_CAP_BYTES) {
                freed += purgeDirContents(File(filesDir, "starstack_checkpoints"))
                // 触顶也不删当前趟 result 组: 预览已取但保存到
                // 相册/分享在终态清理之后读 argb, 删之即保存拦截
                // (批6核查); 帽靠清 checkpoint/share/v3 其余收敛,
                // 当前组在下一趟终态按 keepRuns=1 自然淘汰。
                freed += purgeResultTemps(cacheDir, keepRuns = 1)
                freed += purgeDirContents(File(cacheDir, "share"))
                // 触顶补清 v3 工作文件 (frame/band/export/job 等):
                // 旧版只清 checkpoint/result/share, 连跑增长主因若是
                // v3 工作文件 (魅族实测 +73MB/趟), 触顶后仍超上限
                // 不收敛, 须冷启动 purge 才清。终态无任务在跑, 安全。
                freed += FrameIo.purgeV3WorkFiles(cacheDir,
                    keepResultPrefix = latestResultPrefix(cacheDir))
                // pano/timelapse 工作目录仅触顶时清 (未触顶保留,
                // 避免终态误删另一模式待用残留; 冷启动全清口径不变)
                freed += purgeDirContents(File(cacheDir, "starfield-pano"))
                freed += purgeDirContents(File(cacheDir, "starfield-timelapse"))
            }
        } catch (_: Throwable) {
        }
        return freed
    }

    /** 最新 result 组前缀 (result<millis>_<seq>), 无则 null。 */
    fun latestResultPrefix(cacheDir: File): String? {
        val dir = File(cacheDir, "starfield-v3")
        return dir.listFiles()?.filter { it.isFile && it.name.startsWith("result") }
            ?.maxByOrNull { it.lastModified() }
            ?.name?.substringBeforeLast('.')
    }

    /** result 临时产物只留最近 1 趟 (按文件名前缀分组)。 */
    fun purgeResultTemps(cacheDir: File, keepRuns: Int = 1): Long {
        val dir = File(cacheDir, "starfield-v3")
        val results = dir.listFiles()?.filter {
            it.isFile && it.name.startsWith("result")
        } ?: return 0L
        val groups = results.groupBy { it.name.substringBeforeLast('.') }
            .entries.sortedByDescending { e -> e.value.maxOf { it.lastModified() } }
        var freed = 0L
        groups.drop(keepRuns).forEach { e -> e.value.forEach { f ->
            val l = f.length(); if (f.delete()) freed += l
        } }
        return freed
    }

    /**
     * v72.3.1: share/selfcheck 会话内即时有界。旧版只留最近1个仅在
     * 冷启动 purge() 内, 连跑不重启永不触发 (魅族20十趟 share 10个
     * 25.2MB)。每趟打包/延时完成即调: share 打包目录只留最新1个
     * (keepRunId 指定本趟), 延时 mp4 只留最新1个 (与打包目录分开计,
     * 旧 drop(1) 混排可能误删当前成片), selfcheck share zip 只留1个。
     */
    fun pruneShareArtifacts(cacheDir: File, keepRunId: String?): Long =
        pruneShareArtifactsReport(cacheDir, keepRunId).freedBytes

    /** prune 结果 (批12): 删了什么须可明示, 旧版只回 freed 且调用方
     *  全忽略, 旧成片/旧打包被静默删用户无从知晓。 */
    data class PruneReport(val freedBytes: Long, val deletedNames: List<String>) {
        fun note(): String = if (deletedNames.isEmpty()) "" else
            "旧分享产物已清理（只留最新）：${deletedNames.joinToString("、")}"
    }

    fun pruneShareArtifactsReport(cacheDir: File, keepRunId: String?): PruneReport {
        var freed = 0L
        val deleted = mutableListOf<String>()
        try {
            val share = File(cacheDir, "share")
            val runDirs = share.listFiles()?.filter { it.isDirectory }
                ?.sortedByDescending { it.lastModified() } ?: emptyList()
            val keepDir = runDirs.firstOrNull { it.name == keepRunId } ?: runDirs.firstOrNull()
            runDirs.filter { it != keepDir }.forEach {
                val before = freed; freed += deleteTree(it)
                if (!it.exists()) deleted += it.name else if (freed > before) deleted += it.name + "(部分)"
            }
            val videos = share.listFiles()?.filter {
                it.isFile && it.name.endsWith(".mp4") &&
                    (it.name.startsWith("timelapse_") || it.name.startsWith("timelapse-"))
            }?.sortedByDescending { it.lastModified() } ?: emptyList()
            // keepRunId 指定本趟时按名保留本趟成片, 不靠 mtime 猜最新
            val keepVideo = videos.firstOrNull {
                keepRunId != null && it.name == "timelapse_" +
                    keepRunId.removePrefix("timelapse-") + ".mp4"
            } ?: videos.firstOrNull()
            videos.filter { it != keepVideo }.forEach {
                val l = it.length(); if (it.delete()) { freed += l; deleted += it.name }
            }
            // 只清本应用 share_*.zip (批12: 旧版 selfcheck 下任意 .zip
            // 都进 drop(1), 非分享包文件会被误删)
            val zips = File(cacheDir, "selfcheck").listFiles()
                ?.filter { it.isFile && it.name.startsWith("share_") && it.name.endsWith(".zip") }
                ?.sortedByDescending { it.lastModified() } ?: emptyList()
            zips.drop(1).forEach {
                val l = it.length(); if (it.delete()) { freed += l; deleted += it.name }
            }
        } catch (_: Throwable) {
        }
        return PruneReport(freed, deleted)
    }

    /** 人读字节数 (存储明示用)。 */
    fun humanBytes(bytes: Long): String = when {
        bytes < 1024 -> "${bytes}B"
        bytes < 1024 * 1024 -> String.format(java.util.Locale.US, "%.1fKB", bytes / 1024.0)
        bytes < 1024L * 1024 * 1024 ->
            String.format(java.util.Locale.US, "%.1fMB", bytes / 1048576.0)
        else -> String.format(java.util.Locale.US, "%.2fGB", bytes / 1073741824.0)
    }

    /**
     * 存储明示行 (批12: 旧版 usage 只进 diag/CrashLog, 界面无任何
     * 展示, 冷启动/会话清理删了什么用户无从知晓)。只列非零类 +
     * 总量 + 清理口径; 成片永不自动删明示。
     */
    fun displayLines(categories: List<Category>): List<String> {
        val lines = mutableListOf<String>()
        lines += "应用占用合计 ${humanBytes(categories.sumOf { it.bytes })}" +
            "（中间产物上限 ${humanBytes(INTERMEDIATE_CAP_BYTES)}，超限自动清理）"
        categories.filter { it.bytes > 0 }.sortedByDescending { it.bytes }.forEach {
            lines += "· ${it.name} ${humanBytes(it.bytes)}（${it.files} 个文件）"
        }
        lines += "分享打包/延时成片/自检包各只留最新 1 个；检查点只留最近 1 个（7 天内可续算）；" +
            "相册/Download 中的成片永不自动删除。"
        return lines
    }

    /**
     * 冷启动清理 (确认无任务在跑时调用):
     * - 工作目录 (v3/pano/timelapse) 全清: 任务结束/取消/崩溃残留
     * - share/selfcheck zip 超 24h 清
     * - diag 超上限按旧到新删 (保留 last-diag.txt)
     * - 检查点超 7 天清 (可恢复窗口内保留)
     * - 历史缩略图只留最新 20, mask 只留最新 1
     */
    fun purge(cacheDir: File, filesDir: File, nowMs: Long = System.currentTimeMillis()): Report {
        var freed = 0L
        try {
            // cutoff: purge 启动后新建的文件属竞态中的新任务, 一律不删
            freed += FrameIo.purgeStaleWork(cacheDir, cutoffMs = nowMs)
            freed += purgeDirContents(File(cacheDir, "starfield-pano"))
            freed += purgeDirContents(File(cacheDir, "starfield-timelapse"))
            // share/selfcheck 超 24h 清 (按内含文件最新 mtime 判,
            // 目录 mtime 会被后续写入刷新, 不能只看目录)
            for (base in listOf(File(cacheDir, "share"), File(cacheDir, "selfcheck"))) {
                base.listFiles()?.forEach { entry ->
                    val newest = if (entry.isDirectory)
                        entry.walkTopDown().filter { it.isFile }
                            .maxOfOrNull { it.lastModified() } ?: entry.lastModified()
                    else entry.lastModified()
                    val isShareZip = base.name != "selfcheck" ||
                        (entry.isFile && entry.name.startsWith("share_") &&
                            entry.name.endsWith(".zip"))
                    if (isShareZip && nowMs - newest > SHARE_TTL_MS) freed += deleteTree(entry)
                }
            }
            // diag 上限 (含 last-diag 单文件截断, 与会话同口径)
            freed += purgeDiagCap(cacheDir)
            // nox 导入临时残留 (导入中被杀): 冷启动无导入在跑, 直接清;
            // 会话内可能正在导入, 不清不计帽 (见 CAP_EXCLUDED)
            val importTmp = File(cacheDir, "nox_import_tmp.onnx")
            if (importTmp.isFile) {
                val len = importTmp.length()
                if (importTmp.delete()) freed += len
            }
            // 检查点只留最近 1 个中断可续算, 其余全清 (含过期);
            // 每趟新 taskId 目录是占用暴涨主凶 (51B/px)。
            freed += purgeCheckpointsKeepLatest(filesDir, nowMs, cutoffMs = nowMs)
            // result 临时产物只留最近 1 趟
            freed += purgeResultTemps(cacheDir, keepRuns = 1)
            // share 打包/延时成片/selfcheck zip 各只留最近 1 个
            freed += pruneShareArtifacts(cacheDir, null)
            // 总量上限触发: 中间产物超限时连最近 checkpoint/result 一并清
            // (排除集与会话统一, 见 CAP_EXCLUDED)
            val intermediate = intermediateBytes(cacheDir, filesDir)
            if (intermediate > INTERMEDIATE_CAP_BYTES) {
                checkpointDirs(filesDir)
                    .filter { newestMtime(it) <= nowMs }
                    .forEach { freed += deleteTree(it) }
                freed += purgeResultTemps(cacheDir, keepRuns = 0)
                freed += purgeDirContents(File(cacheDir, "share"))
                // 与会话内上限分支同口径补清 v3 工作文件 (cutoff
                // 保护竞态新任务); 冷启动开头已清过一轮, 此处兜底
                // purge 期间口径外残留, 保证触顶后收敛。
                freed += FrameIo.purgeV3WorkFiles(cacheDir, cutoffMs = nowMs)
            }
            // 历史缩略图上限 + mask 只留最新 (与会话共用 helper)
            freed += purgeHistoryThumbs(filesDir)
            freed += purgeMaskPaint(filesDir)
        } catch (_: Throwable) {
            // 清理失败不影响使用
        }
        return Report(usage(cacheDir, filesDir), freed)
    }
}
