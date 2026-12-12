package dev.codedroid;

import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.Context;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.provider.OpenableColumns;
import android.util.Log;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.security.SecureRandom;
import java.util.ArrayList;
import java.util.List;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import org.json.JSONArray;

/**
 * Pure-Java Storage Access Framework bridge copying user-chosen attachments
 * into `$PREFIX/tmp/attachments/` on a background thread.
 */
public final class FilePickerBridge {
    public static final int REQUEST_CODE_OPEN_DOCUMENT = 4102;

    private static final String TAG = "CodeDroidPicker";
    private static final int COPY_BUFFER_BYTES = 16 * 1024;
    private static final int MAX_ATTACHMENTS_PER_PICK = 64;
    private static final long MAX_SINGLE_FILE_BYTES = 100L * 1024L * 1024L;
    private static final int MAX_FILENAME_CHARS = 96;

    public interface AttachmentsDirProvider {
        File getAttachmentsDir();
    }

    public interface Callback {
        void onFilesReady(String pathsJson);
        void onCancelled();
        void onError(String message);
    }

    private final Activity activity;
    private final Context appContext;
    private final AttachmentsDirProvider dirProvider;
    private final Callback callback;
    private final SecureRandom rng = new SecureRandom();
    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    private final ExecutorService ioExecutor = Executors.newSingleThreadExecutor();

    public FilePickerBridge(
            Activity activity,
            AttachmentsDirProvider dirProvider,
            Callback callback
    ) {
        this.activity = activity;
        this.appContext = activity.getApplicationContext();
        this.dirProvider = dirProvider;
        this.callback = callback;
    }

    public void open(boolean allowMultiple) {
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("*/*");
        intent.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, allowMultiple);
        try {
            activity.startActivityForResult(intent, REQUEST_CODE_OPEN_DOCUMENT);
        } catch (ActivityNotFoundException err) {
            callback.onCancelled();
            callback.onError("No system file picker available on this device.");
        }
    }

    public boolean handleActivityResult(int requestCode, int resultCode, Intent data) {
        if (requestCode != REQUEST_CODE_OPEN_DOCUMENT) {
            return false;
        }
        if (resultCode != Activity.RESULT_OK || data == null) {
            callback.onCancelled();
            return true;
        }
        List<Uri> uris = new ArrayList<>();
        ClipData clip = data.getClipData();
        if (clip != null) {
            for (int i = 0; i < clip.getItemCount(); i++) {
                Uri itemUri = clip.getItemAt(i).getUri();
                if (itemUri != null) {
                    uris.add(itemUri);
                }
            }
        } else if (data.getData() != null) {
            uris.add(data.getData());
        }
        handleSelectedUris(uris);
        return true;
    }

    public void shutdown() {
        ioExecutor.shutdownNow();
    }

    private void handleSelectedUris(List<Uri> uris) {
        if (uris.isEmpty()) {
            callback.onCancelled();
            return;
        }
        int limit = Math.min(uris.size(), MAX_ATTACHMENTS_PER_PICK);
        final List<Uri> targetList = new ArrayList<>(uris.subList(0, limit));
        ioExecutor.execute(() -> {
            List<String> imported = new ArrayList<>();
            List<String> failures = new ArrayList<>();
            try {
                File destDir = dirProvider.getAttachmentsDir();
                if (!destDir.exists()) {
                    destDir.mkdirs();
                }
                String canonicalRoot = destDir.getCanonicalPath() + File.separator;
                for (Uri uri : targetList) {
                    try {
                        File copied = copyUriIntoSandbox(uri, destDir, canonicalRoot);
                        imported.add(copied.getAbsolutePath());
                    } catch (Exception err) {
                        Log.w(TAG, "Failed importing picked document: " + err.getMessage());
                        failures.add(err.getMessage() != null ? err.getMessage() : "Failed to copy selected file");
                    }
                }
            } catch (IOException err) {
                failures.add(err.getMessage() != null ? err.getMessage() : "Unable to prepare attachments directory");
            }

            mainHandler.post(() -> {
                if (!imported.isEmpty()) {
                    callback.onFilesReady(new JSONArray(imported).toString());
                } else {
                    callback.onCancelled();
                }
                if (!failures.isEmpty()) {
                    callback.onError(failures.get(0));
                }
            });
        });
    }

    private File copyUriIntoSandbox(Uri uri, File destDir, String canonicalRoot) throws IOException {
        DocumentMeta meta = queryDocumentMeta(uri);
        if (meta.sizeBytes != null && meta.sizeBytes > MAX_SINGLE_FILE_BYTES) {
            throw new IOException(meta.displayName + " exceeds the 100 MiB attachment limit");
        }

        String safeName = sanitizeFilename(meta.displayName);
        String prefix = String.format(Locale.US, "%08x", rng.nextInt());
        File destFile = new File(destDir, prefix + "-" + safeName);
        if (!destFile.getCanonicalPath().startsWith(canonicalRoot)) {
            throw new SecurityException("Invalid destination attachment path");
        }

        InputStream input = appContext.getContentResolver().openInputStream(uri);
        if (input == null) {
            throw new IOException("Unable to open " + meta.displayName);
        }

        File tmpFile = new File(destDir, ".tmp-" + prefix + "-" + safeName);
        long written = 0L;
        byte[] buffer = new byte[COPY_BUFFER_BYTES];
        try (InputStream src = input; FileOutputStream dst = new FileOutputStream(tmpFile)) {
            int read;
            while ((read = src.read(buffer)) > 0) {
                written += read;
                if (written > MAX_SINGLE_FILE_BYTES) {
                    throw new IOException(meta.displayName + " exceeds the 100 MiB attachment limit");
                }
                dst.write(buffer, 0, read);
            }
            dst.getFD().sync();
        } catch (Exception err) {
            tmpFile.delete();
            destFile.delete();
            if (err instanceof IOException) {
                throw (IOException) err;
            }
            throw new IOException(err.getMessage(), err);
        }

        if (!tmpFile.renameTo(destFile)) {
            tmpFile.delete();
            destFile.delete();
            throw new IOException("Failed finalizing attachment " + meta.displayName);
        }
        return destFile;
    }

    private static final class DocumentMeta {
        final String displayName;
        final Long sizeBytes;

        DocumentMeta(String displayName, Long sizeBytes) {
            this.displayName = displayName;
            this.sizeBytes = sizeBytes;
        }
    }

    private DocumentMeta queryDocumentMeta(Uri uri) {
        String fallbackName = "attachment-" + System.currentTimeMillis();
        String[] projection = {OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE};
        try (Cursor cursor = appContext.getContentResolver().query(uri, projection, null, null, null)) {
            if (cursor != null && cursor.moveToFirst()) {
                int nameIdx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                int sizeIdx = cursor.getColumnIndex(OpenableColumns.SIZE);
                String name = fallbackName;
                if (nameIdx >= 0 && !cursor.isNull(nameIdx)) {
                    String raw = cursor.getString(nameIdx);
                    if (raw != null && !raw.trim().isEmpty()) {
                        name = raw;
                    }
                }
                Long size = null;
                if (sizeIdx >= 0 && !cursor.isNull(sizeIdx)) {
                    long val = cursor.getLong(sizeIdx);
                    if (val >= 0L) {
                        size = val;
                    }
                }
                return new DocumentMeta(name, size);
            }
        } catch (Exception ignored) {
        }
        String lastSeg = uri.getLastPathSegment();
        return new DocumentMeta(lastSeg != null ? lastSeg : fallbackName, null);
    }

    public static String sanitizeFilename(String raw) {
        if (raw == null) {
            return "attachment";
        }
        int slash = Math.max(raw.lastIndexOf('/'), raw.lastIndexOf('\\'));
        String leaf = (slash >= 0) ? raw.substring(slash + 1) : raw;
        StringBuilder cleaned = new StringBuilder(Math.min(leaf.length(), MAX_FILENAME_CHARS));
        for (int i = 0; i < leaf.length(); i++) {
            char ch = leaf.charAt(i);
            boolean allowed = Character.isLetterOrDigit(ch)
                    || ch == '.' || ch == '-' || ch == '_' || ch == ' ';
            cleaned.append(allowed ? ch : '_');
        }
        String trimmed = cleaned.toString().trim();
        while (trimmed.startsWith(".")) {
            trimmed = trimmed.substring(1);
        }
        if (trimmed.isEmpty()) {
            return "attachment";
        }
        if (trimmed.length() <= MAX_FILENAME_CHARS) {
            return trimmed;
        }
        int dotIdx = trimmed.lastIndexOf('.');
        if (dotIdx > 0 && dotIdx < trimmed.length() - 1) {
            String ext = trimmed.substring(dotIdx);
            if (ext.length() > 16) {
                ext = ext.substring(0, 16);
            }
            int stemLen = Math.max(1, MAX_FILENAME_CHARS - ext.length());
            return trimmed.substring(0, stemLen) + ext;
        }
        return trimmed.substring(0, MAX_FILENAME_CHARS);
    }
}
