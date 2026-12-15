package com.salinha.p2p.media

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import com.salinha.p2p.MainActivity
import com.salinha.p2p.R
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.withTimeoutOrNull

class ScreenShareService : Service() {

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            completeReady(false)
            onStopRequested?.invoke()
            stopSelf()
            return START_NOT_STICKY
        }

        ensureNotificationChannel()
        val notification = buildNotification()
        val includeMicrophone = intent?.getBooleanExtra(EXTRA_INCLUDE_MICROPHONE, false) == true
        val started = runCatching {
            when {
                Build.VERSION.SDK_INT >= Build.VERSION_CODES.R -> startForeground(
                    NOTIFICATION_ID,
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION or
                        if (includeMicrophone) {
                            // Sem o tipo microphone, o Android 11+ silencia o
                            // microfone assim que o app vai para o background.
                            ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
                        } else {
                            0
                        },
                )

                Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q -> startForeground(
                    NOTIFICATION_ID,
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION,
                )

                else -> startForeground(NOTIFICATION_ID, notification)
            }
        }.isSuccess
        completeReady(started)
        if (!started) {
            stopSelf()
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        completeReady(false)
        super.onDestroy()
    }

    private fun ensureNotificationChannel() {
        val manager = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        val existing = manager.getNotificationChannel(CHANNEL_ID)
        if (existing != null) return
        val channel = NotificationChannel(
            CHANNEL_ID,
            getString(R.string.notification_channel_name),
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            description = getString(R.string.notification_channel_desc)
        }
        manager.createNotificationChannel(channel)
    }

    private fun buildNotification(): Notification {
        val openAppIntent = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val stopIntent = PendingIntent.getService(
            this,
            1,
            Intent(this, ScreenShareService::class.java).apply { action = ACTION_STOP },
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(android.R.drawable.presence_video_online)
            .setContentTitle("Transmitindo tela na Salinha")
            .setContentText("Toque para voltar à sala ou encerrar a transmissão")
            .setOngoing(true)
            .setContentIntent(openAppIntent)
            .addAction(android.R.drawable.ic_menu_close_clear_cancel, "Parar", stopIntent)
            .build()
    }

    companion object {
        private const val CHANNEL_ID = "salinha_screen_share"
        private const val NOTIFICATION_ID = 4201
        private const val ACTION_STOP = "com.salinha.p2p.STOP_SCREEN_SHARE"
        private const val EXTRA_INCLUDE_MICROPHONE = "com.salinha.p2p.INCLUDE_MICROPHONE"

        private val readyLock = Any()

        @Volatile
        private var foregroundReadyDeferred: CompletableDeferred<Boolean>? = null

        @Volatile
        var onStopRequested: (() -> Unit)? = null

        private fun completeReady(success: Boolean) {
            synchronized(readyLock) {
                foregroundReadyDeferred?.complete(success)
                foregroundReadyDeferred = null
            }
        }

        fun start(context: Context, includeMicrophone: Boolean) {
            val intent = Intent(context, ScreenShareService::class.java).apply {
                putExtra(EXTRA_INCLUDE_MICROPHONE, includeMicrophone)
            }
            context.startForegroundService(intent)
        }

        suspend fun startAndAwaitForeground(
            context: Context,
            includeMicrophone: Boolean = false,
            timeoutMs: Long = 5_000L,
        ): Boolean {
            val deferred = CompletableDeferred<Boolean>()
            synchronized(readyLock) {
                foregroundReadyDeferred?.complete(false)
                foregroundReadyDeferred = deferred
            }
            val started = runCatching { start(context, includeMicrophone) }.isSuccess
            if (!started) {
                completeReady(false)
                return false
            }
            val ready = withTimeoutOrNull(timeoutMs) { deferred.await() } == true
            if (!ready) {
                // Só encerra o serviço se este pedido ainda for o atual: uma
                // chamada concorrente mais nova não pode ser derrubada por um
                // timeout antigo.
                val stillCurrent = synchronized(readyLock) {
                    (foregroundReadyDeferred === deferred).also {
                        if (it) foregroundReadyDeferred = null
                    }
                }
                if (stillCurrent) {
                    stop(context)
                }
            }
            return ready
        }

        fun stop(context: Context) {
            completeReady(false)
            context.stopService(Intent(context, ScreenShareService::class.java))
        }
    }
}
