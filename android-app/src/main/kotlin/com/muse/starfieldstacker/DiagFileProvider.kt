package com.muse.starfieldstacker

import android.content.ContentProvider
import android.content.ContentValues
import android.database.Cursor
import android.net.Uri
import android.os.ParcelFileDescriptor
import java.io.File
import java.io.FileNotFoundException

/**
 * 诊断记录只读分享 Provider。
 * 仅暴露 cache/diag/、cache/selfcheck/ 与 cache/share/timelapse_*.mp4
 * 下的纯文件名，拒绝路径穿越；
 * 实际读取仍要求调用方持有 URI read grant。
 */
class DiagFileProvider : ContentProvider() {
    companion object {
        const val AUTHORITY = "com.muse.starfieldstacker.diagfile"

        @JvmStatic
        fun uriFor(fileName: String): Uri = Uri.parse("content://$AUTHORITY/$fileName")
    }

    private fun resolve(uri: Uri): File? {
        val ctx = context ?: return null
        val name = uri.lastPathSegment ?: return null
        if (name.contains('/') || name.contains("..")) return null
        // share_ 前缀对应自检 ZIP；timelapse_*.mp4 为延时成片 (cache/share)；
        // 其余文件位于诊断目录。仍只认纯文件名, 拒绝路径穿越。
        val parent = when {
            name.startsWith("share_") -> File(ctx.cacheDir, "selfcheck")
            (name.startsWith("timelapse_") || name.startsWith("timelapse-")) && name.endsWith(".mp4") ->
                File(ctx.cacheDir, "share")
            else -> File(ctx.cacheDir, "diag")
        }
        return File(parent, name)
    }

    override fun onCreate(): Boolean = true

    @Throws(FileNotFoundException::class)
    override fun openFile(uri: Uri, mode: String): ParcelFileDescriptor {
        val file = resolve(uri)
        if (file == null || !file.exists() || mode != "r") {
            throw FileNotFoundException(uri.toString())
        }
        return ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY)
    }

    override fun getType(uri: Uri): String {
        val name = uri.lastPathSegment ?: ""
        return when {
            name.endsWith(".zip") -> "application/zip"
            (name.startsWith("timelapse_") || name.startsWith("timelapse-")) && name.endsWith(".mp4") -> "video/mp4"
            else -> "text/plain"
        }
    }

    override fun query(
        uri: Uri,
        projection: Array<out String>?,
        selection: String?,
        selectionArgs: Array<out String>?,
        sortOrder: String?
    ): Cursor? = null

    override fun insert(uri: Uri, values: ContentValues?): Uri? = null

    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int = 0

    override fun update(
        uri: Uri,
        values: ContentValues?,
        selection: String?,
        selectionArgs: Array<out String>?
    ): Int = 0
}
