package com.muse.starfieldstacker

import java.io.File
import java.nio.file.Files
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class NativeEngineCleanupTest {
    @Test fun activeDngFramesArePreservedDuringOrphanCleanup() {
        val dir = Files.createTempDirectory("starstack-active-").toFile()
        try {
            val active = File(dir, "frame0.src").apply { writeBytes(byteArrayOf(1, 2, 3)) }
            val stale = File(dir, "frame_old.src").apply { writeBytes(byteArrayOf(4, 5, 6)) }
            val activePaths = setOf(active.canonicalPath)

            assertTrue(active.exists())
            assertFalse(isOrphanFrameInputFile(active, activePaths))
            assertTrue(isOrphanFrameInputFile(stale, activePaths))
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun activeArgbAndCalibrationInputsArePreserved() {
        val dir = Files.createTempDirectory("starstack-calib-").toFile()
        try {
            val frame = File(dir, "frame3.argb").apply { writeBytes(byteArrayOf(1)) }
            val calib = File(dir, "calib_dark_0.src").apply { writeBytes(byteArrayOf(2)) }
            val active = setOf(frame.canonicalPath, calib.canonicalPath)

            assertFalse(isOrphanFrameInputFile(frame, active))
            assertFalse(isOrphanFrameInputFile(calib, active))
        } finally {
            dir.deleteRecursively()
        }
    }
}

class AtomicFrameWriteTest {
    @Test fun failedWriteKeepsPreviousTargetAndRemovesPartialFile() {
        val dir = Files.createTempDirectory("starstack-atomic-").toFile()
        try {
            val target = File(dir, "frame0.argb").apply { writeBytes(byteArrayOf(9, 8, 7)) }
            try {
                writeFileAtomically(target, 4L) { out ->
                    out.write(byteArrayOf(1, 2))
                    throw java.io.IOException("simulated disk/write failure")
                }
                throw AssertionError("expected IOException")
            } catch (_: java.io.IOException) {
                // expected
            }
            assertTrue(target.readBytes().contentEquals(byteArrayOf(9, 8, 7)))
            assertFalse(File(dir, "frame0.argb.part").exists())
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun successfulWriteReplacesTargetOnlyAfterLengthValidation() {
        val dir = Files.createTempDirectory("starstack-atomic-ok-").toFile()
        try {
            val target = File(dir, "frame1.argb").apply { writeBytes(byteArrayOf(0)) }
            writeFileAtomically(target, 4L) { it.write(byteArrayOf(1, 2, 3, 4)) }
            assertTrue(target.readBytes().contentEquals(byteArrayOf(1, 2, 3, 4)))
            assertFalse(File(dir, "frame1.argb.part").exists())
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun lengthMismatchDoesNotReplaceExistingTarget() {
        val dir = Files.createTempDirectory("starstack-atomic-length-").toFile()
        try {
            val target = File(dir, "frame2.argb").apply { writeBytes(byteArrayOf(7, 7)) }
            try {
                writeFileAtomically(target, 4L) { it.write(byteArrayOf(1, 2, 3)) }
                throw AssertionError("expected IOException")
            } catch (_: java.io.IOException) {
                // expected
            }
            assertTrue(target.readBytes().contentEquals(byteArrayOf(7, 7)))
            assertFalse(File(dir, "frame2.argb.part").exists())
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun orphanCleanupRecognizesInterruptedAtomicFrameWrites() {
        val dir = Files.createTempDirectory("starstack-atomic-stale-").toFile()
        try {
            val partial = File(dir, "calib_flat_2.src.part").apply { writeBytes(byteArrayOf(1)) }
            assertTrue(isOrphanFrameInputFile(partial, emptySet()))
        } finally {
            dir.deleteRecursively()
        }
    }
}
