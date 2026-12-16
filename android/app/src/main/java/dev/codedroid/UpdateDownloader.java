package dev.codedroid;

import android.app.Activity;
import android.app.PendingIntent;
import android.content.ActivityNotFoundException;
import android.content.Context;
import android.content.Intent;
import android.content.IntentSender;
import android.content.pm.PackageInstaller;
import android.net.Uri;
import android.os.Build;
import android.provider.Settings;
import android.util.Log;
import java.io.BufferedInputStream;
import java.io.BufferedOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.HttpURLConnection;
import java.net.URI;
import java.net.URL;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicBoolean;
import org.json.JSONObject;

/**
 * Pure Android SDK in-app APK updater with real-time progress, smoothed live
 * download speed (bytes/sec), ETA calculation, cancellation, and native
 * PackageInstaller integration (zero AndroidX/FileProvider dependencies).
 */
public final class UpdateDownloader {
    private static final String TAG = "SingularityUpdater";
    public static final String ACTION_INSTALL_SESSION_RESULT =
            "dev.singularity.app.action.UPDATE_INSTALL_RESULT";
    public static final int REQ_UNKNOWN_SOURCES = 4205;
    private static final int REQ_INSTALL_PENDING = 4206;

    private static final String TRUSTED_RELEASE_PREFIX =
            "https://github.com/Malfurra/agymobile/releases/";
    private static final String ALT_TRUSTED_RELEASE_PREFIX =
            "https://github.com/Isronursalaam/agymobile/releases/";

    private static final int MAX_REDIRECTS = 8;
    private static final int CONNECT_TIMEOUT_MS = 20_000;
    private static final int READ_TIMEOUT_MS = 30_000;
    private static final int BUFFER_BYTES = 64 * 1024;
    private static final long EMIT_INTERVAL_MS = 180L;

    public interface ProgressListener {
        void onProgressJson(String jsonPayload);
    }

    private final Context appContext;
    private final ProgressListener listener;
    private final ExecutorService executor = Executors.newSingleThreadExecutor();
    private final AtomicBoolean active = new AtomicBoolean(false);
    private final AtomicBoolean cancelled = new AtomicBoolean(false);

    private volatile HttpURLConnection currentConn;
    private volatile File lastDownloadedApk;
    private volatile String lastVersion = "";
    private volatile String lastFileName = "";
    private volatile long lastTotalBytes = 0L;

    public UpdateDownloader(Context context, ProgressListener listener) {
        this.appContext = context.getApplicationContext();
        this.listener = listener;
    }

    public boolean isActive() {
        return active.get();
    }

    public boolean hasCachedApk() {
        File f = lastDownloadedApk;
        return f != null && f.isFile() && f.length() > 1024L;
    }

    public void startDownload(
            final Activity activity,
            final String apkUrl,
            final String version,
            final long expectedSizeBytes
    ) {
        final String cleanUrl = apkUrl != null ? apkUrl.trim() : "";
        if (!isTrustedInitialReleaseUrl(cleanUrl)) {
            emit("error", version, "", 0L, 0L, 0.0, -1L, "Blocked untrusted update URL");
            return;
        }
        if (!active.compareAndSet(false, true)) {
            return;
        }
        cancelled.set(false);

        final String safeVer = sanitizeVersion(version);
        final String fileName = !safeVer.isEmpty()
                ? ("Singularity-v" + safeVer + ".apk")
                : "Singularity-latest.apk";
        lastVersion = safeVer;
        lastFileName = fileName;
        lastTotalBytes = Math.max(0L, expectedSizeBytes);

        executor.execute(() -> {
            File updatesDir = new File(appContext.getCacheDir(), "updates");
            if (!updatesDir.exists() && !updatesDir.mkdirs()) {
                active.set(false);
                emit("error", safeVer, fileName, 0L, lastTotalBytes, 0.0, -1L,
                        "Gagal membuat folder cache update");
                return;
            }
            cleanupOldApks(updatesDir, fileName);

            File targetApk = new File(updatesDir, fileName);
            File partApk = new File(updatesDir, fileName + ".part");
            if (partApk.exists()) {
                partApk.delete();
            }

            emit("connecting", safeVer, fileName, 0L, lastTotalBytes, 0.0, -1L,
                    "Menghubungkan ke server rilis…");

            HttpURLConnection conn = null;
            try {
                conn = openTrustedConnection(cleanUrl);
                currentConn = conn;
                if (cancelled.get()) {
                    throw new CancelledException();
                }

                long contentLength = conn.getContentLengthLong();
                long totalBytes = contentLength > 0L ? contentLength : Math.max(0L, expectedSizeBytes);
                lastTotalBytes = totalBytes;

                long downloaded = 0L;
                long startNs = System.nanoTime();
                long lastSampleNs = startNs;
                long lastSampleBytes = 0L;
                long lastEmitMs = 0L;
                double smoothedBps = 0.0;

                emit("downloading", safeVer, fileName, 0L, totalBytes, 0.0, -1L,
                        "Mengunduh " + fileName + "…");

                try (InputStream in = new BufferedInputStream(conn.getInputStream(), BUFFER_BYTES);
                     OutputStream out = new BufferedOutputStream(new FileOutputStream(partApk), BUFFER_BYTES)) {
                    byte[] buf = new byte[BUFFER_BYTES];
                    int read;
                    while ((read = in.read(buf)) != -1) {
                        if (cancelled.get()) {
                            throw new CancelledException();
                        }
                        out.write(buf, 0, read);
                        downloaded += read;

                        long nowMs = System.currentTimeMillis();
                        if (nowMs - lastEmitMs >= EMIT_INTERVAL_MS) {
                            long nowNs = System.nanoTime();
                            double dtSec = (nowNs - lastSampleNs) / 1_000_000_000.0;
                            if (dtSec >= 0.12) {
                                double instantBps = (downloaded - lastSampleBytes) / dtSec;
                                if (smoothedBps <= 0.0) {
                                    smoothedBps = instantBps;
                                } else {
                                    smoothedBps = (0.38 * instantBps) + (0.62 * smoothedBps);
                                }
                                lastSampleNs = nowNs;
                                lastSampleBytes = downloaded;
                            } else if (smoothedBps <= 0.0) {
                                double elapsed = Math.max(0.05, (nowNs - startNs) / 1_000_000_000.0);
                                smoothedBps = downloaded / elapsed;
                            }

                            long etaSec = (totalBytes > downloaded && smoothedBps > 1024.0)
                                    ? (long) Math.ceil((totalBytes - downloaded) / smoothedBps)
                                    : -1L;
                            lastEmitMs = nowMs;
                            emit("downloading", safeVer, fileName, downloaded, totalBytes,
                                    smoothedBps, etaSec, null);
                        }
                    }
                    out.flush();
                }

                if (cancelled.get()) {
                    throw new CancelledException();
                }

                long finalSize = partApk.length();
                if (totalBytes <= 0L) {
                    totalBytes = finalSize;
                }
                lastTotalBytes = totalBytes;
                emit("verifying", safeVer, fileName, finalSize, totalBytes, smoothedBps, 0L,
                        "Memverifikasi paket APK…");

                if (!isValidApkHeader(partApk)) {
                    partApk.delete();
                    throw new IOException("File yang diunduh bukan paket APK yang valid");
                }
                if (targetApk.exists() && !targetApk.delete()) {
                    Log.w(TAG, "Unable to delete previous cached APK before rename");
                }
                if (!partApk.renameTo(targetApk)) {
                    partApk.delete();
                    throw new IOException("Gagal menyimpan file APK hasil unduhan");
                }

                lastDownloadedApk = targetApk;
                active.set(false);
                currentConn = null;

                emit("ready", safeVer, fileName, finalSize, totalBytes, smoothedBps, 0L,
                        "Unduhan selesai. Mempersiapkan pemasangan…");

                installCachedApk(activity);
            } catch (CancelledException ce) {
                partApk.delete();
                active.set(false);
                currentConn = null;
                emit("cancelled", safeVer, fileName, 0L, lastTotalBytes, 0.0, -1L,
                        "Unduhan dibatalkan.");
            } catch (Throwable err) {
                partApk.delete();
                active.set(false);
                currentConn = null;
                String msg = err.getMessage() != null ? err.getMessage() : err.getClass().getSimpleName();
                Log.w(TAG, "Update download failed: " + msg, err);
                emit("error", safeVer, fileName, 0L, lastTotalBytes, 0.0, -1L,
                        "Gagal mengunduh update: " + msg);
            } finally {
                if (conn != null) {
                    try {
                        conn.disconnect();
                    } catch (Throwable ignored) {
                    }
                }
                currentConn = null;
                active.set(false);
            }
        });
    }

    public void cancel() {
        cancelled.set(true);
        HttpURLConnection conn = currentConn;
        if (conn != null) {
            try {
                conn.disconnect();
            } catch (Throwable ignored) {
            }
        }
    }

    public boolean canRequestPackageInstalls() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            return appContext.getPackageManager().canRequestPackageInstalls();
        }
        return true;
    }

    @SuppressWarnings("deprecation")
    public void openUnknownSourcesSettings(Activity activity) {
        if (activity == null || activity.isFinishing()) {
            return;
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            Intent intent = new Intent(
                    Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                    Uri.parse("package:" + activity.getPackageName())
            );
            try {
                activity.startActivityForResult(intent, REQ_UNKNOWN_SOURCES);
                return;
            } catch (ActivityNotFoundException ignored) {
            }
        }
        Intent fallback = new Intent(
                Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                Uri.parse("package:" + activity.getPackageName())
        );
        try {
            activity.startActivity(fallback);
        } catch (Throwable ignored) {
        }
    }

    public void installCachedApk(final Activity activity) {
        final File apk = lastDownloadedApk;
        if (apk == null || !apk.isFile()) {
            emit("error", lastVersion, lastFileName, 0L, lastTotalBytes, 0.0, -1L,
                    "File APK update belum tersedia di cache.");
            return;
        }
        if (activity == null || activity.isFinishing()) {
            return;
        }
        if (!canRequestPackageInstalls()) {
            emit("permission_required", lastVersion, lastFileName, apk.length(), apk.length(), 0.0, 0L,
                    "Aktifkan izin \"Install unknown apps\" untuk Singularity agar bisa memasang update langsung.");
            activity.runOnUiThread(() -> openUnknownSourcesSettings(activity));
            return;
        }

        executor.execute(() -> {
            PackageInstaller installer = appContext.getPackageManager().getPackageInstaller();
            PackageInstaller.Session session = null;
            int sessionId = -1;
            try {
                long total = apk.length();
                emit("installing", lastVersion, lastFileName, total, total, 0.0, 0L,
                        "Menyiapkan installer Android…");

                PackageInstaller.SessionParams params = new PackageInstaller.SessionParams(
                        PackageInstaller.SessionParams.MODE_FULL_INSTALL
                );
                params.setAppPackageName(appContext.getPackageName());
                params.setSize(total);
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                    params.setRequireUserAction(PackageInstaller.SessionParams.USER_ACTION_NOT_REQUIRED);
                }

                sessionId = installer.createSession(params);
                session = installer.openSession(sessionId);

                try (InputStream in = new BufferedInputStream(new FileInputStream(apk), BUFFER_BYTES);
                     OutputStream out = session.openWrite("singularity_update.apk", 0L, total)) {
                    byte[] buf = new byte[BUFFER_BYTES];
                    long written = 0L;
                    int read;
                    while ((read = in.read(buf)) != -1) {
                        out.write(buf, 0, read);
                        written += read;
                        if (total > 0L) {
                            session.setStagingProgress(Math.min(1f, (float) written / (float) total));
                        }
                    }
                    session.fsync(out);
                }

                Intent callbackIntent = new Intent(activity, MainActivity.class);
                callbackIntent.setAction(ACTION_INSTALL_SESSION_RESULT);
                callbackIntent.addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP | Intent.FLAG_ACTIVITY_CLEAR_TOP);
                int flags = PendingIntent.FLAG_UPDATE_CURRENT;
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                    flags |= PendingIntent.FLAG_MUTABLE;
                }
                PendingIntent pending = PendingIntent.getActivity(
                        activity,
                        REQ_INSTALL_PENDING,
                        callbackIntent,
                        flags
                );
                IntentSender statusReceiver = pending.getIntentSender();
                session.commit(statusReceiver);
                session.close();
                session = null;

                emit("awaiting_confirm", lastVersion, lastFileName, total, total, 0.0, 0L,
                        "Konfirmasi pemasangan update pada dialog sistem Android…");
            } catch (Throwable err) {
                if (session != null) {
                    try {
                        session.abandon();
                    } catch (Throwable ignored) {
                    }
                    try {
                        session.close();
                    } catch (Throwable ignored) {
                    }
                } else if (sessionId >= 0) {
                    try {
                        installer.abandonSession(sessionId);
                    } catch (Throwable ignored) {
                    }
                }
                String msg = err.getMessage() != null ? err.getMessage() : err.getClass().getSimpleName();
                Log.w(TAG, "PackageInstaller commit failed: " + msg, err);
                emit("error", lastVersion, lastFileName, apk.length(), apk.length(), 0.0, -1L,
                        "Gagal memulai installer Android: " + msg);
            }
        });
    }

    @SuppressWarnings("deprecation")
    public boolean handleInstallCallbackIntent(Activity activity, Intent intent) {
        if (intent == null || !ACTION_INSTALL_SESSION_RESULT.equals(intent.getAction())) {
            return false;
        }
        int status = intent.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE);
        String msg = intent.getStringExtra(PackageInstaller.EXTRA_STATUS_MESSAGE);
        long size = lastDownloadedApk != null ? lastDownloadedApk.length() : lastTotalBytes;

        switch (status) {
            case PackageInstaller.STATUS_PENDING_USER_ACTION: {
                Intent confirmIntent;
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    confirmIntent = intent.getParcelableExtra(Intent.EXTRA_INTENT, Intent.class);
                } else {
                    confirmIntent = intent.getParcelableExtra(Intent.EXTRA_INTENT);
                }
                if (confirmIntent != null && activity != null && !activity.isFinishing()) {
                    confirmIntent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
                    try {
                        activity.startActivity(confirmIntent);
                    } catch (Throwable err) {
                        emit("error", lastVersion, lastFileName, size, size, 0.0, -1L,
                                "Gagal membuka dialog install Android: " + err.getMessage());
                    }
                }
                return true;
            }
            case PackageInstaller.STATUS_SUCCESS:
                emit("installed", lastVersion, lastFileName, size, size, 0.0, 0L,
                        "Singularity berhasil diperbarui!");
                return true;
            case PackageInstaller.STATUS_FAILURE_ABORTED:
                emit("cancelled", lastVersion, lastFileName, size, size, 0.0, -1L,
                        "Pemasangan dibatalkan oleh pengguna.");
                return true;
            case PackageInstaller.STATUS_FAILURE_CONFLICT:
            case PackageInstaller.STATUS_FAILURE_INCOMPATIBLE: {
                String lower = msg != null ? msg.toLowerCase(Locale.US) : "";
                if (lower.contains("signature") || lower.contains("match") || lower.contains("conflict")
                        || status == PackageInstaller.STATUS_FAILURE_CONFLICT) {
                    emit("error", lastVersion, lastFileName, size, size, 0.0, -1L,
                            "Signature versi lama berbeda. Hapus Singularity versi lama sekali saja lalu pasang APK terbaru — update selanjutnya otomatis tanpa uninstall.");
                } else {
                    emit("error", lastVersion, lastFileName, size, size, 0.0, -1L,
                            "Paket update tidak kompatibel" + (msg != null && !msg.isEmpty() ? (": " + msg) : "."));
                }
                return true;
            }
            default:
                emit("error", lastVersion, lastFileName, size, size, 0.0, -1L,
                        "Pemasangan gagal" + (msg != null && !msg.isEmpty() ? (": " + msg) : "."));
                return true;
        }
    }

    public void shutdown() {
        cancel();
        executor.shutdownNow();
    }

    private HttpURLConnection openTrustedConnection(String initialUrl) throws IOException {
        String current = initialUrl;
        for (int hop = 0; hop <= MAX_REDIRECTS; hop++) {
            if (cancelled.get()) {
                throw new CancelledException();
            }
            if (!isTrustedDownloadHop(current)) {
                throw new IOException("Redirect host tidak dipercaya: " + current);
            }
            URL url = new URL(current);
            HttpURLConnection conn = (HttpURLConnection) url.openConnection();
            conn.setInstanceFollowRedirects(false);
            conn.setConnectTimeout(CONNECT_TIMEOUT_MS);
            conn.setReadTimeout(READ_TIMEOUT_MS);
            conn.setRequestMethod("GET");
            conn.setRequestProperty("User-Agent", "Singularity-Android-Updater/1.0");
            conn.setRequestProperty("Accept", "application/octet-stream, application/vnd.android.package-archive, */*");
            conn.connect();

            int code = conn.getResponseCode();
            if (code == HttpURLConnection.HTTP_MOVED_PERM
                    || code == HttpURLConnection.HTTP_MOVED_TEMP
                    || code == HttpURLConnection.HTTP_SEE_OTHER
                    || code == 307
                    || code == 308) {
                String loc = conn.getHeaderField("Location");
                conn.disconnect();
                if (loc == null || loc.trim().isEmpty()) {
                    throw new IOException("Redirect kosong dari server rilis");
                }
                current = new URL(url, loc.trim()).toString();
                continue;
            }
            if (code < 200 || code >= 300) {
                conn.disconnect();
                throw new IOException("HTTP " + code + " saat mengunduh APK");
            }
            return conn;
        }
        throw new IOException("Terlalu banyak redirect saat mengunduh APK");
    }

    private static boolean isTrustedInitialReleaseUrl(String rawUrl) {
        return rawUrl.startsWith(TRUSTED_RELEASE_PREFIX)
                || rawUrl.startsWith(ALT_TRUSTED_RELEASE_PREFIX);
    }

    private static boolean isTrustedDownloadHop(String rawUrl) {
        try {
            URI uri = URI.create(rawUrl);
            if (!"https".equalsIgnoreCase(uri.getScheme())) {
                return false;
            }
            String host = uri.getHost();
            if (host == null) {
                return false;
            }
            String lower = host.toLowerCase(Locale.ROOT);
            return "github.com".equals(lower)
                    || lower.endsWith(".github.com")
                    || lower.endsWith(".githubusercontent.com");
        } catch (Throwable err) {
            return false;
        }
    }

    private static boolean isValidApkHeader(File file) {
        if (file == null || !file.isFile() || file.length() < 1024L) {
            return false;
        }
        byte[] magic = new byte[4];
        try (FileInputStream in = new FileInputStream(file)) {
            int n = in.read(magic);
            return n == 4 && magic[0] == 0x50 && magic[1] == 0x4B
                    && magic[2] == 0x03 && magic[3] == 0x04;
        } catch (IOException err) {
            return false;
        }
    }

    private static void cleanupOldApks(File dir, String keepName) {
        File[] files = dir.listFiles();
        if (files == null) {
            return;
        }
        for (File f : files) {
            String n = f.getName();
            if (!n.equals(keepName) && (n.endsWith(".apk") || n.endsWith(".apk.part"))) {
                f.delete();
            }
        }
    }

    private static String sanitizeVersion(String version) {
        if (version == null) {
            return "";
        }
        return version.replaceAll("[^A-Za-z0-9._-]", "");
    }

    private void emit(
            String status,
            String version,
            String fileName,
            long downloadedBytes,
            long totalBytes,
            double speedBytesPerSec,
            long etaSeconds,
            String message
    ) {
        if (listener == null) {
            return;
        }
        try {
            JSONObject obj = new JSONObject();
            obj.put("status", status);
            obj.put("version", version != null ? version : "");
            obj.put("file_name", fileName != null ? fileName : "");
            obj.put("downloaded_bytes", Math.max(0L, downloadedBytes));
            obj.put("total_bytes", Math.max(0L, totalBytes));
            int percent = 0;
            if (totalBytes > 0L) {
                percent = (int) Math.min(100L, Math.max(0L, (downloadedBytes * 100L) / totalBytes));
            } else if ("ready".equals(status) || "installed".equals(status) || "installing".equals(status)) {
                percent = 100;
            }
            obj.put("percent", percent);
            obj.put("speed_bps", Math.max(0.0, speedBytesPerSec));
            obj.put("eta_seconds", etaSeconds);
            obj.put("has_cached_apk", hasCachedApk());
            obj.put("can_install", canRequestPackageInstalls());
            if (message != null && !message.isEmpty()) {
                obj.put("message", message);
            }
            listener.onProgressJson(obj.toString());
        } catch (Throwable err) {
            Log.w(TAG, "Failed to serialize update progress JSON: " + err.getMessage());
        }
    }

    private static final class CancelledException extends IOException {
        CancelledException() {
            super("Cancelled");
        }
    }
}
