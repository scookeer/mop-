package com.muse.starfieldstacker

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import java.io.File
import java.nio.file.Files

/** 缩星可选包契约: manifest/兼容门/状态/reason 映射。 */
class NoxPackTest {

    @Test fun manifestRoundTripReady() {
        val m = NoxPack.parseManifest(NoxPack.manifestJson())!!
        assertEquals(NoxPack.PACK_ID, m.packId)
        assertEquals(108_852_679L, m.modelBytes)
        assertEquals("display_rgb_0_1", m.inputDomain)
        assertEquals(NoxPack.State.READY, NoxPack.validateManifest(m))
    }

    @Test fun incompatibleDomainRejected() {
        val bad = NoxPack.manifestJson()
            .replace("display_rgb_0_1", "linear_rgb")
        val m = NoxPack.parseManifest(bad)!!
        assertEquals(NoxPack.State.INCOMPATIBLE, NoxPack.validateManifest(m))
        assertEquals("model_pack_incompatible",
            NoxPack.Status(NoxPack.State.INCOMPATIBLE).engineReason)
    }

    @Test fun missingFieldUnparseable() {
        assertNull(NoxPack.parseManifest("{\"pack_id\":\"x\"}"))
    }

    @Test fun noPackStatusAndReason() {
        val dir = Files.createTempDirectory("noxpack").toFile()
        val st = NoxPack.status(dir)
        assertEquals(NoxPack.State.NO_PACK, st.state)
        assertEquals("no_model_pack", st.engineReason)
        assertEquals(0L, NoxPack.packBytes(dir))
        dir.deleteRecursively()
    }

    @Test fun manifestOnlyIsUnreadable() {
        val dir = Files.createTempDirectory("noxpack").toFile()
        val pack = File(dir, "nox_pack").apply { mkdirs() }
        File(pack, "manifest.json").writeText(NoxPack.manifestJson())
        val st = NoxPack.status(dir)
        assertEquals(NoxPack.State.UNREADABLE, st.state)
        assertEquals("model_missing", st.detail)
        assertEquals("model_pack_unreadable", st.engineReason)
        dir.deleteRecursively()
    }

    @Test fun readyReasonIsInferenceFailedUntilRuntime() {
        assertEquals("inference_failed",
            NoxPack.Status(NoxPack.State.READY).engineReason)
    }
}
