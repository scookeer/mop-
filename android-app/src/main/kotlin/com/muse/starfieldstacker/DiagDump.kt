package com.muse.starfieldstacker

import android.content.ContentValues
import android.content.Context
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.InputStream
import java.io.OutputStream
import java.nio.charset.StandardCharsets
import java.nio.file.Files
import java.security.MessageDigest
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/**
 * 诊断落盘：每次 stack 任务结束后，把 spec、输入帧清单与引擎 result 合并成文本。
 * 主通道为应用缓存，Pictures/StarField/diag 仅作为尽力而为的副本。
 */
object DiagDump {
    @Volatile private var appCtx: Context? = null
    @Volatile private var lastText: String? = null

    @JvmStatic
    fun init(ctx: Context?) {
        if (ctx != null) appCtx = ctx.applicationContext
    }

    /** 当前构建的版本头两行；engineCrateVersion 为引擎自报实际值（可空）。 */
    @JvmStatic
    fun currentVersionLines(engineCrateVersion: String?): String =
        VersionHeader.versionLines(
            BuildConfig.VERSION_NAME,
            BuildConfig.VERSION_CODE,
            engineCrateVersion,
            BuildConfig.ENGINE_CRATE_VERSION
        )

    /** 给引擎 summary 前置版本头（应用版本/versionCode/crate），供对账。 */
    @JvmStatic
    fun withVersionHeader(summary: String, engineCrateVersion: String?): String =
        VersionHeader.withVersionHeader(
            summary,
            BuildConfig.VERSION_NAME,
            BuildConfig.VERSION_CODE,
            engineCrateVersion,
            BuildConfig.ENGINE_CRATE_VERSION
        )

    @JvmStatic fun lastDiagText(): String? = lastText
    @JvmStatic fun clearLastDiag() { lastText = null }

    @JvmStatic
    fun diagCacheFile(): File? {
        val context = appCtx ?: return null
        return File(File(context.cacheDir, "diag"), "last-diag.txt")
    }

    @JvmStatic
    fun appendNote(note: String?) {
        try {
            val line = "\n[备注 ${SimpleDateFormat("HH:mm:ss", Locale.US).format(Date())}] $note\n"
            lastText?.let { lastText = it + line }
            val file = diagCacheFile()
            if (file != null && file.exists()) {
                FileOutputStream(file, true).use { it.write(line.toByteArray(StandardCharsets.UTF_8)) }
            }
            CrashLog.append("DIAG 备注: $note")
        } catch (_: Throwable) {
        }
    }

    @JvmStatic
    fun appendBlock(block: String?) {
        try {
            if (block.isNullOrEmpty()) return
            val addition = "\n===== 应用自检 =====\n$block\n"
            lastText?.let { lastText = it + addition }
            val file = diagCacheFile()
            if (file != null && file.exists()) {
                FileOutputStream(file, true).use { it.write(addition.toByteArray(StandardCharsets.UTF_8)) }
            }
        } catch (_: Throwable) {
        }
    }

    /** AI 回退修正追加: 同步 lastText 与 cache diag 文件
     * (分享/弹窗读此二处; Pictures 副本为首趟口径不回写)。 */
    @JvmStatic
    fun appendCorrection(block: String?) {
        try {
            if (block.isNullOrEmpty()) return
            val addition = "\n===== AI回退修正 (supersedes 首趟清单) =====\n$block\n"
            lastText?.let { lastText = it + addition }
            val file = diagCacheFile()
            if (file != null && file.exists()) {
                FileOutputStream(file, true).use { it.write(addition.toByteArray(StandardCharsets.UTF_8)) }
            }
        } catch (_: Throwable) {
        }
    }

    /** 终态清理后追加真实残留行 (与 precleanup 快照对照审计)。 */
    @JvmStatic
    fun appendStorageFinal() {
        try {
            val ctx = appCtx ?: return
            val usage = StorageGovernance.usage(ctx.cacheDir, ctx.filesDir)
            val line = "\nstorage_usage_final: " +
                usage.joinToString(";") { "${it.name}=${it.bytes}B/${it.files}" } +
                ";checkpoint_dirs=" + StorageGovernance.checkpointDirs(ctx.filesDir).size +
                ";total=" + usage.sumOf { it.bytes } + "B\n"
            lastText?.let { lastText = it + line }
            val file = diagCacheFile()
            if (file != null && file.exists()) {
                FileOutputStream(file, true).use { it.write(line.toByteArray(StandardCharsets.UTF_8)) }
            }
        } catch (_: Throwable) {
        }
    }

    @JvmStatic
    fun readLastDiagFromDisk(): String? {
        return try {
            val file = diagCacheFile()
            if (file == null || !file.exists()) null
            else String(Files.readAllBytes(file.toPath()), StandardCharsets.UTF_8)
        } catch (_: Throwable) {
            null
        }
    }

    /** errorInfo 为 null 表示成功；resultText 为 null 表示没有 result 文件。 */
    @JvmStatic
    fun writeStackDiag(
        specBody: String?,
        frames: List<NativeEngine.FrameRef>?,
        displayNames: Array<String>?,
        resultText: String?,
        errorInfo: String?,
        failureBlock: String? = null
    ) {
        try {
            val builder = StringBuilder()
            builder.append("星野堆栈诊断记录（诊断格式 ").append(VersionHeader.DIAG_FORMAT)
                .append("，非应用版本）\n")
            builder.append(currentVersionLines(VersionHeader.parseEngineCrateVersion(resultText)))
                .append('\n')
            builder.append("时间: ").append(SimpleDateFormat("yyyy-MM-dd HH:mm:ss", Locale.US).format(Date())).append('\n')
            builder.append("状态: ").append(if (errorInfo == null) "成功" else "失败: $errorInfo").append("\n\n")

            builder.append("===== =====\n")
            builder.append(specBody ?: "(无)\n")
            if (specBody == null || !specBody.endsWith("\n")) builder.append('\n')

            builder.append("\n===== =====\n")
            val count = frames?.size ?: 0
            builder.append("共 ").append(count).append(" 帧 (序号\tkind\tdisplayName\t路径\t字节数\tMD5)\n")
            for (index in 0 until count) {
                val frame = frames!![index]
                val name = displayNames?.getOrNull(index) ?: "(无)"
                val file = frame.file
                var bytes = -1L
                var md5 = "(读取失败)"
                try {
                    if (file != null && file.exists()) {
                        bytes = file.length()
                        md5 = md5Hex(file)
                    }
                } catch (_: Throwable) {
                }
                builder.append(index).append('\t')
                    .append(frame.kind).append('\t')
                    .append(name).append('\t')
                    .append(file?.absolutePath ?: "(null)").append('\t')
                    .append(bytes).append('\t')
                    .append(md5).append('\n')
            }

            builder.append("\n===== =====\n")
            if (resultText == null) {
                builder.append("(无 result 文件)\n")
            } else {
                builder.append(resultText)
                if (!resultText.endsWith("\n")) builder.append('\n')
            }

            // 失败明示恒写 (成功路径不写, diag 逐字节不变):
            // rc/阶段/result 状态/最后进度/stderr 尾部, result
            // 缺失时也不靠猜。
            if (errorInfo != null) {
                builder.append("\n===== 引擎失败明示 =====\n")
                builder.append(
                    failureBlock
                        ?: EngineFailureDiag.format(null, "unknown", "unknown", null, null, false)
                )
            }

            // storage 用量行: 本快照在 NativeEngine.stack() 返回时组装,
            // 早于终态清理 (finishSuccess 才删本趟 checkpoint), 故是
            // 清理前口径; 本趟 checkpoint 在此必然存在 (5 个平面文件
            // 不是 5 个 checkpoint)。终态残留看 storage_usage_final 行。
            try {
                val ctx = appCtx
                if (ctx != null) {
                    val usage = StorageGovernance.usage(ctx.cacheDir, ctx.filesDir)
                    builder.append("\nstorage_usage_precleanup: ")
                        .append(usage.joinToString(";") { "${it.name}=${it.bytes}B/${it.files}" })
                        .append(";checkpoint_dirs=")
                        .append(StorageGovernance.checkpointDirs(ctx.filesDir).size)
                        .append(";total=").append(usage.sumOf { it.bytes }).append("B\n")
                }
            } catch (_: Throwable) { }
            val completeText = builder.toString()
            lastText = completeText
            val content = completeText.toByteArray(StandardCharsets.UTF_8)
            val cacheOk = writeToCache(content)
            val filename = "diag_${SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US).format(Date())}.txt"
            val picturesOk = writeToPictures(filename, content)
            CrashLog.append("DIAG 诊断记录: 缓存=${if (cacheOk) "已写" else "失败"} 相册=${if (picturesOk) "已写 $filename" else "失败"}")
        } catch (error: Throwable) {
            try {
                CrashLog.append("DIAG 组装失败: $error")
            } catch (_: Throwable) {
            }
        }
    }

    private fun writeToCache(bytes: ByteArray): Boolean {
        return try {
            val file = diagCacheFile() ?: return false
            val directory = file.parentFile
            if (directory != null && !directory.exists() && !directory.mkdirs()) return false
            FileOutputStream(file).use { it.write(bytes) }
            true
        } catch (_: Throwable) {
            false
        }
    }

    @Throws(Exception::class)
    private fun md5Hex(file: File): String {
        val digest = MessageDigest.getInstance("MD5")
        val buffer = ByteArray(1 shl 16)
        FileInputStream(file).use { input ->
            while (true) {
                val count = input.read(buffer)
                if (count <= 0) break
                digest.update(buffer, 0, count)
            }
        }
        return buildString {
            digest.digest().forEach { byte ->
                append(Character.forDigit((byte.toInt() shr 4) and 0xF, 16))
                append(Character.forDigit(byte.toInt() and 0xF, 16))
            }
        }
    }

    private fun writeToPictures(name: String, bytes: ByteArray): Boolean {
        val context = appCtx ?: return false
        return try {
            if (Build.VERSION.SDK_INT >= 29) {
                val values = ContentValues().apply {
                    put(MediaStore.Files.FileColumns.DISPLAY_NAME, name)
                    put(MediaStore.Files.FileColumns.MIME_TYPE, "text/plain")
                    put(MediaStore.Files.FileColumns.RELATIVE_PATH, "${Environment.DIRECTORY_PICTURES}/StarField/diag")
                }
                val uri: Uri = context.contentResolver.insert(MediaStore.Files.getContentUri("external"), values)
                    ?: return false
                val output = context.contentResolver.openOutputStream(uri, "w") ?: return false
                output.use { it.write(bytes) }
                true
            } else {
                val directory = File(
                    Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_PICTURES),
                    "StarField/diag"
                )
                if (!directory.exists() && !directory.mkdirs()) return false
                Files.write(File(directory, name).toPath(), bytes)
                true
            }
        } catch (_: Throwable) {
            false
        }
    }
}
