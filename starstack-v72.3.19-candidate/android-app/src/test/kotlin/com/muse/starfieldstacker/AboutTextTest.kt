package com.muse.starfieldstacker

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AboutTextTest {
    @Test fun titleFollowsVersionNameAppSegment() {
        val text = aboutText("6.17.6-starstack-v72.3.7")
        assertTrue(text.startsWith("星野堆栈 v72.3.7\n\n"))
        assertFalse(text.startsWith("星野堆栈 v72.3.6"))
    }

    @Test fun titleFollowsFutureBumpWithoutCodeChange() {
        assertTrue(aboutText("6.18.0-starstack-v72.4.0").startsWith("星野堆栈 v72.4.0\n\n"))
    }

    @Test fun malformedVersionNameShownVerbatimNotHardcoded() {
        assertTrue(aboutText("dev-build").startsWith("星野堆栈 dev-build\n\n"))
    }

    @Test fun bodyRetainedAfterTitle() {
        val text = aboutText("6.17.6-starstack-v72.3.7")
        assertTrue(text.contains("源码与发布页: https://github.com/scookeer/mop-"))
        assertTrue(text.contains("MIT License"))
    }

    @Test fun aboutLinksAllFoundInBody() {
        val r = aboutLinkRanges(aboutText("6.17.7-starstack-v72.3.8"))
        assertTrue(r.missing.isEmpty())
        assertTrue(r.ranges.size == ABOUT_LINKS.size)
        val text = aboutText("6.17.7-starstack-v72.3.8")
        for ((url, range) in r.ranges)
            assertTrue(text.substring(range) == url)
    }

    @Test fun aboutLinkMissingReportedNotSilent() {
        val r = aboutLinkRanges("正文无链接")
        assertTrue(r.ranges.isEmpty())
        assertTrue(r.missing == ABOUT_LINKS)
    }
}
