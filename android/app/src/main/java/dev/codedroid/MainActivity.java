package dev.codedroid;

import android.Manifest;
import android.annotation.SuppressLint;
import android.app.Activity;
import android.content.ActivityNotFoundException;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.ColorFilter;
import android.graphics.Insets;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.PixelFormat;
import android.graphics.Rect;
import android.graphics.Typeface;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Message;
import android.util.Log;
import android.util.TypedValue;
import android.view.Gravity;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowInsets;
import android.view.WindowInsetsController;
import android.webkit.ConsoleMessage;
import android.webkit.CookieManager;
import android.webkit.JavascriptInterface;
import android.webkit.WebChromeClient;
import android.webkit.WebResourceRequest;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;
import android.widget.Button;
import android.widget.FrameLayout;
import android.widget.HorizontalScrollView;
import android.widget.ImageView;
import android.widget.LinearLayout;
import android.widget.ProgressBar;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;
import java.util.HashMap;
import java.util.Map;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.ScheduledFuture;
import java.util.concurrent.TimeUnit;
import org.json.JSONObject;

/**
 * Pure Android Platform SDK Activity hosting the Singularity WebView UI,
 * accessory keybar, and JNI/auth/file bridges without AndroidX/Kotlin overhead.
 */
public final class MainActivity extends Activity {
    private static final String TAG = "CodeDroidMain";
    private static final String JS_HOST_NAME = "AndroidHost";
    private static final int REQ_NOTIFICATION_PERMISSION = 4100;
    private static final int REQ_LEGACY_STORAGE = 4101;
    private static final int REQ_MANAGE_STORAGE = 4103;
    private static final int REQ_AUTH_CUSTOM_TAB = 4105;

    private AuthManager authManager;
    private FilePickerBridge filePickerBridge;
    private UpdateDownloader updateDownloader;

    private LinearLayout rootLayout;
    private WebView webView;
    private LinearLayout bootOverlay;
    private ProgressBar bootSpinner;
    private TextView bootMessage;
    private Button retryButton;
    private TextView storageKeyButton;
    private View keybarDivider;
    private View keybarContainer;

    private final Map<String, TextView> stickyButtons = new HashMap<>();
    private final Map<String, Boolean> stickyState = new HashMap<>();

    private final Handler mainHandler = new Handler(Looper.getMainLooper());
    private final ExecutorService bgExecutor = Executors.newSingleThreadExecutor();
    private final ExecutorService inspectorExecutor = Executors.newSingleThreadExecutor();
    private final ScheduledExecutorService authWatcherExecutor = Executors.newSingleThreadScheduledExecutor();
    private ScheduledFuture<?> authWatcherTask;
    private volatile boolean authWatcherRunning;

    private EngineService engineService;
    private boolean serviceBound;
    private EngineEndpoint activeEndpoint;
    private int loadedPort = -1;
    private boolean pageLoaded;
    private Uri pendingAuthUri;
    private String latestAuthStatusJson;
    private long lastBackPressMs;

    private final EngineService.StateListener engineStateListener = this::onEngineStateChanged;

    private final ServiceConnection serviceConnection = new ServiceConnection() {
        @Override
        public void onServiceConnected(ComponentName name, IBinder service) {
            if (!(service instanceof EngineService.LocalBinder)) {
                return;
            }
            EngineService instance = ((EngineService.LocalBinder) service).getService();
            engineService = instance;
            serviceBound = true;
            instance.addStateListener(engineStateListener);
        }

        @Override
        public void onServiceDisconnected(ComponentName name) {
            if (engineService != null) {
                engineService.removeStateListener(engineStateListener);
            }
            engineService = null;
            serviceBound = false;
        }
    };

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);

        try {
            stickyState.put("ctrl", false);
            stickyState.put("alt", false);
            stickyState.put("shift", false);

            authManager = new AuthManager(getApplicationContext());
            updateDownloader = new UpdateDownloader(
                    getApplicationContext(),
                    json -> dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.onUpdateProgress("
                            + JSONObject.quote(json) + ");")
            );
            filePickerBridge = new FilePickerBridge(
                    this,
                    () -> {
                        EngineService svc = engineService;
                        if (svc != null) {
                            return svc.currentSandboxPaths().attachmentsDir;
                        }
                        return StorageHelper.resolvePaths(getApplicationContext()).attachmentsDir;
                    },
                    new FilePickerBridge.Callback() {
                        @Override
                        public void onFilesReady(String pathsJson) {
                            dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.onFilesPicked("
                                    + JSONObject.quote(pathsJson) + ");");
                        }

                        @Override
                        public void onCancelled() {
                            dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.onFilePickerCancelled();");
                        }

                        @Override
                        public void onError(String message) {
                            Toast.makeText(MainActivity.this, message, Toast.LENGTH_LONG).show();
                        }
                    }
            );

            setContentView(buildContentView());
            configureSystemBars();
            configureWebView();
            wireInsets();

            pendingAuthUri = authManager.extractAuthCallbackUri(getIntent());

            EngineService.start(this);
            bindService(new Intent(this, EngineService.class), serviceConnection, Context.BIND_AUTO_CREATE);
            requestNotificationPermissionIfNeeded();
        } catch (Throwable err) {
            Log.e(TAG, "Fatal startup error", err);
            showFatalFallbackView(err);
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        if (updateDownloader != null && updateDownloader.handleInstallCallbackIntent(this, intent)) {
            return;
        }
        Uri callbackUri = authManager.extractAuthCallbackUri(intent);
        if (callbackUri == null) {
            return;
        }
        if (activeEndpoint != null) {
            processAuthCallbackUri(callbackUri);
        } else {
            pendingAuthUri = callbackUri;
        }
    }

    @Override
    protected void onResume() {
        super.onResume();
        if (webView != null) {
            webView.onResume();
        }
        refreshStorageKeyVisibility();
        if (activeEndpoint != null && pendingAuthUri == null) {
            syncAuthStatusAsync();
            if (authWatcherRunning) {
                authWatcherExecutor.schedule(this::syncAuthStatusAsync, 1500L, TimeUnit.MILLISECONDS);
                authWatcherExecutor.schedule(this::syncAuthStatusAsync, 3500L, TimeUnit.MILLISECONDS);
            }
        }
    }

    private void syncAuthStatusAsync() {
        bgExecutor.execute(() -> {
            try {
                String statusJson = NativeBridge.getAuthStatus();
                boolean authed = statusJson != null && statusJson.contains("\"authenticated\":true");
                if (authed) {
                    stopNativeAuthCompletionWatcher();
                }
                mainHandler.post(() -> {
                    if (statusJson != null && !statusJson.equals(latestAuthStatusJson)) {
                        pushAuthStatusToWeb(statusJson);
                    }
                    if (authed && engineService != null) {
                        engineService.updateCachedAuthStatus(statusJson);
                    }
                });
                authManager.persistEngineCredentialsBlocking();
            } catch (Throwable err) {
                Log.w(TAG, "Auth status sync on resume skipped: " + err.getMessage());
            }
        });
    }

    @Override
    protected void onPause() {
        if (webView != null) {
            webView.onPause();
        }
        super.onPause();
    }

    @Override
    public void onTrimMemory(int level) {
        super.onTrimMemory(level);
        if (webView != null && (level >= TRIM_MEMORY_RUNNING_LOW || level == TRIM_MEMORY_UI_HIDDEN)) {
            mainHandler.post(() -> {
                if (webView != null) {
                    webView.clearCache(false);
                }
            });
        }
    }

    @Override
    @SuppressWarnings("deprecation")
    public void onBackPressed() {
        long now = System.currentTimeMillis();
        if (now - lastBackPressMs < 900L) {
            moveTaskToBack(true);
            return;
        }
        lastBackPressMs = now;
        dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.sendKey('Escape', 'Escape', 27);");
    }

    @Override
    @SuppressWarnings("deprecation")
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        super.onActivityResult(requestCode, resultCode, data);
        if (filePickerBridge != null && filePickerBridge.handleActivityResult(requestCode, resultCode, data)) {
            return;
        }
        if (requestCode == REQ_MANAGE_STORAGE) {
            refreshStorageKeyVisibility();
            dispatchJs("window.dispatchEvent(new CustomEvent('codedroid:storage-permission-changed', { detail: { granted: "
                    + StorageHelper.hasAllFilesAccess(getApplicationContext()) + " } }));");
        } else if (requestCode == REQ_AUTH_CUSTOM_TAB) {
            bgExecutor.execute(() -> {
                try {
                    String statusJson = NativeBridge.getAuthStatus();
                    if (statusJson != null && statusJson.contains("\"authenticated\":true")) {
                        stopNativeAuthCompletionWatcher();
                        authManager.persistEngineCredentialsBlocking();
                        mainHandler.post(() -> {
                            latestAuthStatusJson = statusJson;
                            if (engineService != null) {
                                engineService.updateCachedAuthStatus(statusJson);
                            }
                            pushAuthStatusToWeb(statusJson);
                        });
                    }
                } catch (Throwable ignored) {
                }
            });
        } else if (requestCode == UpdateDownloader.REQ_UNKNOWN_SOURCES) {
            if (updateDownloader != null && updateDownloader.canRequestPackageInstalls() && updateDownloader.hasCachedApk()) {
                updateDownloader.installCachedApk(this);
            }
        }
    }

    @Override
    public void onRequestPermissionsResult(int requestCode, String[] permissions, int[] grantResults) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults);
        if (requestCode == REQ_LEGACY_STORAGE) {
            refreshStorageKeyVisibility();
        }
    }

    @Override
    protected void onDestroy() {
        if (engineService != null) {
            engineService.removeStateListener(engineStateListener);
        }
        if (serviceBound) {
            unbindService(serviceConnection);
            serviceBound = false;
        }
        if (filePickerBridge != null) {
            filePickerBridge.shutdown();
        }
        if (updateDownloader != null) {
            updateDownloader.shutdown();
        }
        stopNativeAuthCompletionWatcher();
        authWatcherExecutor.shutdownNow();
        inspectorExecutor.shutdownNow();
        bgExecutor.shutdownNow();
        if (webView != null) {
            webView.removeJavascriptInterface(JS_HOST_NAME);
            webView.stopLoading();
            if (webView.getParent() instanceof ViewGroup) {
                ((ViewGroup) webView.getParent()).removeView(webView);
            }
            webView.destroy();
        }
        super.onDestroy();
    }

    @SuppressWarnings("deprecation")
    private void configureSystemBars() {
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                getWindow().setDecorFitsSystemWindows(false);
                WindowInsetsController controller = getWindow().getInsetsController();
                if (controller != null) {
                    int mask = WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                            | WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
                    controller.setSystemBarsAppearance(0, mask);
                }
            } else {
                getWindow().getDecorView().setSystemUiVisibility(
                        View.SYSTEM_UI_FLAG_LAYOUT_STABLE
                                | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
                                | View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN
                );
            }
        } catch (Throwable err) {
            Log.w(TAG, "System bars setup skipped: " + err.getMessage());
        }
    }

    private void showFatalFallbackView(Throwable err) {
        String trace = Log.getStackTraceString(err);
        LinearLayout box = new LinearLayout(this);
        box.setOrientation(LinearLayout.VERTICAL);
        box.setBackgroundColor(Color.parseColor("#0D0D10"));
        box.setPadding(dp(20), dp(48), dp(20), dp(24));

        TextView heading = new TextView(this);
        heading.setText("Singularity Startup Error");
        heading.setTextColor(Color.parseColor("#F87171"));
        heading.setTextSize(TypedValue.COMPLEX_UNIT_SP, 18f);
        heading.setTypeface(Typeface.DEFAULT_BOLD);
        box.addView(heading);

        Button copyBtn = new Button(this);
        copyBtn.setText("Copy Error");
        copyBtn.setTextColor(Color.WHITE);
        copyBtn.setBackground(roundedDrawable(Color.parseColor("#5B8CFF"), dp(8)));
        LinearLayout.LayoutParams btnLp = new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
        );
        btnLp.topMargin = dp(12);
        btnLp.bottomMargin = dp(12);
        copyBtn.setOnClickListener(v -> {
            ClipboardManager cm = (ClipboardManager) getSystemService(Context.CLIPBOARD_SERVICE);
            if (cm != null) {
                cm.setPrimaryClip(ClipData.newPlainText("Singularity Error", trace));
                Toast.makeText(this, "Error copied", Toast.LENGTH_SHORT).show();
            }
        });
        box.addView(copyBtn, btnLp);

        ScrollView scroll = new ScrollView(this);
        TextView detail = new TextView(this);
        detail.setText(trace);
        detail.setTextColor(Color.parseColor("#E4E4E7"));
        detail.setTextSize(TypedValue.COMPLEX_UNIT_SP, 11.5f);
        detail.setTypeface(Typeface.MONOSPACE);
        scroll.addView(detail);
        box.addView(scroll, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                0,
                1f
        ));
        setContentView(box);
    }

    private View buildContentView() {
        int bgColor = getColor(R.color.cd_bg);
        int surfaceColor = getColor(R.color.cd_surface);
        int borderColor = getColor(R.color.cd_border);
        int fgColor = getColor(R.color.cd_fg);
        int mutedColor = getColor(R.color.cd_fg_muted);
        int accentColor = getColor(R.color.cd_accent);

        rootLayout = new LinearLayout(this);
        rootLayout.setOrientation(LinearLayout.VERTICAL);
        rootLayout.setBackgroundColor(bgColor);
        rootLayout.setLayoutParams(new ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT
        ));

        FrameLayout webContainer = new FrameLayout(this);
        webContainer.setBackgroundColor(bgColor);
        webContainer.setLayoutParams(new LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                0,
                1f
        ));

        webView = new WebView(this);
        webView.setBackgroundColor(bgColor);
        webView.setLayerType(View.LAYER_TYPE_HARDWARE, null);
        webView.setOverScrollMode(View.OVER_SCROLL_NEVER);
        webView.setVerticalScrollBarEnabled(false);
        webView.setLayoutParams(new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT
        ));
        webContainer.addView(webView);

        bootSpinner = new ProgressBar(this);
        bootSpinner.setIndeterminate(true);

        bootMessage = new TextView(this);
        bootMessage.setText(getString(R.string.boot_status_default));
        bootMessage.setTextColor(mutedColor);
        bootMessage.setTextSize(TypedValue.COMPLEX_UNIT_SP, 13.5f);
        bootMessage.setGravity(Gravity.CENTER);
        bootMessage.setPadding(dp(24), dp(14), dp(24), dp(14));

        retryButton = new Button(this);
        retryButton.setText(getString(R.string.boot_retry));
        retryButton.setTextColor(Color.WHITE);
        retryButton.setBackground(roundedDrawable(accentColor, dp(8)));
        retryButton.setVisibility(View.GONE);
        retryButton.setPadding(dp(22), dp(8), dp(22), dp(8));
        retryButton.setOnClickListener(v -> {
            showBootState(getString(R.string.boot_status_default), false);
            EngineService.start(MainActivity.this);
            if (engineService != null) {
                engineService.retryStart();
            }
        });

        bootOverlay = new LinearLayout(this);
        bootOverlay.setOrientation(LinearLayout.VERTICAL);
        bootOverlay.setGravity(Gravity.CENTER);
        bootOverlay.setBackgroundColor(bgColor);
        bootOverlay.setLayoutParams(new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT
        ));

        ImageView logo = new ImageView(this);
        logo.setImageResource(R.drawable.ic_launcher_foreground);
        LinearLayout.LayoutParams logoLp = new LinearLayout.LayoutParams(dp(72), dp(72));
        logoLp.bottomMargin = dp(8);
        bootOverlay.addView(logo, logoLp);

        TextView titleView = new TextView(this);
        titleView.setText(getString(R.string.app_name));
        titleView.setTextColor(fgColor);
        titleView.setTextSize(TypedValue.COMPLEX_UNIT_SP, 20f);
        titleView.setTypeface(Typeface.DEFAULT_BOLD);
        titleView.setPadding(0, 0, 0, dp(12));
        bootOverlay.addView(titleView, new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
        ));

        bootOverlay.addView(bootSpinner);
        bootOverlay.addView(bootMessage);
        bootOverlay.addView(retryButton);
        webContainer.addView(bootOverlay);

        keybarDivider = new View(this);
        keybarDivider.setBackgroundColor(borderColor);
        keybarDivider.setVisibility(View.GONE);
        keybarDivider.setLayoutParams(new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                dp(1)
        ));

        keybarContainer = buildAccessoryKeybar(surfaceColor, fgColor, accentColor);
        keybarContainer.setVisibility(View.GONE);

        rootLayout.addView(webContainer);
        rootLayout.addView(keybarDivider);
        rootLayout.addView(keybarContainer);
        return rootLayout;
    }

    private static final class KeySpec {
        final String label;
        final String key;
        final String code;
        final int keyCode;
        final String modifier;
        final String action;
        final String arrowDir;

        KeySpec(String label) {
            this(label, label, label, 0, null, null, null);
        }

        KeySpec(String label, String key, String code, int keyCode, String modifier, String action, String arrowDir) {
            this.label = label;
            this.key = key;
            this.code = code;
            this.keyCode = keyCode;
            this.modifier = modifier;
            this.action = action;
            this.arrowDir = arrowDir;
        }

        static KeySpec action(String label, String action) {
            return new KeySpec(label, label, label, 0, null, action, null);
        }

        static KeySpec modifier(String label, String modifier) {
            return new KeySpec(label, label, label, 0, modifier, null, null);
        }

        static KeySpec special(String label, String key, String code, int keyCode) {
            return new KeySpec(label, key, code, keyCode, null, null, null);
        }

        static KeySpec arrow(String key, int keyCode, String dir) {
            return new KeySpec("", key, key, keyCode, null, null, dir);
        }
    }

    private View buildAccessoryKeybar(int surfaceColor, int fgColor, int accentColor) {
        int keyBg = getColor(R.color.cd_key);
        int runColor = Color.parseColor("#16A34A");
        KeySpec[] specs = {
                KeySpec.action("Agent", "agent"),
                KeySpec.action("Run", "run"),
                KeySpec.special("Esc", "Escape", "Escape", 27),
                KeySpec.special("Tab", "Tab", "Tab", 9),
                KeySpec.modifier("Ctrl", "ctrl"),
                KeySpec.modifier("Alt", "alt"),
                KeySpec.modifier("Shift", "shift"),
                KeySpec.arrow("ArrowLeft", 37, "left"),
                KeySpec.arrow("ArrowDown", 40, "down"),
                KeySpec.arrow("ArrowUp", 38, "up"),
                KeySpec.arrow("ArrowRight", 39, "right"),
                new KeySpec("|"),
                new KeySpec("/"),
                new KeySpec("\\"),
                new KeySpec("-"),
                new KeySpec("_"),
                new KeySpec("{"),
                new KeySpec("}"),
                new KeySpec("["),
                new KeySpec("]"),
                new KeySpec("("),
                new KeySpec(")"),
                new KeySpec(";"),
                new KeySpec(":"),
                new KeySpec("\""),
                new KeySpec("'"),
                new KeySpec("`"),
                new KeySpec("~"),
                KeySpec.action("Storage", "storage")
        };

        LinearLayout row = new LinearLayout(this);
        row.setOrientation(LinearLayout.HORIZONTAL);
        row.setGravity(Gravity.CENTER_VERTICAL);
        row.setPadding(dp(8), dp(6), dp(8), dp(6));

        for (KeySpec spec : specs) {
            boolean isAgent = "agent".equals(spec.action);
            boolean isRun = "run".equals(spec.action);
            boolean isArrow = spec.arrowDir != null;
            int chipBg = isAgent ? accentColor : (isRun ? runColor : keyBg);

            TextView chip = new TextView(this);
            chip.setText(spec.label);
            chip.setTextColor((isAgent || isRun) ? Color.WHITE : fgColor);
            chip.setTextSize(TypedValue.COMPLEX_UNIT_SP, 12.5f);
            chip.setTypeface((spec.modifier != null || isAgent || isRun) ? Typeface.DEFAULT_BOLD : Typeface.MONOSPACE);
            chip.setGravity(Gravity.CENTER);
            chip.setMinWidth(dp((isArrow || spec.label.length() == 1) ? 38 : 50));
            chip.setMinimumHeight(dp(38));
            chip.setPadding(dp(isArrow ? 10 : 11), dp(6), dp(isArrow ? 10 : 11), dp(6));
            chip.setBackground(roundedDrawable(chipBg, dp(8)));

            if (isAgent) {
                SparkleKeyDrawable spark = new SparkleKeyDrawable(Color.WHITE, dp(14));
                spark.setBounds(0, 0, dp(14), dp(14));
                chip.setCompoundDrawables(spark, null, null, null);
                chip.setCompoundDrawablePadding(dp(5));
            } else if (isRun) {
                PlayKeyDrawable play = new PlayKeyDrawable(Color.WHITE, dp(12));
                play.setBounds(0, 0, dp(12), dp(12));
                chip.setCompoundDrawables(play, null, null, null);
                chip.setCompoundDrawablePadding(dp(5));
            } else if (isArrow) {
                ArrowKeyDrawable arrow = new ArrowKeyDrawable(spec.arrowDir, fgColor, dp(16));
                arrow.setBounds(0, 0, dp(16), dp(16));
                chip.setCompoundDrawables(arrow, null, null, null);
                chip.setContentDescription(spec.key);
            }

            chip.setClickable(true);
            chip.setFocusable(false);
            chip.setOnClickListener(v -> onAccessoryKeyPressed(spec));

            LinearLayout.LayoutParams lp = new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT,
                    dp(38)
            );
            lp.setMarginEnd(dp(6));
            if (spec.modifier != null) {
                stickyButtons.put(spec.modifier, chip);
            }
            if ("storage".equals(spec.action)) {
                storageKeyButton = chip;
            }
            row.addView(chip, lp);
        }

        refreshStorageKeyVisibility();

        HorizontalScrollView scroll = new HorizontalScrollView(this);
        scroll.setBackgroundColor(surfaceColor);
        scroll.setHorizontalScrollBarEnabled(false);
        scroll.setLayoutParams(new LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
        ));
        scroll.addView(row);
        return scroll;
    }

    private void onAccessoryKeyPressed(KeySpec spec) {
        if ("agent".equals(spec.action)) {
            dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.toggleAgentBoard();");
        } else if ("run".equals(spec.action)) {
            dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.toggleRunnerBoard();");
        } else if ("storage".equals(spec.action)) {
            requestStorageAccess();
        } else if (spec.modifier != null) {
            boolean next = !Boolean.TRUE.equals(stickyState.get(spec.modifier));
            stickyState.put(spec.modifier, next);
            renderStickyModifierStyles();
            dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.setModifier("
                    + JSONObject.quote(spec.modifier) + ", " + next + ");");
        } else {
            String keyQ = JSONObject.quote(spec.key);
            String codeQ = JSONObject.quote(spec.code);
            dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.sendKey("
                    + keyQ + ", " + codeQ + ", " + spec.keyCode + ");");
        }
    }

    private void renderStickyModifierStyles() {
        int keyBg = getColor(R.color.cd_key);
        int accentColor = getColor(R.color.cd_accent);
        int fgColor = getColor(R.color.cd_fg);
        for (Map.Entry<String, TextView> entry : stickyButtons.entrySet()) {
            boolean active = Boolean.TRUE.equals(stickyState.get(entry.getKey()));
            TextView view = entry.getValue();
            view.setBackground(roundedDrawable(active ? accentColor : keyBg, dp(6)));
            view.setTextColor(active ? Color.WHITE : fgColor);
        }
    }

    @SuppressLint("SetJavaScriptEnabled")
    @SuppressWarnings("deprecation")
    private void configureWebView() {
        CookieManager cookies = CookieManager.getInstance();
        cookies.setAcceptCookie(true);
        cookies.setAcceptThirdPartyCookies(webView, false);

        WebSettings settings = webView.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        settings.setDatabaseEnabled(true);
        settings.setSupportMultipleWindows(true);
        settings.setJavaScriptCanOpenWindowsAutomatically(true);
        settings.setSupportZoom(false);
        settings.setBuiltInZoomControls(false);
        settings.setDisplayZoomControls(false);
        settings.setMediaPlaybackRequiresUserGesture(false);
        settings.setAllowFileAccess(false);
        settings.setAllowContentAccess(false);
        settings.setMixedContentMode(WebSettings.MIXED_CONTENT_NEVER_ALLOW);
        settings.setCacheMode(WebSettings.LOAD_DEFAULT);
        settings.setUseWideViewPort(true);
        settings.setLoadWithOverviewMode(true);
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            settings.setAlgorithmicDarkeningAllowed(false);
        }

        webView.addJavascriptInterface(new WebHostInterface(), JS_HOST_NAME);

        webView.setWebViewClient(new WebViewClient() {
            @Override
            public boolean shouldOverrideUrlLoading(WebView view, WebResourceRequest request) {
                Uri uri = request.getUrl();
                if (uri == null) {
                    return true;
                }
                if (isLoopbackEndpointUri(uri)) {
                    return false;
                }
                if (!request.isForMainFrame()
                        && "http".equalsIgnoreCase(uri.getScheme())
                        && isLoopbackHost(uri.getHost())) {
                    return false;
                }
                if ("https".equalsIgnoreCase(uri.getScheme())
                        || ("http".equalsIgnoreCase(uri.getScheme()) && isLoopbackHost(uri.getHost()))) {
                    try {
                        authManager.launchCustomTab(MainActivity.this, uri.toString());
                    } catch (Exception err) {
                        Toast.makeText(
                                MainActivity.this,
                                "Unable to open link: " + err.getMessage(),
                                Toast.LENGTH_SHORT
                        ).show();
                    }
                }
                return true;
            }

            @Override
            public void onPageFinished(WebView view, String url) {
                super.onPageFinished(view, url);
                if (!isLoopbackEndpointUrl(url)) {
                    return;
                }
                pageLoaded = true;
                bootOverlay.setVisibility(View.GONE);
            }
        });

        webView.setWebChromeClient(new WebChromeClient() {
            @Override
            public boolean onCreateWindow(
                    WebView view,
                    boolean isDialog,
                    boolean isUserGesture,
                    Message resultMsg
            ) {
                if (resultMsg == null || !(resultMsg.obj instanceof WebView.WebViewTransport)) {
                    return false;
                }
                WebView transportView = new WebView(MainActivity.this);
                transportView.setWebViewClient(new WebViewClient() {
                    @Override
                    public boolean shouldOverrideUrlLoading(WebView v, WebResourceRequest request) {
                        Uri uri = request.getUrl();
                        if (uri != null && ("https".equalsIgnoreCase(uri.getScheme())
                                || ("http".equalsIgnoreCase(uri.getScheme()) && isLoopbackHost(uri.getHost())))) {
                            try {
                                authManager.launchAuthSheetForResult(MainActivity.this, uri.toString(), null, REQ_AUTH_CUSTOM_TAB);
                                startNativeAuthCompletionWatcher();
                            } catch (Exception err) {
                                String msg = err.getMessage() != null ? err.getMessage() : "Unable to open Google sign-in";
                                Toast.makeText(MainActivity.this, msg, Toast.LENGTH_LONG).show();
                                dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.onAuthLaunchError("
                                        + JSONObject.quote(msg) + ");");
                            }
                        }
                        v.destroy();
                        return true;
                    }
                });
                WebView.WebViewTransport transport = (WebView.WebViewTransport) resultMsg.obj;
                transport.setWebView(transportView);
                resultMsg.sendToTarget();
                return true;
            }

            @Override
            public boolean onConsoleMessage(ConsoleMessage consoleMessage) {
                Log.d(
                        TAG,
                        "WebView[" + consoleMessage.messageLevel() + "]: "
                                + consoleMessage.message()
                                + " (" + consoleMessage.sourceId() + ":" + consoleMessage.lineNumber() + ")"
                );
                return true;
            }
        });
    }

    @SuppressWarnings("deprecation")
    private void wireInsets() {
        rootLayout.setOnApplyWindowInsetsListener((view, insets) -> {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                Insets sysBars = insets.getInsets(WindowInsets.Type.systemBars());
                Insets ime = insets.getInsets(WindowInsets.Type.ime());
                int bottomInset = Math.max(sysBars.bottom, ime.bottom);
                view.setPadding(sysBars.left, sysBars.top, sysBars.right, bottomInset);
                dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.onKeyboardInsetChanged(0);");
                return WindowInsets.CONSUMED;
            }
            view.setPadding(
                    insets.getSystemWindowInsetLeft(),
                    insets.getSystemWindowInsetTop(),
                    insets.getSystemWindowInsetRight(),
                    insets.getSystemWindowInsetBottom()
            );
            dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.onKeyboardInsetChanged(0);");
            return insets.consumeSystemWindowInsets();
        });
    }

    private void onEngineStateChanged(EngineState engineState) {
        switch (engineState.kind) {
            case STARTING:
                if (!pageLoaded) {
                    showBootState(engineState.message, false);
                }
                break;
            case READY:
                activeEndpoint = engineState.endpoint;
                if (latestAuthStatusJson == null) {
                    latestAuthStatusJson = engineState.initialAuthStatusJson;
                }
                bgExecutor.execute(() -> {
                    try {
                        String liveStatus = NativeBridge.getAuthStatus();
                        mainHandler.post(() -> {
                            latestAuthStatusJson = liveStatus;
                            if (engineService != null) {
                                engineService.updateCachedAuthStatus(liveStatus);
                            }
                        });
                    } catch (RuntimeException ignored) {
                    }
                });
                if (engineState.endpoint != null && loadedPort != engineState.endpoint.port) {
                    loadedPort = engineState.endpoint.port;
                    pageLoaded = false;
                    String url = new Uri.Builder()
                            .scheme("http")
                            .encodedAuthority(engineState.endpoint.host + ":" + engineState.endpoint.port)
                            .path("/")
                            .appendQueryParameter("token", engineState.endpoint.token)
                            .appendQueryParameter("folder", engineState.paths.defaultWorkspaceDir.getAbsolutePath())
                            .build()
                            .toString();
                    webView.loadUrl(url);
                }
                if (pendingAuthUri != null) {
                    Uri uri = pendingAuthUri;
                    pendingAuthUri = null;
                    processAuthCallbackUri(uri);
                }
                break;
            case FAILED:
                pageLoaded = false;
                loadedPort = -1;
                showBootState("Engine error: " + engineState.message, true);
                break;
            case STOPPED:
                activeEndpoint = null;
                pageLoaded = false;
                loadedPort = -1;
                showBootState("Singularity engine stopped.", true);
                break;
        }
    }

    private void processAuthCallbackUri(Uri uri) {
        bgExecutor.execute(() -> {
            try {
                String statusJson = authManager.completeCallbackUri(uri);
                mainHandler.post(() -> pushAuthStatusToWeb(statusJson));
            } catch (Exception err) {
                Log.w(TAG, "OAuth callback failed: " + err.getMessage());
                mainHandler.post(() -> {
                    Toast.makeText(
                            MainActivity.this,
                            err.getMessage() != null ? err.getMessage() : "Subscription sign-in failed",
                            Toast.LENGTH_LONG
                    ).show();
                    dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.onAuthUpdated(null);");
                });
            }
        });
    }

    private void pushAuthStatusToWeb(String statusJson) {
        latestAuthStatusJson = statusJson;
        if (pageLoaded) {
            dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.onAuthUpdated("
                    + JSONObject.quote(statusJson) + ");");
        }
    }

    private void showBootState(String message, boolean isError) {
        bootOverlay.setVisibility(View.VISIBLE);
        bootMessage.setText(message);
        bootSpinner.setVisibility(isError ? View.GONE : View.VISIBLE);
        retryButton.setVisibility(isError ? View.VISIBLE : View.GONE);
    }

    private void requestNotificationPermissionIfNeeded() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) {
            return;
        }
        if (checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[]{Manifest.permission.POST_NOTIFICATIONS}, REQ_NOTIFICATION_PERMISSION);
        }
    }

    @SuppressWarnings("deprecation")
    private void requestStorageAccess() {
        if (StorageHelper.hasAllFilesAccess(this)) {
            refreshStorageKeyVisibility();
            return;
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            try {
                startActivityForResult(StorageHelper.buildManageAllFilesIntent(this), REQ_MANAGE_STORAGE);
            } catch (ActivityNotFoundException err) {
                Toast.makeText(this, "Open system Settings to allow All Files Access.", Toast.LENGTH_LONG).show();
            }
        } else {
            requestPermissions(StorageHelper.legacyStoragePermissions(), REQ_LEGACY_STORAGE);
        }
    }

    private void refreshStorageKeyVisibility() {
        if (storageKeyButton == null) {
            return;
        }
        storageKeyButton.setVisibility(
                StorageHelper.hasAllFilesAccess(this) ? View.GONE : View.VISIBLE
        );
    }

    private boolean isTrustedWebViewOrigin() {
        return isLoopbackEndpointUrl(webView != null ? webView.getUrl() : null)
                || (pageLoaded && activeEndpoint != null);
    }

    private synchronized void startNativeAuthCompletionWatcher() {
        stopNativeAuthCompletionWatcher();
        authWatcherRunning = true;
        final long startedAt = System.currentTimeMillis();
        authWatcherTask = authWatcherExecutor.scheduleAtFixedRate(() -> {
            if (!authWatcherRunning || System.currentTimeMillis() - startedAt > 180_000L) {
                stopNativeAuthCompletionWatcher();
                return;
            }
            try {
                String statusJson = NativeBridge.getAuthStatus();
                if (statusJson != null && statusJson.contains("\"authenticated\":true")) {
                    stopNativeAuthCompletionWatcher();
                    authManager.persistEngineCredentialsBlocking();
                    mainHandler.post(() -> {
                        latestAuthStatusJson = statusJson;
                        if (engineService != null) {
                            engineService.updateCachedAuthStatus(statusJson);
                        }
                        pushAuthStatusToWeb(statusJson);
                        try {
                            finishActivity(REQ_AUTH_CUSTOM_TAB);
                        } catch (Exception ignored) {
                        }
                        Intent bringToFront = new Intent(MainActivity.this, MainActivity.class);
                        bringToFront.addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP);
                        try {
                            startActivity(bringToFront);
                        } catch (Exception ignored) {
                        }
                    });
                }
            } catch (Throwable ignored) {
            }
        }, 250L, 250L, TimeUnit.MILLISECONDS);
    }

    private synchronized void stopNativeAuthCompletionWatcher() {
        authWatcherRunning = false;
        if (authWatcherTask != null) {
            authWatcherTask.cancel(false);
            authWatcherTask = null;
        }
    }

    private boolean isLoopbackEndpointUrl(String rawUrl) {
        if (rawUrl == null || rawUrl.trim().isEmpty()) {
            return false;
        }
        return isLoopbackEndpointUri(Uri.parse(rawUrl));
    }

    private boolean isLoopbackEndpointUri(Uri uri) {
        EngineEndpoint endpoint = activeEndpoint;
        if (endpoint == null) {
            return false;
        }
        return "http".equalsIgnoreCase(uri.getScheme())
                && isLoopbackHost(uri.getHost())
                && uri.getPort() == endpoint.port;
    }

    private boolean isLoopbackHost(String host) {
        return "127.0.0.1".equals(host) || "localhost".equalsIgnoreCase(host);
    }

    private void dispatchJs(String script) {
        if (webView == null) {
            return;
        }
        webView.post(() -> {
            if (webView != null) {
                webView.evaluateJavascript(script, null);
            }
        });
    }

    private GradientDrawable roundedDrawable(int fillColor, float radiusPx) {
        GradientDrawable drawable = new GradientDrawable();
        drawable.setShape(GradientDrawable.RECTANGLE);
        drawable.setCornerRadius(radiusPx);
        drawable.setColor(fillColor);
        return drawable;
    }

    private int dp(int value) {
        return (int) TypedValue.applyDimension(
                TypedValue.COMPLEX_UNIT_DIP,
                (float) value,
                getResources().getDisplayMetrics()
        );
    }

    private static final class ArrowKeyDrawable extends Drawable {
        private final String direction;
        private final int sizePx;
        private final Paint paint;

        ArrowKeyDrawable(String direction, int color, int sizePx) {
            this.direction = direction;
            this.sizePx = sizePx;
            this.paint = new Paint(Paint.ANTI_ALIAS_FLAG);
            this.paint.setColor(color);
            this.paint.setStyle(Paint.Style.STROKE);
            this.paint.setStrokeWidth(Math.max(2.2f, sizePx / 8.5f));
            this.paint.setStrokeCap(Paint.Cap.ROUND);
            this.paint.setStrokeJoin(Paint.Join.ROUND);
        }

        @Override
        public int getIntrinsicWidth() {
            return sizePx;
        }

        @Override
        public int getIntrinsicHeight() {
            return sizePx;
        }

        @Override
        public void draw(Canvas canvas) {
            Rect b = getBounds();
            float w = b.width();
            float h = b.height();
            float cx = b.left + w / 2f;
            float cy = b.top + h / 2f;
            float r = Math.min(w, h) * 0.34f;
            float head = r * 0.65f;
            Path path = new Path();
            if ("left".equals(direction)) {
                path.moveTo(cx + r, cy);
                path.lineTo(cx - r, cy);
                path.moveTo(cx - r + head, cy - head);
                path.lineTo(cx - r, cy);
                path.lineTo(cx - r + head, cy + head);
            } else if ("right".equals(direction)) {
                path.moveTo(cx - r, cy);
                path.lineTo(cx + r, cy);
                path.moveTo(cx + r - head, cy - head);
                path.lineTo(cx + r, cy);
                path.lineTo(cx + r - head, cy + head);
            } else if ("up".equals(direction)) {
                path.moveTo(cx, cy + r);
                path.lineTo(cx, cy - r);
                path.moveTo(cx - head, cy - r + head);
                path.lineTo(cx, cy - r);
                path.lineTo(cx + head, cy - r + head);
            } else {
                path.moveTo(cx, cy - r);
                path.lineTo(cx, cy + r);
                path.moveTo(cx - head, cy + r - head);
                path.lineTo(cx, cy + r);
                path.lineTo(cx + head, cy + r - head);
            }
            canvas.drawPath(path, paint);
        }

        @Override
        public void setAlpha(int alpha) {
            paint.setAlpha(alpha);
        }

        @Override
        public void setColorFilter(ColorFilter colorFilter) {
            paint.setColorFilter(colorFilter);
        }

        @Override
        @SuppressWarnings("deprecation")
        public int getOpacity() {
            return PixelFormat.TRANSLUCENT;
        }
    }

    private static final class PlayKeyDrawable extends Drawable {
        private final int sizePx;
        private final Paint paint;

        PlayKeyDrawable(int color, int sizePx) {
            this.sizePx = sizePx;
            this.paint = new Paint(Paint.ANTI_ALIAS_FLAG);
            this.paint.setColor(color);
            this.paint.setStyle(Paint.Style.FILL);
        }

        @Override
        public int getIntrinsicWidth() {
            return sizePx;
        }

        @Override
        public int getIntrinsicHeight() {
            return sizePx;
        }

        @Override
        public void draw(Canvas canvas) {
            Rect b = getBounds();
            float l = b.left + b.width() * 0.18f;
            float r = b.left + b.width() * 0.88f;
            float t = b.top + b.height() * 0.12f;
            float bt = b.top + b.height() * 0.88f;
            float cy = b.exactCenterY();
            Path path = new Path();
            path.moveTo(l, t);
            path.lineTo(r, cy);
            path.lineTo(l, bt);
            path.close();
            canvas.drawPath(path, paint);
        }

        @Override
        public void setAlpha(int alpha) {
            paint.setAlpha(alpha);
        }

        @Override
        public void setColorFilter(ColorFilter colorFilter) {
            paint.setColorFilter(colorFilter);
        }

        @Override
        @SuppressWarnings("deprecation")
        public int getOpacity() {
            return PixelFormat.TRANSLUCENT;
        }
    }

    private static final class SparkleKeyDrawable extends Drawable {
        private final int sizePx;
        private final Paint paint;

        SparkleKeyDrawable(int color, int sizePx) {
            this.sizePx = sizePx;
            this.paint = new Paint(Paint.ANTI_ALIAS_FLAG);
            this.paint.setColor(color);
            this.paint.setStyle(Paint.Style.FILL);
        }

        @Override
        public int getIntrinsicWidth() {
            return sizePx;
        }

        @Override
        public int getIntrinsicHeight() {
            return sizePx;
        }

        @Override
        public void draw(Canvas canvas) {
            Rect b = getBounds();
            float cx = b.exactCenterX();
            float cy = b.exactCenterY();
            float r = Math.min(b.width(), b.height()) * 0.46f;
            float inner = r * 0.24f;
            Path path = new Path();
            path.moveTo(cx, cy - r);
            path.quadTo(cx + inner, cy - inner, cx + r, cy);
            path.quadTo(cx + inner, cy + inner, cx, cy + r);
            path.quadTo(cx - inner, cy + inner, cx - r, cy);
            path.quadTo(cx - inner, cy - inner, cx, cy - r);
            path.close();
            canvas.drawPath(path, paint);
        }

        @Override
        public void setAlpha(int alpha) {
            paint.setAlpha(alpha);
        }

        @Override
        public void setColorFilter(ColorFilter colorFilter) {
            paint.setColorFilter(colorFilter);
        }

        @Override
        @SuppressWarnings("deprecation")
        public int getOpacity() {
            return PixelFormat.TRANSLUCENT;
        }
    }

    public final class WebHostInterface {
        @JavascriptInterface
        public void onModifiersCleared() {
            runOnUiThread(() -> {
                if (!isTrustedWebViewOrigin()) return;
                stickyState.put("ctrl", false);
                stickyState.put("alt", false);
                stickyState.put("shift", false);
                renderStickyModifierStyles();
            });
        }

        @JavascriptInterface
        public void launchAuthUrl(String url) {
            runOnUiThread(() -> {
                if (!isTrustedWebViewOrigin()) return;
                try {
                    authManager.launchAuthSheetForResult(MainActivity.this, url, null, REQ_AUTH_CUSTOM_TAB);
                    startNativeAuthCompletionWatcher();
                } catch (Exception err) {
                    String msg = err.getMessage() != null ? err.getMessage() : "Unable to launch Google sign-in";
                    Toast.makeText(MainActivity.this, msg, Toast.LENGTH_LONG).show();
                    dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.onAuthLaunchError("
                            + JSONObject.quote(msg) + ");");
                }
            });
        }

        @JavascriptInterface
        public void openFilePicker(boolean allowMultiple) {
            runOnUiThread(() -> {
                if (!isTrustedWebViewOrigin()) return;
                filePickerBridge.open(allowMultiple);
            });
        }

        @JavascriptInterface
        public void onAuthCompleted() {
            runOnUiThread(() -> {
                if (!isTrustedWebViewOrigin()) return;
                stopNativeAuthCompletionWatcher();
                bgExecutor.execute(() -> {
                    try {
                        authManager.persistEngineCredentialsBlocking();
                        String liveStatus = NativeBridge.getAuthStatus();
                        mainHandler.post(() -> {
                            latestAuthStatusJson = liveStatus;
                            if (engineService != null) {
                                engineService.updateCachedAuthStatus(liveStatus);
                            }
                        });
                    } catch (RuntimeException ignored) {
                    }
                });
                try {
                    finishActivity(REQ_AUTH_CUSTOM_TAB);
                } catch (Exception ignored) {
                }
                Intent bringToFront = new Intent(MainActivity.this, MainActivity.class);
                bringToFront.addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP | Intent.FLAG_ACTIVITY_SINGLE_TOP);
                try {
                    startActivity(bringToFront);
                } catch (Exception ignored) {
                }
            });
        }

        @JavascriptInterface
        public void onLogout() {
            runOnUiThread(() -> {
                if (!isTrustedWebViewOrigin()) return;
                stopNativeAuthCompletionWatcher();
                authManager.clearStoredCredentials();
                latestAuthStatusJson = null;
                bgExecutor.execute(() -> {
                    try {
                        String liveStatus = NativeBridge.getAuthStatus();
                        mainHandler.post(() -> {
                            latestAuthStatusJson = liveStatus;
                            if (engineService != null) {
                                engineService.updateCachedAuthStatus(liveStatus);
                            }
                        });
                    } catch (RuntimeException ignored) {
                    }
                });
            });
        }

        @JavascriptInterface
        public void setKeybarVisible(boolean visible) {
            runOnUiThread(() -> {
                if (!isTrustedWebViewOrigin()) return;
                int vis = visible ? View.VISIBLE : View.GONE;
                keybarDivider.setVisibility(vis);
                keybarContainer.setVisibility(vis);
            });
        }

        @JavascriptInterface
        public boolean hasAllFilesAccess() {
            return StorageHelper.hasAllFilesAccess(getApplicationContext());
        }

        @JavascriptInterface
        public void requestStorageAccess() {
            runOnUiThread(() -> {
                if (!isTrustedWebViewOrigin()) return;
                MainActivity.this.requestStorageAccess();
            });
        }

        @JavascriptInterface
        @SuppressWarnings("deprecation")
        public String getAppVersion() {
            try {
                PackageInfo info;
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    info = getPackageManager().getPackageInfo(
                            getPackageName(),
                            PackageManager.PackageInfoFlags.of(0)
                    );
                } else {
                    info = getPackageManager().getPackageInfo(getPackageName(), 0);
                }
                return info.versionName != null ? info.versionName : "1.0.0";
            } catch (Exception err) {
                return "1.0.0";
            }
        }

        @JavascriptInterface
        public String getDeviceAbi() {
            String[] abis = Build.SUPPORTED_ABIS;
            return (abis != null && abis.length > 0) ? abis[0] : "arm64-v8a";
        }

        @JavascriptInterface
        public void downloadAndInstallUpdate(String apkUrl, String version) {
            startInAppUpdate(apkUrl, version, 0L);
        }

        @JavascriptInterface
        public void startInAppUpdate(String apkUrl, String version, long expectedSizeBytes) {
            runOnUiThread(() -> {
                if (!isTrustedWebViewOrigin()) return;
                if (updateDownloader != null) {
                    updateDownloader.startDownload(MainActivity.this, apkUrl, version, expectedSizeBytes);
                }
            });
        }

        @JavascriptInterface
        public void cancelUpdateDownload() {
            runOnUiThread(() -> {
                if (!isTrustedWebViewOrigin()) return;
                if (updateDownloader != null) {
                    updateDownloader.cancel();
                }
            });
        }

        @JavascriptInterface
        public void installDownloadedUpdate() {
            runOnUiThread(() -> {
                if (!isTrustedWebViewOrigin()) return;
                if (updateDownloader != null) {
                    updateDownloader.installCachedApk(MainActivity.this);
                }
            });
        }

        @JavascriptInterface
        public void openUnknownSourcesSettings() {
            runOnUiThread(() -> {
                if (!isTrustedWebViewOrigin()) return;
                if (updateDownloader != null) {
                    updateDownloader.openUnknownSourcesSettings(MainActivity.this);
                }
            });
        }

        @JavascriptInterface
        public void listInstalledAppsAsync(String reqId, boolean includeSystem, boolean forceRefresh) {
            final String safeId = reqId != null ? reqId : "";
            runOnUiThread(() -> {
                if (!isTrustedWebViewOrigin()) return;
                inspectorExecutor.execute(() -> {
                    String payload = DeviceInspector.listInstalledAppsJson(
                            getApplicationContext(),
                            includeSystem,
                            forceRefresh
                    );
                    dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.onInspectorResponse("
                            + JSONObject.quote(safeId) + ", " + JSONObject.quote(payload) + ");");
                });
            });
        }

        @JavascriptInterface
        public void getAppDetailsAsync(String reqId, String packageName) {
            final String safeId = reqId != null ? reqId : "";
            final String pkg = packageName != null ? packageName : "";
            runOnUiThread(() -> {
                if (!isTrustedWebViewOrigin()) return;
                inspectorExecutor.execute(() -> {
                    String payload = DeviceInspector.getAppDetailsJson(getApplicationContext(), pkg);
                    dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.onInspectorResponse("
                            + JSONObject.quote(safeId) + ", " + JSONObject.quote(payload) + ");");
                });
            });
        }

        @JavascriptInterface
        public String getDeviceOverview() {
            return DeviceInspector.getDeviceOverviewJson(getApplicationContext());
        }
    }
}
