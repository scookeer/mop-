package com.muse.starfieldstacker

import android.content.ContentValues
import android.content.Context
import android.content.SharedPreferences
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
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/**
 * v3.0.3 诊断日志：崩溃与运行里程碑记录。
 * 主份写应用缓存；另尽力镜像一份到 Pictures/StarField/crash-log.txt。
 * 保持 Java 调用入口，供尚未迁移的 MainActivity、SelfCheck 使用。
 */
object CrashLog {
    @Volatile private var appCtx: Context? = null
    @Volatile private var prevHandler: Thread.UncaughtExceptionHandler? = null
    private val lock = Any()
    private const val PREFS = "crashlog"
    private const val KEY_URI = "mirror_uri"

    @JvmStatic
    fun init(ctx: Context?) {
        if (ctx != null) appCtx = ctx.applicationContext
    }

    /** 全局未捕获异常处理器：记日志后交给原来的处理器。 */
    @JvmStatic
    fun installHandler() {
        if (prevHandler != null) return
        val previous = Thread.getDefaultUncaughtExceptionHandler()
        prevHandler = previous
        Thread.setDefaultUncaughtExceptionHandler { thread, error ->
            try {
                val sb = StringBuilder()
                sb.append("CRASH 线程=").append(thread.name).append(": ").append(error).append('\n')
                error.stackTrace.forEach { element -> sb.append("    at ").append(element).append('\n') }
                append("CRASH $sb")
            } catch (_: Throwable) {
            }
            previous?.uncaughtException(thread, error)
        }
    }

    private fun stamp(): String = SimpleDateFormat("MM-dd HH:mm:ss", Locale.US).format(Date())

    @JvmStatic
    fun primaryFile(): File? {
        val context = appCtx ?: return null
        val dir = File(context.cacheDir, "diag")
        if (!dir.exists()) dir.mkdirs()
        return File(dir, "crash-log.txt")
    }

    /** 追加一行，任何失败都静默吞掉，避免诊断代码影响主流程。 */
    @JvmStatic
    fun append(line: String?) {
        synchronized(lock) {
            val text = "[${stamp()}] ${line ?: "null"}\n"
            try {
                val file = primaryFile()
                if (file != null) {
                    FileOutputStream(file, true).use { it.write(text.toByteArray(StandardCharsets.UTF_8)) }
                }
            } catch (_: Throwable) {
            }
            mirrorAppend(text)
        }
    }

    @JvmStatic fun mark(msg: String?) = append("MARK $msg")
    @JvmStatic fun sessionStart(version: String?) = append("===== 会话开始 v$version =====")
    @JvmStatic fun sessionEnd() = append("===== 会话正常结束 =====")

    /**
     * 诊断弹窗展示确认标记: 判定上次未正常结束并决定展示后、
     * 写本次「会话开始」之前调用。确认行落在上次会话开始之后,
     * 下次冷启动同一旧会话不再重复弹窗; 本次会话若再被杀,
     * 确认行在本次开始之前, 仍会为本次会话弹窗一次。
     */
    @JvmStatic fun acknowledgeIncompleteShown() =
        append("===== 未正常结束日志已展示确认 =====")

    /** 上次会话是否未正常结束，且开始后确实留下过里程碑。 */
    @JvmStatic
    fun lastSessionIncomplete(): Boolean = incompleteFromLines(readAll())

    /** 纯逻辑判定 (可单测): 最后一会话无正常结束、有里程碑、
     *  且未写过展示确认, 才算需要弹窗。 */
    @JvmStatic
    fun incompleteFromLines(lines: List<String>): Boolean {
        var lastStart = -1
        var lastEnd = -1
        var lastAck = -1
        var marksAfterStart = 0
        lines.forEachIndexed { index, line ->
            when {
                line.contains("会话开始") -> {
                    lastStart = index
                    marksAfterStart = 0
                }
                line.contains("会话正常结束") -> lastEnd = index
                line.contains("未正常结束日志已展示确认") -> lastAck = index
                lastStart >= 0 && line.contains("MARK ") -> marksAfterStart++
            }
        }
        return lastStart >= 0 && lastEnd < lastStart &&
            lastAck < lastStart && marksAfterStart > 0
    }

    @JvmStatic
    fun readAll(): List<String> {
        val output = ArrayList<String>()
        try {
            val file = primaryFile()
            if (file != null && file.exists()) {
                val bytes = ByteArray(file.length().coerceAtMost(Int.MAX_VALUE.toLong()).toInt())
                FileInputStream(file).use { input ->
                    var offset = 0
                    while (offset < bytes.size) {
                        val count = input.read(bytes, offset, bytes.size - offset)
                        if (count < 0) break
                        offset += count
                    }
                }
                String(bytes, StandardCharsets.UTF_8).split('\n').forEach(output::add)
            }
        } catch (_: Throwable) {
        }
        return output
    }

    @JvmStatic
    fun tailLines(n: Int): String {
        val lines = readAll()
        val from = (lines.size - n).coerceAtLeast(0)
        return buildString {
            for (index in from until lines.size) append(lines[index]).append('\n')
        }
    }

    private fun mirrorAppend(text: String) {
        val context = appCtx ?: return
        try {
            val uri = mirrorUri() ?: return
            context.contentResolver.openOutputStream(uri, "wa")?.use {
                it.write(text.toByteArray(StandardCharsets.UTF_8))
            }
        } catch (_: Throwable) {
            try {
                context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
                    .edit().remove(KEY_URI).apply()
            } catch (_: Throwable) {
            }
        }
    }

    private fun mirrorUri(): Uri? {
        val context = appCtx ?: return null
        return try {
            val preferences: SharedPreferences = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            val saved = preferences.getString(KEY_URI, null)
            if (saved != null) return Uri.parse(saved)

            val uri = if (Build.VERSION.SDK_INT >= 29) {
                val values = ContentValues().apply {
                    put(MediaStore.Files.FileColumns.DISPLAY_NAME, "crash-log.txt")
                    put(MediaStore.Files.FileColumns.MIME_TYPE, "text/plain")
                    put(MediaStore.Files.FileColumns.RELATIVE_PATH, "${Environment.DIRECTORY_PICTURES}/StarField")
                }
                context.contentResolver.insert(MediaStore.Files.getContentUri("external"), values)
            } else {
                val directory = File(
                    Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_PICTURES),
                    "StarField"
                )
                if (!directory.exists()) directory.mkdirs()
                Uri.fromFile(File(directory, "crash-log.txt"))
            }
            if (uri != null) preferences.edit().putString(KEY_URI, uri.toString()).apply()
            uri
        } catch (_: Throwable) {
            null
        }
    }
}
