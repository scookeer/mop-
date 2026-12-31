package com.muse.starfieldstacker

import android.content.ContentValues
import android.content.Context
import android.graphics.Bitmap
import android.media.MediaScannerConnection
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.OutputStream

/** 输出格式：堆栈时确定，保存时按它写出。 */
internal const val FMT_JPG = 0
internal const val FMT_PNG = 1
internal const val FMT_TIFF = 2
internal const val FMT_PNG16 = 3
internal const val FMT_FITS = 4

/** 把堆栈结果写到相册 / 流里。不碰界面状态，界面提示由调用方负责。 */
internal class ResultExporter(private val context: Context) {

    /** 计数输出流: 回报实际写入字节数 (摘要里写明文件大小)。 */
    private class CountingStream(o: OutputStream) : java.io.FilterOutputStream(o) {
        var count = 0L
        override fun write(b: Int) {
            out.write(b)
            count++
        }

        override fun write(b: ByteArray, off: Int, len: Int) {
            out.write(b, off, len)
            count += len.toLong()
        }
    }

    /** 单个文件的写出回调 (saveOneFile 用)。 */
    fun interface SaveTarget {
        fun write(os: OutputStream): Boolean
    }

    /** 写一个文件到 Pictures/StarField (MediaStore 或旧版文件路径), 返回字节数。 */
    fun saveOneFile(
        name: String, mime: String, toDownloads: Boolean = false, target: SaveTarget
    ): Long {
        if (Build.VERSION.SDK_INT >= 29) {
            val cv = ContentValues()
            cv.put(MediaStore.Images.Media.DISPLAY_NAME, name)
            cv.put(MediaStore.Images.Media.MIME_TYPE, mime)
            cv.put(MediaStore.Images.Media.IS_PENDING, 1) // 写完前相册不可见, 失败不留半截文件
            // v36.36: FITS 不是系统相册认得的图片类型, 插入 Images 集合会失败 (真机“保存失败”),
            // 改存 Download/StarField (Downloads 集合不限 MIME)。
            cv.put(
                MediaStore.Images.Media.RELATIVE_PATH,
                (if (toDownloads) Environment.DIRECTORY_DOWNLOADS else Environment.DIRECTORY_PICTURES) +
                    "/StarField"
            )
            val uri = context.contentResolver.insert(
                if (toDownloads) MediaStore.Downloads.EXTERNAL_CONTENT_URI
                else MediaStore.Images.Media.EXTERNAL_CONTENT_URI, cv
            ) ?: throw java.io.IOException("无法创建相册文件")
            val os = context.contentResolver.openOutputStream(uri)
            if (os == null) {
                try { context.contentResolver.delete(uri, null, null) } catch (_: Exception) {}
                throw java.io.IOException("无法打开相册文件")
            }
            val cs = CountingStream(os)
            var ok = false
            try {
                ok = target.write(cs)
                cs.flush()
            } catch (e: Throwable) {
                ok = false
                try { os.close() } catch (_: Exception) {}
                try { context.contentResolver.delete(uri, null, null) } catch (_: Exception) {}
                throw e
            }
            os.close()
            if (!ok) {
                try { context.contentResolver.delete(uri, null, null) } catch (_: Exception) {}
                throw java.io.IOException("写出失败")
            }
            try {
                val done = ContentValues()
                done.put(MediaStore.Images.Media.IS_PENDING, 0)
                context.contentResolver.update(uri, done, null, null)
            } catch (_: Exception) {}
            return cs.count
        } else {
            // 批9: 旧版路径同样尊重 toDownloads (FITS 不进 Pictures)
            val dir = File(
                Environment.getExternalStoragePublicDirectory(
                    if (toDownloads) Environment.DIRECTORY_DOWNLOADS
                    else Environment.DIRECTORY_PICTURES
                ), "StarField"
            )
            if (!dir.exists()) dir.mkdirs()
            val f = File(dir, name)
            val fos = FileOutputStream(f)
            val cs = CountingStream(fos)
            var ok = false
            try {
                ok = target.write(cs)
                cs.flush()
            } finally {
                fos.close()
            }
            if (!ok) throw java.io.IOException("写出失败")
            MediaScannerConnection.scanFile(
                context, arrayOf(f.absolutePath), arrayOf(mime), null
            )
            return cs.count
        }
    }


    /**
     * v3.0.7-diag3: 保存前归属校验 —— Result 的全部非空产物路径必须
     * 存在, 且 mtime 不早于本次堆栈开始时刻 (留 1s 粒度容差)。返回
     * null 表示通过; 否则返回给用户看的失败原因。
     */
    fun validateResultFiles(res: NativeEngine.Result): String? {
        val argb = res.argbFile
        if (argb.isNullOrEmpty()) {
            return "结果缺少预览产物路径"
        }
        val paths = arrayOf(
            argb, res.lin16R, res.lin16G, res.lin16B,
            res.disp16R, res.disp16G, res.disp16B,
            res.floatR, res.floatG, res.floatB
        )
        for (p in paths) {
            if (p.isNullOrEmpty()) continue
            val f = File(p)
            if (!f.exists()) {
                return "结果文件缺失（${f.name}），可能已被清理"
            }
            if (res.jobStartMs > 0 && f.lastModified() < res.jobStartMs - 1000) {
                return "结果文件 ${f.name}" +
                    " 的修改时间早于本次堆栈开始，疑似上一趟残留"
            }
        }
        return null
    }

    /** 调性成品 JPG: 从 argb 产物文件按带重建全分辨率 Bitmap 压缩后立即回收。 */
    fun writeToneJpg(os: OutputStream, res: NativeEngine.Result): Boolean {
        val full = FrameIo.bitmapFromArgbFile(File(res.argbFile!!), res.w, res.h)
        return try {
            full.compress(Bitmap.CompressFormat.JPEG, 95, os)
        } finally {
            full.recycle()
        }
    }


    /** 按格式写出: 16 位由 Rust 引擎写临时文件后流式拷贝; 8 位从 argb 产物重建。 */
    fun writeByFormat(
        os: OutputStream, fmt: Int, bmp: Bitmap?,
        res: NativeEngine.Result?
    ): Boolean {
        val workDir = File(context.cacheDir, "starfield-v3")
        when (fmt) {
            FMT_PNG -> {
                if (res == null) return false
                val argbPath = res.argbFile ?: return false
                val full = FrameIo.bitmapFromArgbFile(File(argbPath), res.w, res.h)
                return try {
                    full.compress(Bitmap.CompressFormat.PNG, 100, os)
                } finally {
                    full.recycle()
                }
            }
            FMT_TIFF -> {
                if (res == null) return false
                val out = File(workDir, "export.tif")
                if (res.lin16R != null) {
                    NativeEngine.export16(workDir, false, res, out)
                } else if (res.floatR != null) {
                    NativeEngine.exportTiffFloat(workDir, res, out)
                } else {
                    return false
                }
                try { copyFileToStream(out, os) } finally { out.delete() }
                return true
            }
            FMT_FITS -> {
                if (res == null || res.lin16R == null) return false
                val out = File(workDir, "export.fits")
                NativeEngine.exportFits(workDir, res, out)
                try { copyFileToStream(out, os) } finally { out.delete() }
                return true
            }
            FMT_PNG16 -> {
                if (res == null) return false
                if (res.lin16R == null) {
                    // 非线性管线 (或未导出浮点): 与旧版一致降级为 PNG 8 位
                    val argbPath = res.argbFile ?: return false
                    val full = FrameIo.bitmapFromArgbFile(File(argbPath), res.w, res.h)
                    return try {
                        full.compress(Bitmap.CompressFormat.PNG, 100, os)
                    } finally {
                        full.recycle()
                    }
                }
                val out = File(workDir, "export.png")
                NativeEngine.export16(workDir, true, res, out)
                try { copyFileToStream(out, os) } finally { out.delete() }
                return true
            }
            else -> {
                if (res != null && res.argbFile != null) {
                    return writeToneJpg(os, res)
                }
                return bmp!!.compress(Bitmap.CompressFormat.JPEG, 95, os)
            }
        }
    }

    /**
     * 延时 MP4 保存到相册 Movies/StarField (API>=29 MediaStore.Video,
     * IS_PENDING 防半截文件; 旧版写公共 Movies 目录并扫描)。
     * 返回写入字节数; 失败抛异常由调用方明示, 不静默。
     */
    fun saveVideoFile(name: String, source: File): Long {
        if (Build.VERSION.SDK_INT >= 29) {
            val cv = ContentValues()
            cv.put(MediaStore.Video.Media.DISPLAY_NAME, name)
            cv.put(MediaStore.Video.Media.MIME_TYPE, "video/mp4")
            cv.put(MediaStore.Video.Media.IS_PENDING, 1)
            cv.put(
                MediaStore.Video.Media.RELATIVE_PATH,
                Environment.DIRECTORY_MOVIES + "/StarField"
            )
            val uri = context.contentResolver.insert(
                MediaStore.Video.Media.EXTERNAL_CONTENT_URI, cv
            ) ?: throw java.io.IOException("无法创建相册视频文件")
            val os = context.contentResolver.openOutputStream(uri)
            if (os == null) {
                try { context.contentResolver.delete(uri, null, null) } catch (_: Exception) {}
                throw java.io.IOException("无法打开相册视频文件")
            }
            var count = 0L
            try {
                os.use { out ->
                    FileInputStream(source).use { input ->
                        val buf = ByteArray(1 shl 16)
                        while (true) {
                            val n = input.read(buf)
                            if (n < 0) break
                            if (n > 0) { out.write(buf, 0, n); count += n }
                        }
                    }
                }
            } catch (e: Throwable) {
                try { context.contentResolver.delete(uri, null, null) } catch (_: Exception) {}
                throw e
            }
            try {
                val done = ContentValues()
                done.put(MediaStore.Video.Media.IS_PENDING, 0)
                context.contentResolver.update(uri, done, null, null)
            } catch (_: Exception) {}
            return count
        } else {
            val dir = File(
                Environment.getExternalStoragePublicDirectory(
                    Environment.DIRECTORY_MOVIES
                ), "StarField"
            )
            if (!dir.exists()) dir.mkdirs()
            val f = File(dir, name)
            var count = 0L
            FileOutputStream(f).use { out ->
                FileInputStream(source).use { input ->
                    val buf = ByteArray(1 shl 16)
                    while (true) {
                        val n = input.read(buf)
                        if (n < 0) break
                        if (n > 0) { out.write(buf, 0, n); count += n }
                    }
                }
            }
            MediaScannerConnection.scanFile(
                context, arrayOf(f.absolutePath), arrayOf("video/mp4"), null
            )
            return count
        }
    }

    private fun copyFileToStream(f: File, os: OutputStream) {
        FileInputStream(f).use { it.copyTo(os, 1 shl 16) }
    }
}
