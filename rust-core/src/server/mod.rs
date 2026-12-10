use crate::{
    agent_runner, auth,
    config::{
        self, extract_query_token, unix_now_millis, EngineConfig, SESSION_COOKIE_NAME,
    },
    exthost, fs_provider, pty, AppState,
};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path as AxumPath, Query, Request, State,
    },
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::get,
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::broadcast, time};

const WS_PING_INTERVAL_SECS: u64 = 25;

const WORKBENCH_HTML_CANDIDATES: &[&str] = &[
    "index.html",
    "out/vs/code/browser/workbench/workbench.html",
    "out/vs/code/browser/workbench/workbench-dev.html",
];

#[derive(Default, Deserialize)]
struct WorkbenchQuery {
    #[serde(default)]
    folder: Option<String>,
}

#[derive(Default, Deserialize)]
struct PreviewQuery {
    #[serde(default)]
    workspace: Option<String>,
    #[serde(default)]
    debug: Option<bool>,
}

#[derive(Deserialize)]
struct JsonRpcRequest {
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Deserialize)]
struct WatchParams {
    path: String,
    #[serde(default = "default_true")]
    recursive: bool,
    #[serde(default)]
    excludes: Vec<String>,
}

#[derive(Deserialize)]
struct UnwatchParams {
    #[serde(alias = "watchId")]
    watch_id: String,
}

#[derive(Default, Deserialize)]
struct LogsParams {
    #[serde(default)]
    limit: Option<usize>,
}

fn default_true() -> bool {
    true
}

/// Composes the full loopback HTTP + WebSocket server:
/// - Public: `/health` and loopback `/api/auth/callback` (gated by single-use PKCE `state`).
/// - Protected (constant-time 256-bit session token via header, `?token=`, or `HttpOnly` cookie):
///   `/ws/vscode`, `/ws/pty/:session_id`, `/ws/agent/:run_id`, `/api/auth/*`, `/api/agent/*`,
///   `/api/fs/*`, `/api/pty/*`, `/api/exthost/*`, `/api/extensions/*`, `/extensions-static/*`,
///   and the Brotli-aware VS Code OSS Web Workbench static server.
pub fn build_router(state: &AppState) -> Router {
    let public_routes = Router::new()
        .route(
            "/health",
            get(|| async {
                Json(json!({
                    "status": "ok",
                    "service": "vscore",
                    "version": env!("CARGO_PKG_VERSION")
                }))
            }),
        )
        .merge(auth::public_router(Arc::clone(&state.auth)));

    let core_state_routes = Router::new()
        .route("/", get(serve_workbench_index))
        .route("/index.html", get(serve_workbench_index))
        .route("/ws/vscode", get(upgrade_vscode_ws))
        .route("/api/preview/*path", get(serve_workspace_preview))
        .route("/extensions-static/*path", get(serve_extension_asset))
        .route("/*path", get(serve_workbench_asset))
        .with_state(state.clone());

    let protected_routes = Router::new()
        .merge(auth::protected_router(Arc::clone(&state.auth)))
        .merge(agent_runner::router(Arc::clone(&state.agent)))
        .merge(fs_provider::router(Arc::clone(&state.fs)))
        .merge(pty::ws_pty::router(Arc::clone(&state.pty)))
        .merge(exthost::router(Arc::clone(&state.exthost)))
        .merge(core_state_routes)
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state.config),
            attach_session_cookie_when_queried,
        ))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state.config),
            config::require_session_token,
        ));

    public_routes
        .merge(protected_routes)
        .layer(middleware::from_fn(apply_security_headers))
}

async fn attach_session_cookie_when_queried(
    State(config): State<Arc<EngineConfig>>,
    request: Request,
    next: Next,
) -> Response {
    let should_set_cookie = extract_query_token(&request)
        .is_some_and(|token| config.verify_session_token(&token));
    let mut response = next.run(request).await;
    if should_set_cookie {
        let cookie = format!(
            "{SESSION_COOKIE_NAME}={}; HttpOnly; SameSite=Strict; Path=/",
            config.session_token()
        );
        if let Ok(val) = HeaderValue::from_str(&cookie) {
            response.headers_mut().append(header::SET_COOKIE, val);
        }
    }
    response
}

async fn apply_security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("SAMEORIGIN"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

async fn serve_workbench_index(
    State(state): State<AppState>,
    Query(query): Query<WorkbenchQuery>,
) -> Response {
    let workspace = query
        .folder
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            state
                .config
                .default_workspace_dir
                .to_string_lossy()
                .into_owned()
        });

    let found = WORKBENCH_HTML_CANDIDATES
        .iter()
        .map(|rel| state.config.web_root_dir.join(rel))
        .find(|path| path.is_file());

    let Some(html_path) = found else {
        let missing = html_escape(&state.config.web_root_dir.display().to_string());
        let body = format!(
            "<!doctype html><html><head><meta charset='utf-8'>\
             <meta name='viewport' content='width=device-width,initial-scale=1'>\
             <title>CodeDroid Workbench Missing</title>\
             <style>body{{font-family:system-ui,sans-serif;background:#1e1e1e;color:#e5e5e5;\
             display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;padding:24px;}}\
             .card{{max-width:480px;background:#252526;border:1px solid #3c3c3c;border-radius:12px;padding:24px;}}\
             code{{background:#111;padding:2px 6px;border-radius:4px;}}</style></head>\
             <body><div class='card'><h2>VS Code Web bundle not installed</h2>\
             <p>Run <code>bash scripts/fetch-vscode-web.sh</code> before assembling the APK so assets are extracted into <code>{missing}</code>.</p>\
             </div></body></html>"
        );
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CACHE_CONTROL, "no-store")],
            Html(body),
        )
            .into_response();
    };

    let Ok(raw_html) = tokio::fs::read_to_string(&html_path).await else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "Failed to read workbench HTML").into_response();
    };

    let product_config = load_product_json(&state.config.web_root_dir);
    let injected = render_workbench_html(
        &raw_html,
        &workspace,
        &state.config.bind_host,
        state.config.bound_port(),
        product_config,
    );
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        injected,
    )
        .into_response()
}

async fn serve_workbench_asset(
    State(state): State<AppState>,
    AxumPath(raw_path): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let accepts_br = client_accepts_brotli(&headers);
    if let Some(resp) = try_serve_from_root(&state.config.web_root_dir, &raw_path, accepts_br).await
    {
        return resp;
    }
    if let Some(stripped) = raw_path.strip_prefix("static/") {
        if let Some(resp) =
            try_serve_from_root(&state.config.web_root_dir, stripped, accepts_br).await
        {
            return resp;
        }
    }
    (StatusCode::NOT_FOUND, "Asset not found").into_response()
}

async fn serve_extension_asset(
    State(state): State<AppState>,
    AxumPath(raw_path): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let accepts_br = client_accepts_brotli(&headers);
    match try_serve_from_root(&state.config.extensions_dir, &raw_path, accepts_br).await {
        Some(resp) => resp,
        None => (StatusCode::NOT_FOUND, "Extension asset not found").into_response(),
    }
}

async fn serve_workspace_preview(
    State(state): State<AppState>,
    AxumPath(raw_path): AxumPath<String>,
    Query(query): Query<PreviewQuery>,
) -> Response {
    let Some(rel) = sanitize_relative_url_path(&raw_path) else {
        return (StatusCode::BAD_REQUEST, "Invalid preview path").into_response();
    };
    let ws_root = query
        .workspace
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| state.config.default_workspace_dir.clone());
    let Ok(canon_root) = fs::canonicalize(&ws_root) else {
        return (StatusCode::NOT_FOUND, "Workspace directory not found").into_response();
    };
    if state
        .config
        .sensitive_directories()
        .iter()
        .any(|dir| canon_root.starts_with(dir))
    {
        return (StatusCode::FORBIDDEN, "Access denied").into_response();
    }
    let candidate = canon_root.join(&rel);
    let Ok(disk_path) = fs::canonicalize(&candidate) else {
        return (StatusCode::NOT_FOUND, "File not found in workspace").into_response();
    };
    if !disk_path.starts_with(&canon_root) || !disk_path.is_file() {
        return (StatusCode::FORBIDDEN, "Access denied").into_response();
    }
    let Ok(mut bytes) = tokio::fs::read(&disk_path).await else {
        return (StatusCode::INTERNAL_SERVER_ERROR, "Failed to read file").into_response();
    };

    let content_type = mime_type_for_path(&rel);
    let is_html = matches!(
        rel.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("html" | "htm")
    );
    if is_html && query.debug.unwrap_or(false) {
        let html = String::from_utf8_lossy(&bytes);
        let bridge_script = "<script>(function(){if(window.__CD_PREVIEW_HOOK__)return;window.__CD_PREVIEW_HOOK__=true;function ser(v){if(v===null)return'null';if(v===undefined)return'undefined';if(v instanceof Error)return v.stack||v.message||String(v);if(typeof v==='object'){try{return JSON.stringify(v);}catch(_){return String(v);}}return String(v);}function send(lvl,args){try{window.parent.postMessage({__cdPreviewLog:true,level:lvl,text:args.map(ser).join(' ')},window.location.origin);}catch(_){}}['log','info','warn','error'].forEach(function(k){var orig=console[k];console[k]=function(){var a=Array.prototype.slice.call(arguments);send(k,a);if(orig)return orig.apply(console,a);};});window.addEventListener('error',function(e){send('error',[e.message+(e.lineno?' (L'+e.lineno+':'+e.colno+')':'')]);});window.addEventListener('unhandledrejection',function(e){send('error',['Unhandled rejection: '+ser(e.reason)]);});})();</script>";
        let patched = if let Some(pos) = html.to_ascii_lowercase().find("</head>") {
            format!("{}{}{}", &html[..pos], bridge_script, &html[pos..])
        } else {
            format!("{bridge_script}{html}")
        };
        bytes = patched.into_bytes();
    }

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, "no-store")
        .body(axum::body::Body::from(bytes))
        .unwrap_or_else(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Response error").into_response())
}

async fn try_serve_from_root(root: &Path, raw_rel: &str, accepts_br: bool) -> Option<Response> {
    let rel = sanitize_relative_url_path(raw_rel)?;
    let canon_root = fs::canonicalize(root).ok()?;
    let plain_candidate = canon_root.join(&rel);
    let br_candidate = append_br_extension(&plain_candidate);

    let (disk_path, is_brotli) = if accepts_br && br_candidate.is_file() {
        (fs::canonicalize(&br_candidate).ok()?, true)
    } else if plain_candidate.is_file() {
        (fs::canonicalize(&plain_candidate).ok()?, false)
    } else if br_candidate.is_file() {
        return Some(
            (
                StatusCode::NOT_ACCEPTABLE,
                "Client must advertise Accept-Encoding: br for pre-compressed workbench assets",
            )
                .into_response(),
        );
    } else {
        return None;
    };

    if !disk_path.starts_with(&canon_root) {
        return Some((StatusCode::FORBIDDEN, "Access denied").into_response());
    }

    let bytes = tokio::fs::read(&disk_path).await.ok()?;
    let content_type = mime_type_for_path(&rel);
    let cache_control = if is_uncached_asset(&rel) {
        "no-store"
    } else {
        "public, max-age=3600"
    };

    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, cache_control)
        .header(header::VARY, "Accept-Encoding");

    if is_brotli {
        builder = builder.header(header::CONTENT_ENCODING, "br");
    }

    builder.body(axum::body::Body::from(bytes)).ok()
}

fn sanitize_relative_url_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim_start_matches('/');
    if trimmed.is_empty() || trimmed.contains('\0') || trimmed.contains('\\') {
        return None;
    }
    let mut out = PathBuf::new();
    for component in Path::new(trimmed).components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

fn append_br_extension(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".br");
    PathBuf::from(os)
}

fn client_accepts_brotli(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .any(|part| {
            let mut segs = part.split(';');
            let encoding = segs.next().map(str::trim).unwrap_or("");
            if !encoding.eq_ignore_ascii_case("br") {
                return false;
            }
            !segs.any(|param| param.trim().eq_ignore_ascii_case("q=0"))
        })
}

fn is_uncached_asset(rel: &Path) -> bool {
    if rel.file_name().and_then(|n| n.to_str()) == Some("product.json") {
        return true;
    }
    matches!(
        rel.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref(),
        Some("html" | "htm")
    )
}

fn mime_type_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs" | "cjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "code-snippets") => "application/json; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("txt" | "md") => "text/plain; charset=utf-8",
        Some("xml") => "application/xml; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn load_product_json(web_root: &Path) -> Value {
    let path = web_root.join("product.json");
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .unwrap_or_else(|| {
            json!({
                "nameShort": "SukiCode",
                "nameLong": "SukiCode — VS Code OSS for Android",
                "applicationName": "codedroid",
                "dataFolderName": ".codedroid",
                "version": "1.95.3",
                "quality": "stable",
                "enableTelemetry": false
            })
        })
}

fn render_workbench_html(
    html: &str,
    workspace: &str,
    host: &str,
    port: u16,
    product_config: Value,
) -> String {
    let base_url = format!("http://{host}:{port}");
    let nls_url = format!("{base_url}/out/nls.messages.js");
    let web_configuration = json!({
        "productConfiguration": product_config,
        "callbackRoute": "/callback",
        "windowIndicator": {
            "label": "$(sparkle) Antigravity",
            "tooltip": "Antigravity IDE — SukiCode"
        },
        "configurationDefaults": {
            "workbench.colorTheme": "Default Dark Modern",
            "workbench.startupEditor": "none",
            "editor.minimap.enabled": false,
            "window.menuBarVisibility": "compact",
            "security.workspace.trust.enabled": false,
            "workbench.colorCustomizations": {
                "editor.background": "#141416",
                "editorGutter.background": "#141416",
                "sideBar.background": "#18181b",
                "sideBar.border": "#27272a",
                "sideBarSectionHeader.background": "#18181b",
                "activityBar.background": "#141416",
                "activityBar.border": "#27272a",
                "activityBar.foreground": "#f4f4f5",
                "activityBar.inactiveForeground": "#71717a",
                "activityBar.activeBorder": "#6366f1",
                "titleBar.activeBackground": "#141416",
                "titleBar.inactiveBackground": "#141416",
                "titleBar.border": "#27272a",
                "statusBar.background": "#141416",
                "statusBar.foreground": "#a1a1aa",
                "statusBar.border": "#27272a",
                "statusBarItem.remoteBackground": "#20222b",
                "statusBarItem.remoteForeground": "#e4e4e7",
                "panel.background": "#141416",
                "panel.border": "#27272a",
                "editorGroupHeader.tabsBackground": "#18181b",
                "editorGroupHeader.tabsBorder": "#27272a",
                "tab.activeBackground": "#141416",
                "tab.inactiveBackground": "#18181b",
                "tab.border": "#27272a",
                "tab.activeBorderTop": "#6366f1",
                "input.background": "#202024",
                "input.border": "#323238",
                "focusBorder": "#5c8dff",
                "list.activeSelectionBackground": "#272936",
                "list.hoverBackground": "#202026"
            }
        }
    });
    let web_config_attr = html_escape(&web_configuration.to_string());

    let rendered = html
        .replace("{{WORKBENCH_WEB_BASE_URL}}", &base_url)
        .replace("{{WORKBENCH_WEB_CONFIGURATION}}", &web_config_attr)
        .replace("{{WORKBENCH_AUTH_SESSION}}", "")
        .replace("{{WORKBENCH_NLS_FALLBACK_URL}}", &nls_url)
        .replace("{{WORKBENCH_NLS_URL}}", &nls_url);

    inject_codedroid_bootstrap(&rendered, workspace, port)
}

fn inject_codedroid_bootstrap(html: &str, workspace: &str, port: u16) -> String {
    let config_json = serde_json::to_string(&json!({
        "workspace": workspace,
        "port": port,
        "version": env!("CARGO_PKG_VERSION"),
        "wsVscodePath": "/ws/vscode",
        "wsPtyBase": "/ws/pty",
        "wsAgentBase": "/ws/agent"
    }))
    .unwrap_or_else(|_| "{}".to_string())
    .replace("</", "<\\/")
    .replace("<!--", "<\\!--")
    .replace('\u{2028}', "\\u2028")
    .replace('\u{2029}', "\\u2029");

    let mut head_snippet = String::new();
    if !html.contains("__CODEDROID_CONFIG__") {
        head_snippet.push_str(&format!(
            "<script>window.__CODEDROID_CONFIG__={config_json};</script>"
        ));
    }
    if !html.contains("agent-board.css") {
        head_snippet.push_str(
            "<link rel=\"stylesheet\" href=\"/out/vs/code/browser/workbench/agent-board.css\">",
        );
    }

    let mut body_snippet = String::new();
    if !html.contains("mobile-bridge.js") {
        body_snippet.push_str(
            "<script defer src=\"/out/vs/code/browser/workbench/mobile-bridge.js\"></script>",
        );
    }
    if !html.contains("agent-board.js") {
        body_snippet.push_str(
            "<script defer src=\"/out/vs/code/browser/workbench/agent-board.js\"></script>",
        );
    }

    let with_head = if head_snippet.is_empty() {
        html.to_string()
    } else if let Some(idx) = html.find("</head>") {
        format!("{}{head_snippet}{}", &html[..idx], &html[idx..])
    } else {
        format!("{head_snippet}{html}")
    };

    if body_snippet.is_empty() {
        with_head
    } else if let Some(idx) = with_head.rfind("</body>") {
        format!("{}{body_snippet}{}", &with_head[..idx], &with_head[idx..])
    } else {
        format!("{with_head}{body_snippet}")
    }
}

async fn upgrade_vscode_ws(State(state): State<AppState>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| serve_vscode_ws(socket, state))
}

async fn serve_vscode_ws(socket: WebSocket, state: AppState) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let mut watch_rx = state.watcher.subscribe();
    let mut owned_watches: HashSet<String> = HashSet::new();
    let mut ping_interval = time::interval(Duration::from_secs(WS_PING_INTERVAL_SECS));
    ping_interval.tick().await;

    loop {
        tokio::select! {
            batch = watch_rx.recv() => {
                match batch {
                    Ok(ev) if owned_watches.contains(&ev.watch_id) => {
                        let notification = json!({
                            "jsonrpc": "2.0",
                            "method": "fs.didChangeFile",
                            "params": {
                                "watchId": ev.watch_id,
                                "changes": ev.changes
                            }
                        });
                        if ws_tx.send(Message::Text(notification.to_string())).await.is_err() {
                            break;
                        }
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = ws_rx.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        let reply = handle_vscode_rpc_text(&state, &mut owned_watches, &text).await;
                        if let Some(payload) = reply {
                            if ws_tx.send(Message::Text(payload)).await.is_err() {
                                break;
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if ws_tx.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    _ => {}
                }
            }
            _ = ping_interval.tick() => {
                if ws_tx.send(Message::Ping(Vec::new())).await.is_err() {
                    break;
                }
            }
        }
    }

    state.watcher.unwatch_many(&owned_watches);
}

async fn handle_vscode_rpc_text(
    state: &AppState,
    owned_watches: &mut HashSet<String>,
    raw: &str,
) -> Option<String> {
    let req = match serde_json::from_str::<JsonRpcRequest>(raw) {
        Ok(req) => req,
        Err(err) => {
            return Some(rpc_error(Value::Null, -32700, "ParseError", &err.to_string()));
        }
    };

    let outcome: Result<Value, (i32, String, String)> = match req.method.as_str() {
        "ping" => Ok(json!({ "pong": true, "timestamp_ms": unix_now_millis() })),
        "fs.watch" => match serde_json::from_value::<WatchParams>(req.params) {
            Ok(p) => match state.fs.resolve_existing_path(&p.path) {
                Ok(resolved) => match state.watcher.watch(&resolved, p.recursive, p.excludes) {
                    Ok(watch_id) => {
                        owned_watches.insert(watch_id.clone());
                        Ok(json!({ "watchId": watch_id, "path": resolved.to_string_lossy() }))
                    }
                    Err(err) => Err((-32001, "WatchFailed".to_string(), err.to_string())),
                },
                Err(err) => Err((-32002, err.vscode_code().to_string(), err.to_string())),
            },
            Err(err) => Err((-32602, "InvalidParams".to_string(), err.to_string())),
        },
        "fs.unwatch" => match serde_json::from_value::<UnwatchParams>(req.params) {
            Ok(p) => {
                let removed = owned_watches.remove(&p.watch_id) && state.watcher.unwatch(&p.watch_id);
                Ok(json!({ "removed": removed }))
            }
            Err(err) => Err((-32602, "InvalidParams".to_string(), err.to_string())),
        },
        method if method.starts_with("fs.") => state
            .fs
            .dispatch_rpc(method, req.params)
            .await
            .map_err(|err| (-32002, err.vscode_code().to_string(), err.to_string())),
        "exthost.ensureStarted" => state
            .exthost
            .ensure_started()
            .await
            .and_then(|s| {
                serde_json::to_value(s).map_err(|e| exthost::ExtHostError::Internal(e.to_string()))
            })
            .map_err(|err| (-32003, "ExtHostError".to_string(), err.to_string())),
        "exthost.status" => serde_json::to_value(state.exthost.status().await)
            .map_err(|e| (-32603, "InternalError".to_string(), e.to_string())),
        "exthost.stop" => {
            state.exthost.stop().await;
            serde_json::to_value(state.exthost.status().await)
                .map_err(|e| (-32603, "InternalError".to_string(), e.to_string()))
        }
        "exthost.logs" => {
            let params = serde_json::from_value::<LogsParams>(req.params).unwrap_or_default();
            let lines = state.exthost.logs(params.limit.unwrap_or(100)).await;
            Ok(json!({ "lines": lines }))
        }
        "extensions.list" => state
            .exthost
            .list_extensions()
            .await
            .and_then(|list| {
                serde_json::to_value(list)
                    .map_err(|e| exthost::ExtHostError::Internal(e.to_string()))
            })
            .map_err(|err| (-32004, "ExtensionsError".to_string(), err.to_string())),
        other => Err((
            -32601,
            "MethodNotFound".to_string(),
            format!("Unknown RPC method: {other}"),
        )),
    };

    let id = req.id?;
    match outcome {
        Ok(result) => Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()),
        Err((code, kind, message)) => Some(rpc_error(id, code, &kind, &message)),
    }
}

fn rpc_error(id: Value, code: i32, kind: &str, message: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
            "data": { "type": kind }
        }
    })
    .to_string()
}

fn html_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_url_paths_and_injects_bootstrap_tags() {
        assert!(sanitize_relative_url_path("../../etc/passwd").is_none());
        assert!(sanitize_relative_url_path("foo\\bar.js").is_none());
        assert_eq!(
            sanitize_relative_url_path("/out/vs/app.js"),
            Some(PathBuf::from("out/vs/app.js"))
        );

        let html = "<html><head></head><body><div id='app'></div></body></html>";
        let out = inject_codedroid_bootstrap(html, "/ws/</script>", 43210);
        assert!(out.contains("__CODEDROID_CONFIG__"));
        assert!(!out.contains("/ws/</script>"));
        assert!(out.contains("agent-board.css"));
        assert!(out.contains("mobile-bridge.js"));
        assert!(out.contains("agent-board.js"));

        let tpl = "<meta data-settings=\"{{WORKBENCH_WEB_CONFIGURATION}}\"><meta data-settings=\"{{WORKBENCH_AUTH_SESSION}}\"><script src=\"{{WORKBENCH_WEB_BASE_URL}}/out/a.js\"></script><script src=\"{{WORKBENCH_NLS_FALLBACK_URL}}\"></script><script src=\"{{WORKBENCH_NLS_URL}}\"></script>";
        let rendered = render_workbench_html(tpl, "/ws", "127.0.0.1", 43210, json!({"nameShort":"SukiCode"}));
        assert!(!rendered.contains("{{WORKBENCH_"));
        assert!(rendered.contains("http://127.0.0.1:43210/out/a.js"));
        assert!(rendered.contains("http://127.0.0.1:43210/out/nls.messages.js"));
        assert!(rendered.contains("callbackRoute"));
    }

    #[test]
    fn parses_accept_encoding_brotli() {
        let mut h = HeaderMap::new();
        h.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip, deflate, br"));
        assert!(client_accepts_brotli(&h));

        h.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("gzip, br;q=0"));
        assert!(!client_accepts_brotli(&h));
    }
}
