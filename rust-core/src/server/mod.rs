use crate::{
    agent_runner, auth,
    config::{
        self, extract_query_token, unix_now_millis, EngineConfig, SESSION_COOKIE_NAME,
    },
    exthost, fs_provider, pty, AppState,
};
use axum::{
    body::Body,
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path as AxumPath, Query, Request, State,
    },
    http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{any, get, post},
    Json, Router,
};
use futures_util::{future::join_all, SinkExt, StreamExt};
use once_cell::sync::Lazy;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashSet},
    fs,
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{net::TcpStream, process::Command, sync::broadcast, time};

const WS_PING_INTERVAL_SECS: u64 = 25;
const MAX_PROXY_BODY_BYTES: usize = 16 * 1024 * 1024;
const PREVIEW_CONSOLE_HOOK_SCRIPT: &str = "<script>(function(){if(window.__CD_PREVIEW_HOOK__)return;window.__CD_PREVIEW_HOOK__=true;function ser(v){if(v===null)return'null';if(v===undefined)return'undefined';if(v instanceof Error)return v.stack||v.message||String(v);if(typeof v==='object'){try{return JSON.stringify(v);}catch(_){return String(v);}}return String(v);}function send(lvl,args){try{window.parent.postMessage({__cdPreviewLog:true,level:lvl,text:args.map(ser).join(' ')},'*');}catch(_){}}['log','info','warn','error'].forEach(function(k){var orig=console[k];console[k]=function(){var a=Array.prototype.slice.call(arguments);send(k,a);if(orig)return orig.apply(console,a);};});window.addEventListener('error',function(e){send('error',[e.message+(e.lineno?' (L'+e.lineno+':'+e.colno+')':'')]);});window.addEventListener('unhandledrejection',function(e){send('error',['Unhandled rejection: '+ser(e.reason)]);});})();</script>";

const DEFAULT_DEV_PORTS: &[u16] = &[
    3000, 3001, 3002, 4000, 4173, 4200, 4321, 5000, 5001, 5173, 5174, 5500, 7860, 8000, 8001,
    8080, 8081, 8888, 9000, 9090,
];

const GITHUB_LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/Malfurra/agymobile/releases/latest";

static UPDATE_HTTP_CLIENT: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent("Singularity-Android-Updater/1.0")
        .build()
        .expect("Failed to construct update checker HTTP client")
});

static LOCALHOST_PROXY_CLIENT: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()
        .expect("Failed to construct loopback reverse proxy HTTP client")
});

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

#[derive(Default, Deserialize)]
struct LocalhostPortsQuery {
    #[serde(default)]
    extra: Option<String>,
}

#[derive(Deserialize)]
struct GitCloneRequest {
    url: String,
    #[serde(default)]
    directory_name: Option<String>,
    #[serde(default)]
    parent_dir: Option<String>,
}

#[derive(Default, Deserialize)]
struct UpdateCheckQuery {
    #[serde(default)]
    current_version: Option<String>,
    #[serde(default)]
    abi: Option<String>,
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
        .route("/api/localhost/ports", get(list_localhost_ports))
        .route("/api/localhost/ports/:port/stop", post(stop_localhost_port))
        .route("/api/system/runtimes", get(get_system_runtimes))
        .route("/api/ubuntu/status", get(get_ubuntu_status))
        .route("/api/ubuntu/setup", post(trigger_ubuntu_setup))
        .route("/api/app/check-update", get(handle_check_update))
        .route("/api/git/clone", post(handle_git_clone))
        .route("/proxy/localhost/:port", any(proxy_localhost_root))
        .route("/proxy/localhost/:port/*path", any(proxy_localhost_subpath))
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
    let initial_auth = state.auth.status(false).await;
    let initial_usage = state.auth.cached_usage_report().await;
    let injected = render_workbench_html_with_bootstrap(
        &raw_html,
        &workspace,
        &state.config.bind_host,
        state.config.bound_port(),
        product_config,
        Some(&initial_auth),
        initial_usage.as_ref(),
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
        let patched = if let Some(pos) = html.to_ascii_lowercase().find("</head>") {
            format!("{}{}{}", &html[..pos], PREVIEW_CONSOLE_HOOK_SCRIPT, &html[pos..])
        } else {
            format!("{PREVIEW_CONSOLE_HOOK_SCRIPT}{html}")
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

async fn list_localhost_ports(
    State(state): State<AppState>,
    Query(query): Query<LocalhostPortsQuery>,
) -> Json<Value> {
    let self_port = state.config.bound_port();
    let proxy_port = state.config.proxy_port();
    let mut candidates: BTreeSet<u16> = DEFAULT_DEV_PORTS.iter().copied().collect();

    if let Some(extra) = query.extra.as_deref() {
        for tok in extra.split(',') {
            if let Ok(p) = tok.trim().parse::<u16>() {
                if p >= 1024 {
                    candidates.insert(p);
                }
            }
        }
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    for proc_file in ["/proc/net/tcp", "/proc/net/tcp6"] {
        if let Ok(content) = fs::read_to_string(proc_file) {
            for port in parse_proc_net_listening_ports(&content) {
                if port >= 1024 {
                    candidates.insert(port);
                }
            }
        }
    }

    candidates.remove(&self_port);
    if proxy_port > 0 {
        candidates.remove(&proxy_port);
    }

    let probes = candidates.into_iter().map(|port| async move {
        let ok = time::timeout(
            Duration::from_millis(90),
            TcpStream::connect(("127.0.0.1", port)),
        )
        .await
        .is_ok_and(|res| res.is_ok());
        ok.then_some(port)
    });

    let active: Vec<Value> = join_all(probes)
        .await
        .into_iter()
        .flatten()
        .map(|port| {
            json!({
                "port": port,
                "url": format!("http://127.0.0.1:{port}/"),
                "proxy_url": format!("/proxy/localhost/{port}/")
            })
        })
        .collect();

    Json(json!({ "ports": active }))
}

async fn stop_localhost_port(
    State(state): State<AppState>,
    AxumPath(port): AxumPath<u16>,
) -> Response {
    let self_port = state.config.bound_port();
    let proxy_port = state.config.proxy_port();
    if port < 1024 || port == self_port || (proxy_port > 0 && port == proxy_port) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "stopped": false, "message": format!("Port {port} cannot be stopped") })),
        )
            .into_response();
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let pids = find_listening_pids_for_port(port);
        if pids.is_empty() {
            return (
                StatusCode::OK,
                Json(json!({
                    "stopped": false,
                    "port": port,
                    "pids": [],
                    "message": format!("Tidak ditemukan proses aplikasi pada port {port}")
                })),
            )
                .into_response();
        }
        for &pid in &pids {
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGTERM);
            }
        }
        time::sleep(Duration::from_millis(250)).await;
        for &pid in &pids {
            unsafe {
                if libc::kill(pid as libc::pid_t, 0) == 0 {
                    libc::kill(pid as libc::pid_t, libc::SIGKILL);
                }
            }
        }
        return (
            StatusCode::OK,
            Json(json!({ "stopped": true, "port": port, "pids": pids })),
        )
            .into_response();
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        (
            StatusCode::OK,
            Json(json!({ "stopped": false, "port": port, "pids": [], "message": "Unsupported host OS" })),
        )
            .into_response()
    }
}

#[cfg(any(target_os = "linux", target_os = "android", test))]
fn parse_proc_net_inodes_for_port(content: &str, target_port: u16) -> Vec<String> {
    let mut inodes = Vec::new();
    for line in content.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 10 || cols[3] != "0A" {
            continue;
        }
        let Some((_, port_hex)) = cols[1].split_once(':') else {
            continue;
        };
        if u16::from_str_radix(port_hex, 16).ok() == Some(target_port) {
            let inode = cols[9].trim();
            if !inode.is_empty() && inode != "0" {
                inodes.push(format!("socket:[{inode}]"));
            }
        }
    }
    inodes
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn find_listening_pids_for_port(target_port: u16) -> Vec<i32> {
    let mut target_sockets = std::collections::HashSet::new();
    for proc_file in ["/proc/net/tcp", "/proc/net/tcp6"] {
        if let Ok(content) = fs::read_to_string(proc_file) {
            for sock in parse_proc_net_inodes_for_port(&content, target_port) {
                target_sockets.insert(sock);
            }
        }
    }
    if target_sockets.is_empty() {
        return Vec::new();
    }
    let self_pid = std::process::id() as i32;
    let mut matched = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return matched;
    };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Ok(pid) = name.parse::<i32>() else {
            continue;
        };
        if pid <= 1 || pid == self_pid {
            continue;
        }
        let Ok(fds) = fs::read_dir(entry.path().join("fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            if let Ok(link) = fs::read_link(fd.path()) {
                if let Some(s) = link.to_str() {
                    if target_sockets.contains(s) {
                        matched.push(pid);
                        break;
                    }
                }
            }
        }
    }
    matched
}

#[cfg(any(target_os = "linux", target_os = "android", test))]
fn parse_proc_net_listening_ports(content: &str) -> Vec<u16> {
    let mut ports = Vec::new();
    for line in content.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 4 || cols[3] != "0A" {
            continue;
        }
        let Some((addr_hex, port_hex)) = cols[1].split_once(':') else {
            continue;
        };
        let is_local_or_any = addr_hex == "00000000"
            || addr_hex == "0100007F"
            || addr_hex == "00000000000000000000000000000000"
            || addr_hex == "00000000000000000000000001000000"
            || addr_hex == "0000000000000000FFFF00000100007F";
        if !is_local_or_any {
            continue;
        }
        if let Ok(port) = u16::from_str_radix(port_hex, 16) {
            if port > 0 {
                ports.push(port);
            }
        }
    }
    ports
}

async fn proxy_localhost_root(
    State(state): State<AppState>,
    AxumPath(port): AxumPath<u16>,
    request: Request,
) -> Response {
    proxy_localhost_inner(state, port, String::new(), request).await
}

async fn proxy_localhost_subpath(
    State(state): State<AppState>,
    AxumPath((port, subpath)): AxumPath<(u16, String)>,
    request: Request,
) -> Response {
    proxy_localhost_inner(state, port, subpath, request).await
}

async fn proxy_localhost_inner(
    state: AppState,
    port: u16,
    subpath: String,
    request: Request,
) -> Response {
    let self_port = state.config.bound_port();
    let proxy_port = state.config.proxy_port();
    if port < 1024 || port == self_port || (proxy_port > 0 && port == proxy_port) {
        return (
            StatusCode::FORBIDDEN,
            "Blocked loopback proxy target port",
        )
            .into_response();
    }

    let method = request.method().clone();
    let req_headers = request.headers().clone();
    let filtered_query = request
        .uri()
        .query()
        .map(|raw_q| {
            let pairs: Vec<(String, String)> = url::form_urlencoded::parse(raw_q.as_bytes())
                .filter(|(k, _)| k != "token")
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(pairs)
                .finish()
        })
        .unwrap_or_default();

    let clean_sub = subpath.trim_start_matches('/');
    let mut target_url = format!("http://127.0.0.1:{port}/{clean_sub}");
    if !filtered_query.is_empty() {
        target_url.push('?');
        target_url.push_str(&filtered_query);
    }

    let req_method = match reqwest::Method::from_bytes(method.as_str().as_bytes()) {
        Ok(m) => m,
        Err(_) => return (StatusCode::BAD_REQUEST, "Unsupported HTTP method").into_response(),
    };

    let Ok(body_bytes) = axum::body::to_bytes(request.into_body(), MAX_PROXY_BODY_BYTES).await
    else {
        return (StatusCode::PAYLOAD_TOO_LARGE, "Request body too large").into_response();
    };

    let mut upstream_req = LOCALHOST_PROXY_CLIENT.request(req_method, &target_url);
    for (name, val) in &req_headers {
        let lower = name.as_str().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "host"
                | "cookie"
                | "authorization"
                | "x-codedroid-token"
                | "accept-encoding"
                | "connection"
                | "content-length"
                | "transfer-encoding"
        ) {
            continue;
        }
        if let Ok(v) = val.to_str() {
            upstream_req = upstream_req.header(name.as_str(), v);
        }
    }
    if !body_bytes.is_empty() {
        upstream_req = upstream_req.body(body_bytes);
    }

    let upstream = match upstream_req.send().await {
        Ok(resp) => resp,
        Err(err) => {
            let body = format!(
                "<!doctype html><html><body style='margin:0;padding:24px;font-family:system-ui,sans-serif;background:#0e0e10;color:#e4e4e7'>\
                 <h3 style='margin:0 0 8px'>Localhost :{port} belum merespons</h3>\
                 <p style='color:#9898a3;font-size:13px;line-height:1.5'>Pastikan dev server berjalan di port {port} (mis. <code>npm run dev</code>, <code>python3 -m http.server {port}</code>, atau <code>node server.js</code>).</p>\
                 <pre style='color:#f87171;font-size:12px;white-space:pre-wrap'>{}</pre></body></html>",
                html_escape(&err.to_string())
            );
            return (StatusCode::BAD_GATEWAY, Html(body)).into_response();
        }
    };

    let status = StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::OK);
    let upstream_headers = upstream.headers().clone();
    let content_type = upstream_headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    let Ok(raw_body) = upstream.bytes().await else {
        return (StatusCode::BAD_GATEWAY, "Failed reading localhost response").into_response();
    };

    let final_body = if content_type.contains("text/html") {
        let html = String::from_utf8_lossy(&raw_body);
        let lower = html.to_ascii_lowercase();
        let base_tag = if lower.contains("<base ") {
            String::new()
        } else {
            format!("<base href=\"/proxy/localhost/{port}/\">")
        };
        let inject = format!("{base_tag}{PREVIEW_CONSOLE_HOOK_SCRIPT}");
        let patched = if let Some(pos) = lower.find("<head>") {
            let end = pos + "<head>".len();
            format!("{}{inject}{}", &html[..end], &html[end..])
        } else if let Some(pos) = lower.find("</head>") {
            format!("{}{inject}{}", &html[..pos], &html[pos..])
        } else {
            format!("{inject}{html}")
        };
        bytes::Bytes::from(patched.into_bytes())
    } else {
        raw_body
    };

    let mut builder = Response::builder().status(status);
    let proxy_prefix = format!("/proxy/localhost/{port}");
    for (name, val) in &upstream_headers {
        let lower = name.as_str().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "transfer-encoding"
                | "connection"
                | "content-length"
                | "content-encoding"
                | "x-frame-options"
                | "content-security-policy"
                | "content-security-policy-report-only"
        ) {
            continue;
        }
        if lower == "location" {
            if let Ok(loc) = val.to_str() {
                let rewritten = rewrite_localhost_redirect(loc, port, &proxy_prefix);
                if let Ok(hv) = HeaderValue::from_str(&rewritten) {
                    builder = builder.header(header::LOCATION, hv);
                }
            }
            continue;
        }
        if let (Ok(hn), Ok(hv)) = (
            HeaderName::from_bytes(name.as_str().as_bytes()),
            HeaderValue::from_bytes(val.as_bytes()),
        ) {
            builder = builder.header(hn, hv);
        }
    }
    builder = builder.header(header::CACHE_CONTROL, "no-store");

    builder
        .body(Body::from(final_body))
        .unwrap_or_else(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Proxy build error").into_response())
}

fn rewrite_localhost_redirect(location: &str, port: u16, proxy_prefix: &str) -> String {
    let trimmed = location.trim();
    for origin in [
        format!("http://127.0.0.1:{port}"),
        format!("http://localhost:{port}"),
    ] {
        if let Some(rest) = trimmed.strip_prefix(&origin) {
            let suffix = if rest.is_empty() { "/" } else { rest };
            return format!("{proxy_prefix}{suffix}");
        }
    }
    if trimmed.starts_with('/') && !trimmed.starts_with("//") {
        return format!("{proxy_prefix}{trimmed}");
    }
    trimmed.to_string()
}

async fn get_system_runtimes(State(state): State<AppState>) -> Json<Value> {
    let cfg = &state.config;
    let git_https = cfg.prefix_dir.join("libexec/git-core/git-remote-https").exists()
        || cfg.native_lib_dir.join("libgitremotehttp.so").is_file();
    let npm_ready = cfg.lib_dir.join("npm/bin/npm-cli.js").is_file();
    let py_stdlib = cfg.lib_dir.join("runtimes/python-stdlib.zip").is_file();
    let go_stdlib = cfg.lib_dir.join("go/src").is_dir();

    Json(json!({
        "workspace": cfg.default_workspace_dir.to_string_lossy(),
        "prefix_dir": cfg.prefix_dir.to_string_lossy(),
        "host": cfg.bind_host,
        "port": cfg.bound_port(),
        "runtimes": {
            "agy": cfg.is_native_agy(),
            "git": cfg.git_binary().is_some(),
            "git_https": git_https,
            "bash": cfg.bash_binary().is_some(),
            "node": cfg.node_binary().is_some(),
            "npm": npm_ready,
            "python3": cfg.python_binary().is_some(),
            "python_stdlib": py_stdlib,
            "go": cfg.go_binary().is_some(),
            "go_stdlib": go_stdlib,
            "yaegi": cfg.yaegi_binary().is_some(),
            "proot": cfg.proot_binary().is_some(),
            "ubuntu": cfg.is_ubuntu_ready(),
            "rg": cfg.native_lib_dir.join("librg.so").is_file() || cfg.bin_dir.join("rg").exists()
        }
    }))
}

async fn get_ubuntu_status(State(state): State<AppState>) -> Json<Value> {
    let status = state.ubuntu.status().await;
    Json(json!(status))
}

async fn trigger_ubuntu_setup(State(state): State<AppState>) -> Response {
    match state.ubuntu.ensure_extracted().await {
        Ok(status) => (StatusCode::OK, Json(json!(status))).into_response(),
        Err(err) => {
            let status = state.ubuntu.status().await;
            (
                StatusCode::CONFLICT,
                Json(json!({
                    "ok": false,
                    "message": err.to_string(),
                    "ubuntu": status
                })),
            )
                .into_response()
        }
    }
}

async fn handle_check_update(Query(query): Query<UpdateCheckQuery>) -> Json<Value> {
    let current = query
        .current_version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(env!("CARGO_PKG_VERSION"));
    let abi = query
        .abi
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(if cfg!(target_arch = "x86_64") {
            "x86_64"
        } else {
            "arm64-v8a"
        });

    let resp = match UPDATE_HTTP_CLIENT
        .get(GITHUB_LATEST_RELEASE_URL)
        .header(header::ACCEPT, "application/vnd.github+json")
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            return Json(json!({
                "ok": false,
                "update_available": false,
                "current_version": current,
                "message": format!("GitHub API HTTP {}", r.status())
            }));
        }
        Err(err) => {
            return Json(json!({
                "ok": false,
                "update_available": false,
                "current_version": current,
                "message": err.to_string()
            }));
        }
    };

    let Ok(release) = resp.json::<Value>().await else {
        return Json(json!({
            "ok": false,
            "update_available": false,
            "current_version": current,
            "message": "Invalid release JSON"
        }));
    };

    let tag_name = release
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let release_url = release
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("https://github.com/Malfurra/agymobile/releases/latest")
        .to_string();
    let published_at = release
        .get("published_at")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let want_x86 = abi.eq_ignore_ascii_case("x86_64") || abi.eq_ignore_ascii_case("x86");
    let mut apk_url: Option<String> = None;
    let mut apk_name: Option<String> = None;
    let mut apk_size: Option<u64> = None;

    if let Some(assets) = release.get("assets").and_then(|v| v.as_array()) {
        for asset in assets {
            let name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let lower = name.to_ascii_lowercase();
            if !lower.ends_with(".apk") {
                continue;
            }
            let matches_abi = if want_x86 {
                lower.contains("x86_64") || lower.contains("bluestacks")
            } else {
                lower.contains("arm64")
            };
            if matches_abi {
                apk_url = asset
                    .get("browser_download_url")
                    .and_then(|v| v.as_str())
                    .map(ToOwned::to_owned);
                apk_name = Some(name.to_string());
                apk_size = asset.get("size").and_then(|v| v.as_u64());
                break;
            }
        }
    }

    let update_available = is_newer_release_version(current, &tag_name);

    Json(json!({
        "ok": true,
        "update_available": update_available,
        "current_version": normalize_version_display(current),
        "latest_version": normalize_version_display(&tag_name),
        "tag_name": tag_name,
        "release_url": release_url,
        "apk_url": apk_url,
        "apk_name": apk_name,
        "apk_size_bytes": apk_size,
        "published_at": published_at
    }))
}

fn normalize_version_display(raw: &str) -> String {
    let trimmed = raw.trim().trim_start_matches('v').trim_start_matches('V');
    trimmed.split('-').next().unwrap_or(trimmed).to_string()
}

fn parse_version_tuple(raw: &str) -> Vec<u64> {
    let core = normalize_version_display(raw);
    core.split('.')
        .filter_map(|part| {
            let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
            (!digits.is_empty()).then(|| digits.parse::<u64>().ok()).flatten()
        })
        .collect()
}

fn is_newer_release_version(current: &str, latest_tag: &str) -> bool {
    let cur = parse_version_tuple(current);
    let lat = parse_version_tuple(latest_tag);
    if lat.is_empty() {
        return false;
    }
    let len = cur.len().max(lat.len());
    for i in 0..len {
        let a = cur.get(i).copied().unwrap_or(0);
        let b = lat.get(i).copied().unwrap_or(0);
        if b > a {
            return true;
        }
        if b < a {
            return false;
        }
    }
    false
}

async fn handle_git_clone(
    State(state): State<AppState>,
    Json(req): Json<GitCloneRequest>,
) -> Response {
    let raw_url = req.url.trim();
    if raw_url.is_empty()
        || raw_url.starts_with('-')
        || (!raw_url.starts_with("https://") && !raw_url.starts_with("http://"))
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "code": "INVALID_GIT_URL",
                "message": "URL repository harus diawali https:// atau http://"
            })),
        )
            .into_response();
    }

    let Some(git_bin) = state.config.git_binary() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "code": "GIT_UNAVAILABLE",
                "message": "Binary git belum tersedia di sandbox"
            })),
        )
            .into_response();
    };

    let parent_raw = req
        .parent_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| state.config.default_workspace_dir.clone());
    let Ok(parent_canon) = fs::canonicalize(&parent_raw) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "code": "INVALID_PARENT_DIR",
                "message": "Folder tujuan tidak ditemukan"
            })),
        )
            .into_response();
    };
    if state
        .config
        .sensitive_directories()
        .iter()
        .any(|d| parent_canon.starts_with(d))
    {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "code": "FORBIDDEN_DIR",
                "message": "Folder tujuan tidak diizinkan"
            })),
        )
            .into_response();
    }

    let inferred_name = req
        .directory_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            raw_url
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or("repo")
                .trim_end_matches(".git")
                .to_string()
        });
    let safe_name: String = inferred_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    if safe_name.is_empty() || safe_name == "." || safe_name == ".." {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "code": "INVALID_DIR_NAME",
                "message": "Nama folder repository tidak valid"
            })),
        )
            .into_response();
    }

    let target_dir = parent_canon.join(&safe_name);
    if target_dir.exists() {
        return (
            StatusCode::CONFLICT,
            Json(json!({
                "code": "DIR_EXISTS",
                "message": format!("Folder '{}' sudah ada di {}", safe_name, parent_canon.display())
            })),
        )
            .into_response();
    }

    let mut cmd = Command::new(&git_bin);
    cmd.args(["clone", "--depth", "1", "--", raw_url])
        .arg(&target_dir)
        .current_dir(&parent_canon)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true);
    for (k, v) in state.config.child_env() {
        cmd.env(k, v);
    }

    let output = match time::timeout(Duration::from_secs(90), cmd.output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(err)) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({
                    "code": "GIT_CLONE_FAILED",
                    "message": format!("Gagal menjalankan git clone: {err}")
                })),
            )
                .into_response();
        }
        Err(_) => {
            return (
                StatusCode::GATEWAY_TIMEOUT,
                Json(json!({
                    "code": "GIT_CLONE_TIMEOUT",
                    "message": "git clone melebihi batas waktu 90 detik"
                })),
            )
                .into_response();
        }
    };

    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout).trim(),
        String::from_utf8_lossy(&output.stderr).trim()
    )
    .trim()
    .to_string();

    if !output.status.success() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "code": "GIT_CLONE_ERROR",
                "message": if combined.is_empty() { "git clone gagal".to_string() } else { combined }
            })),
        )
            .into_response();
    }

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "name": safe_name,
            "path": target_dir.to_string_lossy(),
            "output": combined
        })),
    )
        .into_response()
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
    if matches!(
        rel.file_name().and_then(|n| n.to_str()),
        Some("product.json" | "antigravity.css" | "antigravity.js" | "mobile-bridge.js")
    ) {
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

#[cfg(test)]
fn render_workbench_html(
    html: &str,
    workspace: &str,
    host: &str,
    port: u16,
    product_config: Value,
) -> String {
    render_workbench_html_with_bootstrap(html, workspace, host, port, product_config, None, None)
}

fn render_workbench_html_with_bootstrap(
    html: &str,
    workspace: &str,
    host: &str,
    port: u16,
    product_config: Value,
    initial_auth: Option<&auth::AuthStatus>,
    initial_usage: Option<&auth::UsageReport>,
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

    inject_codedroid_bootstrap_with_state(&rendered, workspace, port, initial_auth, initial_usage)
}

#[cfg(test)]
fn inject_codedroid_bootstrap(html: &str, workspace: &str, port: u16) -> String {
    inject_codedroid_bootstrap_with_state(html, workspace, port, None, None)
}

fn inject_codedroid_bootstrap_with_state(
    html: &str,
    workspace: &str,
    port: u16,
    initial_auth: Option<&auth::AuthStatus>,
    initial_usage: Option<&auth::UsageReport>,
) -> String {
    let mut cfg = json!({
        "workspace": workspace,
        "port": port,
        "version": env!("CARGO_PKG_VERSION"),
        "wsVscodePath": "/ws/vscode",
        "wsPtyBase": "/ws/pty",
        "wsAgentBase": "/ws/agent"
    });
    if let Some(auth_val) = initial_auth.and_then(|a| serde_json::to_value(a).ok()) {
        cfg["initialAuth"] = auth_val;
    }
    if let Some(usage_val) = initial_usage.and_then(|u| serde_json::to_value(u).ok()) {
        cfg["initialUsage"] = usage_val;
    }
    let config_json = serde_json::to_string(&cfg)
    .unwrap_or_else(|_| "{}".to_string())
    .replace("</", "<\\/")
    .replace("<!--", "<\\!--")
    .replace('\u{2028}', "\\u2028")
    .replace('\u{2029}', "\\u2029");

    let is_standalone_agy = html.contains("data-antigravity-app=");
    let pre_authed = initial_auth.is_some_and(|a| a.authenticated);
    // Avoid even a single frame of Lock Screen flash when already signed in!
    let prepped_html = if is_standalone_agy && pre_authed {
        html.replace(
            "<section class=\"agy-lock-screen\" id=\"agy-lock-screen\">",
            "<section class=\"agy-lock-screen is-hidden\" id=\"agy-lock-screen\">",
        )
        .replace(
            "<section class=\"agy-canvas is-hidden\" id=\"agy-canvas\">",
            "<section class=\"agy-canvas\" id=\"agy-canvas\">",
        )
    } else {
        html.to_string()
    };
    let html = prepped_html.as_str();
    let mut head_snippet = String::new();
    if !html.contains("__CODEDROID_CONFIG__") {
        head_snippet.push_str(&format!(
            "<script>window.__CODEDROID_CONFIG__={config_json};</script>"
        ));
    }
    if !is_standalone_agy && !html.contains("agent-board.css") {
        head_snippet.push_str(
            "<link rel=\"stylesheet\" href=\"/out/vs/code/browser/workbench/agent-board.css\">",
        );
    }

    let mut body_snippet = String::new();
    if !is_standalone_agy && !html.contains("mobile-bridge.js") {
        body_snippet.push_str(
            "<script defer src=\"/out/vs/code/browser/workbench/mobile-bridge.js\"></script>",
        );
    }
    if !is_standalone_agy && !html.contains("agent-board.js") {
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

    #[test]
    fn parses_proc_net_tcp_listening_ports_and_rewrites_proxy_redirects() {
        let sample = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
                       0: 0100007F:1435 00000000:0000 0A 00000000:00000000 00:00000000 00000000 10200 0 99123\n\
                       1: 00000000:0BB8 00000000:0000 0A 00000000:00000000 00:00000000 00000000 10200 0 99456\n\
                       2: 0100007F:1F40 0100007F:C000 01 00000000:00000000 00:00000000 00000000 10200 0 99789\n";
        let ports = parse_proc_net_listening_ports(sample);
        assert_eq!(ports, vec![5173, 3000]);
        assert_eq!(parse_proc_net_inodes_for_port(sample, 5173), vec!["socket:[99123]"]);
        assert!(parse_proc_net_inodes_for_port(sample, 8000).is_empty());

        assert_eq!(
            rewrite_localhost_redirect("http://localhost:5173/dashboard", 5173, "/proxy/localhost/5173"),
            "/proxy/localhost/5173/dashboard"
        );
        assert_eq!(
            rewrite_localhost_redirect("/login", 3000, "/proxy/localhost/3000"),
            "/proxy/localhost/3000/login"
        );
        assert!(is_newer_release_version("1.0.6", "v1.0.7-abc1234"));
        assert!(is_newer_release_version("0.1.0", "v1.0.1"));
        assert!(!is_newer_release_version("1.0.7", "v1.0.7-abc1234"));
        assert!(!is_newer_release_version("1.0.8", "v1.0.7"));
    }

    #[test]
    fn hydrates_authenticated_shell_immediately_without_lock_screen_flash() {
        let html = "<html data-antigravity-app=\"1\"><head></head><body>\
            <section class=\"agy-lock-screen\" id=\"agy-lock-screen\"></section>\
            <section class=\"agy-canvas is-hidden\" id=\"agy-canvas\"></section>\
            </body></html>";
        let authed = crate::auth::AuthStatus {
            authenticated: true,
            requires_reauth: false,
            email: Some("dev@gmail.com".to_string()),
            display_name: Some("Dev".to_string()),
            avatar_url: None,
            subscription_tier: Some("Pro".to_string()),
            quota_status: crate::auth::QuotaStatus::default(),
            expires_at_epoch: None,
            auth_method: Some("agy_native_oauth".to_string()),
            last_error: None,
            capabilities: crate::auth::AuthCapabilities {
                pkce_configured: false,
                cli_handshake_available: true,
                deep_link_redirect: "codedroid://auth/callback".to_string(),
                loopback_redirect: None,
            },
        };
        let rendered = render_workbench_html_with_bootstrap(
            html,
            "/ws",
            "127.0.0.1",
            43210,
            json!({}),
            Some(&authed),
            None,
        );
        assert!(rendered.contains("class=\"agy-lock-screen is-hidden\" id=\"agy-lock-screen\""));
        assert!(rendered.contains("class=\"agy-canvas\" id=\"agy-canvas\""));
        assert!(rendered.contains("\"initialAuth\""));
        assert!(rendered.contains("dev@gmail.com"));

        let logged_out = crate::auth::AuthStatus {
            authenticated: false,
            ..authed
        };
        let rendered_out = render_workbench_html_with_bootstrap(
            html,
            "/ws",
            "127.0.0.1",
            43210,
            json!({}),
            Some(&logged_out),
            None,
        );
        assert!(rendered_out.contains("class=\"agy-lock-screen\" id=\"agy-lock-screen\""));
        assert!(rendered_out.contains("class=\"agy-canvas is-hidden\" id=\"agy-canvas\""));
    }
}
