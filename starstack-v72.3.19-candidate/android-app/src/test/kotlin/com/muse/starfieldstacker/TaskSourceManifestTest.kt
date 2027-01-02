package com.muse.starfieldstacker

import org.junit.Assert.*
import org.junit.Test
import java.io.File
import java.io.FileInputStream
import java.net.URI

class TaskSourceManifestTest {
    private val opener = TaskSourceManifest.SourceOpener { raw ->
        FileInputStream(File(URI(raw)))
    }

    @Test fun roundTripAndContentMatchUsesStableUris() {
        val dir = createTempDir(prefix = "ss-manifest-")
        try {
            val source = File(dir, "light.dng").apply { writeBytes(ByteArray(4096) { (it % 251).toByte() }) }
            val source2 = File(dir, "light-2.dng").apply { writeText("second-light-frame") }
            val dark = File(dir, "dark.dng").apply { writeText("dark-frame") }
            val manifest = TaskSourceManifest.create(
                17L, "request-fingerprint",
                listOf(
                    TaskSourceManifest.SourceFile(source.toURI().toString(), source),
                    TaskSourceManifest.SourceFile(source2.toURI().toString(), source2)
                ),
                listOf(TaskSourceManifest.SourceFile(dark.toURI().toString(), dark)),
                emptyList(), emptyList()
            )
            val output = File(dir, "task.source")
            TaskSourceManifest.writeAtomic(output, manifest)
            val loaded = TaskSourceManifest.read(output)
            assertEquals(manifest, loaded)
            assertTrue(loaded.entries.all { it.uriBacked && it.source.startsWith("file:") })
            assertTrue(TaskSourceManifest.matches(loaded, 17L, "request-fingerprint", opener))
            assertTrue(TaskSourceManifest.matches(
                loaded, 17L, "request-fingerprint", opener,
                mapOf(
                    "light" to listOf(source.toURI().toString(), source2.toURI().toString()),
                    "dark" to listOf(dark.toURI().toString()),
                    "bias" to emptyList(),
                    "flat" to emptyList()
                )
            ))
            assertFalse(TaskSourceManifest.matches(
                loaded, 17L, "request-fingerprint", opener,
                mapOf("light" to listOf("file:///different.dng"), "dark" to emptyList(), "bias" to emptyList(), "flat" to emptyList())
            ))
            assertFalse(TaskSourceManifest.matches(loaded, 18L, "request-fingerprint", opener))
            assertFalse(TaskSourceManifest.matches(loaded, 17L, "other-request", opener))
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun contentFingerprintBindsExactSourceBytesAndFrameOrder() {
        val dir = createTempDir(prefix = "ss-manifest-fingerprint-")
        try {
            val first = File(dir, "light-1.dng").apply { writeText("first") }
            val second = File(dir, "light-2.dng").apply { writeText("second") }
            fun manifest(a: File, b: File) = TaskSourceManifest.create(
                7L, "same-request",
                listOf(
                    TaskSourceManifest.SourceFile(a.toURI().toString(), a),
                    TaskSourceManifest.SourceFile(b.toURI().toString(), b)
                ), emptyList(), emptyList(), emptyList()
            )
            val original = TaskSourceManifest.contentFingerprint(manifest(first, second))
            assertEquals(original, TaskSourceManifest.contentFingerprint(manifest(first, second)))
            assertNotEquals(original, TaskSourceManifest.contentFingerprint(manifest(second, first)))
            second.writeText("changed bytes")
            assertNotEquals(original, TaskSourceManifest.contentFingerprint(manifest(first, second)))
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun contentFingerprintRejectsLegacyManifest() {
        val legacy = TaskSourceManifest.Manifest(
            1L, "legacy", listOf(
                TaskSourceManifest.Entry("light", "/tmp/a", 0L, "0".repeat(64), false),
                TaskSourceManifest.Entry("light", "/tmp/b", 0L, "0".repeat(64), false)
            ), formatVersion = 1
        )
        try {
            TaskSourceManifest.contentFingerprint(legacy)
            fail("legacy manifests cannot identify durable URI content")
        } catch (_: IllegalArgumentException) {
        }
    }

    @Test fun changedSourceDoesNotMatch() {
        val dir = createTempDir(prefix = "ss-manifest-change-")
        try {
            val source = File(dir, "light.dng").apply { writeText("first") }
            val source2 = File(dir, "light-2.dng").apply { writeText("second") }
            val manifest = TaskSourceManifest.create(
                1L, "fp", listOf(
                    TaskSourceManifest.SourceFile(source.toURI().toString(), source),
                    TaskSourceManifest.SourceFile(source2.toURI().toString(), source2)
                ), emptyList(), emptyList(), emptyList()
            )
            source.writeText("other")
            assertFalse(TaskSourceManifest.matches(manifest, 1L, "fp", opener))
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun unavailableSourceFailsClosed() {
        val dir = createTempDir(prefix = "ss-manifest-unavailable-")
        try {
            val missing = File(dir, "missing.dng")
            val missing2 = File(dir, "missing-2.dng")
            val manifest = TaskSourceManifest.Manifest(
                1L, "fp",
                listOf(
                    TaskSourceManifest.Entry("light", missing.toURI().toString(), 0L, "0".repeat(64)),
                    TaskSourceManifest.Entry("light", missing2.toURI().toString(), 0L, "0".repeat(64))
                )
            )
            assertFalse(TaskSourceManifest.matches(manifest, 1L, "fp", opener))
        } finally {
            dir.deleteRecursively()
        }
    }


    @Test fun legacyPathManifestRemainsReadable() {
        val dir = createTempDir(prefix = "ss-manifest-v1-")
        try {
            val frames = listOf(
                File(dir, "light-1.dng").apply { writeText("frame-one") },
                File(dir, "light-2.dng").apply { writeText("frame-two") }
            )
            val payload = java.io.ByteArrayOutputStream().use { bytes ->
                java.io.DataOutputStream(bytes).use { out ->
                    out.writeInt(0x5353464D) // SSFM
                    out.writeInt(1)
                    out.writeLong(9L)
                    out.writeUTF("legacy-fingerprint")
                    out.writeInt(frames.size)
                    frames.forEach { frame ->
                        out.writeUTF("light")
                        out.writeUTF(frame.canonicalPath)
                        out.writeLong(frame.length())
                        out.writeUTF(
                            java.security.MessageDigest.getInstance("SHA-256")
                                .digest(frame.readBytes())
                                .joinToString("") { "%02x".format(it) }
                        )
                    }
                }
                bytes.toByteArray()
            }
            val crc = java.util.zip.CRC32().apply { update(payload) }.value
            val output = File(dir, "legacy.source")
            output.writeBytes(payload + java.nio.ByteBuffer.allocate(8).putLong(crc).array())

            val loaded = TaskSourceManifest.read(output)
            assertEquals(1, loaded.formatVersion)
            assertTrue(loaded.entries.all { !it.uriBacked })
            assertTrue(TaskSourceManifest.matches(loaded, 9L, "legacy-fingerprint", opener))
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun corruptedManifestIsRejected() {
        val dir = createTempDir(prefix = "ss-manifest-corrupt-")
        try {
            val source = File(dir, "light.dng").apply { writeText("frame") }
            val source2 = File(dir, "light-2.dng").apply { writeText("frame-two") }
            val output = File(dir, "task.source")
            TaskSourceManifest.writeAtomic(
                output,
                TaskSourceManifest.create(
                    1L, "fp", listOf(
                        TaskSourceManifest.SourceFile(source.toURI().toString(), source),
                        TaskSourceManifest.SourceFile(source2.toURI().toString(), source2)
                    ), emptyList(), emptyList(), emptyList()
                )
            )
            val bytes = output.readBytes()
            bytes[4] = (bytes[4].toInt() xor 0x40).toByte()
            output.writeBytes(bytes)
            try {
                TaskSourceManifest.read(output)
                fail("corrupt manifest should be rejected")
            } catch (_: java.io.IOException) {
            }
        } finally {
            dir.deleteRecursively()
        }
    }
}
