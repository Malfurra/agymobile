package dev.codedroid

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.AssetManager
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.Settings
import androidx.core.content.ContextCompat
import java.io.BufferedInputStream
import java.io.BufferedOutputStream
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.util.zip.ZipInputStream

data class SandboxPaths(
    val nativeLibDir: File,
    val prefixDir: File,
    val webRootDir: File,
    val agyRuntimeDir: File,
    val extensionsDir: File,
    val attachmentsDir: File,
    val defaultWorkspaceDir: File
)

object StorageHelper {
    private const val ASSET_VSCODE_WEB = "vscode-web"
    private const val ASSET_AGY = "agy"
    private const val ASSET_RUNTIMES = "runtimes"
    private const val STAMP_FILE_NAME = ".codedroid-asset-stamp"
    private const val HEAVY_STAMP_FILE_NAME = ".codedroid-heavy-runtimes-stamp"
    private const val COPY_BUFFER_BYTES = 128 * 1024
    private const val DEFAULT_STALE_ATTACHMENT_AGE_MS = 24L * 60L * 60L * 1000L

    val legacyStoragePermissions: Array<String> =
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            arrayOf(Manifest.permission.READ_EXTERNAL_STORAGE)
        } else {
            arrayOf(
                Manifest.permission.READ_EXTERNAL_STORAGE,
                Manifest.permission.WRITE_EXTERNAL_STORAGE
            )
        }

    fun resolvePaths(context: Context): SandboxPaths {
        val appFiles = context.filesDir
        val prefixDir = File(appFiles, "prefix")
        val webRootDir = File(appFiles, "vscode-web")
        val agyRuntimeDir = File(prefixDir, "lib/agy")
        val extensionsDir = File(appFiles, "extensions")
        val attachmentsDir = File(prefixDir, "tmp/attachments")
        val workspaceDir = resolveDefaultWorkspace(context)

        listOf(prefixDir, webRootDir, agyRuntimeDir, extensionsDir, attachmentsDir, workspaceDir)
            .forEach { dir -> if (!dir.exists()) dir.mkdirs() }

        return SandboxPaths(
            nativeLibDir = File(context.applicationInfo.nativeLibraryDir),
            prefixDir = prefixDir,
            webRootDir = webRootDir,
            agyRuntimeDir = agyRuntimeDir,
            extensionsDir = extensionsDir,
            attachmentsDir = attachmentsDir,
            defaultWorkspaceDir = workspaceDir
        )
    }

    fun hasAllFilesAccess(context: Context): Boolean {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            Environment.isExternalStorageManager()
        } else {
            legacyStoragePermissions.all { perm ->
                ContextCompat.checkSelfPermission(context, perm) == PackageManager.PERMISSION_GRANTED
            }
        }
    }

    fun buildManageAllFilesIntent(context: Context): Intent {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val specific = Intent(
                Settings.ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION,
                Uri.parse("package:${context.packageName}")
            )
            if (specific.resolveActivity(context.packageManager) != null) {
                return specific
            }
            return Intent(Settings.ACTION_MANAGE_ALL_FILES_ACCESS_PERMISSION)
        }
        return Intent(
            Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
            Uri.parse("package:${context.packageName}")
        )
    }

    /**
     * Extracts bundled `vscode-web` and `agy` assets into internal storage once per
     * installed APK update. Extraction is skipped cleanly when an asset slot is empty
     * (for instance, when `agy` is packaged natively as `jniLibs/arm64-v8a/libagy.so`).
     */
    fun ensureAssetsExtracted(
        context: Context,
        paths: SandboxPaths,
        onProgress: (String) -> Unit
    ) {
        val assets = context.assets
        val stamp = computeBuildStamp(context)
        val buffer = ByteArray(COPY_BUFFER_BYTES)

        if (hasAssetEntries(assets, ASSET_VSCODE_WEB) && !matchesStamp(paths.webRootDir, stamp)) {
            onProgress("Preparing Singularity UI…")
            extractAssetDirectory(assets, ASSET_VSCODE_WEB, paths.webRootDir, stamp, buffer)
        }

        if (hasAssetEntries(assets, ASSET_AGY) && !matchesStamp(paths.agyRuntimeDir, stamp)) {
            onProgress("Preparing certificates & core…")
            extractAssetDirectory(assets, ASSET_AGY, paths.agyRuntimeDir, stamp, buffer)
        }

        val runtimesDir = File(paths.prefixDir, "lib/runtimes")
        if (hasAssetEntries(assets, ASSET_RUNTIMES) && !matchesStamp(runtimesDir, stamp)) {
            onProgress("Preparing core runtimes…")
            extractFastRuntimes(assets, runtimesDir, stamp, buffer)
        }
    }

    /**
     * Unpacks large multi-thousand-file stdlib zips (`go-stdlib.zip`, `npm.zip`)
     * asynchronously AFTER the UI is already interactive so cold boot stays sub-second.
     * Preserves `lib/go/bin` and `lib/go/pkg/tool` symlinks created by Rust bootstrap.
     */
    fun ensureHeavyRuntimesExtracted(context: Context, paths: SandboxPaths) {
        val assets = context.assets
        if (!hasAssetEntries(assets, ASSET_RUNTIMES)) return
        val stamp = computeBuildStamp(context)
        val runtimesDir = File(paths.prefixDir, "lib/runtimes")
        if (!runtimesDir.exists()) runtimesDir.mkdirs()
        if (matchesNamedStamp(runtimesDir, HEAVY_STAMP_FILE_NAME, stamp)) return

        val children = assets.list(ASSET_RUNTIMES) ?: return
        val buffer = ByteArray(COPY_BUFFER_BYTES)
        for (child in children) {
            val assetPath = "$ASSET_RUNTIMES/$child"
            when (child) {
                "go-stdlib.zip" -> {
                    val goDir = File(paths.prefixDir, "lib/go")
                    // Clean only stdlib source dirs so Rust's bin/ and pkg/tool/ symlinks stay intact.
                    File(goDir, "src").deleteRecursively()
                    File(goDir, "pkg/include").deleteRecursively()
                    extractZipAsset(assets, assetPath, goDir, buffer, cleanDest = false)
                }
                "npm.zip" -> {
                    val npmDir = File(paths.prefixDir, "lib/npm")
                    extractZipAsset(assets, assetPath, npmDir, buffer, cleanDest = true)
                }
            }
        }
        File(runtimesDir, HEAVY_STAMP_FILE_NAME).writeText(stamp, Charsets.UTF_8)
    }

    fun clearStaleAttachments(
        attachmentsDir: File,
        maxAgeMs: Long = DEFAULT_STALE_ATTACHMENT_AGE_MS
    ) {
        if (!attachmentsDir.isDirectory) return
        val cutoff = System.currentTimeMillis() - maxAgeMs
        attachmentsDir.listFiles()?.forEach { entry ->
            if (entry.isFile && entry.lastModified() in 1 until cutoff) {
                entry.delete()
            } else if (entry.isDirectory && entry.name.startsWith("run-") && entry.lastModified() in 1 until cutoff) {
                entry.deleteRecursively()
            }
        }
    }

    private fun resolveDefaultWorkspace(context: Context): File {
        if (hasAllFilesAccess(context)) {
            val shared = File(Environment.getExternalStorageDirectory(), "CodeDroid")
            if ((shared.isDirectory || shared.mkdirs()) && shared.canWrite()) {
                return shared
            }
        }
        return File(context.filesDir, "workspace").apply {
            if (!exists()) mkdirs()
        }
    }

    private fun computeBuildStamp(context: Context): String {
        val info = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            context.packageManager.getPackageInfo(
                context.packageName,
                PackageManager.PackageInfoFlags.of(0)
            )
        } else {
            @Suppress("DEPRECATION")
            context.packageManager.getPackageInfo(context.packageName, 0)
        }
        val code = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            info.longVersionCode
        } else {
            @Suppress("DEPRECATION")
            info.versionCode.toLong()
        }
        val versionName = info.versionName ?: "0"
        return "$code:$versionName:${info.lastUpdateTime}"
    }

    private fun hasAssetEntries(assets: AssetManager, path: String): Boolean {
        val list = try {
            assets.list(path)
        } catch (_: IOException) {
            null
        }
        return !list.isNullOrEmpty()
    }

    private fun matchesStamp(dir: File, expected: String): Boolean {
        return matchesNamedStamp(dir, STAMP_FILE_NAME, expected)
    }

    private fun matchesNamedStamp(dir: File, fileName: String, expected: String): Boolean {
        val stampFile = File(dir, fileName)
        if (!stampFile.isFile) return false
        return try {
            stampFile.readText(Charsets.UTF_8).trim() == expected
        } catch (_: IOException) {
            false
        }
    }

    private fun extractFastRuntimes(
        assets: AssetManager,
        runtimesDir: File,
        stamp: String,
        buffer: ByteArray
    ) {
        if (!runtimesDir.exists() && !runtimesDir.mkdirs()) {
            throw IOException("Unable to create runtimes directory: ${runtimesDir.absolutePath}")
        }

        val children = assets.list(ASSET_RUNTIMES) ?: return
        val canonicalRuntimesPrefix = runtimesDir.canonicalPath + File.separator

        for (child in children) {
            if (child == "go-stdlib.zip" || child == "npm.zip") continue
            val assetPath = "$ASSET_RUNTIMES/$child"
            copyAssetTree(
                assets = assets,
                assetPath = assetPath,
                destPath = File(runtimesDir, child),
                canonicalPrefix = canonicalRuntimesPrefix,
                buffer = buffer
            )
        }

        File(runtimesDir, STAMP_FILE_NAME).writeText(stamp, Charsets.UTF_8)
    }

    private fun extractZipAsset(
        assets: AssetManager,
        assetPath: String,
        destRoot: File,
        buffer: ByteArray,
        cleanDest: Boolean = true
    ) {
        if (cleanDest && destRoot.exists()) {
            destRoot.deleteRecursively()
        }
        if (!destRoot.mkdirs() && !destRoot.isDirectory) {
            throw IOException("Unable to create zip extraction root: ${destRoot.absolutePath}")
        }
        val canonicalPrefix = destRoot.canonicalPath + File.separator

        ZipInputStream(BufferedInputStream(assets.open(assetPath), COPY_BUFFER_BYTES)).use { zis ->
            while (true) {
                val entry = zis.nextEntry ?: break
                val rawName = entry.name.replace('\\', '/').trimStart('/')
                if (rawName.isEmpty() || rawName.split('/').any { it == ".." }) {
                    zis.closeEntry()
                    continue
                }
                val target = File(destRoot, rawName)
                val canonicalTarget = target.canonicalPath
                if (canonicalTarget != destRoot.canonicalPath && !canonicalTarget.startsWith(canonicalPrefix)) {
                    zis.closeEntry()
                    throw SecurityException("Blocked zip-slip entry in $assetPath: $rawName")
                }
                if (entry.isDirectory) {
                    if (!target.exists()) target.mkdirs()
                } else {
                    target.parentFile?.let { parent ->
                        if (!parent.exists() && !parent.mkdirs()) {
                            throw IOException("Unable to create parent dir: ${parent.absolutePath}")
                        }
                    }
                    BufferedOutputStream(FileOutputStream(target), COPY_BUFFER_BYTES).use { fos ->
                        while (true) {
                            val read = zis.read(buffer)
                            if (read <= 0) break
                            fos.write(buffer, 0, read)
                        }
                    }
                }
                zis.closeEntry()
            }
        }
    }

    private fun extractAssetDirectory(
        assets: AssetManager,
        assetRoot: String,
        destRoot: File,
        stamp: String,
        buffer: ByteArray
    ) {
        if (destRoot.exists()) {
            destRoot.deleteRecursively()
        }
        if (!destRoot.mkdirs() && !destRoot.isDirectory) {
            throw IOException("Unable to create extraction directory: ${destRoot.absolutePath}")
        }
        val canonicalPrefix = destRoot.canonicalPath + File.separator
        copyAssetTree(assets, assetRoot, destRoot, canonicalPrefix, buffer)
        File(destRoot, STAMP_FILE_NAME).writeText(stamp, Charsets.UTF_8)
    }

    private fun copyAssetTree(
        assets: AssetManager,
        assetPath: String,
        destPath: File,
        canonicalPrefix: String,
        buffer: ByteArray
    ) {
        val children = assets.list(assetPath)
        if (!children.isNullOrEmpty()) {
            if (!destPath.exists() && !destPath.mkdirs()) {
                throw IOException("Unable to create directory: ${destPath.absolutePath}")
            }
            for (child in children) {
                copyAssetTree(
                    assets = assets,
                    assetPath = "$assetPath/$child",
                    destPath = File(destPath, child),
                    canonicalPrefix = canonicalPrefix,
                    buffer = buffer
                )
            }
            return
        }

        val canonicalDest = destPath.canonicalPath
        if (!canonicalDest.startsWith(canonicalPrefix)) {
            throw SecurityException("Blocked asset path traversal attempt: $assetPath")
        }
        destPath.parentFile?.let { parent ->
            if (!parent.exists() && !parent.mkdirs()) {
                throw IOException("Unable to create parent directory: ${parent.absolutePath}")
            }
        }

        val input = try {
            assets.open(assetPath)
        } catch (_: IOException) {
            // AssetManager.list() returns an empty array for both files and empty folders.
            return
        }

        val tmpFile = File(destPath.parentFile, ".tmp-${destPath.name}")
        input.use { src ->
            FileOutputStream(tmpFile).use { dst ->
                while (true) {
                    val read = src.read(buffer)
                    if (read <= 0) break
                    dst.write(buffer, 0, read)
                }
                dst.fd.sync()
            }
        }
        if (destPath.exists()) {
            destPath.delete()
        }
        if (!tmpFile.renameTo(destPath)) {
            tmpFile.delete()
            throw IOException("Failed to finalize extracted asset: ${destPath.absolutePath}")
        }
    }
}
