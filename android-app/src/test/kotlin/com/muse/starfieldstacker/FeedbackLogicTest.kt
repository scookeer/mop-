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

    @Test fun emailBodyHasDescriptionVersionAndAttachmentNote() {
        val b = FeedbackLogic.emailBody("闪退", "版本行")
        assertTrue(b.contains("闪退")); assertTrue(b.contains("版本行"))
        assertTrue(b.contains("附件为反馈包 zip"))
    }
}
