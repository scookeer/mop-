package com.muse.starfieldstacker

import java.io.File
import java.io.FileInputStream
import java.io.IOException
import java.io.InputStream
import java.io.FileOutputStream
import java.security.MessageDigest
import java.util.zip.CRC32

/**
 * Stable content identity for source and calibration frames.
 *
 * Version 2 stores durable source URIs rather than process-local /proc/self/fd paths.
 * The manifest is provenance metadata only; it is not a native accumulator checkpoint.
 */
internal object TaskSourceManifest {
    private const val MAGIC = 0x5353464D // SSFM
    private const val FORMAT_VERSION = 2
    private const val LEGACY_FORMAT_VERSION = 1
    private const val BUFFER_SIZE = 1024 * 1024
    private const val MAX_ENTRIES = 1024
    private const val MAX_URI_CHARS = 4096

    fun interface SourceOpener {
        @Throws(IOException::class)
        fun open(uri: String): InputStream?
    }

    data class SourceFile(val uri: String, val file: File)

    data class Entry(
        val role: String,
        /** URI in v2; legacy filesystem path in v1. */
        val source: String,
        val length: Long,
        val sha256: String,
        val uriBacked: Boolean = true
    )

    data class Manifest(
        val taskId: Long,
        val requestFingerprint: String,
        val entries: List<Entry>,
        val formatVersion: Int = FORMAT_VERSION
    )

    enum class Verification { MATCH, MISMATCH, UNAVAILABLE }

    /**
     * Canonical identity of the exact source bytes represented by a v2 manifest.
     * Unlike the request fingerprint, this changes when any light/calibration
     * file changes, even if its URI and processing options remain unchanged.
     * Entry order is preserved because frame order is computationally relevant.
     */
    fun contentFingerprint(manifest: Manifest): String {
        require(manifest.formatVersion == FORMAT_VERSION) { "content fingerprint requires manifest v2" }
        require(manifest.entries.size in 2..MAX_ENTRIES && manifest.entries.count { it.role == "light" } >= 2)
        require(manifest.entries.all {
            it.uriBacked && it.role in ROLES &&
                (it.source.startsWith("content:") || it.source.startsWith("file:")) &&
                it.source.length <= MAX_URI_CHARS && it.length >= 0L &&
                it.sha256.matches(Regex("[0-9a-f]{64}"))
        }) { "invalid source manifest entry" }
        val canonical = java.io.ByteArrayOutputStream()
        java.io.DataOutputStream(canonical).use { out ->
            out.writeInt(FORMAT_VERSION)
            out.writeLong(manifest.taskId)
            out.writeUTF(manifest.requestFingerprint)
            out.writeInt(manifest.entries.size)
            manifest.entries.forEach { entry ->
                out.writeUTF(entry.role)
                out.writeUTF(entry.source)
                out.writeLong(entry.length)
                out.writeUTF(entry.sha256)
            }
        }
        return MessageDigest.getInstance("SHA-256")
            .digest(canonical.toByteArray())
            .joinToString("") { byte -> "%02x".format(byte.toInt() and 0xff) }
    }

    @Throws(IOException::class)
    fun create(
        taskId: Long,
        requestFingerprint: String,
        sourceFrames: List<SourceFile>,
        darkFrames: List<SourceFile>,
        biasFrames: List<SourceFile>,
        flatFrames: List<SourceFile>
    ): Manifest {
        if (taskId < 0L || requestFingerprint.isBlank() || requestFingerprint.length > 4096) {
            throw IOException("源内容清单任务标识或指纹无效")
        }
        if (sourceFrames.size < 2) throw IOException("源内容清单至少需要两张 light 帧")
        val total = sourceFrames.size + darkFrames.size + biasFrames.size + flatFrames.size
        if (total > MAX_ENTRIES) throw IOException("源内容清单条目过多")
        val entries = ArrayList<Entry>(total)
        fun add(role: String, frames: List<SourceFile>) {
            frames.forEach { frame ->
                val uri = frame.uri.trim()
                if (uri.isEmpty() || uri.length > MAX_URI_CHARS ||
                    !(uri.startsWith("content:") || uri.startsWith("file:"))) {
                    throw IOException("源 URI 无效，无法建立内容清单")
                }
                val file = frame.file
                if (!file.isFile || !file.canRead()) {
                    throw IOException("源文件不可读取，无法建立内容清单：${file.name}")
                }
                // Hash the exact opened/cached file path passed to native, while persisting
                // the durable URI needed to reopen and revalidate it after process death.
                val (length, digest) = FileInputStream(file).use(::digest)
                entries += Entry(role, uri, length, digest, true)
            }
        }
        add("light", sourceFrames)
        add("dark", darkFrames)
        add("bias", biasFrames)
        add("flat", flatFrames)
        return Manifest(taskId, requestFingerprint, entries)
    }

    @Throws(IOException::class)
    fun writeAtomic(file: File, manifest: Manifest) {
        if (manifest.formatVersion != FORMAT_VERSION ||
            manifest.entries.size !in 2..MAX_ENTRIES ||
            manifest.entries.count { it.role == "light" } < 2 ||
            manifest.entries.any {
                !it.uriBacked || it.role !in ROLES ||
                    !(it.source.startsWith("content:") || it.source.startsWith("file:")) ||
                    it.source.length > MAX_URI_CHARS || it.length < 0L ||
                    !it.sha256.matches(Regex("[0-9a-f]{64}"))
            } ||
            manifest.taskId < 0L ||
            manifest.requestFingerprint.isBlank() ||
            manifest.requestFingerprint.length > 4096) {
            throw IOException("源内容清单数据无效")
        }
        file.parentFile?.let {
            if (!it.exists() && !it.mkdirs()) throw IOException("无法创建清单目录：${it.absolutePath}")
        }
        val payload = encode(manifest)
        val crc = CRC32().apply { update(payload) }.value
        val temp = File(file.parentFile, file.name + ".part")
        try {
            FileOutputStream(temp).use { out ->
                out.write(payload)
                out.write(longBytes(crc))
                out.fd.sync()
            }
            try {
                java.nio.file.Files.move(
                    temp.toPath(),
                    file.toPath(),
                    java.nio.file.StandardCopyOption.ATOMIC_MOVE,
                    java.nio.file.StandardCopyOption.REPLACE_EXISTING
                )
            } catch (e: java.nio.file.AtomicMoveNotSupportedException) {
                throw IOException("当前文件系统不支持源内容清单原子提交", e)
            }
        } finally {
            if (temp.exists()) temp.delete()
        }
    }

    @Throws(IOException::class)
    fun read(file: File): Manifest {
        if (!file.isFile || file.length() !in 16L..(8L * 1024L * 1024L)) {
            throw IOException("源内容清单长度无效")
        }
        val bytes = file.readBytes()
        val payload = bytes.copyOfRange(0, bytes.size - 8)
        val expected = readLong(bytes, bytes.size - 8)
        val actual = CRC32().apply { update(payload) }.value
        if (expected != actual) throw IOException("源内容清单校验失败")
        try {
            java.io.DataInputStream(payload.inputStream()).use { input ->
                if (input.readInt() != MAGIC) throw IOException("源内容清单标识无效")
                val version = input.readInt()
                if (version != FORMAT_VERSION && version != LEGACY_FORMAT_VERSION) {
                    throw IOException("不支持的源内容清单版本")
                }
                val taskId = input.readLong()
                val fingerprint = input.readUTF()
                val count = input.readInt()
                if (taskId < 0L || fingerprint.isBlank() || fingerprint.length > 4096 ||
                    count !in 2..MAX_ENTRIES) throw IOException("源内容清单元数据无效")
                val entries = ArrayList<Entry>(count)
                repeat(count) {
                    val role = input.readUTF()
                    val source = input.readUTF()
                    val length = input.readLong()
                    val sha = input.readUTF()
                    if (role !in ROLES || source.isBlank() || source.length > MAX_URI_CHARS ||
                        length < 0L || !sha.matches(Regex("[0-9a-f]{64}"))) {
                        throw IOException("源内容清单条目无效")
                    }
                    entries += Entry(role, source, length, sha, version >= FORMAT_VERSION)
                }
                if (input.available() != 0 || entries.count { it.role == "light" } < 2) {
                    throw IOException("源内容清单帧角色或尾部数据无效")
                }
                return Manifest(taskId, fingerprint, entries, version)
            }
        } catch (e: java.io.EOFException) {
            throw IOException("源内容清单已截断", e)
        }
    }

    @Throws(IOException::class)
    fun matches(
        manifest: Manifest,
        taskId: Long,
        requestFingerprint: String,
        opener: SourceOpener,
        expectedUris: Map<String, List<String>>? = null
    ): Boolean {
        if (manifest.taskId != taskId || manifest.requestFingerprint != requestFingerprint ||
            manifest.entries.size < 2 || manifest.entries.count { it.role == "light" } < 2) return false
        if (expectedUris != null && manifest.entries.all { it.uriBacked }) {
            val expected = expectedUris.flatMap { (role, uris) -> uris.map { role to it } }.groupingBy { it }.eachCount()
            val actual = manifest.entries.map { it.role to it.source }.groupingBy { it }.eachCount()
            if (expected != actual) return false
        }
        return try {
            manifest.entries.all { entry ->
                if (entry.uriBacked) {
                    val input = opener.open(entry.source) ?: return@all false
                    val (length, digest) = input.use(::digest)
                    length == entry.length && digest == entry.sha256
                } else {
                    val f = File(entry.source)
                    f.isFile && f.length() == entry.length &&
                        runCatching { FileInputStream(f).use(::digest).second }.getOrNull() == entry.sha256
                }
            }
        } catch (_: Exception) {
            false
        }
    }

    private fun encode(manifest: Manifest): ByteArray {
        val bytes = java.io.ByteArrayOutputStream()
        java.io.DataOutputStream(bytes).use { out ->
            out.writeInt(MAGIC)
            out.writeInt(FORMAT_VERSION)
            out.writeLong(manifest.taskId)
            out.writeUTF(manifest.requestFingerprint)
            out.writeInt(manifest.entries.size)
            manifest.entries.forEach {
                out.writeUTF(it.role)
                out.writeUTF(it.source)
                out.writeLong(it.length)
                out.writeUTF(it.sha256)
            }
        }
        return bytes.toByteArray()
    }

    private fun digest(input: InputStream): Pair<Long, String> {
        val digest = MessageDigest.getInstance("SHA-256")
        val buffer = ByteArray(BUFFER_SIZE)
        var length = 0L
        while (true) {
            val n = input.read(buffer)
            if (n < 0) break
            if (n == 0) continue
            digest.update(buffer, 0, n)
            length = Math.addExact(length, n.toLong())
        }
        return length to digest.digest().joinToString("") { "%02x".format(it) }
    }

    private fun longBytes(value: Long): ByteArray =
        java.nio.ByteBuffer.allocate(8).putLong(value).array()

    private fun readLong(bytes: ByteArray, offset: Int): Long =
        java.nio.ByteBuffer.wrap(bytes, offset, 8).long

    private val ROLES = setOf("light", "dark", "bias", "flat")
}
