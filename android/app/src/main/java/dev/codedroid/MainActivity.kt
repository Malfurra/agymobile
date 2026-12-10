package dev.codedroid

import android.Manifest
import android.accounts.AccountManager
import android.annotation.SuppressLint
import android.app.Activity
import android.app.DownloadManager
import android.content.ActivityNotFoundException
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.content.pm.PackageManager
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.ColorFilter
import android.graphics.Paint
import android.graphics.Path
import android.graphics.PixelFormat
import android.graphics.Typeface
import android.graphics.drawable.Drawable
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.os.IBinder
import android.os.SystemClock
import android.util.Log
import android.util.TypedValue
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.webkit.ConsoleMessage
import android.webkit.CookieManager
import android.webkit.JavascriptInterface
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.Button
import android.widget.FrameLayout
import android.widget.HorizontalScrollView
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.TextView
import android.widget.Toast
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.lifecycle.lifecycleScope
import androidx.webkit.WebSettingsCompat
import androidx.webkit.WebViewFeature
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import org.json.JSONObject

class MainActivity : AppCompatActivity() {
    private lateinit var authManager: AuthManager
    private lateinit var filePickerBridge: FilePickerBridge

    private lateinit var rootLayout: LinearLayout
    private lateinit var webView: WebView
    private lateinit var bootOverlay: LinearLayout
    private lateinit var bootSpinner: ProgressBar
    private lateinit var bootMessage: TextView
    private lateinit var retryButton: Button
    private lateinit var storageKeyButton: TextView
    private lateinit var keybarDivider: View
    private lateinit var keybarContainer: View

    private val stickyButtons = mutableMapOf<String, TextView>()
    private val stickyState = mutableMapOf("ctrl" to false, "alt" to false, "shift" to false)

    private var engineService: EngineService? = null
    private var serviceBound = false
    private var stateJob: Job? = null
    private var activeEndpoint: EngineEndpoint? = null
    private var loadedPort: Int = -1
    private var pageLoaded = false
    private var pendingAuthUri: Uri? = null
    private var pendingGoogleAuthUrl: String? = null
    private var googlePickerLaunchedAtMs: Long = 0L
    private var latestAuthStatusJson: String? = null
    private var lastBackPressMs: Long = 0L

    private val googleAccountPickerLauncher =
        registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
            val targetUrl = pendingGoogleAuthUrl
            val elapsedMs = SystemClock.elapsedRealtime() - googlePickerLaunchedAtMs
            pendingGoogleAuthUrl = null
            if (targetUrl.isNullOrBlank()) return@registerForActivityResult
            if (result.resultCode == Activity.RESULT_OK) {
                val chosenEmail = result.data?.getStringExtra(AccountManager.KEY_ACCOUNT_NAME)
                try {
                    authManager.launchAuthSheet(this, targetUrl, loginHint = chosenEmail)
                } catch (err: Exception) {
                    Toast.makeText(
                        this,
                        err.message ?: "Unable to open Google sign-in",
                        Toast.LENGTH_LONG
                    ).show()
                }
            } else if (elapsedMs < 350L) {
                // Device/OEM auto-dismissed the system account picker (e.g. no saved Google account);
                // fall straight into the auth sheet so the user can still sign in cleanly.
                try {
                    authManager.launchAuthSheet(this, targetUrl, loginHint = null)
                } catch (err: Exception) {
                    Toast.makeText(
                        this,
                        err.message ?: "Unable to open Google sign-in",
                        Toast.LENGTH_LONG
                    ).show()
                }
            } else {
                dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.onAuthCancelled && window.__CODEDROID_BRIDGE__.onAuthCancelled();")
            }
        }

    private val notificationPermissionLauncher =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) { _ -> }

    private val legacyStorageLauncher =
        registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) { _ ->
            refreshStorageKeyVisibility()
        }

    private val manageStorageLauncher =
        registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { _ ->
            refreshStorageKeyVisibility()
        }

    private val serviceConnection = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName?, service: IBinder?) {
            val binder = service as? EngineService.LocalBinder ?: return
            val instance = binder.getService()
            engineService = instance
            serviceBound = true
            observeEngineState(instance)
        }

        override fun onServiceDisconnected(name: ComponentName?) {
            stateJob?.cancel()
            stateJob = null
            engineService = null
            serviceBound = false
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        authManager = AuthManager(applicationContext)
        filePickerBridge = FilePickerBridge(
            activity = this,
            attachmentsDirProvider = {
                engineService?.currentSandboxPaths()?.attachmentsDir
                    ?: StorageHelper.resolvePaths(applicationContext).attachmentsDir
            },
            onFilesReady = { pathsJson ->
                dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.onFilesPicked(${JSONObject.quote(pathsJson)});")
            },
            onCancelled = {
                dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.onFilePickerCancelled();")
            },
            onError = { message ->
                Toast.makeText(this, message, Toast.LENGTH_LONG).show()
            }
        )

        configureSystemBars()
        setContentView(buildContentView())
        configureWebView()
        wireInsets()
        registerBackNavigation()

        pendingAuthUri = authManager.extractAuthCallbackUri(intent)
        requestNotificationPermissionIfNeeded()

        EngineService.start(this)
        bindService(Intent(this, EngineService::class.java), serviceConnection, Context.BIND_AUTO_CREATE)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        val callbackUri = authManager.extractAuthCallbackUri(intent) ?: return
        if (activeEndpoint != null) {
            processAuthCallbackUri(callbackUri)
        } else {
            pendingAuthUri = callbackUri
        }
    }

    override fun onResume() {
        super.onResume()
        webView.onResume()
        refreshStorageKeyVisibility()
        if (activeEndpoint != null && pendingAuthUri == null) {
            lifecycleScope.launch {
                try {
                    authManager.persistEngineCredentials()
                    val statusJson = kotlinx.coroutines.withContext(Dispatchers.IO) {
                        NativeBridge.getAuthStatus()
                    }
                    pushAuthStatusToWeb(statusJson)
                } catch (err: RuntimeException) {
                    Log.w(TAG, "Auth status sync on resume skipped: ${err.message}")
                }
            }
        }
    }

    override fun onPause() {
        webView.onPause()
        super.onPause()
    }

    override fun onDestroy() {
        stateJob?.cancel()
        if (serviceBound) {
            unbindService(serviceConnection)
            serviceBound = false
        }
        webView.removeJavascriptInterface(JS_HOST_NAME)
        webView.stopLoading()
        (webView.parent as? ViewGroup)?.removeView(webView)
        webView.destroy()
        super.onDestroy()
    }

    private fun configureSystemBars() {
        WindowCompat.setDecorFitsSystemWindows(window, false)
        val controller = WindowCompat.getInsetsController(window, window.decorView)
        controller.isAppearanceLightStatusBars = false
        controller.isAppearanceLightNavigationBars = false
    }

    private fun buildContentView(): View {
        val bgColor = ContextCompat.getColor(this, R.color.cd_bg)
        val surfaceColor = ContextCompat.getColor(this, R.color.cd_surface)
        val borderColor = ContextCompat.getColor(this, R.color.cd_border)
        val fgColor = ContextCompat.getColor(this, R.color.cd_fg)
        val mutedColor = ContextCompat.getColor(this, R.color.cd_fg_muted)
        val accentColor = ContextCompat.getColor(this, R.color.cd_accent)

        rootLayout = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(bgColor)
            layoutParams = ViewGroup.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.MATCH_PARENT
            )
        }

        val webContainer = FrameLayout(this).apply {
            setBackgroundColor(bgColor)
            layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.MATCH_PARENT,
                0,
                1f
            )
        }

        webView = WebView(this).apply {
            setBackgroundColor(bgColor)
            setLayerType(View.LAYER_TYPE_HARDWARE, null)
            overScrollMode = View.OVER_SCROLL_NEVER
            isVerticalScrollBarEnabled = false
            layoutParams = FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT
            )
        }
        webContainer.addView(webView)

        bootSpinner = ProgressBar(this).apply {
            isIndeterminate = true
        }
        bootMessage = TextView(this).apply {
            text = getString(R.string.boot_status_default)
            setTextColor(mutedColor)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 13.5f)
            gravity = Gravity.CENTER
            setPadding(dp(24), dp(14), dp(24), dp(14))
        }
        retryButton = Button(this).apply {
            text = getString(R.string.boot_retry)
            setTextColor(Color.WHITE)
            background = roundedDrawable(accentColor, dp(8).toFloat())
            visibility = View.GONE
            setPadding(dp(22), dp(8), dp(22), dp(8))
            setOnClickListener {
                showBootState(getString(R.string.boot_status_default), isError = false)
                EngineService.start(this@MainActivity)
                engineService?.retryStart()
            }
        }
        bootOverlay = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
            setBackgroundColor(bgColor)
            layoutParams = FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT
            )
            addView(ImageView(this@MainActivity).apply {
                setImageResource(R.drawable.ic_launcher_foreground)
                layoutParams = LinearLayout.LayoutParams(dp(72), dp(72)).apply {
                    bottomMargin = dp(8)
                }
            })
            addView(TextView(this@MainActivity).apply {
                text = getString(R.string.app_name)
                setTextColor(fgColor)
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 20f)
                typeface = Typeface.DEFAULT_BOLD
                setPadding(0, 0, 0, dp(12))
            }, LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
            ))
            addView(bootSpinner)
            addView(bootMessage)
            addView(retryButton)
        }
        webContainer.addView(bootOverlay)

        keybarDivider = View(this).apply {
            setBackgroundColor(borderColor)
            visibility = View.GONE
            layoutParams = LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, dp(1))
        }

        keybarContainer = buildAccessoryKeybar(surfaceColor, fgColor, accentColor).apply {
            visibility = View.GONE
        }
        rootLayout.addView(webContainer)
        rootLayout.addView(keybarDivider)
        rootLayout.addView(keybarContainer)
        return rootLayout
    }

    private data class KeySpec(
        val label: String,
        val key: String = label,
        val code: String = label,
        val keyCode: Int = 0,
        val modifier: String? = null,
        val action: String? = null,
        val arrowDir: String? = null
    )

    private fun buildAccessoryKeybar(surfaceColor: Int, fgColor: Int, accentColor: Int): View {
        val keyBg = ContextCompat.getColor(this, R.color.cd_key)
        val runColor = Color.parseColor("#16A34A")
        val specs = listOf(
            KeySpec("Agent", action = "agent"),
            KeySpec("Run", action = "run"),
            KeySpec("Esc", key = "Escape", code = "Escape", keyCode = 27),
            KeySpec("Tab", key = "Tab", code = "Tab", keyCode = 9),
            KeySpec("Ctrl", modifier = "ctrl"),
            KeySpec("Alt", modifier = "alt"),
            KeySpec("Shift", modifier = "shift"),
            KeySpec("", key = "ArrowLeft", code = "ArrowLeft", keyCode = 37, arrowDir = "left"),
            KeySpec("", key = "ArrowDown", code = "ArrowDown", keyCode = 40, arrowDir = "down"),
            KeySpec("", key = "ArrowUp", code = "ArrowUp", keyCode = 38, arrowDir = "up"),
            KeySpec("", key = "ArrowRight", code = "ArrowRight", keyCode = 39, arrowDir = "right"),
            KeySpec("|"),
            KeySpec("/"),
            KeySpec("\\"),
            KeySpec("-"),
            KeySpec("_"),
            KeySpec("{"),
            KeySpec("}"),
            KeySpec("["),
            KeySpec("]"),
            KeySpec("("),
            KeySpec(")"),
            KeySpec(";"),
            KeySpec(":"),
            KeySpec("\""),
            KeySpec("'"),
            KeySpec("`"),
            KeySpec("~"),
            KeySpec("Storage", action = "storage")
        )

        val row = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(8), dp(6), dp(8), dp(6))
        }

        for (spec in specs) {
            val isAgent = spec.action == "agent"
            val isRun = spec.action == "run"
            val isArrow = spec.arrowDir != null
            val chipBg = when {
                isAgent -> accentColor
                isRun -> runColor
                else -> keyBg
            }
            val chip = TextView(this).apply {
                text = spec.label
                setTextColor(if (isAgent || isRun) Color.WHITE else fgColor)
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 12.5f)
                typeface = if (spec.modifier != null || isAgent || isRun) Typeface.DEFAULT_BOLD else Typeface.MONOSPACE
                gravity = Gravity.CENTER
                minWidth = dp(if (isArrow || spec.label.length == 1) 38 else 50)
                minimumHeight = dp(38)
                setPadding(dp(if (isArrow) 10 else 11), dp(6), dp(if (isArrow) 10 else 11), dp(6))
                background = roundedDrawable(chipBg, dp(8).toFloat())
                if (isAgent) {
                    val spark = SparkleKeyDrawable(Color.WHITE, dp(14))
                    spark.setBounds(0, 0, dp(14), dp(14))
                    setCompoundDrawables(spark, null, null, null)
                    compoundDrawablePadding = dp(5)
                } else if (isRun) {
                    val play = PlayKeyDrawable(Color.WHITE, dp(12))
                    play.setBounds(0, 0, dp(12), dp(12))
                    setCompoundDrawables(play, null, null, null)
                    compoundDrawablePadding = dp(5)
                } else if (isArrow) {
                    val arrow = ArrowKeyDrawable(spec.arrowDir!!, fgColor, dp(16))
                    arrow.setBounds(0, 0, dp(16), dp(16))
                    setCompoundDrawables(arrow, null, null, null)
                    contentDescription = spec.key
                }
                isClickable = true
                isFocusable = false
                setOnClickListener { onAccessoryKeyPressed(spec) }
            }
            val lp = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.WRAP_CONTENT,
                dp(38)
            ).apply {
                marginEnd = dp(6)
            }
            if (spec.modifier != null) {
                stickyButtons[spec.modifier] = chip
            }
            if (spec.action == "storage") {
                storageKeyButton = chip
            }
            row.addView(chip, lp)
        }

        refreshStorageKeyVisibility()

        return HorizontalScrollView(this).apply {
            setBackgroundColor(surfaceColor)
            isHorizontalScrollBarEnabled = false
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
            )
            addView(row)
        }
    }

    private fun onAccessoryKeyPressed(spec: KeySpec) {
        when {
            spec.action == "agent" -> {
                dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.toggleAgentBoard();")
            }
            spec.action == "run" -> {
                dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.toggleRunnerBoard();")
            }
            spec.action == "storage" -> {
                requestStorageAccess()
            }
            spec.modifier != null -> {
                val next = !(stickyState[spec.modifier] ?: false)
                stickyState[spec.modifier] = next
                renderStickyModifierStyles()
                dispatchJs(
                    "window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.setModifier(${JSONObject.quote(spec.modifier)}, $next);"
                )
            }
            else -> {
                val keyQ = JSONObject.quote(spec.key)
                val codeQ = JSONObject.quote(spec.code)
                dispatchJs(
                    "window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.sendKey($keyQ, $codeQ, ${spec.keyCode});"
                )
            }
        }
    }

    private fun renderStickyModifierStyles() {
        val keyBg = ContextCompat.getColor(this, R.color.cd_key)
        val accentColor = ContextCompat.getColor(this, R.color.cd_accent)
        val fgColor = ContextCompat.getColor(this, R.color.cd_fg)
        for ((name, view) in stickyButtons) {
            val active = stickyState[name] == true
            view.background = roundedDrawable(if (active) accentColor else keyBg, dp(6).toFloat())
            view.setTextColor(if (active) Color.WHITE else fgColor)
        }
    }

    @SuppressLint("SetJavaScriptEnabled")
    private fun configureWebView() {
        CookieManager.getInstance().apply {
            setAcceptCookie(true)
            setAcceptThirdPartyCookies(webView, false)
        }

        webView.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = true
            databaseEnabled = true
            setSupportZoom(false)
            builtInZoomControls = false
            displayZoomControls = false
            mediaPlaybackRequiresUserGesture = false
            allowFileAccess = false
            allowContentAccess = false
            mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
            cacheMode = WebSettings.LOAD_DEFAULT
            useWideViewPort = true
            loadWithOverviewMode = true
        }

        if (WebViewFeature.isFeatureSupported(WebViewFeature.ALGORITHMIC_DARKENING)) {
            WebSettingsCompat.setAlgorithmicDarkeningAllowed(webView.settings, false)
        }

        webView.addJavascriptInterface(WebHostInterface(), JS_HOST_NAME)

        webView.webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(
                view: WebView,
                request: WebResourceRequest
            ): Boolean {
                val uri = request.url ?: return true
                if (isLoopbackEndpointUri(uri)) {
                    return false
                }
                if (!request.isForMainFrame &&
                    uri.scheme.equals("http", ignoreCase = true) &&
                    isLoopbackHost(uri.host)
                ) {
                    return false
                }
                if (uri.scheme.equals("https", ignoreCase = true) ||
                    (uri.scheme.equals("http", ignoreCase = true) && isLoopbackHost(uri.host))
                ) {
                    try {
                        authManager.launchCustomTab(this@MainActivity, uri.toString())
                    } catch (err: Exception) {
                        Toast.makeText(
                            this@MainActivity,
                            "Unable to open link: ${err.message}",
                            Toast.LENGTH_SHORT
                        ).show()
                    }
                }
                return true
            }

            override fun onPageFinished(view: WebView, url: String?) {
                super.onPageFinished(view, url)
                if (!isLoopbackEndpointUrl(url)) return
                pageLoaded = true
                bootOverlay.visibility = View.GONE
                latestAuthStatusJson?.let { status ->
                    pushAuthStatusToWeb(status)
                }
            }
        }

        webView.webChromeClient = object : WebChromeClient() {
            override fun onConsoleMessage(consoleMessage: ConsoleMessage): Boolean {
                Log.d(
                    TAG,
                    "WebView[${consoleMessage.messageLevel()}]: ${consoleMessage.message()} (${consoleMessage.sourceId()}:${consoleMessage.lineNumber()})"
                )
                return true
            }
        }
    }

    private fun wireInsets() {
        ViewCompat.setOnApplyWindowInsetsListener(rootLayout) { view, insets ->
            val sysBars = insets.getInsets(WindowInsetsCompat.Type.systemBars())
            val ime = insets.getInsets(WindowInsetsCompat.Type.ime())
            val bottomInset = maxOf(sysBars.bottom, ime.bottom)
            view.setPadding(sysBars.left, sysBars.top, sysBars.right, bottomInset)
            // Padding shrinks the WebView directly above IME + native keybar, so clear extra CSS offset.
            dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.onKeyboardInsetChanged(0);")
            WindowInsetsCompat.CONSUMED
        }
    }

    private fun registerBackNavigation() {
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                val now = System.currentTimeMillis()
                if (now - lastBackPressMs < 900L) {
                    moveTaskToBack(true)
                    return
                }
                lastBackPressMs = now
                dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.sendKey('Escape', 'Escape', 27);")
            }
        })
    }

    private fun observeEngineState(service: EngineService) {
        stateJob?.cancel()
        stateJob = lifecycleScope.launch {
            service.state.collect { engineState ->
                when (engineState) {
                    is EngineState.Starting -> {
                        if (!pageLoaded) {
                            showBootState(engineState.message, isError = false)
                        }
                    }
                    is EngineState.Ready -> {
                        activeEndpoint = engineState.endpoint
                        latestAuthStatusJson = engineState.initialAuthStatusJson
                        if (loadedPort != engineState.endpoint.port) {
                            loadedPort = engineState.endpoint.port
                            pageLoaded = false
                            val url = Uri.Builder()
                                .scheme("http")
                                .encodedAuthority("${engineState.endpoint.host}:${engineState.endpoint.port}")
                                .path("/")
                                .appendQueryParameter("token", engineState.endpoint.token)
                                .appendQueryParameter("folder", engineState.paths.defaultWorkspaceDir.absolutePath)
                                .build()
                                .toString()
                            webView.loadUrl(url)
                        }
                        pendingAuthUri?.let { uri ->
                            pendingAuthUri = null
                            processAuthCallbackUri(uri)
                        }
                    }
                    is EngineState.Failed -> {
                        pageLoaded = false
                        loadedPort = -1
                        showBootState("Engine error: ${engineState.message}", isError = true)
                    }
                    EngineState.Stopped -> {
                        activeEndpoint = null
                        pageLoaded = false
                        loadedPort = -1
                        showBootState("CodeDroid engine stopped.", isError = true)
                    }
                }
            }
        }
    }

    private fun processAuthCallbackUri(uri: Uri) {
        lifecycleScope.launch {
            try {
                val statusJson = authManager.completeCallbackUri(uri)
                pushAuthStatusToWeb(statusJson)
            } catch (err: Exception) {
                Log.w(TAG, "OAuth callback failed: ${err.message}")
                Toast.makeText(
                    this@MainActivity,
                    err.message ?: "Subscription sign-in failed",
                    Toast.LENGTH_LONG
                ).show()
                dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.onAuthUpdated(null);")
            }
        }
    }

    private fun pushAuthStatusToWeb(statusJson: String) {
        latestAuthStatusJson = statusJson
        if (pageLoaded) {
            dispatchJs("window.__CODEDROID_BRIDGE__ && window.__CODEDROID_BRIDGE__.onAuthUpdated(${JSONObject.quote(statusJson)});")
        }
    }

    private fun showBootState(message: String, isError: Boolean) {
        bootOverlay.visibility = View.VISIBLE
        bootMessage.text = message
        bootSpinner.visibility = if (isError) View.GONE else View.VISIBLE
        retryButton.visibility = if (isError) View.VISIBLE else View.GONE
    }

    private fun requestNotificationPermissionIfNeeded() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        val granted = ContextCompat.checkSelfPermission(
            this,
            Manifest.permission.POST_NOTIFICATIONS
        ) == PackageManager.PERMISSION_GRANTED
        if (!granted) {
            notificationPermissionLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
    }

    private fun requestStorageAccess() {
        if (StorageHelper.hasAllFilesAccess(this)) {
            refreshStorageKeyVisibility()
            return
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            try {
                manageStorageLauncher.launch(StorageHelper.buildManageAllFilesIntent(this))
            } catch (_: ActivityNotFoundException) {
                Toast.makeText(this, "Open system Settings to allow All Files Access.", Toast.LENGTH_LONG).show()
            }
        } else {
            legacyStorageLauncher.launch(StorageHelper.legacyStoragePermissions)
        }
    }

    private fun refreshStorageKeyVisibility() {
        if (!::storageKeyButton.isInitialized) return
        storageKeyButton.visibility =
            if (StorageHelper.hasAllFilesAccess(this)) View.GONE else View.VISIBLE
    }

    private fun isLoopbackEndpointUrl(rawUrl: String?): Boolean {
        if (rawUrl.isNullOrBlank()) return false
        return isLoopbackEndpointUri(Uri.parse(rawUrl))
    }

    private fun isLoopbackEndpointUri(uri: Uri): Boolean {
        val endpoint = activeEndpoint ?: return false
        return uri.scheme.equals("http", ignoreCase = true) &&
            isLoopbackHost(uri.host) &&
            uri.port == endpoint.port
    }

    private fun isLoopbackHost(host: String?): Boolean {
        return host == "127.0.0.1" || host.equals("localhost", ignoreCase = true)
    }

    private fun dispatchJs(script: String) {
        if (!::webView.isInitialized) return
        webView.post {
            webView.evaluateJavascript(script, null)
        }
    }

    private fun roundedDrawable(fillColor: Int, radiusPx: Float): GradientDrawable {
        return GradientDrawable().apply {
            shape = GradientDrawable.RECTANGLE
            cornerRadius = radiusPx
            setColor(fillColor)
        }
    }

    private class ArrowKeyDrawable(
        private val direction: String,
        color: Int,
        private val sizePx: Int
    ) : Drawable() {
        private val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            this.color = color
            style = Paint.Style.STROKE
            strokeWidth = (sizePx / 8.5f).coerceAtLeast(2.2f)
            strokeCap = Paint.Cap.ROUND
            strokeJoin = Paint.Join.ROUND
        }

        override fun getIntrinsicWidth(): Int = sizePx
        override fun getIntrinsicHeight(): Int = sizePx

        override fun draw(canvas: Canvas) {
            val b = bounds
            val w = b.width().toFloat()
            val h = b.height().toFloat()
            val cx = b.left + w / 2f
            val cy = b.top + h / 2f
            val r = minOf(w, h) * 0.34f
            val head = r * 0.65f
            val path = Path()
            when (direction) {
                "left" -> {
                    path.moveTo(cx + r, cy)
                    path.lineTo(cx - r, cy)
                    path.moveTo(cx - r + head, cy - head)
                    path.lineTo(cx - r, cy)
                    path.lineTo(cx - r + head, cy + head)
                }
                "right" -> {
                    path.moveTo(cx - r, cy)
                    path.lineTo(cx + r, cy)
                    path.moveTo(cx + r - head, cy - head)
                    path.lineTo(cx + r, cy)
                    path.lineTo(cx + r - head, cy + head)
                }
                "up" -> {
                    path.moveTo(cx, cy + r)
                    path.lineTo(cx, cy - r)
                    path.moveTo(cx - head, cy - r + head)
                    path.lineTo(cx, cy - r)
                    path.lineTo(cx + head, cy - r + head)
                }
                else -> {
                    path.moveTo(cx, cy - r)
                    path.lineTo(cx, cy + r)
                    path.moveTo(cx - head, cy + r - head)
                    path.lineTo(cx, cy + r)
                    path.lineTo(cx + head, cy + r - head)
                }
            }
            canvas.drawPath(path, paint)
        }

        override fun setAlpha(alpha: Int) {
            paint.alpha = alpha
        }

        override fun setColorFilter(colorFilter: ColorFilter?) {
            paint.colorFilter = colorFilter
        }

        @Deprecated("Deprecated in Java")
        override fun getOpacity(): Int = PixelFormat.TRANSLUCENT
    }

    private class PlayKeyDrawable(
        color: Int,
        private val sizePx: Int
    ) : Drawable() {
        private val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            this.color = color
            style = Paint.Style.FILL
        }

        override fun getIntrinsicWidth(): Int = sizePx
        override fun getIntrinsicHeight(): Int = sizePx

        override fun draw(canvas: Canvas) {
            val b = bounds
            val l = b.left + b.width() * 0.18f
            val r = b.left + b.width() * 0.88f
            val t = b.top + b.height() * 0.12f
            val bt = b.top + b.height() * 0.88f
            val cy = b.exactCenterY()
            val path = Path().apply {
                moveTo(l, t)
                lineTo(r, cy)
                lineTo(l, bt)
                close()
            }
            canvas.drawPath(path, paint)
        }

        override fun setAlpha(alpha: Int) {
            paint.alpha = alpha
        }

        override fun setColorFilter(colorFilter: ColorFilter?) {
            paint.colorFilter = colorFilter
        }

        @Deprecated("Deprecated in Java")
        override fun getOpacity(): Int = PixelFormat.TRANSLUCENT
    }

    private class SparkleKeyDrawable(
        color: Int,
        private val sizePx: Int
    ) : Drawable() {
        private val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
            this.color = color
            style = Paint.Style.FILL
        }

        override fun getIntrinsicWidth(): Int = sizePx
        override fun getIntrinsicHeight(): Int = sizePx

        override fun draw(canvas: Canvas) {
            val b = bounds
            val cx = b.exactCenterX()
            val cy = b.exactCenterY()
            val r = minOf(b.width(), b.height()) * 0.46f
            val inner = r * 0.24f
            val path = Path().apply {
                moveTo(cx, cy - r)
                quadTo(cx + inner, cy - inner, cx + r, cy)
                quadTo(cx + inner, cy + inner, cx, cy + r)
                quadTo(cx - inner, cy + inner, cx - r, cy)
                quadTo(cx - inner, cy - inner, cx, cy - r)
                close()
            }
            canvas.drawPath(path, paint)
        }

        override fun setAlpha(alpha: Int) {
            paint.alpha = alpha
        }

        override fun setColorFilter(colorFilter: ColorFilter?) {
            paint.colorFilter = colorFilter
        }

        @Deprecated("Deprecated in Java")
        override fun getOpacity(): Int = PixelFormat.TRANSLUCENT
    }

    private fun dp(value: Int): Int {
        return TypedValue.applyDimension(
            TypedValue.COMPLEX_UNIT_DIP,
            value.toFloat(),
            resources.displayMetrics
        ).toInt()
    }

    private inner class WebHostInterface {
        @JavascriptInterface
        fun onModifiersCleared() {
            runOnUiThread {
                if (!isLoopbackEndpointUrl(webView.url)) return@runOnUiThread
                stickyState["ctrl"] = false
                stickyState["alt"] = false
                stickyState["shift"] = false
                renderStickyModifierStyles()
            }
        }

        @JavascriptInterface
        fun launchAuthUrl(url: String) {
            runOnUiThread {
                if (!isLoopbackEndpointUrl(webView.url)) return@runOnUiThread
                val parsed = AuthManager.parseAllowedAuthUri(url)
                val isGoogleOAuth = parsed != null &&
                    parsed.host.equals("accounts.google.com", ignoreCase = true) &&
                    (parsed.path?.contains("oauth2", ignoreCase = true) == true) &&
                    parsed.getQueryParameter("login_hint").isNullOrBlank()

                if (isGoogleOAuth) {
                    try {
                        val chooseIntent = AccountManager.newChooseAccountIntent(
                            null,
                            null,
                            arrayOf("com.google"),
                            null,
                            null,
                            null,
                            null
                        )
                        if (chooseIntent.resolveActivity(packageManager) != null) {
                            pendingGoogleAuthUrl = url
                            googlePickerLaunchedAtMs = SystemClock.elapsedRealtime()
                            googleAccountPickerLauncher.launch(chooseIntent)
                            return@runOnUiThread
                        }
                    } catch (_: Exception) {
                        pendingGoogleAuthUrl = null
                    }
                }

                try {
                    authManager.launchAuthSheet(this@MainActivity, url)
                } catch (err: Exception) {
                    Toast.makeText(
                        this@MainActivity,
                        err.message ?: "Unable to launch Google sign-in",
                        Toast.LENGTH_LONG
                    ).show()
                }
            }
        }

        @JavascriptInterface
        fun openFilePicker(allowMultiple: Boolean) {
            runOnUiThread {
                if (!isLoopbackEndpointUrl(webView.url)) return@runOnUiThread
                filePickerBridge.open(allowMultiple)
            }
        }

        @JavascriptInterface
        fun onAuthCompleted() {
            runOnUiThread {
                if (!isLoopbackEndpointUrl(webView.url)) return@runOnUiThread
                lifecycleScope.launch {
                    try {
                        authManager.persistEngineCredentials()
                    } catch (_: RuntimeException) {}
                }
                val bringToFront = Intent(this@MainActivity, MainActivity::class.java).apply {
                    addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
                }
                try {
                    startActivity(bringToFront)
                } catch (_: Exception) {}
            }
        }

        @JavascriptInterface
        fun onLogout() {
            runOnUiThread {
                if (!isLoopbackEndpointUrl(webView.url)) return@runOnUiThread
                authManager.clearStoredCredentials()
                latestAuthStatusJson = null
            }
        }

        @JavascriptInterface
        fun setKeybarVisible(visible: Boolean) {
            runOnUiThread {
                if (!isLoopbackEndpointUrl(webView.url)) return@runOnUiThread
                val vis = if (visible) View.VISIBLE else View.GONE
                keybarDivider.visibility = vis
                keybarContainer.visibility = vis
            }
        }

        @JavascriptInterface
        fun hasAllFilesAccess(): Boolean {
            return StorageHelper.hasAllFilesAccess(applicationContext)
        }

        @JavascriptInterface
        fun requestStorageAccess() {
            runOnUiThread {
                if (!isLoopbackEndpointUrl(webView.url)) return@runOnUiThread
                this@MainActivity.requestStorageAccess()
            }
        }

        @JavascriptInterface
        fun getAppVersion(): String {
            return try {
                val info = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    packageManager.getPackageInfo(packageName, PackageManager.PackageInfoFlags.of(0))
                } else {
                    @Suppress("DEPRECATION")
                    packageManager.getPackageInfo(packageName, 0)
                }
                info.versionName ?: "1.0.0"
            } catch (_: Exception) {
                "1.0.0"
            }
        }

        @JavascriptInterface
        fun getDeviceAbi(): String {
            return Build.SUPPORTED_ABIS.firstOrNull() ?: "arm64-v8a"
        }

        @JavascriptInterface
        fun downloadAndInstallUpdate(apkUrl: String, version: String) {
            runOnUiThread {
                if (!isLoopbackEndpointUrl(webView.url)) return@runOnUiThread
                val cleanUrl = apkUrl.trim()
                if (!cleanUrl.startsWith("https://github.com/Malfurra/agymobile/releases/")) {
                    Toast.makeText(this@MainActivity, "Blocked untrusted update URL", Toast.LENGTH_SHORT).show()
                    return@runOnUiThread
                }
                val safeVer = version.replace(Regex("[^A-Za-z0-9._-]"), "")
                val fileName = if (safeVer.isNotEmpty()) "Singularity-v$safeVer.apk" else "Singularity-latest.apk"
                try {
                    val dm = getSystemService(Context.DOWNLOAD_SERVICE) as DownloadManager
                    val req = DownloadManager.Request(Uri.parse(cleanUrl))
                        .setTitle("Singularity v$safeVer")
                        .setDescription("Mengunduh pembaruan Singularity…")
                        .setNotificationVisibility(DownloadManager.Request.VISIBILITY_VISIBLE_NOTIFY_COMPLETED)
                        .setMimeType("application/vnd.android.package-archive")
                        .setDestinationInExternalPublicDir(Environment.DIRECTORY_DOWNLOADS, fileName)
                    dm.enqueue(req)
                    Toast.makeText(
                        this@MainActivity,
                        "Mengunduh $fileName — ketuk notifikasi setelah selesai untuk memasang.",
                        Toast.LENGTH_LONG
                    ).show()
                } catch (_: Exception) {
                    try {
                        startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(cleanUrl)))
                    } catch (err: Exception) {
                        Toast.makeText(this@MainActivity, "Gagal membuka link update: ${err.message}", Toast.LENGTH_LONG).show()
                    }
                }
            }
        }
    }

    companion object {
        private const val TAG = "CodeDroidMain"
        private const val JS_HOST_NAME = "AndroidHost"
    }
}
