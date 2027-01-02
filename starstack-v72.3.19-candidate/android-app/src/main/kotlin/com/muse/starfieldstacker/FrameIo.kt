package com.muse.starfieldstacker

import android.content.ContentResolver
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Matrix
import android.media.ExifInterface
import android.provider.MediaStore
import android.net.Uri
import android.os.ParcelFileDescriptor
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.nio.file.AtomicMoveNotSupportedException
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/**
 * 写入同目录临时文件，校验长度并同步落盘后再原子替换目标文件。
 * 避免解码/写盘中断留下一个看似完整、实际被截断的 .argb 输入文件。
 */
internal fun writeFileAtomically(target: File, expectedBytes: Long?, writer: (OutputStream) -> Unit) {
    if (expectedBytes != null && expectedBytes < 0L) throw IOException("目标文件长度非法")
    val parent = target.absoluteFile.parentFile
        ?: throw IOException("目标文件没有有效父目录")
    if (!parent.exists() && !parent.mkdirs()) throw IOException("无法创建目标目录：$parent")
    val temp = File(parent, target.name + ".part")
    try {
        FileOutputStream(temp).use { fileOut ->
            val buffered = BufferedOutputStream(fileOut)
            try {
                writer(buffered)
                buffered.flush()
                fileOut.fd.sync()
            } finally {
                buffered.close()
            }
        }
        val actualBytes = if (temp.isFile) temp.length() else -1L
        if (actualBytes <= 0L || (expectedBytes != null && actualBytes != expectedBytes)) {
            throw IOException("临时文件长度校验失败：$actualBytes / ${expectedBytes ?: "非空文件"}")
        }
        try {
            Files.move(temp.toPath(), target.toPath(), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING)
        } catch (_: AtomicMoveNotSupportedException) {
            Files.move(temp.toPath(), target.toPath(), StandardCopyOption.REPLACE_EXISTING)
        }
    } catch (t: Throwable) {
        try { temp.delete() } catch (_: Throwable) { }
        if (t is IOException) throw t
        if (t is Error) throw t
        throw IOException("安全写入文件失败：${target.name}", t)
    }
}

/**
 * V6.2（1~7 全量优化）：帧 IO / 拍摄时间排序 / RAW 并行预算辅助，
 * 从 MainActivity 抽出。堆栈管线（StackViewModel）与页面侧（Java
 * 调用点）共用；全部 @JvmStatic，Java 侧以 FrameIo.xxx(...) 直调。
 */
object FrameIo {

    /** EXIF/拍摄时间；读不到返回 -1（与原 Java 逐分支一致）。 */
    @JvmStatic
    fun captureTimeOf(cr: ContentResolver, uri: Uri): Long {
        try {
            cr.openInputStream(uri)?.use { input ->
                val ex = ExifInterface(input)
                val t = ex.dateTimeOriginal
                if (t > 0) return t
                var s = ex.getAttribute(ExifInterface.TAG_DATETIME_ORIGINAL)
                if (s == null) s = ex.getAttribute(ExifInterface.TAG_DATETIME)
                if (s != null) {
                    try {
                        val d = SimpleDateFormat("yyyy:MM:dd HH:mm:ss", Locale.US)
                                .parse(s.trim())
                        if (d != null) return d.time
                    } catch (ignored: Exception) {
                    }
                }
            }
        } catch (ignored: Exception) {
        }
        try {
            cr.query(uri, arrayOf(MediaStore.Images.Media.DATE_TAKEN), null, null, null)?.use { c ->
                if (c.moveToFirst()) {
                    val col = c.getColumnIndex(MediaStore.Images.Media.DATE_TAKEN)
                    if (col >= 0 && !c.isNull(col)) {
                        val t = c.getLong(col)
                        if (t > 0) return t
                    }
                }
            }
        } catch (ignored: Exception) {
        }
        return -1
    }

    /**
     * 按拍摄时间给选图排序：链式对齐救援靠相邻帧接力，时间序让每帧都
     * 挨着旋转跨度最小的邻居，不因选图乱序被跳过。全部读不到时间时
     * 保持原选择顺序；个别读不到的稳定排到末尾。排序后第一张（最早）
     * 即参考帧/底图。origPosOut（可空）回填：排序后第 i 张在原选择
     * 顺序中的下标。
     */
    @JvmStatic
    fun sortByCaptureTime(cr: ContentResolver, inp: List<Uri>, origPosOut: IntArray?): List<Uri> {
        val m = inp.size
        val times = LongArray(m)
        var any = false
        for (i in 0 until m) {
            times[i] = captureTimeOf(cr, inp[i])
            if (times[i] > 0) any = true
        }
        val order: MutableList<Int> = ArrayList(m)
        for (i in 0 until m) order.add(i)
        if (any) {
            order.sortWith { a, b ->
                val ta = if (times[a] > 0) times[a] else Long.MAX_VALUE
                val tb = if (times[b] > 0) times[b] else Long.MAX_VALUE
                if (ta != tb) ta.compareTo(tb) else a.compareTo(b)
            }
        }
        val out: MutableList<Uri> = ArrayList(m)
        for (i in 0 until m) {
            out.add(inp[order[i]])
            if (origPosOut != null) origPosOut[i] = order[i]
        }
        return out
    }

    /**
     * RAW 解码自适应并行预算。常规尺寸保持 Rust 自动并行（最多 6 个解码 worker）；
     * 只有估算的并行解码工作集超过可用内存安全预算时才降低解码 worker 数，
     * 不降采样、不改变 Bayer 数据，也不限制轻量的后续累积阶段。
     */
    @JvmStatic
    fun applyRawMemoryBudget(context: Context, opt: NativeEngine.Options, width: Int, height: Int) {
        try {
            val am = context.getSystemService(Context.ACTIVITY_SERVICE)
                    as? android.app.ActivityManager
            val mi = android.app.ActivityManager.MemoryInfo()
            if (am == null) {
                CrashLog.mark("RAW 内存预算：无法取得 ActivityManager，沿用引擎自动并行")
                return
            }
            am.getMemoryInfo(mi)
            val workerLimit = rawDecodeWorkerLimit(width, height, mi.availMem, mi.totalMem)
            if (workerLimit > 0) opt.threadsDecode = workerLimit
            CrashLog.mark("RAW 自适应内存预算：尺寸=${width}x${height}，可用=${mi.availMem / (1024L * 1024L)}MiB，解码 worker=${if (opt.threadsDecode > 0) opt.threadsDecode else 6}")
        } catch (t: Throwable) {
            // 内存信息不可用时不强制降并行，回退到 Rust 原有自动策略。
            CrashLog.mark("RAW 内存预算读取失败，沿用引擎自动并行：$t")
        }
    }

    /** 每帧字节复制到缓存（工作线程直调，不依赖 UI 线程）。 */
    @JvmStatic
    @Throws(IOException::class)
    fun copyUriToFile(cr: ContentResolver, uri: Uri, f: File) {
        val input = cr.openInputStream(uri)
                ?: throw IOException("无法读取照片：$uri")
        input.use { ins ->
            writeFileAtomically(f, null) { os ->
                val buf = ByteArray(1 shl 16)
                while (true) {
                    val n = ins.read(buf)
                    if (n < 0) break
                    if (n > 0) os.write(buf, 0, n)
                }
            }
        }
    }

    /** 两遍采样解码（打包副本补入：逻辑与 MainActivity 同名私有函数一致，仅改为显式传入 ContentResolver）。 */
    @JvmStatic
    fun decodeSampled(cr: ContentResolver, uri: Uri, maxDim: Int): Bitmap? {
        if (maxDim <= 0) return null
        val bounds = BitmapFactory.Options()
        bounds.inJustDecodeBounds = true
        // use{}: 解码抛异常（OOM/损坏文件）时也关闭流，避免文件描述符泄漏
        (cr.openInputStream(uri) ?: return null).use { BitmapFactory.decodeStream(it, null, bounds) }
        if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return null
        // 采样档取「解码后长边仍 >= maxDim」的最大 2 的幂, 再精确缩放
        // 到 maxDim。旧口径 (长边/sample > maxDim 才加档) 会把长边
        // 3001~5999 的图砍到一半以下 (4032 -> 2016), 精确缩放无从补回。
        // 新口径解码长边 < 2*maxDim, 瞬时内存有界。
        var sample = 1
        while (maxOf(bounds.outWidth, bounds.outHeight) / (sample * 2) >= maxDim) {
            if (sample > Int.MAX_VALUE / 2) break
            sample *= 2
        }
        val opts = BitmapFactory.Options()
        opts.inSampleSize = sample
        opts.inPreferredConfig = Bitmap.Config.ARGB_8888
        val decoded = (cr.openInputStream(uri) ?: return null).use { BitmapFactory.decodeStream(it, null, opts) }
            ?: return null
        // BitmapFactory 不处理 JPEG/PNG 的方向标记，竖拍照片会躺着
        // (PNG 的 eXIf 方向同样被 BitmapFactory 忽略, ExifInterface 可读;
        // 第二梯队第 7 项竖拍全链审计补齐)。HEIF 等格式系统解码时已摆正，
        // 再转一次会转过头，故只对 JPEG/PNG 处理。
        val upright = if (bounds.outMimeType == "image/jpeg" || bounds.outMimeType == "image/png") applyExifOrientation(cr, uri, decoded) else decoded
        // 幂次采样后补一档精确缩放：长边 3001~5999 的图不再被砍到一半以下，
        // 精确缩到 maxDim（保持宽高比）。
        val long = maxOf(upright.width, upright.height)
        if (long <= maxDim) return upright
        val scale = maxDim.toDouble() / long
        val tw = maxOf(1, Math.round(upright.width * scale).toInt())
        val th = maxOf(1, Math.round(upright.height * scale).toInt())
        val exact = Bitmap.createScaledBitmap(upright, tw, th, true)
        if (exact !== upright) upright.recycle()
        return exact
    }

    /**
     * 只读文件头的显示尺寸 (EXIF 90/270/转置时宽高互换); 读不到
     * 返回 null。大批量空间预检用, 不解码像素。
     */
    @JvmStatic
    fun boundsOf(cr: ContentResolver, uri: Uri): Pair<Int, Int>? {
        return try {
            val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
            (cr.openInputStream(uri) ?: return null).use {
                BitmapFactory.decodeStream(it, null, bounds)
            }
            if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return null
            val ori = exifOrientation(cr, uri)
            if (ori == ExifInterface.ORIENTATION_ROTATE_90 ||
                ori == ExifInterface.ORIENTATION_ROTATE_270 ||
                ori == ExifInterface.ORIENTATION_TRANSPOSE ||
                ori == ExifInterface.ORIENTATION_TRANSVERSE)
                bounds.outHeight to bounds.outWidth
            else bounds.outWidth to bounds.outHeight
        } catch (_: Exception) {
            null
        }
    }

    /** 原 EXIF Orientation (1..8); 读不到返回 0。混合帧组转置旋转判定用。 */
    @JvmStatic
    fun exifOrientation(cr: ContentResolver, uri: Uri): Int {
        return try {
            cr.openInputStream(uri)?.use {
                ExifInterface(it).getAttributeInt(ExifInterface.TAG_ORIENTATION, 0)
            } ?: 0
        } catch (_: Exception) {
            0
        }
    }

    /**
     * 按原生显示尺寸 (EXIF 转正后, 长边封顶 maxDim) 解码写 packed ARGB,
     * 返回实际 (宽, 高)。混合帧组用: 不在壳层缩放/拉伸, 尺寸归一由
     * 引擎在线性域完成。
     */
    @JvmStatic
    @Throws(IOException::class)
    fun decodeToArgbFileNative(cr: ContentResolver, uri: Uri, maxDim: Int, out: File): Pair<Int, Int> {
        val bmp = decodeSampled(cr, uri, maxDim)
            ?: throw IOException("无法解码照片：$uri")
        try {
            writeBitmapArgbFile(out, bmp)
            return bmp.width to bmp.height
        } finally {
            bmp.recycle()
        }
    }

    private fun applyExifOrientation(cr: ContentResolver, uri: Uri, src: Bitmap): Bitmap {
        val orientation = try {
            cr.openInputStream(uri)?.use {
                ExifInterface(it).getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL)
            } ?: ExifInterface.ORIENTATION_NORMAL
        } catch (_: Exception) {
            ExifInterface.ORIENTATION_NORMAL
        }
        val m = Matrix()
        when (orientation) {
            ExifInterface.ORIENTATION_FLIP_HORIZONTAL -> m.setScale(-1f, 1f)
            ExifInterface.ORIENTATION_ROTATE_180 -> m.setRotate(180f)
            ExifInterface.ORIENTATION_FLIP_VERTICAL -> m.setScale(1f, -1f)
            ExifInterface.ORIENTATION_TRANSPOSE -> { m.setRotate(90f); m.postScale(-1f, 1f) }
            ExifInterface.ORIENTATION_ROTATE_90 -> m.setRotate(90f)
            ExifInterface.ORIENTATION_TRANSVERSE -> { m.setRotate(270f); m.postScale(-1f, 1f) }
            ExifInterface.ORIENTATION_ROTATE_270 -> m.setRotate(270f)
            else -> return src
        }
        val out = Bitmap.createBitmap(src, 0, 0, src.width, src.height, m, false)
        if (out !== src) src.recycle()
        return out
    }

    private fun looksLikeDng(cr: ContentResolver, uri: Uri): Boolean {
        if (cr.getType(uri)?.contains("dng", ignoreCase = true) == true) return true
        return try {
            cr.query(uri, arrayOf(android.provider.OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
                it.moveToFirst() && it.getString(0)?.endsWith(".dng", ignoreCase = true) == true
            } == true
        } catch (_: Exception) {
            uri.path?.endsWith(".dng", ignoreCase = true) == true
        }
    }

    /**
     * 给界面看的解码：DNG 走 ImageDecoder（会按方向标记摆正，和引擎成片一致），
     * 其它格式与引擎输入同用 [decodeSampled]。
     */
    @JvmStatic
    fun decodeUpright(cr: ContentResolver, uri: Uri, maxDim: Int): Bitmap? {
        if (android.os.Build.VERSION.SDK_INT >= 28 && maxDim > 0 && looksLikeDng(cr, uri)) {
            try {
                val bmp = android.graphics.ImageDecoder.decodeBitmap(
                    android.graphics.ImageDecoder.createSource(cr, uri)
                ) { decoder, info, _ ->
                    decoder.allocator = android.graphics.ImageDecoder.ALLOCATOR_SOFTWARE
                    // 精确目标尺寸 (与 JPG 精确缩放同口径): 长边恰为
                    // maxDim。旧 setTargetSampleSize 幂次采样会把
                    // 6048 长边在 maxDim=4096 时砍到 3024。
                    val long = maxOf(info.size.width, info.size.height)
                    if (long > maxDim) {
                        val scale = maxDim.toDouble() / long
                        decoder.setTargetSize(
                            maxOf(1, Math.round(info.size.width * scale).toInt()),
                            maxOf(1, Math.round(info.size.height * scale).toInt())
                        )
                    }
                }
                if (bmp.config == Bitmap.Config.ARGB_8888) return bmp
                val copy = bmp.copy(Bitmap.Config.ARGB_8888, false)
                bmp.recycle()
                return copy
            } catch (_: Exception) {
                // 回退到 BitmapFactory
            }
        }
        return decodeSampled(cr, uri, maxDim)
    }

    /** 解码并按行写出 packed ARGB，避免同时持有整图 Bitmap 与整图 IntArray。 */
    @JvmStatic
    @Throws(IOException::class)
    fun decodeToArgbFile(cr: ContentResolver, uri: Uri, w: Int, h: Int, out: File) {
        if (w <= 0 || h <= 0) throw IOException("目标图像尺寸非法：${w}x${h}")
        val expectedBytes = try { Math.multiplyExact(Math.multiplyExact(w.toLong(), h.toLong()), 4L) }
            catch (_: ArithmeticException) { throw IOException("目标图像尺寸溢出") }
        var decoded = decodeSampled(cr, uri, maxOf(w, h))
                ?: throw IOException("无法解码照片：$uri")
        // 宽高比不一致（裁切过、竖横混选、方向标记丢失）时明确报错，
        // 不能静默非等比拉伸把星点拉成椭圆。
        var srcAspect = decoded.width.toDouble() / decoded.height
        val dstAspect = w.toDouble() / h
        // 竖/横混选: 宽高比与目标互为转置时先顺时针旋转 90° 再缩放
        // (方向符号无法由尺寸判定, 转错的帧会被引擎对齐门控跳过)。
        if (Math.abs(srcAspect - dstAspect) / dstAspect > 0.01 &&
            Math.abs(1.0 / srcAspect - dstAspect) / dstAspect <= 0.01) {
            val m = Matrix()
            m.setRotate(90f)
            val rotated = Bitmap.createBitmap(decoded, 0, 0, decoded.width, decoded.height, m, false)
            if (rotated !== decoded) decoded.recycle()
            decoded = rotated
            srcAspect = decoded.width.toDouble() / decoded.height
        }
        if (Math.abs(srcAspect - dstAspect) / dstAspect > 0.01) {
            val dw = decoded.width; val dh = decoded.height
            decoded.recycle()
            throw IOException("照片尺寸比例不一致（${dw}x${dh} 与目标 ${w}x${h}）：请确认所有照片方向与裁切一致后重试")
        }
        var scaled: Bitmap? = null
        try {
            val bitmap = if (decoded.width != w || decoded.height != h) {
                scaled = Bitmap.createScaledBitmap(decoded, w, h, true)
                scaled!!
            } else decoded
            val row = IntArray(w)
            val bytes = ByteArray(Math.multiplyExact(w, 4))
            writeFileAtomically(out, expectedBytes) { os ->
                var y = 0
                while (y < h) {
                    bitmap.getPixels(row, 0, w, 0, y, w, 1)
                    var o = 0
                    for (pixel in row) {
                        bytes[o++] = pixel.toByte()
                        bytes[o++] = (pixel shr 8).toByte()
                        bytes[o++] = (pixel shr 16).toByte()
                        bytes[o++] = (pixel shr 24).toByte()
                    }
                    os.write(bytes)
                    y++
                }
            }
        } catch (e: ArithmeticException) {
            throw IOException("ARGB 行缓冲区尺寸溢出", e)
        } finally {
            if (scaled != null && scaled !== decoded) scaled?.recycle()
            decoded.recycle()
        }
    }

    /** Bitmap 按行写出 packed ARGB；调用方负责回收 Bitmap。 */
    @JvmStatic
    @Throws(IOException::class)
    fun writeBitmapArgbFile(out: File, bitmap: Bitmap) {
        val w = bitmap.width
        val h = bitmap.height
        if (w <= 0 || h <= 0) throw IOException("Bitmap 尺寸非法：${w}x${h}")
        val expectedBytes = try { Math.multiplyExact(Math.multiplyExact(w.toLong(), h.toLong()), 4L) }
            catch (_: ArithmeticException) { throw IOException("Bitmap 尺寸溢出") }
        val row = IntArray(w)
        val bytes = try { ByteArray(Math.multiplyExact(w, 4)) }
            catch (_: ArithmeticException) { throw IOException("Bitmap 行缓冲区尺寸溢出") }
        writeFileAtomically(out, expectedBytes) { os ->
            for (y in 0 until h) {
                bitmap.getPixels(row, 0, w, 0, y, w, 1)
                var o = 0
                for (pixel in row) {
                    bytes[o++] = pixel.toByte()
                    bytes[o++] = (pixel shr 8).toByte()
                    bytes[o++] = (pixel shr 16).toByte()
                    bytes[o++] = (pixel shr 24).toByte()
                }
                os.write(bytes)
            }
        }
    }

    /** packed ARGB 数组写为 i32 小端文件（兼容旧调用点）。 */
    @JvmStatic
    @Throws(IOException::class)
    fun decodeToArgb(cr: ContentResolver, uri: Uri, w: Int, h: Int): IntArray {
        if (w <= 0 || h <= 0) throw IOException("目标图像尺寸非法：${w}x${h}")
        val count = try { Math.multiplyExact(w, h) }
            catch (_: ArithmeticException) { throw IOException("目标图像像素数量溢出") }
        var bmp = decodeSampled(cr, uri, maxOf(w, h))
                ?: throw IOException("无法解码照片：$uri")
        try {
            if (bmp.width != w || bmp.height != h) {
                val scaled = Bitmap.createScaledBitmap(bmp, w, h, true)
                bmp.recycle()
                bmp = scaled
            }
            return IntArray(count).also { bmp.getPixels(it, 0, w, 0, 0, w, h) }
        } finally {
            if (!bmp.isRecycled) bmp.recycle()
        }
    }

    /** packed ARGB 数组写为 i32 小端文件（Rust 帧源直接读取）。 */
    @JvmStatic
    @Throws(IOException::class)
    fun writeArgbFile(f: File, px: IntArray) {
        val expectedBytes = try { Math.multiplyExact(px.size.toLong(), 4L) }
            catch (_: ArithmeticException) { throw IOException("ARGB 像素数量溢出") }
        writeFileAtomically(f, expectedBytes) { os ->
            val buf = ByteArray(1 shl 15)
            var o = 0
            for (p in px) {
                buf[o++] = p.toByte()
                buf[o++] = (p shr 8).toByte()
                buf[o++] = (p shr 16).toByte()
                buf[o++] = (p shr 24).toByte()
                if (o == buf.size) {
                    os.write(buf)
                    o = 0
                }
            }
            if (o > 0) os.write(buf, 0, o)
        }
    }

    @Throws(IOException::class)
    private fun readFully(input: InputStream, buf: ByteArray, len: Int) {
        var off = 0
        while (off < len) {
            val n = input.read(buf, off, len - off)
            if (n < 0) throw IOException("文件意外结束")
            off += n
        }
    }

    /** 从 argb 产物文件按带重建全分辨率 Bitmap（调用方用完回收）。 */
    @JvmStatic
    @Throws(IOException::class)
    fun bitmapFromArgbFile(f: File, w: Int, h: Int): Bitmap {
        val bmp = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
        val bandSize = 256
        val band = IntArray(bandSize * w)
        val bytes = ByteArray(bandSize * w * 4)
        BufferedInputStream(FileInputStream(f)).use { input ->
            var y0 = 0
            while (y0 < h) {
                val rows = minOf(bandSize, h - y0)
                readFully(input, bytes, rows * w * 4)
                for (j in 0 until rows * w) {
                    val o = j * 4
                    band[j] = (bytes[o].toInt() and 0xFF) or
                            ((bytes[o + 1].toInt() and 0xFF) shl 8) or
                            ((bytes[o + 2].toInt() and 0xFF) shl 16) or
                            ((bytes[o + 3].toInt() and 0xFF) shl 24)
                }
                bmp.setPixels(band, 0, w, 0, y0, w, rows)
                y0 += bandSize
            }
        }
        return bmp
    }

    /**
     * 让 Rust 直接读取原图而不先整份复制到缓存（RAW 66 张×25–50MB 可省 1.6–3.3GB
     * 磁盘与启动时间）。做法: 打开只读 fd, 经 /proc/self/fd/N 重新打开 (每个线程得到
     * 独立文件偏移)。必须是可寻址的普通文件 (statSize > 0) 且当场读/寻址自检通过,
     * 否则回退为复制到 [fallback]。成功时 fd 放入 [keep], 调用方须在整个任务结束后关闭。
     */
    @JvmStatic
    @Throws(IOException::class)
    fun openFrameForNative(
        cr: ContentResolver, uri: Uri, fallback: File, keep: MutableList<ParcelFileDescriptor>
    ): File {
        try {
            val pfd = cr.openFileDescriptor(uri, "r")
            if (pfd != null) {
                var ok = false
                val path = "/proc/self/fd/" + pfd.fd
                try {
                    if (pfd.statSize > 0) {
                        java.io.RandomAccessFile(path, "r").use { raf ->
                            raf.seek(0)
                            ok = raf.read() >= 0
                        }
                    }
                } catch (_: Throwable) {
                    ok = false
                }
                if (ok) {
                    keep.add(pfd)
                    return File(path)
                }
                try {
                    pfd.close()
                } catch (_: Throwable) {
                }
            }
        } catch (_: Throwable) {
            // 回退复制
        }
        copyUriToFile(cr, uri, fallback)
        return fallback
    }

    /**
     * 从 argb 产物文件直接生成 <= maxW 宽的预览。
     * 缩小比 >= 2 时按行带做整数倍盒式平均，不再先建全分辨率 ARGB_8888
     * Bitmap（24MP≈96MB、50MP≈200MB 的瞬时峰值，是大图 OOM 的主因之一），
     * 且盒式平均在大缩小比下不像 createScaledBitmap 的双线性那样混叠丢星。
     * 缩小比 < 2（宽 < 2*maxW）沿用原路径，行为不变。
     */
    @JvmStatic
    @Throws(IOException::class)
    fun previewFromArgbFile(f: File, w: Int, h: Int, maxW: Int): Bitmap {
        if (w < 2 * maxW) {
            val full = bitmapFromArgbFile(f, w, h)
            val out = scaleDownTo(full, maxW)
            if (out !== full) full.recycle()
            return out
        }
        val k = (w + maxW - 1) / maxW // 整数缩小因子 (>= 2)
        val ow = w / k
        val oh = h / k
        if (ow <= 0 || oh <= 0) {
            val full = bitmapFromArgbFile(f, w, h)
            val out = scaleDownTo(full, maxW)
            if (out !== full) full.recycle()
            return out
        }
        val bmp = Bitmap.createBitmap(ow, oh, Bitmap.Config.ARGB_8888)
        val outRowsPerBand = 32
        val bytes = ByteArray(outRowsPerBand * k * w * 4)
        val outBand = IntArray(outRowsPerBand * ow)
        val area = k * k
        BufferedInputStream(FileInputStream(f), 1 shl 16).use { input ->
            var oy0 = 0
            while (oy0 < oh) {
                val outRows = minOf(outRowsPerBand, oh - oy0)
                readFully(input, bytes, outRows * k * w * 4)
                for (oy in 0 until outRows) {
                    for (ox in 0 until ow) {
                        var sa = 0
                        var sr = 0
                        var sg = 0
                        var sb = 0
                        for (dy in 0 until k) {
                            var o = (((oy * k + dy) * w) + ox * k) * 4
                            for (dx in 0 until k) {
                                // 小端 packed ARGB: 字节序 B,G,R,A
                                sb += bytes[o].toInt() and 0xFF
                                sg += bytes[o + 1].toInt() and 0xFF
                                sr += bytes[o + 2].toInt() and 0xFF
                                sa += bytes[o + 3].toInt() and 0xFF
                                o += 4
                            }
                        }
                        outBand[oy * ow + ox] = ((sa / area) shl 24) or ((sr / area) shl 16) or
                                ((sg / area) shl 8) or (sb / area)
                    }
                }
                bmp.setPixels(outBand, 0, ow, 0, oy0, ow, outRows)
                oy0 += outRows
            }
        }
        return bmp
    }

    /**
     * 冷启动清理：上次被系统杀掉（低内存 LMK 在重型堆栈中很常见）或崩溃时，
     * Rust 的 Drop 不会执行，遗留的 starfield_band_*.tmp（约 64 字节/像素，
     * 24MP 可达 1.5GB）、帧副本与旧产物会一直占用缓存。仅在确认没有任务
     * 在跑时调用。同时清理 24 小时前的分享打包目录。
     */
    /**
     * 只清 starfield-v3 工作文件 (band/frame/calib/result/sfbayer/
     * export/job)。冷启动 purge 与存储上限分支共用同一口径:
     * 上限分支不清这类文件时, 连跑增长主因若在此, 触顶不收敛。
     * 仅在确认没有任务在跑时调用 (终态/冷启动)。
     */
    @JvmStatic
    fun purgeV3WorkFiles(cacheDir: File, cutoffMs: Long = Long.MAX_VALUE,
                         keepResultPrefix: String? = null): Long {
        var freed = 0L
        try {
            val fs = File(cacheDir, "starfield-v3").listFiles()
            if (fs != null) {
                for (f in fs) {
                    if (!f.isFile) continue
                    if (f.lastModified() > cutoffMs) continue // 竞态中的新任务文件
                    val nm = f.name
                    // 当前趟 result 组 (argb/lin16/...) 取图/保存前
                    // 不得被触顶清理删 (批6核查新反例)
                    if (keepResultPrefix != null && nm.startsWith(keepResultPrefix)) continue
                    val stale = (nm.startsWith("starfield_band_") && nm.endsWith(".tmp")) ||
                            ((nm.startsWith("frame") || nm.startsWith("calib_")) &&
                                (nm.endsWith(".src") || nm.endsWith(".argb") || nm.endsWith(".src.part") || nm.endsWith(".argb.part"))) ||
                            nm.startsWith("result") ||
                            (nm.startsWith("sfbayer_") && (nm.endsWith(".u16") || nm.endsWith(".part"))) ||
                            (nm.startsWith("export.") && (nm.endsWith(".tif") || nm.endsWith(".fits") || nm.endsWith(".png"))) ||
                            (nm.startsWith("job") && (nm.endsWith(".spec") || nm.endsWith(".result"))) ||
                            // AI 流式中间文件 (ai_starless/ai_denoised.argb):
                            // 不入模式时触顶 freed=0、帽永不收敛 (批5反例)
                            (nm.startsWith("ai_") && nm.endsWith(".argb")) ||
                            // 单名 preview/mask 中间文件 (同名覆盖有界,
                            // 但计入用量不清理同样致触顶不收敛)
                            nm in setOf(
                                "base-preview.src", "base-preview.argb",
                                "tiff-preview.src", "tiff-preview.argb",
                                "mask-gray.f32", "mask-model.bin",
                                "mask-semantic.f32", "mask-base.argb",
                                "mask-preview.f32"
                            )
                    if (stale) {
                        val len = f.length()
                        if (f.delete()) freed += len
                    }
                }
            }
        } catch (_: Throwable) {
            // 清理失败不影响使用
        }
        return freed
    }

    @JvmStatic
    fun purgeStaleWork(cacheDir: File, cutoffMs: Long = Long.MAX_VALUE): Long {
        var freed = 0L
        try {
            freed += purgeV3WorkFiles(cacheDir, cutoffMs)
            File(cacheDir, "selfcheck").listFiles()?.forEach { z ->
                if (z.isFile && z.name.startsWith("share_") && z.name.endsWith(".zip") &&
                    z.lastModified() < System.currentTimeMillis() - 24L * 60 * 60 * 1000) {
                    val len = z.length()
                    if (z.delete()) freed += len
                }
            }
            val shares = File(cacheDir, "share").listFiles()
            if (shares != null) {
                val cutoff = System.currentTimeMillis() - 24L * 60 * 60 * 1000
                for (d in shares) {
                    if (d.isDirectory && d.lastModified() < cutoff) {
                        for (x in d.walkBottomUp()) {
                            val len = if (x.isFile) x.length() else 0L
                            if (x.delete()) freed += len
                        }
                    }
                }
            }
        } catch (_: Throwable) {
            // 清理失败不影响使用
        }
        return freed
    }

    /** 等比缩到 maxW 宽（已达标则原样返回）。 */
    @JvmStatic
    fun scaleDownTo(bmp: Bitmap, maxW: Int): Bitmap {
        if (bmp.width <= maxW) return bmp
        val s = maxW.toFloat() / bmp.width
        val nh = maxOf(1, Math.round(bmp.height * s))
        return Bitmap.createScaledBitmap(bmp, maxW, nh, true)
    }
}
