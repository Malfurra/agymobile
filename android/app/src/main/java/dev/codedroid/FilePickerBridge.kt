package dev.codedroid

import android.content.ActivityNotFoundException
import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import android.util.Log
import androidx.activity.ComponentActivity
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContracts
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONArray
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.security.SecureRandom
import java.util.Locale

/**
 * Bridges Android's Storage Access Framework (`OpenDocument` / `OpenMultipleDocuments`
 * allowing any MIME type) into `$PREFIX/tmp/attachments/` so `agy` can inspect any
 * user-chosen file regardless of provider authority (`content://`).
 */
class FilePickerBridge(
    private val activity: ComponentActivity,
    private val attachmentsDirProvider: () -> File,
    private val onFilesReady: (pathsJson: String) -> Unit,
    private val onCancelled: () -> Unit,
    private val onError: (message: String) -> Unit
) {
    private val appContext: Context = activity.applicationContext
    private val rng = SecureRandom()

    private val singleLauncher: ActivityResultLauncher<Array<String>> =
        activity.registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
            handleSelectedUris(if (uri != null) listOf(uri) else emptyList())
        }

    private val multiLauncher: ActivityResultLauncher<Array<String>> =
        activity.registerForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
            handleSelectedUris(uris)
        }

    fun open(allowMultiple: Boolean) {
        val mimeTypes = arrayOf("*/*")
        try {
            if (allowMultiple) {
                multiLauncher.launch(mimeTypes)
            } else {
                singleLauncher.launch(mimeTypes)
            }
        } catch (_: ActivityNotFoundException) {
            onCancelled()
            onError("No system file picker available on this device.")
        }
    }

    private fun handleSelectedUris(uris: List<Uri>) {
        if (uris.isEmpty()) {
            onCancelled()
            return
        }
        val targetList = uris.take(MAX_ATTACHMENTS_PER_PICK)
        activity.lifecycleScope.launch {
            val imported = mutableListOf<String>()
            val failures = mutableListOf<String>()

            withContext(Dispatchers.IO) {
                val destDir = attachmentsDirProvider()
                if (!destDir.exists()) {
                    destDir.mkdirs()
                }
                val canonicalRoot = destDir.canonicalPath + File.separator
                for (uri in targetList) {
                    try {
                        val copied = copyUriIntoSandbox(uri, destDir, canonicalRoot)
                        imported.add(copied.absolutePath)
                    } catch (err: Exception) {
                        Log.w(TAG, "Failed importing picked document: ${err.message}")
                        failures.add(err.message ?: "Failed to copy selected file")
                    }
                }
            }

            if (imported.isNotEmpty()) {
                onFilesReady(JSONArray(imported).toString())
            } else {
                onCancelled()
            }
            if (failures.isNotEmpty()) {
                onError(failures.first())
            }
        }
    }

    private fun copyUriIntoSandbox(uri: Uri, destDir: File, canonicalRoot: String): File {
        val meta = queryDocumentMeta(uri)
        if (meta.sizeBytes != null && meta.sizeBytes > MAX_SINGLE_FILE_BYTES) {
            throw IOException("${meta.displayName} exceeds the 100 MiB attachment limit")
        }

        val safeName = sanitizeFilename(meta.displayName)
        val prefix = String.format(Locale.US, "%08x", rng.nextInt())
        val destFile = File(destDir, "$prefix-$safeName")
        val canonicalDest = destFile.canonicalPath
        if (!canonicalDest.startsWith(canonicalRoot)) {
            throw SecurityException("Invalid destination attachment path")
        }

        val input = appContext.contentResolver.openInputStream(uri)
            ?: throw IOException("Unable to open ${meta.displayName}")

        val tmpFile = File(destDir, ".tmp-$prefix-$safeName")
        var written = 0L
        val buffer = ByteArray(COPY_BUFFER_BYTES)
        try {
            input.use { src ->
                FileOutputStream(tmpFile).use { dst ->
                    while (true) {
                        val read = src.read(buffer)
                        if (read <= 0) break
                        written += read
                        if (written > MAX_SINGLE_FILE_BYTES) {
                            throw IOException("${meta.displayName} exceeds the 100 MiB attachment limit")
                        }
                        dst.write(buffer, 0, read)
                    }
                    dst.fd.sync()
                }
            }
            if (!tmpFile.renameTo(destFile)) {
                throw IOException("Failed finalizing attachment ${meta.displayName}")
            }
            return destFile
        } catch (err: Exception) {
            tmpFile.delete()
            destFile.delete()
            throw err
        }
    }

    private data class DocumentMeta(val displayName: String, val sizeBytes: Long?)

    private fun queryDocumentMeta(uri: Uri): DocumentMeta {
        val fallbackName = "attachment-${System.currentTimeMillis()}"
        val projection = arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE)
        appContext.contentResolver.query(uri, projection, null, null, null)?.use { cursor ->
            if (cursor.moveToFirst()) {
                val nameIdx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                val sizeIdx = cursor.getColumnIndex(OpenableColumns.SIZE)
                val name = if (nameIdx >= 0 && !cursor.isNull(nameIdx)) {
                    cursor.getString(nameIdx)?.takeIf { it.isNotBlank() } ?: fallbackName
                } else {
                    fallbackName
                }
                val size = if (sizeIdx >= 0 && !cursor.isNull(sizeIdx)) {
                    cursor.getLong(sizeIdx).takeIf { it >= 0L }
                } else {
                    null
                }
                return DocumentMeta(displayName = name, sizeBytes = size)
            }
        }
        return DocumentMeta(displayName = uri.lastPathSegment ?: fallbackName, sizeBytes = null)
    }

    companion object {
        private const val TAG = "CodeDroidPicker"
        private const val COPY_BUFFER_BYTES = 16 * 1024
        private const val MAX_ATTACHMENTS_PER_PICK = 64
        private const val MAX_SINGLE_FILE_BYTES = 100L * 1024L * 1024L
        private const val MAX_FILENAME_CHARS = 96

        fun sanitizeFilename(raw: String): String {
            val leaf = raw.substringAfterLast('/').substringAfterLast('\\')
            val cleaned = buildString(leaf.length.coerceAtMost(MAX_FILENAME_CHARS)) {
                for (ch in leaf) {
                    val allowed = ch.isLetterOrDigit() || ch == '.' || ch == '-' || ch == '_' || ch == ' '
                    append(if (allowed) ch else '_')
                }
            }.trim().trimStart('.')

            if (cleaned.isEmpty()) {
                return "attachment"
            }
            if (cleaned.length <= MAX_FILENAME_CHARS) {
                return cleaned
            }
            val dotIdx = cleaned.lastIndexOf('.')
            return if (dotIdx in 1 until cleaned.length - 1) {
                val ext = cleaned.substring(dotIdx).take(16)
                val stem = cleaned.substring(0, (MAX_FILENAME_CHARS - ext.length).coerceAtLeast(1))
                stem + ext
            } else {
                cleaned.take(MAX_FILENAME_CHARS)
            }
        }
    }
}
