package com.muse.starfieldstacker

import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.util.zip.CRC32

/** Crash-diagnostic task snapshot. It deliberately does not claim resumability. */
internal class TaskJournal(private val file: File) {
    data class Entry(
        val phase: String,
        val taskId: Long,
        val done: Int,
        val total: Int,
        val updatedAt: Long,
        val progressText: String,
        val message: String
    )

    private val part = File(file.parentFile ?: File("."), file.name + ".part")

    @Synchronized
    fun write(entry: Entry) {
        val safeEntry = entry.copy(
            progressText = entry.progressText.take(MAX_TEXT),
            message = entry.message.take(MAX_TEXT)
        )
        if (!valid(safeEntry)) return
        try {
            val payloadBytes = ByteArrayOutputStream().use { bytes ->
                DataOutputStream(bytes).use { out ->
                    out.writeInt(MAGIC_V2)
                    writeEntry(out, safeEntry)
                    out.flush()
                }
                bytes.toByteArray()
            }
            val crc = CRC32().apply { update(payloadBytes) }.value
            file.parentFile?.mkdirs()
            FileOutputStream(part, false).use { fos ->
                DataOutputStream(BufferedOutputStream(fos)).use { out ->
                    out.write(payloadBytes)
                    out.writeLong(crc)
                    out.flush()
                    fos.fd.sync()
                }
            }
            try {
                Files.move(part.toPath(), file.toPath(), StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE)
            } catch (_: AtomicMoveNotSupportedException) {
                Files.move(part.toPath(), file.toPath(), StandardCopyOption.REPLACE_EXISTING)
            }
        } catch (_: Exception) {
            part.delete()
        }
    }

    /** Mark a previously reported interrupted task as acknowledged so it is not reported on every launch. */
    @Synchronized
    fun acknowledgeInterrupted(entry: Entry) {
        if (entry.phase != "RUNNING" && entry.phase != "CANCELLING") return
        write(entry.copy(
            phase = "FAILED",
            updatedAt = System.currentTimeMillis(),
            message = "上次进程中断，已记录诊断；当前不支持从该快照续算"
        ))
    }

    @Synchronized
    fun read(): Entry? {
        // The committed file always wins. A leftover .part is only a recovery
        // candidate when the committed copy is absent or invalid.
        val committed = readCandidate(file)
        if (committed != null) {
            part.delete()
            return committed
        }

        val recovered = readCandidate(part) ?: return null
        // A crash may happen after the part file was fsynced but before rename.
        // Promote that complete, checksummed snapshot so subsequent launches
        // do not need to repeat recovery. Keep the recovered value usable even
        // on filesystems that reject the promotion operation.
        try {
            try {
                Files.move(part.toPath(), file.toPath(), StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE)
            } catch (_: AtomicMoveNotSupportedException) {
                Files.move(part.toPath(), file.toPath(), StandardCopyOption.REPLACE_EXISTING)
            }
        } catch (_: Exception) {
            // Read-only or unusual filesystems can still use the recovered snapshot.
        }
        return recovered
    }

    private fun readCandidate(candidate: File): Entry? {
        if (!candidate.isFile || candidate.length() !in MIN_FILE_BYTES.toLong()..MAX_FILE_BYTES.toLong()) return null
        return try {
            val bytes = FileInputStream(candidate).use { input -> input.readBytes() }
            if (bytes.size < MIN_FILE_BYTES || bytes.size > MAX_FILE_BYTES) return null
            val magic = DataInputStream(ByteArrayInputStream(bytes)).use { it.readInt() }
            val entry = when (magic) {
                MAGIC_V2 -> readV2(bytes)
                MAGIC_V1 -> readV1(bytes)
                else -> null
            }
            entry?.takeIf(::valid)
        } catch (_: Exception) {
            null
        }
    }

    private fun readV2(bytes: ByteArray): Entry? {
        if (bytes.size < MIN_FILE_BYTES + CRC_BYTES) return null
        val payloadLength = bytes.size - CRC_BYTES
        val expected = DataInputStream(ByteArrayInputStream(bytes, payloadLength, CRC_BYTES)).use { it.readLong() }
        val actual = CRC32().apply { update(bytes, 0, payloadLength) }.value
        if (expected != actual) return null
        return DataInputStream(ByteArrayInputStream(bytes, 0, payloadLength)).use { input ->
            if (input.readInt() != MAGIC_V2) return null
            val entry = readEntry(input)
            if (input.available() != 0) null else entry
        }
    }

    /** Read the previous unchecksummed format once, then the next write upgrades it to v2. */
    private fun readV1(bytes: ByteArray): Entry? =
        DataInputStream(BufferedInputStream(ByteArrayInputStream(bytes))).use { input ->
            if (input.readInt() != MAGIC_V1) return null
            val entry = readEntry(input)
            if (input.read() != -1) null else entry
        }

    private fun writeEntry(out: DataOutputStream, entry: Entry) {
        out.writeUTF(entry.phase)
        out.writeLong(entry.taskId)
        out.writeInt(entry.done)
        out.writeInt(entry.total)
        out.writeLong(entry.updatedAt)
        out.writeUTF(entry.progressText)
        out.writeUTF(entry.message)
    }

    private fun readEntry(input: DataInputStream) = Entry(
        phase = input.readUTF(),
        taskId = input.readLong(),
        done = input.readInt(),
        total = input.readInt(),
        updatedAt = input.readLong(),
        progressText = input.readUTF(),
        message = input.readUTF()
    )

    private fun valid(e: Entry): Boolean =
        e.phase in PHASES && e.taskId >= 0L && e.done >= 0 && e.total >= 0 &&
            (e.total == 0 || e.done <= e.total) && e.updatedAt >= 0L &&
            e.progressText.length <= MAX_TEXT && e.message.length <= MAX_TEXT

    companion object {
        private const val MAGIC_V1 = 0x53544A31 // STJ1, legacy format
        private const val MAGIC_V2 = 0x53544A32 // STJ2, CRC32 protected
        private const val MAX_TEXT = 2048
        private const val CRC_BYTES = 8
        private const val MIN_FILE_BYTES = 4 + 2 + 8 + 4 + 4 + 8 + 2 + 2
        private const val MAX_FILE_BYTES = 16 * 1024
        private val PHASES = setOf("IDLE", "RUNNING", "CANCELLING", "SUCCEEDED", "FAILED", "CANCELLED")
    }
}
