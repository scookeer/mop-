package com.muse.starfieldstacker

import java.nio.file.Files
import org.junit.Assert.*
import org.junit.Test

class TaskRequestStoreTest {
    private fun request(id: Long = 17L) = TaskRequestStore.Request(
        taskId = id,
        createdAt = 123456L,
        format = 2,
        sourceUris = listOf("content://provider/images/1", "content://provider/images/2"),
        darkUris = listOf("content://provider/calib/dark"),
        biasUris = emptyList(),
        flatUris = emptyList(),
        options = mapOf("mode" to "1", "meteor" to "true", "horizonOffsetFrac" to "0.03"),
        excludeCircles = listOf(listOf(0.25f, 0.5f, 0.1f)),
        excludeAspect = 1.5f
    )

    @Test fun requestFingerprintIsStableAndIgnoresMapInsertionOrder() {
        val dir = Files.createTempDirectory("starstack-request-fingerprint").toFile()
        try {
            val store = TaskRequestStore(dir.resolve("request.bin"))
            val base = request()
            val reordered = base.copy(options = linkedMapOf(
                "horizonOffsetFrac" to "0.03",
                "meteor" to "true",
                "mode" to "1"
            ))
            assertEquals(store.fingerprint(base), store.fingerprint(reordered))
            assertEquals(64, store.fingerprint(base).length)
        } finally { dir.deleteRecursively() }
    }

    @Test fun requestFingerprintChangesWhenInputsOrOptionsChange() {
        val dir = Files.createTempDirectory("starstack-request-fingerprint-change").toFile()
        try {
            val store = TaskRequestStore(dir.resolve("request.bin"))
            val base = request()
            val expected = store.fingerprint(base)
            assertNotEquals(expected, store.fingerprint(base.copy(
                sourceUris = listOf("content://provider/images/1", "content://provider/images/3")
            )))
            assertNotEquals(expected, store.fingerprint(base.copy(
                options = base.options + ("meteor" to "false")
            )))
            assertNotEquals(expected, store.fingerprint(base.copy(
                excludeCircles = listOf(listOf(0.3f, 0.5f, 0.1f))
            )))
        } finally { dir.deleteRecursively() }
    }

    @Test fun roundTripsCompleteRequest() {
        val dir = Files.createTempDirectory("starstack-request-roundtrip").toFile()
        try {
            val store = TaskRequestStore(dir.resolve("request.bin"))
            val expected = request()
            store.write(expected)
            assertEquals(expected, store.read())
        } finally { dir.deleteRecursively() }
    }

    @Test fun rejectsChecksumCorruption() {
        val dir = Files.createTempDirectory("starstack-request-crc").toFile()
        try {
            val file = dir.resolve("request.bin")
            TaskRequestStore(file).write(request())
            val bytes = file.readBytes()
            bytes[bytes.size / 2] = (bytes[bytes.size / 2].toInt() xor 0x40).toByte()
            file.writeBytes(bytes)
            assertNull(TaskRequestStore(file).read())
        } finally { dir.deleteRecursively() }
    }

    @Test fun recoversFsyncedPartAfterInterruptedRename() {
        val dir = Files.createTempDirectory("starstack-request-part").toFile()
        try {
            val file = dir.resolve("request.bin")
            val expected = request(29L)
            TaskRequestStore(file).write(expected)
            val part = dir.resolve("request.bin.part")
            Files.copy(file.toPath(), part.toPath())
            file.delete()
            assertEquals(expected, TaskRequestStore(file).read())
            assertTrue(file.isFile)
            assertFalse(part.exists())
        } finally { dir.deleteRecursively() }
    }

    @Test fun rejectsUnsafeUrisAndInvalidGeometry() {
        val dir = Files.createTempDirectory("starstack-request-validation").toFile()
        try {
            val file = dir.resolve("request.bin")
            val store = TaskRequestStore(file)
            val base = request()
            // content: and file: are both legitimate source schemes (see
            // TaskRequestStore.validUris / TaskSourceManifest); schemes
            // outside that allowlist must be rejected.
            try {
                store.write(base.copy(sourceUris = listOf("https://example.com/passwd", "content://provider/2")))
                fail("expected invalid URI to be rejected")
            } catch (_: IllegalArgumentException) { }
            try {
                store.write(base.copy(excludeCircles = listOf(listOf(Float.NaN, 0.5f, 0.1f))))
                fail("expected invalid circle to be rejected")
            } catch (_: IllegalArgumentException) { }
            assertFalse(file.exists())
        } finally { dir.deleteRecursively() }
    }

    @Test fun deleteRemovesBothCommittedAndPartFiles() {
        val dir = Files.createTempDirectory("starstack-request-delete").toFile()
        try {
            val file = dir.resolve("request.bin")
            val store = TaskRequestStore(file)
            store.write(request())
            Files.copy(file.toPath(), dir.resolve("request.bin.part").toPath())
            store.delete()
            assertFalse(file.exists())
            assertFalse(dir.resolve("request.bin.part").exists())
        } finally { dir.deleteRecursively() }
    }
}
