package dev.codedroid;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.graphics.drawable.Icon;
import android.os.Binder;
import android.os.Build;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.util.Log;
import java.util.concurrent.CopyOnWriteArrayList;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Pure Android Platform Foreground Service keeping the embedded Rust loopback engine
 * (`libvscore.so`), PTY sessions, and streaming `agy` runs alive.
 */
public final class EngineService extends Service {
    public static final String ACTION_START = "dev.codedroid.action.START_ENGINE";
    public static final String ACTION_STOP = "dev.codedroid.action.STOP_ENGINE";

    private static final String TAG = "CodeDroidService";
    private static final String CHANNEL_ID = "codedroid_engine";
    private static final int NOTIFICATION_ID = 1001;

    public interface StateListener {
        void onStateChanged(EngineState state);
    }

    public final class LocalBinder extends Binder {
        public EngineService getService() {
            return EngineService.this;
        }
    }

    private final IBinder binder = new LocalBinder();
    private final ExecutorService engineExecutor = Executors.newSingleThreadExecutor();
    private final ExecutorService bgExecutor = Executors.newSingleThreadExecutor();
    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    private final CopyOnWriteArrayList<StateListener> listeners = new CopyOnWriteArrayList<>();

    private volatile EngineState currentState = EngineState.starting("Starting Singularity…");
    private AuthManager authManager;

    public static void start(Context context) {
        Intent intent = new Intent(context, EngineService.class);
        intent.setAction(ACTION_START);
        try {
            context.startForegroundService(intent);
        } catch (Throwable err) {
            Log.w(TAG, "startForegroundService failed, falling back to startService: " + err.getMessage());
            try {
                context.startService(intent);
            } catch (Throwable ignored) {
            }
        }
    }

    @Override
    public void onCreate() {
        super.onCreate();
        authManager = new AuthManager(getApplicationContext());
        ensureNotificationChannel();
    }

    @Override
    public IBinder onBind(Intent intent) {
        return binder;
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        if (intent != null && ACTION_STOP.equals(intent.getAction())) {
            shutdownAndStopSelf();
            return START_NOT_STICKY;
        }

        EngineState snap = currentState;
        String statusText;
        if (snap.kind == EngineState.Kind.READY && snap.endpoint != null) {
            statusText = getString(R.string.engine_notif_running, snap.endpoint.port);
        } else if (snap.kind == EngineState.Kind.STARTING && snap.message != null) {
            statusText = snap.message;
        } else {
            statusText = getString(R.string.engine_notif_starting);
        }

        promoteToForeground(statusText);
        ensureEngineBootstrapped();
        return START_NOT_STICKY;
    }

    public void addStateListener(StateListener listener) {
        listeners.addIfAbsent(listener);
        final EngineState snap = currentState;
        mainHandler.post(() -> listener.onStateChanged(snap));
    }

    public void removeStateListener(StateListener listener) {
        listeners.remove(listener);
    }

    public void retryStart() {
        promoteToForeground(getString(R.string.engine_notif_starting));
        ensureEngineBootstrapped();
    }

    public SandboxPaths currentSandboxPaths() {
        EngineState snap = currentState;
        if (snap.kind == EngineState.Kind.READY && snap.paths != null) {
            return snap.paths;
        }
        return StorageHelper.resolvePaths(getApplicationContext());
    }

    public void updateCachedAuthStatus(String statusJson) {
        if (statusJson == null) {
            return;
        }
        EngineState snap = currentState;
        if (snap.kind == EngineState.Kind.READY && !statusJson.equals(snap.initialAuthStatusJson)) {
            publishState(snap.withAuthStatus(statusJson));
        }
    }

    private void ensureEngineBootstrapped() {
        engineExecutor.execute(() -> {
            if (currentState.kind == EngineState.Kind.READY) {
                return;
            }
            try {
                updateStarting(getString(R.string.boot_status_default));
                SandboxPaths paths = StorageHelper.resolvePaths(getApplicationContext());

                StorageHelper.ensureAssetsExtracted(getApplicationContext(), paths, this::updateStarting);
                StorageHelper.clearStaleAttachments(paths.attachmentsDir);

                updateStarting("Starting Rust core server…");
                String startJson = NativeBridge.startEngine(
                        paths.nativeLibDir.getAbsolutePath(),
                        paths.prefixDir.getAbsolutePath(),
                        paths.webRootDir.getAbsolutePath(),
                        paths.extensionsDir.getAbsolutePath(),
                        paths.defaultWorkspaceDir.getAbsolutePath()
                );
                EngineEndpoint endpoint = EngineEndpoint.fromStartJson(startJson);
                String authStatusJson = authManager.fastReadOrRestoreAuthStatus();

                publishState(EngineState.ready(endpoint, paths, authStatusJson));
                updateNotification(getString(R.string.engine_notif_running, endpoint.port));
                Log.i(TAG, "Singularity engine ready on " + endpoint.host + ":" + endpoint.port);

                bgExecutor.execute(() -> {
                    try {
                        authManager.persistEngineCredentialsBlocking();
                    } catch (Throwable err) {
                        Log.w(TAG, "Background credential backup warning: " + err.getMessage());
                    }
                    try {
                        StorageHelper.ensureHeavyRuntimesExtracted(getApplicationContext(), paths);
                    } catch (Throwable err) {
                        Log.w(TAG, "Background runtime extraction warning: " + err.getMessage());
                    }
                });
            } catch (Throwable err) {
                String msg = err.getMessage() != null ? err.getMessage() : err.getClass().getSimpleName();
                Log.e(TAG, "Engine startup failed: " + msg, err);
                publishState(EngineState.failed(msg));
                updateNotification("Startup failed: " + msg);
            }
        });
    }

    private void shutdownAndStopSelf() {
        engineExecutor.execute(() -> {
            try {
                NativeBridge.stopEngine();
            } catch (Throwable err) {
                Log.w(TAG, "Error stopping native engine: " + err.getMessage());
            }
            publishState(EngineState.stopped());
            mainHandler.post(() -> {
                stopForeground(STOP_FOREGROUND_REMOVE);
                stopSelf();
            });
        });
    }

    @Override
    public void onDestroy() {
        if (currentState.kind != EngineState.Kind.STOPPED) {
            try {
                NativeBridge.stopEngine();
            } catch (Throwable err) {
                Log.w(TAG, "Error stopping native engine in onDestroy: " + err.getMessage());
            }
            currentState = EngineState.stopped();
        }
        engineExecutor.shutdownNow();
        bgExecutor.shutdownNow();
        super.onDestroy();
    }

    private void publishState(EngineState next) {
        currentState = next;
        mainHandler.post(() -> {
            for (StateListener listener : listeners) {
                listener.onStateChanged(next);
            }
        });
    }

    private void updateStarting(String message) {
        publishState(EngineState.starting(message));
        updateNotification(message);
    }

    private void ensureNotificationChannel() {
        NotificationManager manager = getSystemService(NotificationManager.class);
        if (manager == null) {
            return;
        }
        NotificationChannel channel = new NotificationChannel(
                CHANNEL_ID,
                getString(R.string.engine_channel_name),
                NotificationManager.IMPORTANCE_LOW
        );
        channel.setDescription(getString(R.string.engine_channel_desc));
        channel.setShowBadge(false);
        channel.enableLights(false);
        channel.enableVibration(false);
        manager.createNotificationChannel(channel);
    }

    @SuppressWarnings("deprecation")
    private Notification buildNotification(String contentText) {
        Intent launchIntent = new Intent(this, MainActivity.class);
        launchIntent.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
        PendingIntent contentPending = PendingIntent.getActivity(
                this,
                0,
                launchIntent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );

        Intent stopIntent = new Intent(this, EngineService.class);
        stopIntent.setAction(ACTION_STOP);
        PendingIntent stopPending = PendingIntent.getService(
                this,
                1,
                stopIntent,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
        );

        Notification.Action stopAction = new Notification.Action.Builder(
                Icon.createWithResource(this, R.drawable.ic_codedroid_stat),
                getString(R.string.engine_notif_stop),
                stopPending
        ).build();

        return new Notification.Builder(this, CHANNEL_ID)
                .setSmallIcon(R.drawable.ic_codedroid_stat)
                .setContentTitle(getString(R.string.engine_notif_title))
                .setContentText(contentText)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setCategory(Notification.CATEGORY_SERVICE)
                .setContentIntent(contentPending)
                .addAction(stopAction)
                .build();
    }

    private void promoteToForeground(String contentText) {
        try {
            Notification notification = buildNotification(contentText);
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                startForeground(NOTIFICATION_ID, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC);
            } else {
                startForeground(NOTIFICATION_ID, notification);
            }
        } catch (Throwable err) {
            Log.w(TAG, "Unable to promote EngineService to foreground: " + err.getMessage());
        }
    }

    private void updateNotification(String contentText) {
        try {
            NotificationManager manager = getSystemService(NotificationManager.class);
            if (manager != null) {
                manager.notify(NOTIFICATION_ID, buildNotification(contentText));
            }
        } catch (Throwable err) {
            Log.w(TAG, "Unable to update engine notification: " + err.getMessage());
        }
    }
}
