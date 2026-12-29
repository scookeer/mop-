package com.muse.starfieldstacker

import android.content.Context
import android.graphics.Bitmap
import android.os.Build
import android.os.StatFs
import java.io.ByteArrayOutputStream
import java.io.File
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/** 反馈包落盘与邮件字段。App 不联网：邮件由用户在邮件应用内确认发送。 */
object FeedbackClient {
    private fun shareDir(ctx: Context) = File(ctx.cacheDir, "diag").apply { mkdirs() }

    fun metaText(ctx: Context): String {
        val stat = try { StatFs(ctx.filesDir.absolutePath) } catch (_: Throwable) { null }
        val free = stat?.availableBytes ?: -1L
        val total = stat?.totalBytes ?: -1L
        return buildString {
            appendLine("星野堆栈问题反馈包")
            appendLine("生成时间: ${SimpleDateFormat("yyyy-MM-dd HH:mm:ss Z", Locale.US).format(Date())}")
            appendLine(DiagDump.currentVersionLines(null))
            appendLine("设备: ${Build.MANUFACTURER} ${Build.MODEL} (${Build.DEVICE})")
            appendLine("Android: ${Build.VERSION.RELEASE} (API ${Build.VERSION.SDK_INT})")
            appendLine("存储: 可用 $free 字节 / 总计 $total 字节")
            appendLine("隐私: 本包由用户主动通过邮件或系统分享发送；默认不含成图。")
        }
    }

    fun resultJpeg(bitmap: Bitmap?): ByteArray? {
        if (bitmap == null) return null
        val scale = minOf(1f, 1280f / maxOf(bitmap.width, bitmap.height).coerceAtLeast(1))
        val scaled = if (scale < 1f) Bitmap.createScaledBitmap(
            bitmap, (bitmap.width * scale).toInt().coerceAtLeast(1),
            (bitmap.height * scale).toInt().coerceAtLeast(1), true) else bitmap
        return ByteArrayOutputStream().use { out ->
            scaled.compress(Bitmap.CompressFormat.JPEG, 75, out); out.toByteArray()
        }
    }

    fun buildAndSaveForShare(ctx: Context, description: String, summary: String,
                              includeImage: Boolean, bitmap: Bitmap?): File {
        val pkg = FeedbackLogic.buildPackage(
            description, metaText(ctx),
            DiagDump.lastDiagText() ?: DiagDump.readLastDiagFromDisk() ?: "",
            summary, CrashLog.tailLines(500),
            if (includeImage) resultJpeg(bitmap) else null)
        val name = "feedback_${SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US).format(Date())}.zip"
        return File(shareDir(ctx), name).apply { writeBytes(pkg) }
    }

    fun emailSubject(description: String): String =
        FeedbackLogic.emailSubject(BuildConfig.VERSION_NAME, description)

    fun emailBody(description: String): String =
        FeedbackLogic.emailBody(description, DiagDump.currentVersionLines(null))
}
