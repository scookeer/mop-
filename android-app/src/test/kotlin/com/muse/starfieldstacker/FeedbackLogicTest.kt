package com.muse.starfieldstacker

import org.junit.Assert.*
import org.junit.Test
import java.util.zip.ZipInputStream
import java.io.ByteArrayInputStream

class FeedbackLogicTest {
    private fun names(pkg: ByteArray): List<String> {
        val out = mutableListOf<String>()
        ZipInputStream(ByteArrayInputStream(pkg)).use { zip ->
            while (true) { val e = zip.nextEntry ?: break; out += e.name }
        }
        return out
    }

    @Test fun defaultPackageHasManifestAndNoImage() {
        val pkg = FeedbackLogic.buildPackage("成图偏绿", "meta", "diag", "summary", "crash")
        assertEquals(listOf("manifest.json", "meta.txt", "description.txt", "diag.txt",
            "summary.txt", "crash-log.txt"), names(pkg))
        assertTrue(pkg.size <= FeedbackLogic.MAX_DEFAULT_PACKAGE_BYTES)
    }

    @Test fun optionalImageOnlyWhenProvided() {
        val pkg = FeedbackLogic.buildPackage("", "m", "d", "s", "c", byteArrayOf(1, 2, 3))
        assertTrue("result.jpg" in names(pkg))
    }

    @Test fun hugeDiagIsTruncatedToDefaultBudget() {
        val pkg = FeedbackLogic.buildPackage("", "m", "x".repeat(500_000),
            "y".repeat(200_000), "z".repeat(200_000))
        assertTrue(pkg.size <= FeedbackLogic.MAX_DEFAULT_PACKAGE_BYTES)
    }

    @Test fun emailRecipientAndSubject() {
        assertEquals("000000a@muse.ai", FeedbackLogic.FEEDBACK_EMAIL)
        assertEquals("[星野堆栈 6.14.1-starstack-v72.2.1 反馈] 成图偏绿",
            FeedbackLogic.emailSubject("6.14.1-starstack-v72.2.1", "成图偏绿"))
        assertEquals("[星野堆栈 v1 反馈] 问题反馈",
            FeedbackLogic.emailSubject("v1", "  "))
    }

    @Test fun emailSubjectSanitizedAndTruncated() {
        val s = FeedbackLogic.emailSubject("v1\r\nBcc: x@y.z", "a\nb" + "长".repeat(500))
        assertFalse(s.contains("\n")); assertFalse(s.contains("\r"))
        assertTrue(s.length <= FeedbackLogic.MAX_SUBJECT_CHARS)
    }

    @Test fun localSaveFileNameHasVersionAndTimestamp() {
        assertEquals("starstack-feedback_6.17.5-starstack-v72.3.5_20261230_235100.zip",
            FeedbackLogic.localSaveFileName("6.17.5-starstack-v72.3.5", "20261230_235100"))
        assertEquals("Download/StarStackFeedback", FeedbackLogic.LOCAL_SAVE_RELATIVE_PATH)
    }

    @Test fun localSaveFileNameSanitized() {
        val n = FeedbackLogic.localSaveFileName("v1/../x y", "2026/12/30 23:51")
        assertFalse(n.contains("/")); assertFalse(n.contains(" "))
        assertTrue(n.startsWith("starstack-feedback_")); assertTrue(n.endsWith(".zip"))
        assertEquals("starstack-feedback_unknown_unknown.zip",
            FeedbackLogic.localSaveFileName("  ", ""))
    }

    @Test fun uniqueLocalSaveFileNameAvoidsOverwrite() {
        val n = "starstack-feedback_v1_20261230_235100.zip"
        assertEquals(n, FeedbackLogic.uniqueLocalSaveFileName(n, emptySet()))
        assertEquals("starstack-feedback_v1_20261230_235100_2.zip",
            FeedbackLogic.uniqueLocalSaveFileName(n, setOf(n)))
        assertEquals("starstack-feedback_v1_20261230_235100_3.zip",
            FeedbackLogic.uniqueLocalSaveFileName(n,
                setOf(n, "starstack-feedback_v1_20261230_235100_2.zip")))
    }

    @Test fun oversizeImageDroppedNotWholePackageFailed() {
        // 不可压缩随机字节模拟超限成图 (>2MB 上限)
        val rnd = java.util.Random(7)
        val img = ByteArray(2_200_000).also { rnd.nextBytes(it) }
        val r = FeedbackLogic.buildPackageResult("x", "m", "d", "s", "c", img)
        assertTrue(r.imageDropped); assertFalse(r.imageIncluded)
        assertFalse("result.jpg" in names(r.bytes))
        assertTrue(r.bytes.size <= FeedbackLogic.MAX_DEFAULT_PACKAGE_BYTES)
        val manifest = java.util.zip.ZipInputStream(
            java.io.ByteArrayInputStream(r.bytes)).use { zip ->
            var text = ""
            while (true) { val e = zip.nextEntry ?: break
                if (e.name == "manifest.json") text = zip.readBytes().decodeToString() }
            text
        }
        assertTrue(manifest.contains("result_image_dropped"))
        assertTrue(manifest.contains("package_too_large"))
    }

    @Test fun emailBodyHasDescriptionVersionAndAttachmentNote() {
        val b = FeedbackLogic.emailBody("闪退", "版本行")
        assertTrue(b.contains("闪退")); assertTrue(b.contains("版本行"))
        assertTrue(b.contains("附件为反馈包 zip"))
    }

    @Test fun emailBodyImageStateTruthfulAndAttachmentNamed() {
        val withImg = FeedbackLogic.emailBody("x", "v", "feedback_1.zip",
            imageIncluded = true, imageDropped = false)
        assertTrue(withImg.contains("含成图缩略图"))
        assertTrue(!withImg.contains("默认不含成图"))
        assertTrue(withImg.contains("feedback_1.zip"))
        assertTrue(withImg.contains("未见附件"))
        val dropped = FeedbackLogic.emailBody("x", "v", "feedback_1.zip",
            imageIncluded = false, imageDropped = true)
        assertTrue(dropped.contains("已丢弃"))
        val none = FeedbackLogic.emailBody("x", "v", "feedback_1.zip",
            imageIncluded = false, imageDropped = false)
        assertTrue(none.contains("不含成图"))
    }
}
