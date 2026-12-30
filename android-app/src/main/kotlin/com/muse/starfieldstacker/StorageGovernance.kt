package com.muse.starfieldstacker

import java.io.File

/**
 * 占用空间治理: 中间产物自动清理 + 占用统计。
 *
 * 原则: 用户成片 (MediaStore Pictures/Download/Movies) 永不自动删;
 * 模型/星表固定解包 (spcc/skyseg_ncnn) 只统计不清理;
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

    private fun dirStats(dir: File): Category {
        var bytes = 0L; var files = 0
        if (dir.exists()) dir.walkTopDown().forEach {
            if (it.isFile) { bytes += it.length(); files++ }
        }
        return Category(dir.name, bytes, files)
    }

    /** 占用统计 (设置页/日志共用口径)。 */
    fun usage(cacheDir: File, filesDir: File): List<Category> = listOf(
        dirStats(File(cacheDir, "starfield-v3")),
        dirStats(File(cacheDir, "starfield-pano")),
        dirStats(File(cacheDir, "starfield-timelapse")),
        dirStats(File(cacheDir, "share")),
        dirStats(File(cacheDir, "selfcheck")),
        dirStats(File(cacheDir, "diag")),
        dirStats(File(filesDir, "starstack_checkpoints")),
        dirStats(File(filesDir, "history_thumbs")),
        dirStats(File(filesDir, "spcc")),
        dirStats(File(filesDir, "skyseg_ncnn")),
        dirStats(File(filesDir, "selfcheck"))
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
        val manifest = File(filesDir, "starstack_checkpoints/task_$taskId.source")
        if (manifest.exists()) { val l = manifest.length(); if (manifest.delete()) freed += l }
        return freed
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
    fun pruneShareArtifacts(cacheDir: File, keepRunId: String?): Long {
        var freed = 0L
        try {
            val share = File(cacheDir, "share")
            val runDirs = share.listFiles()?.filter { it.isDirectory }
                ?.sortedByDescending { it.lastModified() } ?: emptyList()
            val keepDir = runDirs.firstOrNull { it.name == keepRunId } ?: runDirs.firstOrNull()
            runDirs.filter { it != keepDir }.forEach { freed += deleteTree(it) }
            val videos = share.listFiles()?.filter {
                it.isFile && it.name.endsWith(".mp4") &&
                    (it.name.startsWith("timelapse_") || it.name.startsWith("timelapse-"))
            }?.sortedByDescending { it.lastModified() } ?: emptyList()
            videos.drop(1).forEach { val l = it.length(); if (it.delete()) freed += l }
            val zips = File(cacheDir, "selfcheck").listFiles()
                ?.filter { it.isFile && it.name.endsWith(".zip") }
                ?.sortedByDescending { it.lastModified() } ?: emptyList()
            zips.drop(1).forEach { val l = it.length(); if (it.delete()) freed += l }
        } catch (_: Throwable) {
        }
        return freed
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
            freed += FrameIo.purgeStaleWork(cacheDir)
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
            // diag 上限
            val diag = File(cacheDir, "diag")
            val diagFiles = diag.listFiles()?.filter { it.isFile }
                ?.sortedBy { it.lastModified() } ?: emptyList()
            var diagBytes = diagFiles.sumOf { it.length() }
            for (f in diagFiles) {
                if (diagBytes <= DIAG_CAP_BYTES) break
                if (f.name == "last-diag.txt") continue
                val len = f.length()
                if (f.delete()) { freed += len; diagBytes -= len }
            }
            // 检查点只留最近 1 个中断可续算, 其余全清 (含过期);
            // 每趟新 taskId 目录是占用暴涨主凶 (51B/px)。
            val ckpts = File(filesDir, "starstack_checkpoints").listFiles()
                ?.filter { it.isDirectory && it.name.startsWith("task_") }
                ?.sortedByDescending { it.lastModified() } ?: emptyList()
            ckpts.drop(1).forEach { freed += deleteTree(it) }
            ckpts.firstOrNull()?.let {
                if (nowMs - it.lastModified() > CHECKPOINT_TTL_MS) freed += deleteTree(it)
            }
            File(filesDir, "starstack_checkpoints").listFiles()
                ?.filter { it.isFile && it.name.endsWith(".source") }
                ?.forEach { f ->
                    val taskDir = File(f.parentFile, f.name.removeSuffix(".source"))
                    if (!taskDir.exists()) { val l = f.length(); if (f.delete()) freed += l }
                }
            // result 临时产物只留最近 1 趟
            freed += purgeResultTemps(cacheDir, keepRuns = 1)
            // share 打包/延时成片/selfcheck zip 各只留最近 1 个
            freed += pruneShareArtifacts(cacheDir, null)
            // 总量上限触发: 中间产物超限时连最近 checkpoint/result 一并清
            val intermediate = usage(cacheDir, filesDir)
                .filter { it.name !in setOf("spcc", "skyseg_ncnn") }
                .sumOf { it.bytes }
            if (intermediate > INTERMEDIATE_CAP_BYTES) {
                freed += purgeDirContents(File(filesDir, "starstack_checkpoints"))
                freed += purgeResultTemps(cacheDir, keepRuns = 0)
                freed += purgeDirContents(File(cacheDir, "share"))
            }
            // 历史缩略图上限
            val thumbs = File(filesDir, "history_thumbs").listFiles()
                ?.filter { it.isFile }?.sortedByDescending { it.lastModified() }
                ?: emptyList()
            thumbs.drop(HISTORY_THUMB_KEEP).forEach { f ->
                val len = f.length(); if (f.delete()) freed += len
            }
            // mask 只留最新
            val masks = filesDir.listFiles { f -> f.isFile && f.name.startsWith("mask-paint-") }
                ?.sortedByDescending { it.lastModified() } ?: emptyList()
            masks.drop(1).forEach { f ->
                val len = f.length(); if (f.delete()) freed += len
            }
        } catch (_: Throwable) {
            // 清理失败不影响使用
        }
        return Report(usage(cacheDir, filesDir), freed)
    }
}
