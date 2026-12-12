package dev.codedroid;

import android.app.Activity;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.graphics.Color;
import android.net.Uri;
import android.os.Bundle;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;
import android.util.Log;
import java.nio.charset.StandardCharsets;
import java.security.GeneralSecurityException;
import java.security.KeyStore;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;

/**
 * Pure-Java Android Keystore + Custom Tabs OAuth manager with zero external dependencies.
 */
public final class AuthManager {
    private static final String TAG = "CodeDroidAuth";
    private static final String ANDROID_KEYSTORE = "AndroidKeyStore";
    private static final String KEY_ALIAS = "singularity_auth_aes_gcm_v2";
    private static final String PREFS_FILE = "codedroid_secure_auth_v2";
    private static final String KEY_CREDENTIALS_ENC = "subscription_credentials_enc";
    private static final String CALLBACK_SCHEME = "codedroid";
    private static final String CALLBACK_HOST = "auth";
    private static final int GCM_TAG_BITS = 128;

    private static final String EXTRA_CUSTOM_TABS_SESSION = "android.support.customtabs.extra.SESSION";
    private static final String EXTRA_CUSTOM_TABS_TOOLBAR_COLOR = "android.support.customtabs.extra.TOOLBAR_COLOR";
    private static final String EXTRA_CUSTOM_TABS_NAV_BAR_COLOR = "androidx.browser.customtabs.extra.NAVIGATION_BAR_COLOR";
    private static final String EXTRA_CUSTOM_TABS_COLOR_SCHEME = "androidx.browser.customtabs.extra.COLOR_SCHEME";
    private static final String EXTRA_CUSTOM_TABS_HEIGHT_PX = "androidx.browser.customtabs.extra.INITIAL_ACTIVITY_HEIGHT_PX";
    private static final String EXTRA_CUSTOM_TABS_RESIZE_BEHAVIOR = "androidx.browser.customtabs.extra.ACTIVITY_HEIGHT_RESIZE_BEHAVIOR";
    private static final String EXTRA_CUSTOM_TABS_CORNER_RADIUS_DP = "androidx.browser.customtabs.extra.TOOLBAR_CORNER_RADIUS_DP";
    private static final String EXTRA_CUSTOM_TABS_TITLE_VISIBILITY = "android.support.customtabs.extra.TITLE_VISIBILITY";
    private static final String EXTRA_CUSTOM_TABS_SHARE_STATE = "androidx.browser.customtabs.extra.SHARE_STATE";
    private static final String EXTRA_CUSTOM_TABS_URL_BAR_HIDING = "android.support.customtabs.extra.ENABLE_URLBAR_HIDING";

    private final Context appContext;
    private final Object prefsLock = new Object();

    public AuthManager(Context context) {
        this.appContext = context.getApplicationContext();
    }

    public String fastReadOrRestoreAuthStatus() {
        String current = "";
        try {
            current = NativeBridge.getAuthStatus();
        } catch (RuntimeException ignored) {
        }
        if (current != null && current.contains("\"authenticated\":true")) {
            return current;
        }
        return syncStoredCredentialsToEngine();
    }

    public String syncStoredCredentialsToEngine() {
        String stored = readEncryptedCredentials();
        if (stored != null && !stored.trim().isEmpty()) {
            try {
                NativeBridge.importCredentials(stored);
            } catch (RuntimeException err) {
                Log.w(TAG, "Stored subscription credentials rejected by engine: " + err.getMessage());
                clearStoredCredentials();
            }
        }
        persistEngineCredentialsBlocking();
        return NativeBridge.getAuthStatus();
    }

    public void persistEngineCredentialsBlocking() {
        String exported;
        try {
            exported = NativeBridge.exportCredentials();
        } catch (RuntimeException err) {
            Log.w(TAG, "Unable to snapshot credentials from engine: " + err.getMessage());
            return;
        }
        if (exported == null || exported.trim().isEmpty()) {
            clearStoredCredentials();
            return;
        }
        writeEncryptedCredentials(exported);
    }

    public void clearStoredCredentials() {
        synchronized (prefsLock) {
            appContext.getSharedPreferences(PREFS_FILE, Context.MODE_PRIVATE)
                    .edit()
                    .remove(KEY_CREDENTIALS_ENC)
                    .apply();
        }
    }

    public void launchCustomTab(Activity activity, String rawUrl) {
        launchAuthSheet(activity, rawUrl, null);
    }

    public void launchAuthSheet(Activity activity, String rawUrl, String loginHint) {
        Uri parsed = parseAllowedAuthUri(rawUrl);
        if (parsed == null) {
            throw new IllegalArgumentException("Blocked disallowed URL scheme for auth launch");
        }

        Uri uri = parsed;
        if (loginHint != null && !loginHint.trim().isEmpty()
                && "accounts.google.com".equalsIgnoreCase(parsed.getHost())
                && (parsed.getQueryParameter("login_hint") == null
                || parsed.getQueryParameter("login_hint").isEmpty())) {
            uri = parsed.buildUpon().appendQueryParameter("login_hint", loginHint).build();
        }

        int bgColor = Color.parseColor("#0D0D10");
        int sheetHeightPx = Math.max(
                520,
                (int) (activity.getResources().getDisplayMetrics().heightPixels * 0.78f)
        );

        // Tier 1: Dark rounded in-app Custom Tabs bottom sheet (cornerRadiusDp max 16dp)
        try {
            Intent sheetIntent = buildBaseCustomTabIntent(uri, bgColor);
            sheetIntent.putExtra(EXTRA_CUSTOM_TABS_HEIGHT_PX, sheetHeightPx);
            sheetIntent.putExtra(EXTRA_CUSTOM_TABS_RESIZE_BEHAVIOR, 1);
            sheetIntent.putExtra(EXTRA_CUSTOM_TABS_CORNER_RADIUS_DP, 16);
            sheetIntent.putExtra(EXTRA_CUSTOM_TABS_URL_BAR_HIDING, true);
            activity.startActivity(sheetIntent);
            return;
        } catch (Exception ignored) {
        }

        // Tier 2: Standard dark Custom Tab
        try {
            Intent tabIntent = buildBaseCustomTabIntent(uri, bgColor);
            activity.startActivity(tabIntent);
            return;
        } catch (Exception ignored) {
        }

        // Tier 3: Generic browser fallback
        Intent fallback = new Intent(Intent.ACTION_VIEW, uri);
        fallback.addCategory(Intent.CATEGORY_BROWSABLE);
        activity.startActivity(fallback);
    }

    private Intent buildBaseCustomTabIntent(Uri uri, int toolbarColor) {
        Intent intent = new Intent(Intent.ACTION_VIEW, uri);
        Bundle extras = new Bundle();
        extras.putBinder(EXTRA_CUSTOM_TABS_SESSION, null);
        intent.putExtras(extras);
        intent.putExtra(EXTRA_CUSTOM_TABS_TOOLBAR_COLOR, toolbarColor);
        intent.putExtra(EXTRA_CUSTOM_TABS_NAV_BAR_COLOR, toolbarColor);
        intent.putExtra(EXTRA_CUSTOM_TABS_COLOR_SCHEME, 2); // COLOR_SCHEME_DARK
        intent.putExtra(EXTRA_CUSTOM_TABS_TITLE_VISIBILITY, 1); // SHOW_PAGE_TITLE
        intent.putExtra(EXTRA_CUSTOM_TABS_SHARE_STATE, 2); // SHARE_STATE_OFF
        return intent;
    }

    public Uri extractAuthCallbackUri(Intent intent) {
        if (intent == null || !Intent.ACTION_VIEW.equals(intent.getAction())) {
            return null;
        }
        Uri uri = intent.getData();
        if (uri == null) {
            return null;
        }
        if (!CALLBACK_SCHEME.equalsIgnoreCase(uri.getScheme())) {
            return null;
        }
        if (!CALLBACK_HOST.equalsIgnoreCase(uri.getHost())) {
            return null;
        }
        String path = uri.getPath();
        if (path == null) {
            return null;
        }
        return (path.startsWith("/callback") || path.startsWith("/done")) ? uri : null;
    }

    public String completeCallbackUri(Uri uri) {
        String path = uri.getPath() != null ? uri.getPath() : "";
        String statusJson = path.startsWith("/callback")
                ? NativeBridge.completeAuthCallback(uri.toString())
                : NativeBridge.getAuthStatus();
        persistEngineCredentialsBlocking();
        return statusJson;
    }

    public static Uri parseAllowedAuthUri(String rawUrl) {
        if (rawUrl == null) {
            return null;
        }
        String trimmed = rawUrl.trim();
        if (trimmed.isEmpty()) {
            return null;
        }
        Uri uri = Uri.parse(trimmed);
        String scheme = uri.getScheme();
        if (scheme == null) {
            return null;
        }
        String lowerScheme = scheme.toLowerCase();
        if ("https".equals(lowerScheme)) {
            return uri;
        }
        if ("http".equals(lowerScheme)) {
            String host = uri.getHost();
            if ("127.0.0.1".equalsIgnoreCase(host) || "localhost".equalsIgnoreCase(host)) {
                return uri;
            }
        }
        return null;
    }

    private String readEncryptedCredentials() {
        synchronized (prefsLock) {
            SharedPreferences prefs = appContext.getSharedPreferences(PREFS_FILE, Context.MODE_PRIVATE);
            String payload = prefs.getString(KEY_CREDENTIALS_ENC, null);
            if (payload == null || payload.isEmpty()) {
                return null;
            }
            int sep = payload.indexOf(':');
            if (sep <= 0 || sep >= payload.length() - 1) {
                prefs.edit().remove(KEY_CREDENTIALS_ENC).apply();
                return null;
            }
            try {
                byte[] iv = Base64.decode(payload.substring(0, sep), Base64.NO_WRAP);
                byte[] cipherBytes = Base64.decode(payload.substring(sep + 1), Base64.NO_WRAP);
                SecretKey key = getOrCreateKey(false);
                if (key == null) {
                    return null;
                }
                Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
                cipher.init(Cipher.DECRYPT_MODE, key, new GCMParameterSpec(GCM_TAG_BITS, iv));
                byte[] plain = cipher.doFinal(cipherBytes);
                return new String(plain, StandardCharsets.UTF_8);
            } catch (GeneralSecurityException | IllegalArgumentException err) {
                Log.w(TAG, "Encrypted credentials unreadable; resetting stored OAuth credentials");
                prefs.edit().remove(KEY_CREDENTIALS_ENC).apply();
                return null;
            }
        }
    }

    private void writeEncryptedCredentials(String plaintext) {
        synchronized (prefsLock) {
            try {
                SecretKey key = getOrCreateKey(true);
                if (key == null) {
                    return;
                }
                Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
                cipher.init(Cipher.ENCRYPT_MODE, key);
                byte[] iv = cipher.getIV();
                byte[] cipherBytes = cipher.doFinal(plaintext.getBytes(StandardCharsets.UTF_8));
                String encoded = Base64.encodeToString(iv, Base64.NO_WRAP)
                        + ":"
                        + Base64.encodeToString(cipherBytes, Base64.NO_WRAP);
                appContext.getSharedPreferences(PREFS_FILE, Context.MODE_PRIVATE)
                        .edit()
                        .putString(KEY_CREDENTIALS_ENC, encoded)
                        .apply();
            } catch (GeneralSecurityException err) {
                Log.w(TAG, "Failed encrypting credentials in AndroidKeyStore: " + err.getMessage());
            }
        }
    }

    private SecretKey getOrCreateKey(boolean createIfMissing) {
        try {
            KeyStore ks = KeyStore.getInstance(ANDROID_KEYSTORE);
            ks.load(null);
            if (ks.containsAlias(KEY_ALIAS)) {
                KeyStore.Entry entry = ks.getEntry(KEY_ALIAS, null);
                if (entry instanceof KeyStore.SecretKeyEntry) {
                    return ((KeyStore.SecretKeyEntry) entry).getSecretKey();
                }
            }
            if (!createIfMissing) {
                return null;
            }
            KeyGenerator generator = KeyGenerator.getInstance(
                    KeyProperties.KEY_ALGORITHM_AES,
                    ANDROID_KEYSTORE
            );
            generator.init(new KeyGenParameterSpec.Builder(
                    KEY_ALIAS,
                    KeyProperties.PURPOSE_ENCRYPT | KeyProperties.PURPOSE_DECRYPT
            )
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .setKeySize(256)
                    .build());
            return generator.generateKey();
        } catch (Exception err) {
            Log.w(TAG, "AndroidKeyStore unavailable: " + err.getMessage());
            return null;
        }
    }
}
