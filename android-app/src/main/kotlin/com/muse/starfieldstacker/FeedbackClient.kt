package com.muse.starfieldstacker

import android.content.ContentValues
import android.content.Context
import android.graphics.Bitmap
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.StatFs
import android.provider.MediaStore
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

    private fun buildPackageBytes(ctx: Context, description: String, summary: String,
                                  includeImage: Boolean, bitmap: Bitmap?): ByteArray =
        FeedbackLogic.buildPackage(
            description, metaText(ctx),
            DiagDump.lastDiagText() ?: DiagDump.readLastDiagFromDisk() ?: "",
            summary, CrashLog.tailLines(500),
            if (includeImage) resultJpeg(bitmap) else null)

    fun buildAndSaveForShare(ctx: Context, description: String, summary: String,
                              includeImage: Boolean, bitmap: Bitmap?): File {
        val pkg = buildPackageBytes(ctx, description, summary, includeImage, bitmap)
        val name = "feedback_${SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US).format(Date())}.zip"
        return File(shareDir(ctx), name).apply { writeBytes(pkg) }
    }

    /** 本地保存结果：displayPath 为用户可见完整路径，bytes 为包大小。 */
    data class SavedLocally(val displayPath: String, val bytes: Int)

    /**
     * 本地保存反馈包（不联网、不自动上传、免存储权限）：
     * API 29+ 走 MediaStore Downloads 的 Download/StarStackFeedback/；
     * API 26-28 无免权限公共 Downloads 写入，降级 App 专属外部 Download 目录
     * （文件管理器可见），路径如实回报。失败抛异常由调用方明示原因，不静默。
     */
    fun buildAndSaveLocally(ctx: Context, description: String, summary: String,
                            includeImage: Boolean, bitmap: Bitmap?): SavedLocally {
        val pkg = buildPackageBytes(ctx, description, summary, includeImage, bitmap)
        val stamp = SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US).format(Date())
        val name = FeedbackLogic.localSaveFileName(BuildConfig.VERSION_NAME, stamp)
        return if (Build.VERSION.SDK_INT >= 29) saveViaMediaStore(ctx, name, pkg)
               else saveToAppExternalDownloads(ctx, name, pkg)
    }

    private fun saveViaMediaStore(ctx: Context, name: String, pkg: ByteArray): SavedLocally {
        val resolver = ctx.contentResolver
        val values = ContentValues().apply {
            put(MediaStore.MediaColumns.DISPLAY_NAME, name)
            put(MediaStore.MediaColumns.MIME_TYPE, "application/zip")
            put(MediaStore.MediaColumns.RELATIVE_PATH, FeedbackLogic.LOCAL_SAVE_RELATIVE_PATH)
            put(MediaStore.MediaColumns.IS_PENDING, 1)
        }
        val uri: Uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
            ?: throw IllegalStateException("MediaStore 拒绝创建 Downloads 条目")
        try {
            val out = resolver.openOutputStream(uri)
                ?: throw IllegalStateException("无法打开 Downloads 写入流")
            out.use { it.write(pkg) }
            val done = ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }
            if (resolver.update(uri, done, null, null) <= 0)
                throw IllegalStateException("Downloads 条目发布失败（IS_PENDING 未清除）")
        } catch (t: Throwable) {
            try { resolver.delete(uri, null, null) } catch (_: Throwable) { }
            throw t
        }
        return SavedLocally(mediaStoreDisplayPath(ctx, uri, name), pkg.size)
    }

    /** 优先回读 DATA 列拿真实完整路径，拿不到用相对路径明示（不编造绝对路径）。 */
    private fun mediaStoreDisplayPath(ctx: Context, uri: Uri, name: String): String {
        try {
            ctx.contentResolver.query(uri, arrayOf(MediaStore.MediaColumns.DATA),
                null, null, null)?.use { c ->
                if (c.moveToFirst()) {
                    val data = c.getString(0)
                    if (!data.isNullOrBlank()) return data
                }
            }
        } catch (_: Throwable) { }
        return "${FeedbackLogic.LOCAL_SAVE_RELATIVE_PATH}/$name"
    }

    private fun saveToAppExternalDownloads(ctx: Context, name: String,
                                           pkg: ByteArray): SavedLocally {
        val base = ctx.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS)
            ?: throw IllegalStateException("外部存储不可用（getExternalFilesDir 返回空）")
        val dir = File(base, "StarStackFeedback").apply {
            if (!exists() && !mkdirs()) throw IllegalStateException("无法创建目录 $absolutePath")
        }
        val file = File(dir, name)
        file.writeBytes(pkg)
        if (file.length() != pkg.size.toLong())
            throw IllegalStateException("写入不完整：${file.length()}/${pkg.size} 字节")
        return SavedLocally(file.absolutePath, pkg.size)
    }

    fun emailSubject(description: String): String =
        FeedbackLogic.emailSubject(BuildConfig.VERSION_NAME, description)

    fun emailBody(description: String): String =
        FeedbackLogic.emailBody(description, DiagDump.currentVersionLines(null))
}
