package dev.codedroid

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Binder
import android.os.Build
import android.os.IBinder
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

sealed class EngineState {
    data class Starting(val message: String) : EngineState()
    data class Ready(
        val endpoint: EngineEndpoint,
        val paths: SandboxPaths,
        val initialAuthStatusJson: String
    ) : EngineState()

    data class Failed(val message: String) : EngineState()
    data object Stopped : EngineState()
}

/**
 * Foreground Service keeping the embedded Rust loopback engine (`libvscore.so`),
 * PTY terminal sessions, lazy Node.js Extension Host, and streaming `agy` runs alive
 * across Chrome Custom Tabs auth redirects and document picker transitions.
 */
class EngineService : Service() {
    inner class LocalBinder : Binder() {
        fun getService(): EngineService = this@EngineService
    }

    private val binder = LocalBinder()
    private val serviceScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val startMutex = Mutex()
    private val _state = MutableStateFlow<EngineState>(EngineState.Starting("Starting Singularity…"))
    val state: StateFlow<EngineState> = _state.asStateFlow()

    private lateinit var authManager: AuthManager

    override fun onCreate() {
        super.onCreate()
        authManager = AuthManager(applicationContext)
        ensureNotificationChannel()
    }

    override fun onBind(intent: Intent?): IBinder = binder

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            shutdownAndStopSelf()
            return START_NOT_STICKY
        }

        val current = _state.value
        val statusText = when (current) {
            is EngineState.Ready -> getString(R.string.engine_notif_running, current.endpoint.port)
            is EngineState.Starting -> current.message
            else -> getString(R.string.engine_notif_starting)
        }
        promoteToForeground(statusText)
        ensureEngineBootstrapped()
        return START_NOT_STICKY
    }

    fun retryStart() {
        promoteToForeground(getString(R.string.engine_notif_starting))
        ensureEngineBootstrapped()
    }

    fun currentSandboxPaths(): SandboxPaths {
        val current = _state.value
        return if (current is EngineState.Ready) {
            current.paths
        } else {
            StorageHelper.resolvePaths(applicationContext)
        }
    }

    fun updateCachedAuthStatus(statusJson: String) {
        val current = _state.value
        if (current is EngineState.Ready && current.initialAuthStatusJson != statusJson) {
            _state.value = current.copy(initialAuthStatusJson = statusJson)
        }
    }

    private fun ensureEngineBootstrapped() {
        serviceScope.launch {
            startMutex.withLock {
                if (_state.value is EngineState.Ready) {
                    return@withLock
                }
                try {
                    updateStarting(getString(R.string.boot_status_default))
                    val paths = StorageHelper.resolvePaths(applicationContext)

                    StorageHelper.ensureAssetsExtracted(applicationContext, paths) { progress ->
                        updateStarting(progress)
                    }
                    StorageHelper.clearStaleAttachments(paths.attachmentsDir)

                    updateStarting("Starting Rust core server…")
                    val startJson = NativeBridge.startEngine(
                        nativeLibDir = paths.nativeLibDir.absolutePath,
                        prefixDir = paths.prefixDir.absolutePath,
                        webRootDir = paths.webRootDir.absolutePath,
                        extensionsDir = paths.extensionsDir.absolutePath,
                        defaultWorkspaceDir = paths.defaultWorkspaceDir.absolutePath
                    )
                    val endpoint = EngineEndpoint.fromStartJson(startJson)

                    // Instant in-memory session check (<1ms) so reopening the app never stalls on "Synchronizing…".
                    val authStatusJson = authManager.fastReadOrRestoreAuthStatus()

                    _state.value = EngineState.Ready(
                        endpoint = endpoint,
                        paths = paths,
                        initialAuthStatusJson = authStatusJson
                    )
                    updateNotification(getString(R.string.engine_notif_running, endpoint.port))
                    Log.i(TAG, "Singularity engine ready on ${endpoint.host}:${endpoint.port}")

                    // Backup credentials to Keystore & unpack heavy Go stdlib/npm silently in background.
                    serviceScope.launch(Dispatchers.IO) {
                        try {
                            authManager.persistEngineCredentials()
                        } catch (err: Throwable) {
                            Log.w(TAG, "Background credential backup warning: ${err.message}")
                        }
                        try {
                            StorageHelper.ensureHeavyRuntimesExtracted(applicationContext, paths)
                        } catch (err: Throwable) {
                            Log.w(TAG, "Background runtime extraction warning: ${err.message}")
                        }
                    }
                } catch (err: Throwable) {
                    val msg = err.message ?: err.javaClass.simpleName
                    Log.e(TAG, "Engine startup failed: $msg", err)
                    _state.value = EngineState.Failed(msg)
                    updateNotification("Startup failed: $msg")
                }
            }
        }
    }

    private fun shutdownAndStopSelf() {
        serviceScope.launch {
            startMutex.withLock {
                try {
                    NativeBridge.stopEngine()
                } catch (err: Throwable) {
                    Log.w(TAG, "Error stopping native engine: ${err.message}")
                }
                _state.value = EngineState.Stopped
            }
            ServiceCompat.stopForeground(this@EngineService, ServiceCompat.STOP_FOREGROUND_REMOVE)
            stopSelf()
        }
    }

    override fun onDestroy() {
        if (_state.value !is EngineState.Stopped) {
            try {
                NativeBridge.stopEngine()
            } catch (err: Throwable) {
                Log.w(TAG, "Error stopping native engine in onDestroy: ${err.message}")
            }
            _state.value = EngineState.Stopped
        }
        serviceScope.cancel()
        super.onDestroy()
    }

    private fun updateStarting(message: String) {
        _state.value = EngineState.Starting(message)
        updateNotification(message)
    }

    private fun ensureNotificationChannel() {
        val manager = getSystemService(NotificationManager::class.java) ?: return
        val channel = NotificationChannel(
            CHANNEL_ID,
            getString(R.string.engine_channel_name),
            NotificationManager.IMPORTANCE_LOW
        ).apply {
            description = getString(R.string.engine_channel_desc)
            setShowBadge(false)
            enableLights(false)
            enableVibration(false)
        }
        manager.createNotificationChannel(channel)
    }

    private fun buildNotification(contentText: String): Notification {
        val launchIntent = Intent(this, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val contentPending = PendingIntent.getActivity(
            this,
            0,
            launchIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

        val stopIntent = Intent(this, EngineService::class.java).apply {
            action = ACTION_STOP
        }
        val stopPending = PendingIntent.getService(
            this,
            1,
            stopIntent,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_codedroid_stat)
            .setContentTitle(getString(R.string.engine_notif_title))
            .setContentText(contentText)
            .setOngoing(true)
            .setSilent(true)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setContentIntent(contentPending)
            .addAction(0, getString(R.string.engine_notif_stop), stopPending)
            .build()
    }

    private fun promoteToForeground(contentText: String) {
        val notification = buildNotification(contentText)
        val serviceType = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC
        } else {
            0
        }
        ServiceCompat.startForeground(this, NOTIFICATION_ID, notification, serviceType)
    }

    private fun updateNotification(contentText: String) {
        val manager = getSystemService(NotificationManager::class.java) ?: return
        manager.notify(NOTIFICATION_ID, buildNotification(contentText))
    }

    companion object {
        private const val TAG = "CodeDroidService"
        private const val CHANNEL_ID = "codedroid_engine"
        private const val NOTIFICATION_ID = 1001
        const val ACTION_START = "dev.codedroid.action.START_ENGINE"
        const val ACTION_STOP = "dev.codedroid.action.STOP_ENGINE"

        fun start(context: Context) {
            val intent = Intent(context, EngineService::class.java).apply {
                action = ACTION_START
            }
            ContextCompat.startForegroundService(context, intent)
        }
    }
}
