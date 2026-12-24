package com.muse.starfieldstacker

import java.io.DataInputStream
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder

/** 蒙版预览与引擎之间交换的 f32 小端文件。 */
internal object MaskFiles {
    private fun writeFloats(f: File, vals: FloatArray) {
        val buf = ByteBuffer.allocate(vals.size * 4).order(ByteOrder.LITTLE_ENDIAN)
        buf.asFloatBuffer().put(vals)
        f.writeBytes(buf.array())
    }

    /** 蒙版预览用灰度图 (0..255 口径)。 */
    fun writeGray(f: File, px: IntArray) {
        val gray = FloatArray(px.size)
        for (j in px.indices) {
            val p = px[j]
            gray[j] = 0.299f * ((p shr 16) and 0xFF) +
                0.587f * ((p shr 8) and 0xFF) + 0.114f * (p and 0xFF)
        }
        writeFloats(f, gray)
    }

    fun readFloats(f: File, n: Int): FloatArray {
        val bytes = ByteArray(n * 4)
        DataInputStream(f.inputStream()).use { it.readFully(bytes) }
        val out = FloatArray(n)
        ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN).asFloatBuffer().get(out)
        return out
    }
}
