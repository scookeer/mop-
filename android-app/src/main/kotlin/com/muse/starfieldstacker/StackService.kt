package com.muse.starfieldstacker

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.IBinder

/** 前台服务仅负责维持任务期间的前台状态和进度通知，计算仍由现有工作线程执行。 */
class StackService : Service() {
    override fun onCreate() {
        super.onCreate()
        if (Build.VERSION.SDK_INT >= 26) {
            val manager = getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
            if (manager?.getNotificationChannel(CHANNEL_ID) == null) {
                val channel = NotificationChannel(
                    CHANNEL_ID,
                    "堆栈进度",
                    NotificationManager.IMPORTANCE_LOW
                ).apply {
                    description = "堆栈任务运行期间的常驻进度通知"
                    setShowBadge(false)
                }
                manager?.createNotificationChannel(channel)
            }
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        startForeground(NOTIF_ID, buildNotification(this))
        // 非粘滞: 进程被系统杀掉后不要重启一个没有任务的“幽灵”前台服务（常驻通知无人清除）。
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        running = false
        if (Build.VERSION.SDK_INT >= 24) {
            stopForeground(STOP_FOREGROUND_REMOVE)
        } else {
            @Suppress("DEPRECATION")
            stopForeground(true)
        }
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    /**
     * Android 15 起 dataSync 前台服务有累计时长上限, 到限后系统回调此处, 必须尽快 stopSelf,
     * 否则会 ANR/崩溃。仅停服务与通知; 引擎任务仍在工作线程, 由界面/任务日志照常收尾。
     * (API 35 方法; 旧系统不会调用, 带 @RequiresApi 以外的 override 在 compileSdk 35 下可编译。)
     */
    override fun onTimeout(startId: Int, fgsType: Int) {
        running = false
        stopSelf(startId)
    }

    companion object {
        const val CHANNEL_ID = "stacking"
        const val NOTIF_ID = 7001

        @Volatile private var lastText = "正在处理…"
        @Volatile private var lastDone = 0
        @Volatile private var lastTotal = 0

        /** 堆栈保活服务是否在运行（进程重启后自动归 false，用于判断是否有任务在跑）。 */
        @Volatile private var running = false

        @JvmStatic
        fun isRunning(): Boolean = running

        /** 保持原 Java 静态调用形式：StackService.start(context)。 */
        @JvmStatic
        fun start(context: Context) {
            lastText = "正在处理…"
            lastDone = 0
            lastTotal = 0
            running = true
            val intent = Intent(context, StackService::class.java)
            if (Build.VERSION.SDK_INT >= 26) context.startForegroundService(intent)
            else context.startService(intent)
        }

        @JvmStatic
        fun stop(context: Context) {
            running = false
            context.stopService(Intent(context, StackService::class.java))
        }

        /** 工作线程进度回调调用，与 UI 进度条使用同一组进度值。 */
        @JvmStatic
        fun updateProgress(context: Context, done: Int, total: Int, text: String?) {
            lastDone = done
            lastTotal = total
            if (text != null) lastText = text
            try {
                val manager = context.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
                manager?.notify(NOTIF_ID, buildNotification(context))
            } catch (_: Throwable) {
            }
        }

        private fun buildNotification(context: Context): Notification {
            val open = Intent(context, MainActivity::class.java).apply {
                flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
            }
            var pendingFlags = PendingIntent.FLAG_UPDATE_CURRENT
            if (Build.VERSION.SDK_INT >= 23) pendingFlags = pendingFlags or PendingIntent.FLAG_IMMUTABLE
            val pendingIntent = PendingIntent.getActivity(context, 0, open, pendingFlags)
            val builder = if (Build.VERSION.SDK_INT >= 26) {
                Notification.Builder(context, CHANNEL_ID)
            } else {
                @Suppress("DEPRECATION")
                Notification.Builder(context)
            }
            builder.setContentTitle("星野堆栈 · 正在堆栈")
                .setContentText(lastText)
                .setSmallIcon(com.muse.starfieldstacker.R.drawable.ic_stat_star)
                .setContentIntent(pendingIntent)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setShowWhen(false)
                .setCategory(Notification.CATEGORY_PROGRESS)
            if (lastTotal > 0) {
                builder.setProgress(lastTotal, lastDone.coerceAtMost(lastTotal), false)
            } else {
                builder.setProgress(0, 0, true)
            }
            return builder.build()
        }
    }
}
