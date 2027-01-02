package com.muse.starfieldstacker

import java.nio.file.Files
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.io.DataOutputStream
import java.io.FileOutputStream
import org.junit.Assert.*
import org.junit.Test

class TaskJournalTest {
    @Test fun roundTripsAndRejectsCorruptFiles() {
        val dir = Files.createTempDirectory("starstack-journal").toFile()
        try {
            val file = dir.resolve("task.bin")
            val journal = TaskJournal(file)
            val entry = TaskJournal.Entry("RUNNING", 42, 3, 9, 1234, "正在配准", "")
            journal.write(entry)
            assertEquals(entry, journal.read())
            file.writeBytes(byteArrayOf(1, 2, 3))
            assertNull(journal.read())
        } finally { dir.deleteRecursively() }
    }

    @Test fun serializesConcurrentReadersAndWriters() {
        val dir = Files.createTempDirectory("starstack-journal-race").toFile()
        try {
            val file = dir.resolve("task.bin")
            val journal = TaskJournal(file)
            val pool = Executors.newFixedThreadPool(8)
            val gate = CountDownLatch(1)
            val futures = (0 until 8).map { worker -> pool.submit {
                gate.await()
                repeat(100) { n ->
                    journal.write(TaskJournal.Entry("RUNNING", worker.toLong(), n, 100, n.toLong(), "p$n", ""))
                    journal.read()?.let { assertTrue(it.done in 0..it.total) }
                }
            } }
            gate.countDown()
            pool.shutdown()
            futures.forEach { it.get() }
            assertNotNull(journal.read())
            assertFalse(file.resolveSibling(file.name + ".part").exists())
        } finally { dir.deleteRecursively() }
    }

    @Test fun detectsChecksumCorruption() {
        val dir = Files.createTempDirectory("starstack-journal-crc").toFile()
        try {
            val file = dir.resolve("task.bin")
            val journal = TaskJournal(file)
            journal.write(TaskJournal.Entry("RUNNING", 7, 4, 10, 99, "配准", ""))
            val bytes = file.readBytes()
            assertTrue(bytes.size > 16)
            bytes[bytes.size / 2] = (bytes[bytes.size / 2].toInt() xor 0x20).toByte()
            file.writeBytes(bytes)
            assertNull(journal.read())
        } finally { dir.deleteRecursively() }
    }

    @Test fun readsLegacyV1AndUpgradesOnNextWrite() {
        val dir = Files.createTempDirectory("starstack-journal-v1").toFile()
        try {
            val file = dir.resolve("task.bin")
            DataOutputStream(FileOutputStream(file)).use { out ->
                out.writeInt(0x53544A31)
                out.writeUTF("RUNNING")
                out.writeLong(12L)
                out.writeInt(2)
                out.writeInt(8)
                out.writeLong(456L)
                out.writeUTF("解码")
                out.writeUTF("")
            }
            val journal = TaskJournal(file)
            val legacy = journal.read()
            assertNotNull(legacy)
            assertEquals(12L, legacy!!.taskId)
            journal.write(legacy.copy(done = 3))
            assertEquals(0x53544A32, java.io.DataInputStream(file.inputStream()).use { it.readInt() })
            assertEquals(3, journal.read()!!.done)
        } finally { dir.deleteRecursively() }
    }

    @Test fun rejectsOversizedJournalBeforeParsing() {
        val dir = Files.createTempDirectory("starstack-journal-size").toFile()
        try {
            val file = dir.resolve("task.bin")
            file.writeBytes(ByteArray(20 * 1024))
            assertNull(TaskJournal(file).read())
        } finally { dir.deleteRecursively() }
    }

    @Test fun acknowledgedInterruptionIsNotReportedAgain() {
        val dir = Files.createTempDirectory("starstack-journal-ack").toFile()
        try {
            val journal = TaskJournal(dir.resolve("task.bin"))
            val running = TaskJournal.Entry("RUNNING", 77, 5, 20, 100, "融合", "")
            journal.write(running)
            journal.acknowledgeInterrupted(running)
            val saved = journal.read()!!
            assertEquals("FAILED", saved.phase)
            assertTrue(saved.message.contains("不支持从该快照续算"))
            journal.acknowledgeInterrupted(saved)
            assertEquals(saved, journal.read())
        } finally { dir.deleteRecursively() }
    }


    @Test fun recoversFullyWrittenPartAfterInterruptedRename() {
        val dir = Files.createTempDirectory("starstack-journal-recovery").toFile()
        try {
            val file = dir.resolve("task.bin")
            val journal = TaskJournal(file)
            val expected = TaskJournal.Entry("RUNNING", 91, 6, 30, 9876, "融合", "")
            journal.write(expected)
            val part = file.resolveSibling(file.name + ".part")
            Files.copy(file.toPath(), part.toPath())
            file.delete()

            assertEquals(expected, journal.read())
            assertTrue(file.isFile)
            assertFalse(part.exists())
            assertEquals(expected, journal.read())
        } finally { dir.deleteRecursively() }
    }

    @Test fun committedSnapshotWinsOverStalePartFile() {
        val dir = Files.createTempDirectory("starstack-journal-committed").toFile()
        try {
            val file = dir.resolve("task.bin")
            val journal = TaskJournal(file)
            val committed = TaskJournal.Entry("RUNNING", 10, 2, 10, 100, "当前", "")
            val stale = TaskJournal.Entry("RUNNING", 9, 1, 10, 90, "旧快照", "")
            journal.write(committed)
            val part = file.resolveSibling(file.name + ".part")
            val scratch = dir.resolve("scratch.bin")
            TaskJournal(scratch).write(stale)
            Files.copy(scratch.toPath(), part.toPath())

            assertEquals(committed, journal.read())
            assertFalse(part.exists())
        } finally { dir.deleteRecursively() }
    }

    @Test fun rejectsCorruptPartWithoutCommittedSnapshot() {
        val dir = Files.createTempDirectory("starstack-journal-bad-part").toFile()
        try {
            val part = dir.resolve("task.bin.part")
            part.writeBytes(ByteArray(64) { 0x5A })
            assertNull(TaskJournal(dir.resolve("task.bin")).read())
        } finally { dir.deleteRecursively() }
    }

    @Test fun rejectsInvalidPhaseAndProgress() {
        val dir = Files.createTempDirectory("starstack-journal-invalid").toFile()
        try {
            val journal = TaskJournal(dir.resolve("task.bin"))
            journal.write(TaskJournal.Entry("UNKNOWN", 1, 0, 1, 1, "", ""))
            assertNull(journal.read())
            journal.write(TaskJournal.Entry("RUNNING", 1, 2, 1, 1, "", ""))
            assertNull(journal.read())
        } finally { dir.deleteRecursively() }
    }
}
