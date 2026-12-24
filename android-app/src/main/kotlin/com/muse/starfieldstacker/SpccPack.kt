package com.muse.starfieldstacker

import android.content.Context
import java.io.File
import java.util.zip.CRC32

/**
 * SPCC 基础星表包 (随 APK 分发, v68.32): Gaia DR3 G<=11 全天
 * 1,247,240 星, SFSPCC02 格网 8B/星, raw 10,639,712B
 * (APK 内 deflate 约 9.55MB)。首次启用时从 assets 解到 filesDir,
 * 按包格式校验后才交给引擎; 引擎读包再验一次 payload CRC。
 *
 * 包格式 SFSPCC02: 32B 头 (magic 8B / n_cells u32@8 / n_stars
 * u32@12 / g_limit f32@16 / release u32@20 / payload CRC32
 * u32@24 / 保留 u32@28) + payload。头内 CRC 是 payload
 * (data[32:]) 的 CRC32, Rust spcc.rs cone_from_pack 与打包脚本
 * pack_gaia_g11.py 均按此口径。v68.32–v68.34 壳层误把该值
 * 当整文件 CRC 比对 (整文件 CRC32 实为 0x51d16a5a), readyFile/
 * ensureCatalog 永远判失败删 tmp 返 null, Android 端 SPCC
 * 从未可能生效——主机 job=spcc 绕过壳层解包门故未暴露。
 *
 * 数据授权: Gaia 数据 CC BY-NC 3.0 IGO, 须署名 ESA/Gaia DPAC
 * (见 assets/spcc/NOTICE-GAIA.txt 与关于页); 商业使用须事先向
 * ESA 申请授权 —— 未确认前不得商用分发本包。
 */
object SpccPack {
    const val ASSET_PATH = "spcc/gaia_dr3_g11.spccpack"
    const val PACK_BYTES = 10_639_712L
    const val HEADER_BYTES = 32
    const val PACK_MAGIC = "SFSPCC02"
    /** payload (32B 头之后) CRC32, 与包头偏移 24 存储值一致。 */
    const val PACK_PAYLOAD_CRC32 = 0xbe908ba0L
    /** 整文件 CRC32 (含头), 与 payload 口径分开命名, 不可混用。 */
    const val PACK_WHOLE_FILE_CRC32 = 0x51d16a5aL
    const val PACK_MD5 = "e90729956efe24ffe29e79988c22b479"

    /** 已解包且校验通过的星表文件; 未解包/损坏返回 null (不触发解包)。 */
    fun readyFile(context: Context): File? {
        val f = File(File(context.filesDir, "spcc"), "gaia_dr3_g11.spccpack")
        return if (f.isFile && validatePack(f)) f else null
    }

    /** 从 assets 解包 (幂等, 原子落盘); 失败返回 null。应在后台线程调用。 */
    fun ensureCatalog(context: Context): File? {
        readyFile(context)?.let { return it }
        return try {
            val dir = File(context.filesDir, "spcc").apply { mkdirs() }
            val tmp = File(dir, "gaia_dr3_g11.spccpack.tmp")
            context.assets.open(ASSET_PATH).use { input ->
                tmp.outputStream().use { input.copyTo(it) }
            }
            if (!validatePack(tmp)) {
                tmp.delete(); return null
            }
            val dst = File(dir, "gaia_dr3_g11.spccpack")
            if (!tmp.renameTo(dst)) { tmp.delete(); return null }
            dst
        } catch (e: Exception) {
            CrashLog.mark("SPCC 星表解包失败: ${e.message}")
            null
        }
    }

    /**
     * 按包格式校验: 长度、SFSPCC02 magic、头字段 (n_cells 格表
     * 不越界、n_stars>0、头内 payload CRC 与常量一致)、payload
     * CRC32 (跳 32B 头) 与整文件 CRC32 双口径。任一不符拒绝。
     */
    fun validatePack(f: File): Boolean {
        if (f.length() != PACK_BYTES) return false
        return try {
            f.inputStream().use { input ->
                val header = ByteArray(HEADER_BYTES)
                var got = 0
                while (got < HEADER_BYTES) {
                    val n = input.read(header, got, HEADER_BYTES - got)
                    if (n < 0) return false
                    got += n
                }
                if (String(header, 0, 8, Charsets.US_ASCII) != PACK_MAGIC) return false
                fun u32(off: Int): Long =
                    (header[off].toLong() and 0xff) or
                        ((header[off + 1].toLong() and 0xff) shl 8) or
                        ((header[off + 2].toLong() and 0xff) shl 16) or
                        ((header[off + 3].toLong() and 0xff) shl 24)
                val nCells = u32(8)
                val nStars = u32(12)
                if (nStars <= 0 || HEADER_BYTES + nCells * 16 > PACK_BYTES) return false
                if (u32(24) != PACK_PAYLOAD_CRC32) return false
                val payloadCrc = CRC32()
                val wholeCrc = CRC32()
                wholeCrc.update(header)
                val buf = ByteArray(64 * 1024)
                while (true) {
                    val n = input.read(buf)
                    if (n < 0) break
                    payloadCrc.update(buf, 0, n)
                    wholeCrc.update(buf, 0, n)
                }
                payloadCrc.value == PACK_PAYLOAD_CRC32 &&
                    wholeCrc.value == PACK_WHOLE_FILE_CRC32
            }
        } catch (e: Exception) {
            false
        }
    }

    /**
     * hint 解析: RA 接受度 ("83.82") 或时分秒 ("05:35:17" / "5h35m17s");
     * Dec 接受度 ("-5.39") 或度分秒 ("-05:23:28" / "-5d23m28s")。
     * 返回度, 无效返回 null。RA 归一到 [0,360), Dec 须在 [-90,90]。
     */
    fun parseRaDeg(text: String): Double? {
        val v = parseSexagesimal(text, raHours = true) ?: return null
        return ((v % 360.0) + 360.0) % 360.0
    }

    fun parseDecDeg(text: String): Double? {
        val v = parseSexagesimal(text, raHours = false) ?: return null
        return if (v in -90.0..90.0) v else null
    }

    private fun parseSexagesimal(text: String, raHours: Boolean): Double? {
        val t = text.trim().replace('：', ':').replace('−', '-')
        if (t.isEmpty()) return null
        // 纯数字 = 度
        t.toDoubleOrNull()?.let { return it }
        val neg = t.startsWith("-")
        val body = t.removePrefix("-").removePrefix("+")
            .replace(Regex("[hHdD°]"), ":").replace(Regex("[mM′']"), ":")
            .replace(Regex("[sS″\"]"), "")
        val parts = body.split(":").filter { it.isNotBlank() }
        if (parts.isEmpty() || parts.size > 3) return null
        val nums = parts.map { it.toDoubleOrNull() ?: return null }
        if (nums.any { it < 0 }) return null
        var v = nums[0] + (nums.getOrNull(1) ?: 0.0) / 60.0 + (nums.getOrNull(2) ?: 0.0) / 3600.0
        if (raHours) v *= 15.0
        return if (neg) -v else v
    }
}
