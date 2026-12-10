package dev.codedroid

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.graphics.Color
import android.net.Uri
import android.util.Log
import androidx.browser.customtabs.CustomTabColorSchemeParams
import androidx.browser.customtabs.CustomTabsIntent
import androidx.security.crypto.EncryptedSharedPreferences
import androidx.security.crypto.MasterKey
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.io.IOException
import java.security.GeneralSecurityException

/**
 * Manages subscription OAuth sessions on Android:
 * - Launches Chrome Custom Tabs for RFC 7636 PKCE / `agy auth login` handshakes.
 * - Handles `codedroid://auth/callback` and `codedroid://auth/done` deep links.
 * - Persists credentials in Android Keystore-backed `EncryptedSharedPreferences`
 *   synchronized with Rust's `$XDG_CONFIG_HOME/agy/credentials.json` (mode `0600`)
 *   strictly via in-process JNI calls.
 */
class AuthManager(context: Context) {
    private val appContext = context.applicationContext
    private val prefsLock = Any()

    @Volatile
    private var cachedPrefs: SharedPreferences? = null

    private fun securePrefs(): SharedPreferences {
        cachedPrefs?.let { return it }
        synchronized(prefsLock) {
            cachedPrefs?.let { return it }
            val created = try {
                openEncryptedPrefs()
            } catch (err: Exception) {
                if (err is GeneralSecurityException || err is IOException) {
                    Log.w(TAG, "Encrypted preferences unreadable; resetting stored OAuth credentials")
                    appContext.deleteSharedPreferences(PREFS_FILE)
                    openEncryptedPrefs()
                } else {
                    throw err
                }
            }
            cachedPrefs = created
            return created
        }
    }

    private fun openEncryptedPrefs(): SharedPreferences {
        val masterKey = MasterKey.Builder(appContext)
            .setKeyScheme(MasterKey.KeyScheme.AES256_GCM)
            .build()
        return EncryptedSharedPreferences.create(
            appContext,
            PREFS_FILE,
            masterKey,
            EncryptedSharedPreferences.PrefKeyEncryptionScheme.AES256_SIV,
            EncryptedSharedPreferences.PrefValueEncryptionScheme.AES256_GCM
        )
    }

    /**
     * Fast path for app re-entry: reads Rust's already-loaded session from memory in <1ms.
     * Only touches Android Keystore (`EncryptedSharedPreferences`) synchronously if Rust
     * doesn't already have an active session on disk.
     */
    suspend fun fastReadOrRestoreAuthStatus(): String = withContext(Dispatchers.IO) {
        val current = try {
            NativeBridge.getAuthStatus()
        } catch (_: RuntimeException) {
            ""
        }
        if (current.contains("\"authenticated\":true")) {
            return@withContext current
        }
        syncStoredCredentialsToEngine()
    }

    /**
     * Reconciles Android Keystore credentials with `$XDG_CONFIG_HOME/agy/credentials.json`
     * without exposing tokens to WebView JavaScript or logs.
     */
    suspend fun syncStoredCredentialsToEngine(): String = withContext(Dispatchers.IO) {
        val stored = securePrefs().getString(KEY_CREDENTIALS_JSON, null)
        if (!stored.isNullOrBlank()) {
            try {
                NativeBridge.importCredentials(stored)
            } catch (err: RuntimeException) {
                Log.w(TAG, "Stored subscription credentials rejected by engine: ${err.message}")
                clearStoredCredentials()
            }
        }
        persistEngineCredentialsBlocking()
        NativeBridge.getAuthStatus()
    }

    suspend fun persistEngineCredentials() = withContext(Dispatchers.IO) {
        persistEngineCredentialsBlocking()
    }

    private fun persistEngineCredentialsBlocking() {
        val exported = try {
            NativeBridge.exportCredentials()
        } catch (err: RuntimeException) {
            Log.w(TAG, "Unable to snapshot credentials from engine: ${err.message}")
            return
        }
        val editor = securePrefs().edit()
        if (exported.isNullOrBlank()) {
            editor.remove(KEY_CREDENTIALS_JSON)
        } else {
            editor.putString(KEY_CREDENTIALS_JSON, exported)
        }
        editor.apply()
    }

    fun clearStoredCredentials() {
        securePrefs().edit().remove(KEY_CREDENTIALS_JSON).apply()
    }

    fun launchCustomTab(activity: Activity, rawUrl: String) {
        launchAuthSheet(activity, rawUrl, loginHint = null)
    }

    fun launchAuthSheet(activity: Activity, rawUrl: String, loginHint: String? = null) {
        val parsed = parseAllowedAuthUri(rawUrl)
            ?: throw IllegalArgumentException("Blocked disallowed URL scheme for auth launch")

        val uri = if (!loginHint.isNullOrBlank() &&
            parsed.host.equals("accounts.google.com", ignoreCase = true) &&
            parsed.getQueryParameter("login_hint").isNullOrBlank()
        ) {
            parsed.buildUpon().appendQueryParameter("login_hint", loginHint).build()
        } else {
            parsed
        }

        val colorParams = CustomTabColorSchemeParams.Builder()
            .setToolbarColor(Color.parseColor("#0D0D10"))
            .setNavigationBarColor(Color.parseColor("#0D0D10"))
            .setSecondaryToolbarColor(Color.parseColor("#141418"))
            .build()

        // Tier 1: Dark rounded in-app bottom sheet (cornerRadiusDp max valid value is 16dp in AndroidX Browser).
        try {
            val sheetHeightPx = (activity.resources.displayMetrics.heightPixels * 0.78f).toInt().coerceAtLeast(520)
            val sheetIntent = CustomTabsIntent.Builder()
                .setDefaultColorSchemeParams(colorParams)
                .setColorScheme(CustomTabsIntent.COLOR_SCHEME_DARK)
                .setInitialActivityHeightPx(sheetHeightPx, CustomTabsIntent.ACTIVITY_HEIGHT_ADJUSTABLE)
                .setToolbarCornerRadiusDp(16)
                .setUrlBarHidingEnabled(true)
                .setShowTitle(true)
                .setBookmarksButtonEnabled(false)
                .setDownloadButtonEnabled(false)
                .setShareState(CustomTabsIntent.SHARE_STATE_OFF)
                .build()
            sheetIntent.launchUrl(activity, uri)
            return
        } catch (_: Exception) {
            // Some OEM browsers reject partial-height Custom Tabs; retry standard dark Custom Tab.
        }

        // Tier 2: Standard dark Custom Tab.
        try {
            val standardTabIntent = CustomTabsIntent.Builder()
                .setDefaultColorSchemeParams(colorParams)
                .setColorScheme(CustomTabsIntent.COLOR_SCHEME_DARK)
                .setShowTitle(true)
                .setShareState(CustomTabsIntent.SHARE_STATE_OFF)
                .build()
            standardTabIntent.launchUrl(activity, uri)
            return
        } catch (_: Exception) {
            // Fall through to system browser intent.
        }

        // Tier 3: Generic ACTION_VIEW browser fallback.
        val fallback = Intent(Intent.ACTION_VIEW, uri).apply {
            addCategory(Intent.CATEGORY_BROWSABLE)
        }
        activity.startActivity(fallback)
    }

    fun extractAuthCallbackUri(intent: Intent?): Uri? {
        if (intent?.action != Intent.ACTION_VIEW) return null
        val uri = intent.data ?: return null
        if (!CALLBACK_SCHEME.equals(uri.scheme, ignoreCase = true)) return null
        if (!CALLBACK_HOST.equals(uri.host, ignoreCase = true)) return null
        val path = uri.path ?: return null
        return if (path.startsWith("/callback") || path.startsWith("/done")) uri else null
    }

    suspend fun completeCallbackUri(uri: Uri): String = withContext(Dispatchers.IO) {
        val path = uri.path.orEmpty()
        val statusJson = if (path.startsWith("/callback")) {
            NativeBridge.completeAuthCallback(uri.toString())
        } else {
            NativeBridge.getAuthStatus()
        }
        persistEngineCredentialsBlocking()
        statusJson
    }

    companion object {
        private const val TAG = "CodeDroidAuth"
        private const val PREFS_FILE = "codedroid_secure_auth"
        private const val KEY_CREDENTIALS_JSON = "subscription_credentials_json"
        private const val CALLBACK_SCHEME = "codedroid"
        private const val CALLBACK_HOST = "auth"

        fun parseAllowedAuthUri(rawUrl: String): Uri? {
            val trimmed = rawUrl.trim()
            if (trimmed.isEmpty()) return null
            val uri = Uri.parse(trimmed)
            val scheme = uri.scheme?.lowercase() ?: return null
            if (scheme == "https") return uri
            if (scheme == "http") {
                val host = uri.host?.lowercase()
                if (host == "127.0.0.1" || host == "localhost") {
                    return uri
                }
            }
            return null
        }
    }
}
