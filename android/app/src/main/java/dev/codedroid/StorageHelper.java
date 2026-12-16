package dev.codedroid;

import android.Manifest;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.res.AssetManager;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;
import android.provider.Settings;
import java.io.BufferedInputStream;
import java.io.BufferedOutputStream;
import java.io.ByteArrayOutputStream;
import java.io.File;
import java.io.FileInputStream;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.zip.ZipEntry;
import java.util.zip.ZipInputStream;

/**
 * Pure Java asset extraction and storage permission helper.
 */
public final class StorageHelper {
    private static final String ASSET_VSCODE_WEB = "vscode-web";
    private static final String ASSET_AGY = "agy";
    private static final String ASSET_AGY_BIN = "agy-bin";
    private static final String AGY_XZ_ASSET = "agy-bin/agy.bin.xz";
    private static final String ASSET_RUNTIMES = "runtimes";
    private static final String ASSET_UBUNTU = "ubuntu";
    private static final String UBUNTU_ROOTFS_XZ_ASSET = "ubuntu/ubuntu-24.04-rootfs.tar.xz";
    private static final String UBUNTU_ROOTFS_GZ_ASSET = "ubuntu/ubuntu-24.04-rootfs.tar.gz";
    private static final String STAMP_FILE_NAME = ".codedroid-asset-stamp";
    private static final String HEAVY_STAMP_FILE_NAME = ".codedroid-heavy-runtimes-stamp";
    private static final int COPY_BUFFER_BYTES = 128 * 1024;
    private static final long DEFAULT_STALE_ATTACHMENT_AGE_MS = 24L * 60L * 60L * 1000L;

    public interface ProgressCallback {
        void onProgress(String message);
    }

    private StorageHelper() {}

    public static String[] legacyStoragePermissions() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            return new String[]{Manifest.permission.READ_EXTERNAL_STORAGE};
        }
        return new String[]{
                Manifest.permission.READ_EXTERNAL_STORAGE,
                Manifest.permission.WRITE_EXTERNAL_STORAGE
        };
    }

    public static SandboxPaths resolvePaths(Context context) {
        File appFiles = context.getFilesDir();
        File prefixDir = new File(appFiles, "prefix");
        File webRootDir = new File(appFiles, "vscode-web");
        File agyRuntimeDir = new File(prefixDir, "lib/agy");
        File extensionsDir = new File(appFiles, "extensions");
        File attachmentsDir = new File(prefixDir, "tmp/attachments");
        File workspaceDir = resolveDefaultWorkspace(context);

        File[] dirs = {prefixDir, webRootDir, agyRuntimeDir, extensionsDir, attachmentsDir, workspaceDir};
        for (File dir : dirs) {
            if (!dir.exists()) {
                dir.mkdirs();
            }
        }

        return new SandboxPaths(
                new File(context.getApplicationInfo().nativeLibraryDir),
                prefixDir,
                webRootDir,
                agyRuntimeDir,
                extensionsDir,
                attachmentsDir,
                workspaceDir
        );
    }

    public static boolean hasAllFilesAccess(Context context) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            return Environment.isExternalStorageManager();
        }
        for (String perm : legacyStoragePermissions()) {
            if (context.checkSelfPermission(perm) != PackageManager.PERMISSION_GRANTED) {
                return false;
            }
        }
        return true;
    }

    public static Intent buildManageAllFilesIntent(Context context) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            Intent specific = new Intent(
                    Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION,
                    Uri.parse("package:" + context.getPackageName())
            );
            if (specific.resolveActivity(context.getPackageManager()) != null) {
                return specific;
            }
            return new Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION);
        }
        return new Intent(
                Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                Uri.parse("package:" + context.getPackageName())
        );
    }

    public static void ensureAssetsExtracted(
            Context context,
            SandboxPaths paths,
            ProgressCallback onProgress
    ) throws IOException {
        AssetManager assets = context.getAssets();
        String stamp = computeBuildStamp(context);
        byte[] buffer = new byte[COPY_BUFFER_BYTES];

        if (hasAssetEntries(assets, ASSET_VSCODE_WEB) && !matchesStamp(paths.webRootDir, stamp)) {
            onProgress.onProgress("Preparing Singularity UI…");
            extractAssetDirectory(assets, ASSET_VSCODE_WEB, paths.webRootDir, stamp, buffer);
        }

        if (hasAssetEntries(assets, ASSET_AGY) && !matchesStamp(paths.agyRuntimeDir, stamp)) {
            onProgress.onProgress("Preparing certificates & core…");
            extractAssetDirectory(assets, ASSET_AGY, paths.agyRuntimeDir, stamp, buffer);
        }

        extractCompressedAgyBinaryIfNeeded(assets, paths, stamp, buffer, onProgress);

        File runtimesDir = new File(paths.prefixDir, "lib/runtimes");
        if (hasAssetEntries(assets, ASSET_RUNTIMES) && !matchesStamp(runtimesDir, stamp)) {
            onProgress.onProgress("Preparing core runtimes…");
            extractFastRuntimes(assets, runtimesDir, stamp, buffer);
        }
    }

    public static void ensureHeavyRuntimesExtracted(Context context, SandboxPaths paths) throws IOException {
        AssetManager assets = context.getAssets();
        byte[] buffer = new byte[COPY_BUFFER_BYTES];

        // Stage bundled Ubuntu 24.04 LTS base rootfs tarball in background when not yet installed.
        // Preserves user-installed apt packages across app updates when `.ubuntu-ready` exists.
        stageUbuntuRootfsTarballIfNeeded(assets, paths, buffer);

        if (!hasAssetEntries(assets, ASSET_RUNTIMES)) {
            return;
        }
        String stamp = computeBuildStamp(context);
        File runtimesDir = new File(paths.prefixDir, "lib/runtimes");
        if (!runtimesDir.exists()) {
            runtimesDir.mkdirs();
        }
        if (matchesNamedStamp(runtimesDir, HEAVY_STAMP_FILE_NAME, stamp)) {
            return;
        }

        String[] children = assets.list(ASSET_RUNTIMES);
        if (children == null) {
            return;
        }
        for (String child : children) {
            String assetPath = ASSET_RUNTIMES + "/" + child;
            if ("go-stdlib.zip".equals(child)) {
                File goDir = new File(paths.prefixDir, "lib/go");
                deleteRecursively(new File(goDir, "src"));
                deleteRecursively(new File(goDir, "pkg/include"));
                extractZipAsset(assets, assetPath, goDir, buffer, false);
            } else if ("npm.zip".equals(child)) {
                File npmDir = new File(paths.prefixDir, "lib/npm");
                extractZipAsset(assets, assetPath, npmDir, buffer, true);
            }
        }
        writeUtf8File(new File(runtimesDir, HEAVY_STAMP_FILE_NAME), stamp);
    }

    private static void extractCompressedAgyBinaryIfNeeded(
            AssetManager assets,
            SandboxPaths paths,
            String stamp,
            byte[] buffer,
            ProgressCallback onProgress
    ) throws IOException {
        if (new File(paths.nativeLibDir, "libagy.so").isFile()) {
            return;
        }
        if (!hasAssetEntries(assets, ASSET_AGY_BIN)) {
            return;
        }
        File agyBinDir = new File(paths.prefixDir, "lib/agy-bin");
        File destBin = new File(agyBinDir, "agy");
        if (destBin.isFile() && destBin.length() > 1_000_000L && matchesStamp(agyBinDir, stamp)) {
            destBin.setExecutable(true, false);
            return;
        }

        File xzBin = new File(paths.nativeLibDir, "libxz.so");
        if (!xzBin.isFile()) {
            throw new IOException("Missing libxz.so required to unpack compressed Antigravity engine");
        }
        if (!agyBinDir.exists() && !agyBinDir.mkdirs()) {
            throw new IOException("Unable to create agy-bin directory: " + agyBinDir.getAbsolutePath());
        }

        onProgress.onProgress("Unpacking Antigravity engine (first run only)…");

        File partBin = new File(agyBinDir, "agy.part");
        File errLog = new File(agyBinDir, "xz-unpack.err");
        if (partBin.exists()) partBin.delete();
        if (errLog.exists()) errLog.delete();

        ProcessBuilder pb = new ProcessBuilder(xzBin.getAbsolutePath(), "-d", "-c");
        pb.environment().put("LD_LIBRARY_PATH", paths.nativeLibDir.getAbsolutePath());
        pb.environment().remove("LD_PRELOAD");
        pb.redirectOutput(partBin);
        pb.redirectError(errLog);

        Process proc = pb.start();
        try (InputStream assetIn = new BufferedInputStream(assets.open(AGY_XZ_ASSET), COPY_BUFFER_BYTES);
             OutputStream procIn = new BufferedOutputStream(proc.getOutputStream(), COPY_BUFFER_BYTES)) {
            int read;
            while ((read = assetIn.read(buffer)) != -1) {
                procIn.write(buffer, 0, read);
            }
            procIn.flush();
        } catch (IOException ioErr) {
            proc.destroyForcibly();
            partBin.delete();
            errLog.delete();
            throw ioErr;
        }

        int exitCode;
        try {
            exitCode = proc.waitFor();
        } catch (InterruptedException ie) {
            Thread.currentThread().interrupt();
            proc.destroyForcibly();
            partBin.delete();
            errLog.delete();
            throw new IOException("Interrupted while unpacking Antigravity engine", ie);
        }

        String stderrText = errLog.isFile() ? readUtf8File(errLog).trim() : "";
        errLog.delete();

        if (exitCode != 0 || !partBin.isFile() || partBin.length() < 1_000_000L) {
            partBin.delete();
            throw new IOException("Failed to unpack Antigravity engine (xz exit " + exitCode + "): " + stderrText);
        }

        partBin.setExecutable(true, false);
        if (destBin.exists()) {
            destBin.delete();
        }
        if (!partBin.renameTo(destBin)) {
            partBin.delete();
            throw new IOException("Failed to finalize unpacked Antigravity binary");
        }
        destBin.setExecutable(true, false);
        writeUtf8File(new File(agyBinDir, STAMP_FILE_NAME), stamp);
    }

    private static void stageUbuntuRootfsTarballIfNeeded(
            AssetManager assets,
            SandboxPaths paths,
            byte[] buffer
    ) throws IOException {
        if (!hasAssetEntries(assets, ASSET_UBUNTU)) {
            return;
        }
        File ubuntuReadyStamp = new File(paths.prefixDir, "ubuntu-24.04/.ubuntu-ready");
        if (ubuntuReadyStamp.isFile()) {
            return;
        }
        File tmpDir = new File(paths.prefixDir, "tmp");
        if (!tmpDir.exists()) {
            tmpDir.mkdirs();
        }

        String assetName = null;
        String destName = null;
        String[] entries = assets.list(ASSET_UBUNTU);
        if (entries != null) {
            for (String e : entries) {
                if ("ubuntu-24.04-rootfs.tar.xz".equals(e)) {
                    assetName = UBUNTU_ROOTFS_XZ_ASSET;
                    destName = "ubuntu-24.04-rootfs.tar.xz";
                    break;
                }
            }
            if (assetName == null) {
                for (String e : entries) {
                    if ("ubuntu-24.04-rootfs.tar.gz".equals(e)) {
                        assetName = UBUNTU_ROOTFS_GZ_ASSET;
                        destName = "ubuntu-24.04-rootfs.tar.gz";
                        break;
                    }
                }
            }
        }
        if (assetName == null || destName == null) {
            return;
        }

        File destTar = new File(tmpDir, destName);
        if (destTar.isFile() && destTar.length() > 1024 * 1024) {
            return;
        }
        File partTar = new File(tmpDir, destName + ".part");
        try (InputStream in = new BufferedInputStream(assets.open(assetName), COPY_BUFFER_BYTES);
             BufferedOutputStream out = new BufferedOutputStream(new FileOutputStream(partTar), COPY_BUFFER_BYTES)) {
            int read;
            while ((read = in.read(buffer)) != -1) {
                out.write(buffer, 0, read);
            }
            out.flush();
        } catch (IOException err) {
            partTar.delete();
            throw err;
        }
        if (destTar.exists()) {
            destTar.delete();
        }
        if (!partTar.renameTo(destTar)) {
            partTar.delete();
            throw new IOException("Failed to finalize staged Ubuntu 24.04 rootfs archive");
        }
    }

    public static void clearStaleAttachments(File attachmentsDir) {
        clearStaleAttachments(attachmentsDir, DEFAULT_STALE_ATTACHMENT_AGE_MS);
    }

    public static void clearStaleAttachments(File attachmentsDir, long maxAgeMs) {
        if (!attachmentsDir.isDirectory()) {
            return;
        }
        File[] files = attachmentsDir.listFiles();
        if (files == null) {
            return;
        }
        long cutoff = System.currentTimeMillis() - maxAgeMs;
        for (File entry : files) {
            long mod = entry.lastModified();
            if (mod >= 1L && mod < cutoff) {
                if (entry.isFile()) {
                    entry.delete();
                } else if (entry.isDirectory() && entry.getName().startsWith("run-")) {
                    deleteRecursively(entry);
                }
            }
        }
    }

    private static File resolveDefaultWorkspace(Context context) {
        if (hasAllFilesAccess(context)) {
            File shared = new File(Environment.getExternalStorageDirectory(), "CodeDroid");
            if ((shared.isDirectory() || shared.mkdirs()) && shared.canWrite()) {
                return shared;
            }
        }
        File fallback = new File(context.getFilesDir(), "workspace");
        if (!fallback.exists()) {
            fallback.mkdirs();
        }
        return fallback;
    }

    @SuppressWarnings("deprecation")
    private static String computeBuildStamp(Context context) {
        try {
            PackageInfo info;
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                info = context.getPackageManager().getPackageInfo(
                        context.getPackageName(),
                        PackageManager.PackageInfoFlags.of(0)
                );
            } else {
                info = context.getPackageManager().getPackageInfo(context.getPackageName(), 0);
            }
            long code = (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P)
                    ? info.getLongVersionCode()
                    : info.versionCode;
            String versionName = info.versionName != null ? info.versionName : "0";
            return code + ":" + versionName + ":" + info.lastUpdateTime;
        } catch (PackageManager.NameNotFoundException err) {
            return "0:0:0";
        }
    }

    private static boolean hasAssetEntries(AssetManager assets, String path) {
        try {
            String[] list = assets.list(path);
            return list != null && list.length > 0;
        } catch (IOException err) {
            return false;
        }
    }

    private static boolean matchesStamp(File dir, String expected) {
        return matchesNamedStamp(dir, STAMP_FILE_NAME, expected);
    }

    private static boolean matchesNamedStamp(File dir, String fileName, String expected) {
        File stampFile = new File(dir, fileName);
        if (!stampFile.isFile()) {
            return false;
        }
        try {
            return readUtf8File(stampFile).trim().equals(expected);
        } catch (IOException err) {
            return false;
        }
    }

    private static void extractFastRuntimes(
            AssetManager assets,
            File runtimesDir,
            String stamp,
            byte[] buffer
    ) throws IOException {
        if (!runtimesDir.exists() && !runtimesDir.mkdirs()) {
            throw new IOException("Unable to create runtimes directory: " + runtimesDir.getAbsolutePath());
        }
        String[] children = assets.list(ASSET_RUNTIMES);
        if (children == null) {
            return;
        }
        String canonicalRuntimesPrefix = runtimesDir.getCanonicalPath() + File.separator;
        for (String child : children) {
            if ("go-stdlib.zip".equals(child) || "npm.zip".equals(child)) {
                continue;
            }
            copyAssetTree(
                    assets,
                    ASSET_RUNTIMES + "/" + child,
                    new File(runtimesDir, child),
                    canonicalRuntimesPrefix,
                    buffer
            );
        }
        writeUtf8File(new File(runtimesDir, STAMP_FILE_NAME), stamp);
    }

    private static void extractZipAsset(
            AssetManager assets,
            String assetPath,
            File destRoot,
            byte[] buffer,
            boolean cleanDest
    ) throws IOException {
        if (cleanDest && destRoot.exists()) {
            deleteRecursively(destRoot);
        }
        if (!destRoot.mkdirs() && !destRoot.isDirectory()) {
            throw new IOException("Unable to create zip extraction root: " + destRoot.getAbsolutePath());
        }
        String canonicalRoot = destRoot.getCanonicalPath();
        String canonicalPrefix = canonicalRoot + File.separator;

        try (ZipInputStream zis = new ZipInputStream(
                new BufferedInputStream(assets.open(assetPath), COPY_BUFFER_BYTES))) {
            ZipEntry entry;
            while ((entry = zis.getNextEntry()) != null) {
                String rawName = entry.getName().replace('\\', '/');
                while (rawName.startsWith("/")) {
                    rawName = rawName.substring(1);
                }
                if (rawName.isEmpty() || containsParentTraversal(rawName)) {
                    zis.closeEntry();
                    continue;
                }
                File target = new File(destRoot, rawName);
                String canonicalTarget = target.getCanonicalPath();
                if (!canonicalTarget.equals(canonicalRoot) && !canonicalTarget.startsWith(canonicalPrefix)) {
                    zis.closeEntry();
                    throw new SecurityException("Blocked zip-slip entry in " + assetPath + ": " + rawName);
                }
                if (entry.isDirectory()) {
                    if (!target.exists()) {
                        target.mkdirs();
                    }
                } else {
                    File parent = target.getParentFile();
                    if (parent != null && !parent.exists() && !parent.mkdirs()) {
                        throw new IOException("Unable to create parent dir: " + parent.getAbsolutePath());
                    }
                    try (BufferedOutputStream fos = new BufferedOutputStream(
                            new FileOutputStream(target), COPY_BUFFER_BYTES)) {
                        int read;
                        while ((read = zis.read(buffer)) > 0) {
                            fos.write(buffer, 0, read);
                        }
                    }
                }
                zis.closeEntry();
            }
        }
    }

    private static boolean containsParentTraversal(String path) {
        for (String seg : path.split("/")) {
            if ("..".equals(seg)) {
                return true;
            }
        }
        return false;
    }

    private static void extractAssetDirectory(
            AssetManager assets,
            String assetRoot,
            File destRoot,
            String stamp,
            byte[] buffer
    ) throws IOException {
        if (destRoot.exists()) {
            deleteRecursively(destRoot);
        }
        if (!destRoot.mkdirs() && !destRoot.isDirectory()) {
            throw new IOException("Unable to create extraction directory: " + destRoot.getAbsolutePath());
        }
        String canonicalPrefix = destRoot.getCanonicalPath() + File.separator;
        copyAssetTree(assets, assetRoot, destRoot, canonicalPrefix, buffer);
        writeUtf8File(new File(destRoot, STAMP_FILE_NAME), stamp);
    }

    private static void copyAssetTree(
            AssetManager assets,
            String assetPath,
            File destPath,
            String canonicalPrefix,
            byte[] buffer
    ) throws IOException {
        String[] children = assets.list(assetPath);
        if (children != null && children.length > 0) {
            if (!destPath.exists() && !destPath.mkdirs()) {
                throw new IOException("Unable to create directory: " + destPath.getAbsolutePath());
            }
            for (String child : children) {
                copyAssetTree(
                        assets,
                        assetPath + "/" + child,
                        new File(destPath, child),
                        canonicalPrefix,
                        buffer
                );
            }
            return;
        }

        String canonicalDest = destPath.getCanonicalPath();
        if (!canonicalDest.startsWith(canonicalPrefix)) {
            throw new SecurityException("Blocked asset path traversal attempt: " + assetPath);
        }
        File parent = destPath.getParentFile();
        if (parent != null && !parent.exists() && !parent.mkdirs()) {
            throw new IOException("Unable to create parent directory: " + parent.getAbsolutePath());
        }

        InputStream opened;
        try {
            opened = assets.open(assetPath);
        } catch (IOException openErr) {
            // AssetManager.list() returns an empty array for both files and empty folders.
            return;
        }

        try (InputStream src = opened) {
            File tmpFile = new File(parent, ".tmp-" + destPath.getName());
            try (FileOutputStream dst = new FileOutputStream(tmpFile)) {
                int read;
                while ((read = src.read(buffer)) > 0) {
                    dst.write(buffer, 0, read);
                }
                dst.getFD().sync();
            }
            if (destPath.exists()) {
                destPath.delete();
            }
            if (!tmpFile.renameTo(destPath)) {
                tmpFile.delete();
                throw new IOException("Failed to finalize extracted asset: " + destPath.getAbsolutePath());
            }
        }
    }

    private static void deleteRecursively(File target) {
        if (target == null || !target.exists()) {
            return;
        }
        if (target.isDirectory()) {
            File[] children = target.listFiles();
            if (children != null) {
                for (File child : children) {
                    deleteRecursively(child);
                }
            }
        }
        target.delete();
    }

    private static String readUtf8File(File file) throws IOException {
        try (FileInputStream fis = new FileInputStream(file);
             ByteArrayOutputStream baos = new ByteArrayOutputStream()) {
            byte[] buf = new byte[4096];
            int n;
            while ((n = fis.read(buf)) > 0) {
                baos.write(buf, 0, n);
            }
            return new String(baos.toByteArray(), StandardCharsets.UTF_8);
        }
    }

    private static void writeUtf8File(File file, String content) throws IOException {
        try (FileOutputStream fos = new FileOutputStream(file)) {
            fos.write(content.getBytes(StandardCharsets.UTF_8));
        }
    }
}
