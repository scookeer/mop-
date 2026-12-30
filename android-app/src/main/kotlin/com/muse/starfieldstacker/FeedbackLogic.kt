package com.muse.starfieldstacker

import java.io.ByteArrayOutputStream
import java.security.MessageDigest
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream

/** 反馈包/邮件的纯逻辑（无 Android 依赖，可主机单测）。 */
object FeedbackLogic {
    /** 反馈收件人：邮件 Intent 预填，用户在邮件应用内确认后才发送。 */
    const val FEEDBACK_EMAIL = "000000a@muse.ai"
    const val MAX_SUBJECT_CHARS = 120
    const val MAX_PACKAGE_BYTES = 2 * 1024 * 1024
    const val MAX_DEFAULT_PACKAGE_BYTES = 256 * 1024
    const val MAX_DIAG_BYTES = 64 * 1024
    const val MAX_SUMMARY_BYTES = 32 * 1024
    const val MAX_CRASH_BYTES = 32 * 1024
    const val MAX_DESCRIPTION_CHARS = 500
    /** 本地保存目标（MediaStore Downloads 相对路径，免存储权限，API 29+）。 */
    const val LOCAL_SAVE_RELATIVE_PATH = "Download/StarStackFeedback"

    /** 本地保存文件名：含版本+时间戳；版本里的路径/空白字符清洗为下划线。 */
    fun localSaveFileName(versionName: String, timestamp: String): String {
        val version = versionName.trim()
            .replace(Regex("[^A-Za-z0-9._-]+"), "_")
            .trim('_', '.').ifBlank { "unknown" }
        val stamp = timestamp.trim()
            .replace(Regex("[^0-9A-Za-z_-]+"), "_")
            .trim('_').ifBlank { "unknown" }
        return "starstack-feedback_${version}_$stamp.zip"
    }

    data class Entry(val name: String, val bytes: ByteArray)

    fun truncateUtf8(text: String, maxBytes: Int): ByteArray {
        val raw = text.toByteArray(Charsets.UTF_8)
        if (raw.size <= maxBytes) return raw
        val note = "\n[已截断：原文 ${raw.size} 字节，仅保留尾部]\n".toByteArray(Charsets.UTF_8)
        val keep = (maxBytes - note.size).coerceAtLeast(0)
        var start = raw.size - keep
        while (start < raw.size && (raw[start].toInt() and 0xC0) == 0x80) start++
        return note + raw.copyOfRange(start, raw.size)
    }

    fun sha256(bytes: ByteArray): String =
        MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { "%02x".format(it) }

    private fun jsonEscape(s: String): String = buildString {
        for (c in s) when (c) {
            '"' -> append("\\\""); '\\' -> append("\\\\"); '\n' -> append("\\n")
            '\r' -> append("\\r"); '\t' -> append("\\t")
            else -> if (c.code < 0x20) append("\\u%04x".format(c.code)) else append(c)
        }
    }

    /** 组包：manifest.json + meta/description/diag/summary/crash-log（+可选成图）。 */
    fun buildPackage(
        description: String, meta: String, diag: String, summary: String,
        crashLog: String, resultJpeg: ByteArray? = null
    ): ByteArray {
        val entries = mutableListOf(
            Entry("meta.txt", truncateUtf8(meta, 8 * 1024)),
            Entry("description.txt", truncateUtf8(
                description.trim().take(MAX_DESCRIPTION_CHARS).ifBlank { "（未填写）" }, 4 * 1024)),
            Entry("diag.txt", truncateUtf8(diag.ifBlank { "（暂无诊断记录）" }, MAX_DIAG_BYTES)),
            Entry("summary.txt", truncateUtf8(summary.ifBlank { "（暂无结果摘要）" }, MAX_SUMMARY_BYTES)),
            Entry("crash-log.txt", truncateUtf8(crashLog.ifBlank { "（暂无崩溃日志）" }, MAX_CRASH_BYTES))
        )
        if (resultJpeg != null && resultJpeg.isNotEmpty()) entries += Entry("result.jpg", resultJpeg)
        val manifest = buildString {
            append("{\n  \"format\": \"starfield-feedback-v1\",\n")
            append("  \"includes_result_image\": ${resultJpeg != null && resultJpeg.isNotEmpty()},\n  \"entries\": [\n")
            entries.forEachIndexed { i, e ->
                append("    {\"name\": \"${jsonEscape(e.name)}\", \"bytes\": ${e.bytes.size}, \"sha256\": \"${sha256(e.bytes)}\"}")
                append(if (i == entries.lastIndex) "\n" else ",\n")
            }
            append("  ]\n}\n")
        }
        val out = ByteArrayOutputStream()
        ZipOutputStream(out).use { zip ->
            fun add(name: String, bytes: ByteArray) {
                zip.putNextEntry(ZipEntry(name)); zip.write(bytes); zip.closeEntry()
            }
            add("manifest.json", manifest.toByteArray(Charsets.UTF_8))
            entries.forEach { add(it.name, it.bytes) }
        }
        val pkg = out.toByteArray()
        val limit = if (resultJpeg == null) MAX_DEFAULT_PACKAGE_BYTES else MAX_PACKAGE_BYTES
        require(pkg.size <= limit) { "反馈包 ${pkg.size} 字节超过上限 $limit" }
        return pkg
    }

    /** 主题：版本 + 一句话；去换行防注入、截断，空描述给默认。 */
    fun emailSubject(versionName: String, description: String): String {
        val desc = description.replace(Regex("[\\r\\n]+"), " ").trim()
            .take(MAX_DESCRIPTION_CHARS).ifBlank { "问题反馈" }
        val version = versionName.replace(Regex("[\\r\\n]+"), " ").trim()
            .ifBlank { "未知版本" }
        return "[星野堆栈 $version 反馈] $desc".take(MAX_SUBJECT_CHARS)
    }

    /** 正文：一句话 + 版本行 + 附件说明；不含 diag 正文（在 zip 内）。 */
    fun emailBody(description: String, versionLines: String): String = buildString {
        appendLine(description.trim().take(MAX_DESCRIPTION_CHARS).ifBlank { "（未填写描述）" })
        appendLine()
        appendLine(versionLines.trim())
        appendLine("附件为反馈包 zip（diag/summary/崩溃日志尾部/设备信息，默认不含成图）。")
    }
}
