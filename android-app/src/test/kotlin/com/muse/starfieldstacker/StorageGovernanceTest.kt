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
}
