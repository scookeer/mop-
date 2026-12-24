package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class RawFormatHintTest {
    @Test fun detectsCameraRawCaseInsensitively() {
        assertTrue(RawFormatHint.isCameraRawNotDng("IMG_0001.CR3"))
        assertTrue(RawFormatHint.isCameraRawNotDng("a.b.nef"))
        assertTrue(RawFormatHint.isCameraRawNotDng("DSC01234.ARW"))
    }

    @Test fun dngJpegPngAndOddNamesAreNotFlagged() {
        assertFalse(RawFormatHint.isCameraRawNotDng("star.dng"))
        assertFalse(RawFormatHint.isCameraRawNotDng("star.JPG"))
        assertFalse(RawFormatHint.isCameraRawNotDng("star.png"))
        assertFalse(RawFormatHint.isCameraRawNotDng("noextension"))
        assertFalse(RawFormatHint.isCameraRawNotDng("trailingdot."))
        assertFalse(RawFormatHint.isCameraRawNotDng(null))
    }

    @Test fun engineRenderCoversDngAndCameraRaw() {
        assertTrue(RawFormatHint.needsEngineRender("a.NEF"))
        assertTrue(RawFormatHint.needsEngineRender("a.dng"))
        assertFalse(RawFormatHint.needsEngineRender("a.JPG"))
    }

    @Test fun messageNamesCountAndFormats() {
        val m = RawFormatHint.message(listOf("a.CR3", "b.cr3", "c.NEF"))
        assertTrue(m.contains("3 张"))
        assertTrue(m.contains("CR3/NEF"))
        assertTrue(m.contains("直读"))
        assertTrue(m.contains("X-Trans"))
        assertEquals("CR3", RawFormatHint.extensionOf("x.cr3").uppercase())
    }
}
