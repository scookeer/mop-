package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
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
        assertTrue("触顶释放量 freed=$freed", freed >= 600 * mb)
        val v3 = File(cache, "starfield-v3").listFiles()?.map { it.name } ?: emptyList()
        assertEquals("v3 只剩非工作文件", listOf("keep-note.txt"), v3)
        val intermediate = StorageGovernance.usage(cache, files)
            .filter { it.name !in setOf("spcc", "skyseg_ncnn") }
            .sumOf { it.bytes }
        assertTrue("触顶后收敛 intermediate=$intermediate",
            intermediate <= StorageGovernance.INTERMEDIATE_CAP_BYTES)
        root.deleteRecursively()
    }
}
