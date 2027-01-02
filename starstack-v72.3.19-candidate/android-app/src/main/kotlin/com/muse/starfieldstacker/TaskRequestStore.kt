package com.muse.starfieldstacker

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
import java.security.MessageDigest
import java.util.zip.CRC32

/** Durable description of a stack request. It enables a safe restart from source files,
 * not continuation of native intermediate calculations. */
internal class TaskRequestStore(private val file: File) {
    data class Request(
        val taskId: Long,
        val createdAt: Long,
        val format: Int,
        val sourceUris: List<String>,
        val darkUris: List<String>,
        val biasUris: List<String>,
        val flatUris: List<String>,
        val options: Map<String, String>,
        val excludeCircles: List<List<Float>>,
        val excludeAspect: Float
    )

    private val part = File(file.parentFile ?: File("."), file.name + ".part")

    @Synchronized
    fun write(request: Request) {
        require(valid(request)) { "invalid task request" }
        val payload = ByteArrayOutputStream().use { bytes ->
            DataOutputStream(bytes).use { out ->
                out.writeInt(MAGIC)
                out.writeInt(VERSION)
                out.writeLong(request.taskId)
                out.writeLong(request.createdAt)
                out.writeInt(request.format)
                writeStrings(out, request.sourceUris)
                writeStrings(out, request.darkUris)
                writeStrings(out, request.biasUris)
                writeStrings(out, request.flatUris)
                out.writeInt(request.options.size)
                request.options.toSortedMap().forEach { (key, value) ->
                    out.writeUTF(key)
                    out.writeUTF(value)
                }
                out.writeInt(request.excludeCircles.size)
                request.excludeCircles.forEach { circle ->
                    out.writeFloat(circle[0]); out.writeFloat(circle[1]); out.writeFloat(circle[2])
                }
                out.writeFloat(request.excludeAspect)
                out.flush()
            }
            bytes.toByteArray()
        }
        require(payload.size + CRC_BYTES <= MAX_BYTES) { "task request too large" }
        val crc = CRC32().apply { update(payload) }.value
        file.parentFile?.mkdirs()
        FileOutputStream(part, false).use { stream ->
            stream.write(payload)
            val out = DataOutputStream(stream)
            out.writeLong(crc)
            out.flush()
            stream.fd.sync()
        }
        try {
            Files.move(part.toPath(), file.toPath(), StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE)
        } catch (_: AtomicMoveNotSupportedException) {
            Files.move(part.toPath(), file.toPath(), StandardCopyOption.REPLACE_EXISTING)
        }
    }

    @Synchronized
    fun read(): Request? {
        val candidates = listOf(file, part)
        for (candidate in candidates) {
            if (!candidate.isFile || candidate.length() !in (MIN_BYTES + CRC_BYTES).toLong()..MAX_BYTES.toLong()) continue
            val parsed = try { decode(FileInputStream(candidate).use { it.readBytes() }) } catch (_: Exception) { null }
            if (parsed != null) {
                if (candidate == part) {
                    try {
                        try {
                            Files.move(part.toPath(), file.toPath(), StandardCopyOption.REPLACE_EXISTING, StandardCopyOption.ATOMIC_MOVE)
                        } catch (_: AtomicMoveNotSupportedException) {
                            Files.move(part.toPath(), file.toPath(), StandardCopyOption.REPLACE_EXISTING)
                        }
                    } catch (_: Exception) { }
                } else {
                    part.delete()
                }
                return parsed
            }
        }
        return null
    }

    @Synchronized
    fun delete() {
        file.delete()
        part.delete()
    }

    private fun decode(bytes: ByteArray): Request? {
        if (bytes.size < MIN_BYTES + CRC_BYTES || bytes.size > MAX_BYTES) return null
        val payloadSize = bytes.size - CRC_BYTES
        val expected = DataInputStream(ByteArrayInputStream(bytes, payloadSize, CRC_BYTES)).use { it.readLong() }
        val actual = CRC32().apply { update(bytes, 0, payloadSize) }.value
        if (expected != actual) return null
        val request = DataInputStream(ByteArrayInputStream(bytes, 0, payloadSize)).use { input ->
            if (input.readInt() != MAGIC || input.readInt() != VERSION) return null
            val taskId = input.readLong()
            val createdAt = input.readLong()
            val format = input.readInt()
            val source = readStrings(input)
            val dark = readStrings(input)
            val bias = readStrings(input)
            val flat = readStrings(input)
            val optionCount = input.readInt()
            if (optionCount !in 0..MAX_OPTIONS) return null
            val options = LinkedHashMap<String, String>(optionCount)
            repeat(optionCount) {
                val key = input.readUTF()
                val value = input.readUTF()
                if (options.put(key, value) != null) return null
            }
            val circleCount = input.readInt()
            if (circleCount !in 0..MAX_CIRCLES) return null
            val circles = ArrayList<List<Float>>(circleCount)
            repeat(circleCount) {
                circles.add(listOf(input.readFloat(), input.readFloat(), input.readFloat()))
            }
            val aspect = input.readFloat()
            if (input.available() != 0) return null
            Request(taskId, createdAt, format, source, dark, bias, flat, options, circles, aspect)
        }
        return request.takeIf(::valid)
    }

    private fun writeStrings(out: DataOutputStream, values: List<String>) {
        out.writeInt(values.size)
        values.forEach(out::writeUTF)
    }

    private fun readStrings(input: DataInputStream): List<String> {
        val count = input.readInt()
        if (count !in 0..MAX_URIS) throw IllegalArgumentException("invalid URI count")
        return List(count) { input.readUTF() }
    }

    /**
     * Stable digest of the computational request identity.
     *
     * This intentionally hashes URI strings and processing parameters, not the
     * bytes behind content URIs. Callers must additionally validate source
     * metadata/content before treating a native checkpoint as resumable.
     */
    fun fingerprint(request: Request): String {
        require(valid(request)) { "invalid task request" }
        val canonical = ByteArrayOutputStream().use { bytes ->
            DataOutputStream(bytes).use { out ->
                out.writeInt(FINGERPRINT_SCHEMA)
                out.writeInt(request.format)
                writeStrings(out, request.sourceUris)
                writeStrings(out, request.darkUris)
                writeStrings(out, request.biasUris)
                writeStrings(out, request.flatUris)
                out.writeInt(request.options.size)
                request.options.toSortedMap().forEach { (key, value) ->
                    out.writeUTF(key)
                    out.writeUTF(value)
                }
                out.writeInt(request.excludeCircles.size)
                request.excludeCircles.forEach { circle ->
                    circle.forEach { out.writeInt(it.toRawBits()) }
                }
                out.writeInt(request.excludeAspect.toRawBits())
                out.flush()
            }
            bytes.toByteArray()
        }
        return MessageDigest.getInstance("SHA-256")
            .digest(canonical)
            .joinToString("") { byte -> "%02x".format(byte.toInt() and 0xff) }
    }

    private fun valid(r: Request): Boolean {
        fun validUris(values: List<String>) = values.size <= MAX_URIS && values.all {
            it.isNotBlank() && it.length <= MAX_URI_CHARS && !it.any(Char::isISOControl) &&
                (it.startsWith("content:") || it.startsWith("file:"))
        }
        if (r.taskId < 0L || r.createdAt <= 0L || r.format !in 0..4) return false
        if (r.sourceUris.size < 2 || !validUris(r.sourceUris) || !validUris(r.darkUris) ||
            !validUris(r.biasUris) || !validUris(r.flatUris)) return false
        if (r.options.size > MAX_OPTIONS || r.options.any { (k, v) ->
                k.isBlank() || k.length > 64 || v.length > 256 || k.any(Char::isISOControl) || v.any(Char::isISOControl)
            }) return false
        if (r.excludeCircles.size > MAX_CIRCLES || r.excludeCircles.any { c ->
                c.size != 3 || c.any { !it.isFinite() } || c[0] !in 0f..1f || c[1] !in 0f..1f || c[2] !in 0f..1f
            }) return false
        return r.excludeAspect.isFinite() && r.excludeAspect >= 0f && r.excludeAspect <= 100f
    }

    companion object {
        // Bump when the canonical fingerprint byte layout or identity rules change.
        private const val FINGERPRINT_SCHEMA = 1
        private const val MAGIC = 0x53545251 // STRQ
        private const val VERSION = 1
        private const val CRC_BYTES = 8
        private const val MAX_BYTES = 256 * 1024
        private const val MAX_URIS = 256
        private const val MAX_URI_CHARS = 4096
        private const val MAX_OPTIONS = 64
        private const val MAX_CIRCLES = 128
        private const val MIN_BYTES = 4 + 4 + 8 + 8 + 4 + 4 * 4 + 4 + 4
    }
}
