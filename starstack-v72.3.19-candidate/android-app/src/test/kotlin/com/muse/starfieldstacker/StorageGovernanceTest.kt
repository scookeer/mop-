package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.nio.file.Files

class StorageGovernanceTest {
    private fun write(f: File, bytes: Int, mtime: Long) {
        f.parentFile?.mkdirs(); f.writeBytes(ByteArray(bytes)); f.setLastModified(mtime)
    }

    @Test fun multiRunUsageBounded() {
        val root = Files.createTempDirectory("storage-gov").toFile()
        val cache = File(root, "cache"); val files = File(root, "files")
        val now = 1_700_000_000_000L
        var prevTotal = -1L
        // 连跑 10 趟: 每趟产生工作残留/分享/diag/缩略图/checkpoint
        for (run in 0 until 10) {
            val t = now + run * 3_600_000L
            write(File(cache, "starfield-v3/starfield_band_$run.tmp"), 1_000_000, t)
            write(File(cache, "starfield-pano/pano_$run.argb"), 500_000, t)
            write(File(cache, "starfield-timelapse/frame_$run.jpg"), 300_000, t)
            write(File(cache, "share/run$run/share.zip"), 200_000, t - 25L * 3600 * 1000)
            write(File(cache, "diag/diag_$run.txt"), 600_000, t)
            write(File(cache, "diag/last-diag.txt"), 1_000, t)
            write(File(files, "history_thumbs/run$run.jpg"), 10_000, t)
            write(File(files, "starstack_checkpoints/task_$run/native/linear.bandstore"), 153_000_000, t)
            write(File(cache, "starfield-v3/result${run}.argb"), 12_000_000, t)
            write(File(files, "mask-paint-$run-f2.u8"), 50_000, t)
            write(File(files, "spcc/gaia.spccpack"), 9_000_000, t) // 模型只统计不删
            val report = StorageGovernance.purge(cache, files, t)
            assertTrue("freed>0 run=$run", report.freedBytes > 0)
            // 有界口径: diag 在 5MiB 上限内逐趟填充 (600KB/趟) 属设计内
            // 增长, 总量须低于各分类上限之和; diag 达上限后 (run>=9)
            // 净增只剩缩略图 10KB/趟, 平台期成立。
            val ceiling = 9_000_000L + 153_000_000L + StorageGovernance.DIAG_CAP_BYTES +
                1_000 + 20 * 10_000L + 50_000L + 12_000_000L
            assertTrue("占用有界 run=$run total=${report.totalBytes} ceiling=$ceiling",
                report.totalBytes <= ceiling)
            if (prevTotal >= 0 && run >= 9) {
                assertTrue("平台期 run=$run total=${report.totalBytes} prev=$prevTotal",
                    report.totalBytes <= prevTotal + 10_000)
            }
            prevTotal = report.totalBytes
        }
        val usage = StorageGovernance.usage(cache, files).associateBy { it.name }
        assertEquals(0L, usage["starfield-pano"]!!.bytes)
        assertEquals(0L, usage["starfield-timelapse"]!!.bytes)
        assertEquals(9_000_000L, usage["spcc"]!!.bytes)
        assertTrue(usage["diag"]!!.bytes <= StorageGovernance.DIAG_CAP_BYTES + 1_000)
        assertTrue(usage["history_thumbs"]!!.files <= 20)
        // checkpoint 只留最近 1 个, result 只留最近 1 趟
        assertTrue(usage["starstack_checkpoints"]!!.bytes <= 153_000_000)
        assertTrue(usage["starfield-v3"]!!.bytes <= 12_000_000)
        root.deleteRecursively()
    }

    private fun sparse(f: File, bytes: Long, mtime: Long) {
        f.parentFile?.mkdirs()
        java.io.RandomAccessFile(f, "rw").use { it.setLength(bytes) }
        f.setLastModified(mtime)
    }

    @Test fun sessionBoundMultiRunNetGrowth() {
        // 会话内连跑不重启: 每趟终态删本趟 + enforceSessionBound。
        // 每趟另留一个中断残留 checkpoint (进程被杀口径, 无终态删除),
        // 旧版只在冷启动清, 会话内无限累积; 新版须有界。
        val root = Files.createTempDirectory("storage-session").toFile()
        val cache = File(root, "cache"); val files = File(root, "files")
        val now = 1_700_000_000_000L
        val ckptBytes = 200L * 1024 * 1024 // 单趟 checkpoint 量级 (稀疏)
        var totalRun5 = -1L
        for (run in 0 until 10) {
            val t = now + run * 3_600_000L
            // 本趟 checkpoint (终态删除) + 中断残留 checkpoint
            sparse(File(files, "starstack_checkpoints/task_$run/native/linear.bandstore"),
                ckptBytes, t)
            sparse(File(files, "starstack_checkpoints/task_${100 + run}/native/linear.bandstore"),
                ckptBytes, t + 1)
            write(File(cache, "starfield-v3/result${run}.argb"), 12_000_000, t)
            write(File(cache, "share/run$run/share.zip"), 200_000, t)
            StorageGovernance.purgeTaskCheckpoint(files, run.toLong())
            StorageGovernance.enforceSessionBound(cache, files)
            val dirs = StorageGovernance.checkpointDirs(files)
            assertTrue("checkpoint 目录有界 run=$run dirs=${dirs.size}", dirs.size <= 1)
            val usage = StorageGovernance.usage(cache, files).associateBy { it.name }
            assertTrue("checkpoint 字节有界 run=$run",
                usage["starstack_checkpoints"]!!.bytes <= ckptBytes)
            val total = usage.values.sumOf { it.bytes }
            if (run == 5) totalRun5 = total
            if (run == 9) {
                assertTrue("连跑净增有界 run9=$total run5=$totalRun5",
                    total <= totalRun5 + 1_000_000)
            }
        }
        root.deleteRecursively()
    }

    @Test fun coldPurgeCapDeletesOversizeSingleCheckpoint() {
        // 单个 24MP checkpoint 约 1.24GB 本身超 512MiB 上限:
        // 冷启动 purge 上限优先, 连最近 1 个一并清 (续算窗口让位于上限)。
        val root = Files.createTempDirectory("storage-cap").toFile()
        val cache = File(root, "cache"); val files = File(root, "files")
        val now = 1_700_000_000_000L
        sparse(File(files, "starstack_checkpoints/task_3/native/linear.bandstore"),
            600L * 1024 * 1024, now)
        File(files, "starstack_checkpoints/task_3/native").setLastModified(now)
        File(files, "starstack_checkpoints/task_3").setLastModified(now)
        val report = StorageGovernance.purge(cache, files, now)
        assertEquals(0, StorageGovernance.checkpointDirs(files).size)
        assertTrue("freed 含超上限 checkpoint", report.freedBytes >= 600L * 1024 * 1024)
        root.deleteRecursively()
    }

    @Test fun purgeCutoffProtectsRacingNewTask() {
        // 冷启动 purge 异步线程竞态: cutoff 后新建的 checkpoint 不删。
        val root = Files.createTempDirectory("storage-cutoff").toFile()
        val cache = File(root, "cache"); val files = File(root, "files")
        val now = 1_700_000_000_000L
        sparse(File(files, "starstack_checkpoints/task_1/native/linear.bandstore"),
            10_000_000, now - 3_600_000)
        File(files, "starstack_checkpoints/task_1").setLastModified(now - 3_600_000)
        sparse(File(files, "starstack_checkpoints/task_2/native/linear.bandstore"),
            10_000_000, now - 3_500_000)
        File(files, "starstack_checkpoints/task_2").setLastModified(now - 3_500_000)
        val racing = File(files, "starstack_checkpoints/task_3/native/linear.bandstore")
        sparse(racing, 10_000_000, now + 60_000)
        racing.parentFile.setLastModified(now + 60_000)
        File(files, "starstack_checkpoints/task_3").setLastModified(now + 60_000)
        StorageGovernance.purge(cache, files, now)
        assertTrue("竞态新任务 checkpoint 保留", racing.exists())
        // cutoff 前只留最近 1 个 (task_2) + 竞态新任务 task_3
        assertEquals(2, StorageGovernance.checkpointDirs(files).size)
        assertTrue(!File(files, "starstack_checkpoints/task_1").exists())
        root.deleteRecursively()
    }

    @Test fun maxCheckpointTaskIdSeed() {
        val root = Files.createTempDirectory("storage-seed").toFile()
        val files = File(root, "files")
        assertEquals(0L, StorageGovernance.maxCheckpointTaskId(files))
        write(File(files, "starstack_checkpoints/task_7/native/x"), 1, 1L)
        write(File(files, "starstack_checkpoints/task_3/native/x"), 1, 1L)
        write(File(files, "starstack_checkpoints/task_abc/native/x"), 1, 1L)
        assertEquals(7L, StorageGovernance.maxCheckpointTaskId(files))
        root.deleteRecursively()
    }

    @Test fun pruneShareArtifactsSessionBounded() {
        // v72.3.1: 会话内连跑不重启, 每趟打包后即时清理须有界
        val root = Files.createTempDirectory("storage-share").toFile()
        val cache = File(root, "cache")
        val now = 1_700_000_000_000L
        for (run in 0 until 10) {
            val t = now + run * 60_000L
            write(File(cache, "share/run$run/starfield_run$run.jpg"), 200_000, t)
            write(File(cache, "share/timelapse_$run.mp4"), 300_000, t)
            write(File(cache, "selfcheck/share_run$run.zip"), 200_000, t)
            StorageGovernance.pruneShareArtifacts(cache, "run$run")
            val share = File(cache, "share").listFiles() ?: emptyArray()
            assertEquals("打包目录只留1 run=$run", 1, share.count { it.isDirectory })
            assertEquals("延时成片只留1 run=$run", 1,
                share.count { it.isFile && it.name.endsWith(".mp4") })
            assertEquals("selfcheck zip 只留1 run=$run", 1,
                (File(cache, "selfcheck").listFiles() ?: emptyArray()).size)
        }
        root.deleteRecursively()
    }

    @Test fun sessionBoundCapPurgesV3WorkFiles() {
        // 魅族实测连跑 +73MB/趟主因 starfield-v3 工作文件:
        // 旧版上限分支只清 checkpoint/result/share, 触顶不收敛。
        // 新版触顶补清 frame/band/export/job, 总量回落上限内;
        // 未触顶时 v3 工作文件不动 (结果页/导出仍可用)。
        val root = Files.createTempDirectory("storage-cap-v3").toFile()
        val cache = File(root, "cache"); val files = File(root, "files")
        val now = 1_700_000_000_000L
        val mb = 1024L * 1024
        // 未触顶: 100MB v3 工作文件保留
        sparse(File(cache, "starfield-v3/frame0.argb"), 100 * mb, now)
        StorageGovernance.enforceSessionBound(cache, files)
        assertTrue("未触顶不误删 v3 工作文件",
            File(cache, "starfield-v3/frame0.argb").exists())
        // 触顶: v3 工作文件合计 600MB > 512MiB 上限
        sparse(File(cache, "starfield-v3/starfield_band_0.tmp"), 200 * mb, now)
        sparse(File(cache, "starfield-v3/frame1.src"), 150 * mb, now)
        sparse(File(cache, "starfield-v3/export.tif"), 100 * mb, now)
        sparse(File(cache, "starfield-v3/job1.spec"), 1 * mb, now)
        sparse(File(cache, "starfield-v3/job1.result"), 1 * mb, now)
        sparse(File(cache, "starfield-v3/result1.argb"), 50 * mb, now)
        // 非工作文件 (用户相关/未知) 不清
        write(File(cache, "starfield-v3/keep-note.txt"), 1_000, now)
        val freed = StorageGovernance.enforceSessionBound(cache, files)
        assertTrue("触顶释放量 freed=$freed", freed >= 550 * mb) // 当前 result 组 50MB 保护保留 (批6)
        val v3 = File(cache, "starfield-v3").listFiles()?.map { it.name } ?: emptyList()
        assertEquals("v3 只剩当前 result 组与非工作文件",
            listOf("keep-note.txt", "result1.argb"), v3.sorted())
        val intermediate = StorageGovernance.usage(cache, files)
            .filter { it.name !in setOf("spcc", "skyseg_ncnn") }
            .sumOf { it.bytes }
        assertTrue("触顶后收敛 intermediate=$intermediate",
            intermediate <= StorageGovernance.INTERMEDIATE_CAP_BYTES)
        root.deleteRecursively()
    }

    // ---- 批5存储反例回归 (freed0/nox误删/覆盖窄/usage漏) ----

    @Test fun aiAndPreviewFilesCapConverge() {
        // 旧版 ai_*/preview/mask 单名文件不入 purge 模式: 触顶 freed=0
        val mb = 1024L * 1024
        val root = Files.createTempDirectory("storage-ai-cap").toFile()
        val cache = File(root, "cache"); val files = File(root, "files")
        sparse(File(cache, "starfield-v3/ai_starless.argb"), 300 * mb, 1L)
        sparse(File(cache, "starfield-v3/ai_denoised.argb"), 300 * mb, 1L)
        val freed = StorageGovernance.enforceSessionBound(cache, files)
        assertTrue("ai 触顶须释放 freed=$freed", freed >= 600 * mb)
        assertFalse(File(cache, "starfield-v3/ai_starless.argb").exists())
        assertFalse(File(cache, "starfield-v3/ai_denoised.argb").exists())
        root.deleteRecursively()
        // preview/mask 单名文件同理 (会话 + 冷启动)
        val root2 = Files.createTempDirectory("storage-preview-cap").toFile()
        val cache2 = File(root2, "cache"); val files2 = File(root2, "files")
        for (n in listOf("base-preview.src", "tiff-preview.src", "mask-semantic.f32")) {
            sparse(File(cache2, "starfield-v3/$n"), 200 * mb, 1L)
        }
        val freed2 = StorageGovernance.enforceSessionBound(cache2, files2)
        assertTrue("preview 触顶须释放 freed=$freed2", freed2 >= 600 * mb)
        assertEquals(0, File(cache2, "starfield-v3").listFiles()?.size ?: 0)
        root2.deleteRecursively()
    }

    @Test fun noxPackNotCountedInSessionCap() {
        // 旧版会话排除集漏 nox_pack: 450MiB checkpoint + 108.9MB nox
        // 会话删 checkpoint、冷保留, 口径不一致。修复后两者都保留。
        val mb = 1024L * 1024
        val root = Files.createTempDirectory("storage-nox-cap").toFile()
        val cache = File(root, "cache"); val files = File(root, "files")
        val now = System.currentTimeMillis()
        sparse(File(files, "starstack_checkpoints/task_1/native/x"), 450 * mb, now)
        sparse(File(files, "nox_pack/model.onnx"), 108_852_679L, now)
        StorageGovernance.enforceSessionBound(cache, files)
        assertTrue("会话不因 nox 误删 checkpoint",
            File(files, "starstack_checkpoints/task_1").exists())
        assertTrue(File(files, "nox_pack/model.onnx").exists())
        root.deleteRecursively()
    }

    @Test fun sessionBoundCoversDiagHistoryMaskPano() {
        // 旧版会话 enforce 不管 diag/history/mask/pano: freed=0 全残留
        val mb = 1024L * 1024
        val root = Files.createTempDirectory("storage-session-cover").toFile()
        val cache = File(root, "cache"); val files = File(root, "files")
        val now = System.currentTimeMillis()
        sparse(File(cache, "diag/feedback_1.zip"), 10 * mb, now)
        sparse(File(cache, "diag/last-diag.txt"), 6 * mb, now)
        repeat(30) { write(File(files, "history_thumbs/$it.jpg"), 1000, now + it) }
        repeat(3) { write(File(files, "mask-paint-$it-f2.u8"), 1000, now + it) }
        sparse(File(cache, "starfield-pano/x.argb"), 600 * mb, now)
        val freed = StorageGovernance.enforceSessionBound(cache, files)
        assertTrue("会话覆盖须释放 freed=$freed", freed > 600 * mb)
        assertFalse(File(cache, "starfield-pano/x.argb").exists())
        assertEquals(20, File(files, "history_thumbs").listFiles()?.size)
        assertEquals(1, files.listFiles { f ->
            f.isFile && f.name.startsWith("mask-paint-")
        }?.size)
        val diagBytes = File(cache, "diag").listFiles()
            ?.filter { it.isFile }?.sumOf { it.length() } ?: 0L
        assertTrue("diag 收敛 diagBytes=$diagBytes",
            diagBytes <= StorageGovernance.DIAG_CAP_BYTES)
        root.deleteRecursively()
    }

    @Test fun usageCountsRootFilesAndUniqueNames() {
        // 旧版 usage 漏根级文件 (~161MB 只报 3000B) 且 selfcheck 同名两类
        val mb = 1024L * 1024
        val root = Files.createTempDirectory("storage-usage-root").toFile()
        val cache = File(root, "cache"); val files = File(root, "files")
        sparse(File(cache, "nox_import_tmp.onnx"), 108_852_679L, 1L)
        sparse(File(files, "mask-paint-1-f2.u8"), 50 * mb, 1L)
        sparse(File(files, "starstack_task_journal.bin"), 16_384L, 1L)
        sparse(File(files, "starstack_task_request.bin"), 1_000L, 1L)
        write(File(cache, "selfcheck/share_a.zip"), 1000, 1L)
        write(File(files, "selfcheck/last.json"), 2000, 1L)
        val usage = StorageGovernance.usage(cache, files)
        val byName = usage.associateBy { it.name }
        assertEquals(usage.size, byName.size) // 类别名唯一
        assertEquals(108_852_679L, byName["nox_import_tmp"]!!.bytes)
        assertEquals(50 * mb, byName["mask_paint"]!!.bytes)
        assertEquals(17_384L, byName["task_state"]!!.bytes)
        assertEquals(1000L, byName["selfcheck_cache"]!!.bytes)
        assertEquals(2000L, byName["selfcheck_files"]!!.bytes)
        assertEquals(
            108_852_679L + 50 * mb + 17_384L + 3000L,
            usage.sumOf { it.bytes }
        )
        // 冷启动清 nox 导入残留, 会话不清 (可能正在导入)
        StorageGovernance.enforceSessionBound(cache, files)
        assertTrue(File(cache, "nox_import_tmp.onnx").exists())
        val report = StorageGovernance.purge(cache, files)
        assertFalse(File(cache, "nox_import_tmp.onnx").exists())
        assertTrue(report.freedBytes >= 108_852_679L)
        root.deleteRecursively()
    }

    @Test fun purgeTaskCheckpointDeletesPart() {
        val root = Files.createTempDirectory("storage-part").toFile()
        val files = File(root, "files")
        write(File(files, "starstack_checkpoints/task_9/native/x"), 1000, 1L)
        write(File(files, "starstack_checkpoints/task_9.source"), 100, 1L)
        write(File(files, "starstack_checkpoints/task_9.source.part"), 100, 1L)
        val freed = StorageGovernance.purgeTaskCheckpoint(files, 9)
        assertEquals(1200L, freed)
        assertFalse(File(files, "starstack_checkpoints/task_9.source.part").exists())
        root.deleteRecursively()
    }

    @Test fun sessionCapKeepsCurrentResultArgb() {
        // 批6核查: 终态清理在保存到相册之前, 触顶删当前
        // result*.argb 会致保存拦截; 最新组须保护, 旧组淘汰。
        val root = Files.createTempDirectory("storage-keep-result").toFile()
        val cache = File(root, "cache"); val files = File(root, "files")
        val mb = 1024L * 1024
        sparse(File(cache, "starfield-v3/result100_1.argb"), 100 * mb, 1_000L)
        sparse(File(cache, "starfield-v3/result200_2.argb"), 100 * mb, 2_000L)
        sparse(File(cache, "starfield-v3/result200_2.lin16r"), 100 * mb, 2_000L)
        sparse(File(cache, "starfield-v3/frame0.src"), 400 * mb, 1_500L)
        StorageGovernance.enforceSessionBound(cache, files)
        assertTrue(File(cache, "starfield-v3/result200_2.argb").exists())
        assertTrue(File(cache, "starfield-v3/result200_2.lin16r").exists())
        assertFalse(File(cache, "starfield-v3/result100_1.argb").exists())
        assertFalse(File(cache, "starfield-v3/frame0.src").exists())
        root.deleteRecursively()
    }

    @Test fun pruneReportNamesDeletedAndKeepsNonShareZip() {
        val root = Files.createTempDirectory("prune-report").toFile()
        val cache = File(root, "cache")
        val now = 1_700_000_000_000L
        write(File(cache, "share/run1/a.bin"), 100, now)
        write(File(cache, "share/run2/a.bin"), 100, now + 1000)
        write(File(cache, "share/timelapse_1.mp4"), 100, now)
        write(File(cache, "share/timelapse_2.mp4"), 100, now + 1000)
        write(File(cache, "selfcheck/share_run1.zip"), 100, now)
        write(File(cache, "selfcheck/share_run2.zip"), 100, now + 1000)
        write(File(cache, "selfcheck/other.zip"), 100, now - 1000)
        val r = StorageGovernance.pruneShareArtifactsReport(cache, "run2")
        assertTrue(File(cache, "share/run2").exists())
        assertFalse(File(cache, "share/run1").exists())
        assertTrue(File(cache, "share/timelapse_2.mp4").exists())
        assertFalse(File(cache, "share/timelapse_1.mp4").exists())
        // 非 share_ 前缀 zip 不得被 prune 误删 (批12)
        assertTrue(File(cache, "selfcheck/other.zip").exists())
        assertTrue(r.deletedNames.containsAll(
            listOf("run1", "timelapse_1.mp4", "share_run1.zip")))
        assertTrue(r.note().contains("run1"))
        assertTrue(r.freedBytes >= 300)
    }

    @Test fun pruneKeepsNamedTimelapseOverNewerMtime() {
        val root = Files.createTempDirectory("prune-keep").toFile()
        val cache = File(root, "cache")
        val now = 1_700_000_000_000L
        write(File(cache, "share/timelapse_100.mp4"), 100, now)
        write(File(cache, "share/timelapse_200.mp4"), 100, now + 999_000)
        StorageGovernance.pruneShareArtifactsReport(cache, "timelapse-100")
        assertTrue(File(cache, "share/timelapse_100.mp4").exists())
        assertFalse(File(cache, "share/timelapse_200.mp4").exists())
    }

    @Test fun displayLinesShowTotalAndRetention() {
        val lines = StorageGovernance.displayLines(listOf(
            StorageGovernance.Category("share", 2L * 1024 * 1024, 3),
            StorageGovernance.Category("diag", 0, 0)))
        val text = lines.joinToString("\n")
        assertTrue(text.contains("2.0MB"))
        assertTrue(text.contains("share"))
        assertTrue(!text.contains("diag"))
        assertTrue(text.contains("永不自动删除"))
        assertEquals("512B", StorageGovernance.humanBytes(512))
    }
}
