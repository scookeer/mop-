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

/**
 * 前台服务仅负责维持任务期间的前台状态和进度通知，计算仍由现有工作线程执行。
 * 堆栈/全景拼接/延时合成共用本服务 (三任务在 MainActivity 互斥, 不会同时占用);
 * 通知标题由启动方传入, 缺省为堆栈口径。
 */
class StackService : Service() {
    override fun onCreate() {
        super.onCreate()
        if (Build.VERSION.SDK_INT >= 26) {
            val manager = getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
            // 同 ID 重复 create 只更新名称/描述 (老安装的「堆栈进度」随之改名),
            // 不覆盖用户改过的重要性和开关。
            val channel = NotificationChannel(
                CHANNEL_ID,
                "任务进度",
                NotificationManager.IMPORTANCE_LOW
            ).apply {
                description = "堆栈/全景拼接/延时合成任务运行期间的常驻进度通知"
                setShowBadge(false)
            }
            manager?.createNotificationChannel(channel)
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

        @Volatile private var lastTitle = "星野堆栈 · 正在堆栈"
        @Volatile private var lastText = "正在处理…"
        @Volatile private var lastDone = 0
        @Volatile private var lastTotal = 0

        /** 保活服务是否在运行（进程重启后自动归 false，用于判断是否有任务在跑）。 */
        @Volatile private var running = false

        @JvmStatic
        fun isRunning(): Boolean = running

        /**
         * 启动保活。须在应用前台时调用 (Android 12+ 后台启动前台服务受限,
         * 抛 ForegroundServiceStartNotAllowedException); 失败时 running 复位
         * 再抛出, 由调用方决定是否继续跑任务, 不留「服务在跑」的假状态。
         * [title]/[text] 为通知初始标题/正文, 缺省堆栈口径 (原调用形式不变)。
         */
        @JvmStatic
        @JvmOverloads
        fun start(
            context: Context,
            title: String = "星野堆栈 · 正在堆栈",
            text: String = "正在处理…"
        ) {
            lastTitle = title
            lastText = text
            lastDone = 0
            lastTotal = 0
            running = true
            try {
                val intent = Intent(context, StackService::class.java)
                if (Build.VERSION.SDK_INT >= 26) context.startForegroundService(intent)
                else context.startService(intent)
            } catch (t: Throwable) {
                running = false
                throw t
            }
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
            builder.setContentTitle(lastTitle)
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
