use crate::config::{
    generate_hex_token, unix_now_secs, write_file_atomic, EngineConfig, NODE_MAX_OLD_SPACE_MB,
};
use axum::{
    body::Bytes,
    extract::{DefaultBodyLimit, FromRequest, Multipart, Path as AxumPath, Query, Request, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    fs,
    io::{Cursor, Read},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use thiserror::Error;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    net::TcpListener,
    process::Child,
    sync::{watch, Mutex, RwLock},
    time,
};
use tracing::{info, warn};
use url::Url;
use zip::ZipArchive;

pub const MAX_VSIX_ARCHIVE_BYTES: usize = 150 * 1024 * 1024;
const MAX_VSIX_EXTRACTED_BYTES: u64 = 512 * 1024 * 1024;
const MAX_VSIX_ENTRIES: usize = 20_000;
const MAX_LOG_LINES: usize = 200;
const MAX_AUTO_RESTARTS: u32 = 3;
const OPENVSX_API_BASE: &str = "https://open-vsx.org/api";
const OPENVSX_TIMEOUT_SECS: u64 = 120;

const EXTHOST_ENTRYPOINT_CANDIDATES: &[&str] = &[
    "out/bootstrap-fork.js",
    "out/vs/workbench/api/node/extensionHostProcess.js",
    "out/server-main.js",
];

#[derive(Debug, Error)]
pub enum ExtHostError {
    #[error("Node.js runtime binary (libnode.so) not found in nativeLibraryDir")]
    NodeMissing,
    #[error("Extension Host JavaScript entrypoint not found under {0}")]
    EntrypointMissing(String),
    #[error("Failed to launch Node.js Extension Host: {0}")]
    SpawnFailed(String),
    #[error("Invalid .vsix extension package: {0}")]
    InvalidVsix(String),
    #[error("Invalid extension identifier: {0}")]
    InvalidExtensionId(String),
    #[error("Installed extension not found: {0}")]
    ExtensionNotFound(String),
    #[error("Open VSX registry request failed: {0}")]
    RegistryError(String),
    #[error("Extension subsystem error: {0}")]
    Internal(String),
}

impl IntoResponse for ExtHostError {
    fn into_response(self) -> Response {
        let (status, code) = match &self {
            Self::NodeMissing | Self::EntrypointMissing(_) | Self::SpawnFailed(_) => {
                (StatusCode::SERVICE_UNAVAILABLE, "EXTHOST_UNAVAILABLE")
            }
            Self::InvalidVsix(_) | Self::InvalidExtensionId(_) => {
                (StatusCode::BAD_REQUEST, "INVALID_VSIX")
            }
            Self::ExtensionNotFound(_) => (StatusCode::NOT_FOUND, "EXTENSION_NOT_FOUND"),
            Self::RegistryError(_) => (StatusCode::BAD_GATEWAY, "OPENVSX_ERROR"),
            Self::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "EXTHOST_INTERNAL_ERROR"),
        };
        (
            status,
            Json(json!({
                "code": code,
                "message": self.to_string()
            })),
        )
            .into_response()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExtHostLifecycle {
    Stopped,
    Starting,
    Running,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtHostStatus {
    pub state: ExtHostLifecycle,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ipc_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entrypoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at_epoch: Option<u64>,
    pub restart_count: u32,
    pub max_old_space_mb: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

impl Default for ExtHostStatus {
    fn default() -> Self {
        Self {
            state: ExtHostLifecycle::Stopped,
            pid: None,
            ipc_port: None,
            entrypoint: None,
            started_at_epoch: None,
            restart_count: 0,
            max_old_space_mb: NODE_MAX_OLD_SPACE_MB.parse().unwrap_or(512),
            last_exit_code: None,
            last_error: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledExtension {
    pub id: String,
    pub folder: String,
    pub publisher: String,
    pub name: String,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser: Option<String>,
    pub path: String,
    pub installed_at_epoch: u64,
}

#[derive(Deserialize)]
pub struct OpenVsxInstallRequest {
    pub publisher: String,
    pub name: String,
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Default, Deserialize)]
pub struct LogsQuery {
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Deserialize)]
struct ExtensionPackageManifest {
    publisher: String,
    name: String,
    version: String,
    #[serde(default, rename = "displayName")]
    display_name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    main: Option<String>,
    #[serde(default)]
    browser: Option<String>,
}

pub struct ExtHostManager {
    config: Arc<EngineConfig>,
    http: Client,
    status: RwLock<ExtHostStatus>,
    logs: RwLock<VecDeque<String>>,
    start_lock: Mutex<()>,
    ext_lock: Mutex<()>,
    desired_running: AtomicBool,
    stop_tx: Mutex<Option<watch::Sender<bool>>>,
}

impl ExtHostManager {
    pub fn new(config: Arc<EngineConfig>) -> Result<Arc<Self>, ExtHostError> {
        let http = Client::builder()
            .timeout(Duration::from_secs(OPENVSX_TIMEOUT_SECS))
            .user_agent("CodeDroid/0.1.0")
            .build()
            .map_err(|e| ExtHostError::Internal(format!("HTTP client init failed: {e}")))?;

        Ok(Arc::new(Self {
            config,
            http,
            status: RwLock::new(ExtHostStatus::default()),
            logs: RwLock::new(VecDeque::with_capacity(MAX_LOG_LINES)),
            start_lock: Mutex::new(()),
            ext_lock: Mutex::new(()),
            desired_running: AtomicBool::new(false),
            stop_tx: Mutex::new(None),
        }))
    }

    pub async fn status(&self) -> ExtHostStatus {
        self.status.read().await.clone()
    }

    pub async fn logs(&self, limit: usize) -> Vec<String> {
        let guard = self.logs.read().await;
        let take = guard.len().min(limit.clamp(1, MAX_LOG_LINES));
        let skip = guard.len() - take;
        guard.iter().skip(skip).cloned().collect()
    }

    pub async fn ensure_started(self: &Arc<Self>) -> Result<ExtHostStatus, ExtHostError> {
        let _guard = self.start_lock.lock().await;
        {
            let current = self.status.read().await;
            if matches!(
                current.state,
                ExtHostLifecycle::Running | ExtHostLifecycle::Starting
            ) {
                return Ok(current.clone());
            }
        }

        let node_bin = self
            .config
            .node_binary()
            .ok_or(ExtHostError::NodeMissing)?;
        let entrypoint = self.resolve_entrypoint()?;
        let ipc_port = reserve_loopback_port().await?;

        self.desired_running.store(true, Ordering::Release);
        let (stop_tx, stop_rx) = watch::channel(false);
        *self.stop_tx.lock().await = Some(stop_tx);

        {
            let mut st = self.status.write().await;
            st.state = ExtHostLifecycle::Starting;
            st.ipc_port = Some(ipc_port);
            st.entrypoint = Some(entrypoint.to_string_lossy().into_owned());
            st.last_error = None;
        }

        let child = self.spawn_node_process(&node_bin, &entrypoint, ipc_port)?;
        let pid = child.id();
        {
            let mut st = self.status.write().await;
            st.state = ExtHostLifecycle::Running;
            st.pid = pid;
            st.started_at_epoch = Some(unix_now_secs());
            st.restart_count = 0;
            st.last_exit_code = None;
            st.last_error = None;
        }

        let manager = Arc::clone(self);
        tokio::spawn(async move {
            manager
                .supervise_loop(child, node_bin, entrypoint, stop_rx)
                .await;
        });

        info!(pid = ?pid, ipc_port = ipc_port, "Started lazy Node.js Extension Host");
        Ok(self.status().await)
    }

    pub async fn stop(&self) {
        self.desired_running.store(false, Ordering::Release);
        if let Some(tx) = self.stop_tx.lock().await.take() {
            let _ = tx.send(true);
        }
        for _ in 0..25 {
            if matches!(
                self.status.read().await.state,
                ExtHostLifecycle::Stopped | ExtHostLifecycle::Failed
            ) {
                break;
            }
            time::sleep(Duration::from_millis(100)).await;
        }
        let mut st = self.status.write().await;
        st.state = ExtHostLifecycle::Stopped;
        st.pid = None;
        st.ipc_port = None;
    }

    pub async fn list_extensions(&self) -> Result<Vec<InstalledExtension>, ExtHostError> {
        let dir = self.config.extensions_dir.clone();
        tokio::task::spawn_blocking(move || scan_installed_extensions(&dir))
            .await
            .map_err(|e| ExtHostError::Internal(e.to_string()))?
    }

    pub async fn install_vsix_bytes(
        &self,
        archive_bytes: Vec<u8>,
    ) -> Result<InstalledExtension, ExtHostError> {
        if archive_bytes.is_empty() {
            return Err(ExtHostError::InvalidVsix("Uploaded archive is empty".to_string()));
        }
        if archive_bytes.len() > MAX_VSIX_ARCHIVE_BYTES {
            return Err(ExtHostError::InvalidVsix(format!(
                "Archive exceeds {} MiB limit",
                MAX_VSIX_ARCHIVE_BYTES / (1024 * 1024)
            )));
        }

        let _lock = self.ext_lock.lock().await;
        let extensions_dir = self.config.extensions_dir.clone();
        let installed = tokio::task::spawn_blocking(move || {
            extract_vsix_archive(&extensions_dir, &archive_bytes)
        })
        .await
        .map_err(|e| ExtHostError::Internal(e.to_string()))??;

        info!(extension = %installed.folder, "Installed .vsix extension");
        Ok(installed)
    }

    pub async fn install_from_openvsx(
        &self,
        req: OpenVsxInstallRequest,
    ) -> Result<InstalledExtension, ExtHostError> {
        let publisher = sanitize_identifier(&req.publisher)?;
        let name = sanitize_identifier(&req.name)?;
        let meta_url = match req
            .version
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("latest"))
        {
            Some(version) => {
                let clean_ver = sanitize_identifier(version)?;
                format!("{OPENVSX_API_BASE}/{publisher}/{name}/{clean_ver}")
            }
            None => format!("{OPENVSX_API_BASE}/{publisher}/{name}"),
        };

        let meta_resp = self
            .http
            .get(&meta_url)
            .header(header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| ExtHostError::RegistryError(format!("metadata fetch failed: {e}")))?;
        if !meta_resp.status().is_success() {
            return Err(ExtHostError::RegistryError(format!(
                "Open VSX returned HTTP {} for {publisher}.{name}",
                meta_resp.status()
            )));
        }

        let metadata: Value = meta_resp
            .json()
            .await
            .map_err(|e| ExtHostError::RegistryError(format!("invalid metadata JSON: {e}")))?;
        let download_raw = metadata
            .get("files")
            .and_then(|f| f.get("download"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                ExtHostError::RegistryError("Open VSX response did not provide a download URL".to_string())
            })?;
        let download_url = Url::parse(download_raw)
            .map_err(|e| ExtHostError::RegistryError(format!("invalid download URL: {e}")))?;
        if download_url.scheme() != "https" {
            return Err(ExtHostError::RegistryError(
                "Refusing non-HTTPS .vsix download URL".to_string(),
            ));
        }

        let mut dl_resp = self
            .http
            .get(download_url)
            .send()
            .await
            .map_err(|e| ExtHostError::RegistryError(format!("download failed: {e}")))?;
        if !dl_resp.status().is_success() {
            return Err(ExtHostError::RegistryError(format!(
                "Open VSX download returned HTTP {}",
                dl_resp.status()
            )));
        }
        if let Some(len) = dl_resp.content_length() {
            if len as usize > MAX_VSIX_ARCHIVE_BYTES {
                return Err(ExtHostError::InvalidVsix(format!(
                    "Remote .vsix exceeds {} MiB limit",
                    MAX_VSIX_ARCHIVE_BYTES / (1024 * 1024)
                )));
            }
        }

        let mut bytes = Vec::new();
        while let Some(chunk) = dl_resp
            .chunk()
            .await
            .map_err(|e| ExtHostError::RegistryError(format!("download interrupted: {e}")))?
        {
            if bytes.len().saturating_add(chunk.len()) > MAX_VSIX_ARCHIVE_BYTES {
                return Err(ExtHostError::InvalidVsix(format!(
                    "Remote .vsix exceeds {} MiB limit",
                    MAX_VSIX_ARCHIVE_BYTES / (1024 * 1024)
                )));
            }
            bytes.extend_from_slice(&chunk);
        }

        self.install_vsix_bytes(bytes).await
    }

    pub async fn uninstall_extension(&self, id_or_folder: &str) -> Result<String, ExtHostError> {
        let needle = sanitize_identifier(id_or_folder)?;
        let _lock = self.ext_lock.lock().await;
        let extensions_dir = self.config.extensions_dir.clone();

        tokio::task::spawn_blocking(move || {
            let installed = scan_installed_extensions(&extensions_dir)?;
            let matched = installed
                .into_iter()
                .find(|ext| {
                    ext.folder.eq_ignore_ascii_case(&needle)
                        || ext.id.eq_ignore_ascii_case(&needle)
                })
                .ok_or_else(|| ExtHostError::ExtensionNotFound(needle.clone()))?;
            let target = extensions_dir.join(&matched.folder);
            fs::remove_dir_all(&target)
                .map_err(|e| ExtHostError::Internal(format!("Failed to remove extension: {e}")))?;
            let remaining = scan_installed_extensions(&extensions_dir)?;
            write_extensions_registry(&extensions_dir, &remaining)?;
            Ok(matched.folder)
        })
        .await
        .map_err(|e| ExtHostError::Internal(e.to_string()))?
    }

    async fn supervise_loop(
        self: Arc<Self>,
        mut child: Child,
        node_bin: PathBuf,
        entrypoint: PathBuf,
        mut stop_rx: watch::Receiver<bool>,
    ) {
        let mut restarts = 0u32;
        loop {
            self.attach_log_readers(&mut child);
            let exit_status = tokio::select! {
                status = child.wait() => status.ok(),
                () = wait_for_stop(&mut stop_rx) => {
                    terminate_node_child(&mut child).await;
                    let mut st = self.status.write().await;
                    st.state = ExtHostLifecycle::Stopped;
                    st.pid = None;
                    st.ipc_port = None;
                    return;
                }
            };

            let code = exit_status.and_then(|s| s.code());
            if !self.desired_running.load(Ordering::Acquire) {
                let mut st = self.status.write().await;
                st.state = ExtHostLifecycle::Stopped;
                st.pid = None;
                st.ipc_port = None;
                st.last_exit_code = code;
                return;
            }

            if restarts >= MAX_AUTO_RESTARTS {
                let msg = format!(
                    "Extension Host exited (code {code:?}) after {MAX_AUTO_RESTARTS} restart attempts"
                );
                warn!("{msg}");
                let mut st = self.status.write().await;
                st.state = ExtHostLifecycle::Failed;
                st.pid = None;
                st.ipc_port = None;
                st.last_exit_code = code;
                st.last_error = Some(msg);
                return;
            }

            restarts += 1;
            let backoff = Duration::from_secs(1u64 << (restarts - 1));
            self.push_log(format!(
                "[supervisor] Extension Host exited (code {code:?}); restarting in {}s (attempt {restarts}/{MAX_AUTO_RESTARTS})",
                backoff.as_secs()
            ))
            .await;

            {
                let mut st = self.status.write().await;
                st.state = ExtHostLifecycle::Starting;
                st.pid = None;
                st.restart_count = restarts;
                st.last_exit_code = code;
            }

            tokio::select! {
                _ = time::sleep(backoff) => {}
                () = wait_for_stop(&mut stop_rx) => {
                    let mut st = self.status.write().await;
                    st.state = ExtHostLifecycle::Stopped;
                    st.ipc_port = None;
                    return;
                }
            }

            let next_port = match reserve_loopback_port().await {
                Ok(p) => p,
                Err(err) => {
                    let mut st = self.status.write().await;
                    st.state = ExtHostLifecycle::Failed;
                    st.last_error = Some(err.to_string());
                    return;
                }
            };
            match self.spawn_node_process(&node_bin, &entrypoint, next_port) {
                Ok(next_child) => {
                    let pid = next_child.id();
                    let mut st = self.status.write().await;
                    st.state = ExtHostLifecycle::Running;
                    st.pid = pid;
                    st.ipc_port = Some(next_port);
                    st.started_at_epoch = Some(unix_now_secs());
                    st.last_error = None;
                    child = next_child;
                }
                Err(err) => {
                    let mut st = self.status.write().await;
                    st.state = ExtHostLifecycle::Failed;
                    st.ipc_port = None;
                    st.last_error = Some(err.to_string());
                    return;
                }
            }
        }
    }

    fn attach_log_readers(self: &Arc<Self>, child: &mut Child) {
        if let Some(stdout) = child.stdout.take() {
            let mgr = Arc::clone(self);
            tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    mgr.push_log(format!("[stdout] {line}")).await;
                }
            });
        }
        if let Some(stderr) = child.stderr.take() {
            let mgr = Arc::clone(self);
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    mgr.push_log(format!("[stderr] {line}")).await;
                }
            });
        }
    }

    async fn push_log(&self, line: String) {
        let mut logs = self.logs.write().await;
        if logs.len() >= MAX_LOG_LINES {
            logs.pop_front();
        }
        logs.push_back(line);
    }

    fn resolve_entrypoint(&self) -> Result<PathBuf, ExtHostError> {
        for rel in EXTHOST_ENTRYPOINT_CANDIDATES {
            let candidate = self.config.web_root_dir.join(rel);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
        Err(ExtHostError::EntrypointMissing(
            self.config.web_root_dir.display().to_string(),
        ))
    }

    fn spawn_node_process(
        &self,
        node_bin: &Path,
        entrypoint: &Path,
        ipc_port: u16,
    ) -> Result<Child, ExtHostError> {
        let mut cmd = tokio::process::Command::new(node_bin);
        cmd.arg(format!("--max-old-space-size={NODE_MAX_OLD_SPACE_MB}"))
            .arg(entrypoint)
            .current_dir(&self.config.web_root_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .env("NODE_ENV", "production")
            .env("AMD_ENTRYPOINT", "vs/workbench/api/node/extensionHostProcess")
            .env("VSCODE_EXTHOST_IPC_HOST", &self.config.bind_host)
            .env("VSCODE_EXTHOST_IPC_PORT", ipc_port.to_string())
            .env("VSCODE_EXTHOST_WILL_SEND_SOCKET", "1")
            .env("VSCODE_EXTENSIONS", &self.config.extensions_dir)
            .env("VSCODE_NLS_CONFIG", r#"{"locale":"en","osLocale":"en"}"#)
            .env("VSCODE_PIPE_LOGGING", "true");

        for (k, v) in self.config.child_env() {
            cmd.env(k, v);
        }

        cmd.spawn()
            .map_err(|e| ExtHostError::SpawnFailed(e.to_string()))
    }
}

pub fn router(manager: Arc<ExtHostManager>) -> Router {
    let upload_route = Router::new()
        .route("/api/extensions/install-vsix", post(handle_install_vsix))
        .layer(DefaultBodyLimit::max(MAX_VSIX_ARCHIVE_BYTES));

    Router::new()
        .route("/api/exthost/status", get(handle_status))
        .route("/api/exthost/start", post(handle_start))
        .route("/api/exthost/stop", post(handle_stop))
        .route("/api/exthost/logs", get(handle_logs))
        .route("/api/extensions", get(handle_list_extensions))
        .route("/api/extensions/install-openvsx", post(handle_install_openvsx))
        .route("/api/extensions/:id", delete(handle_uninstall_extension))
        .merge(upload_route)
        .with_state(manager)
}

async fn handle_status(State(mgr): State<Arc<ExtHostManager>>) -> Json<ExtHostStatus> {
    Json(mgr.status().await)
}

async fn handle_start(
    State(mgr): State<Arc<ExtHostManager>>,
) -> Result<Json<ExtHostStatus>, ExtHostError> {
    Ok(Json(mgr.ensure_started().await?))
}

async fn handle_stop(State(mgr): State<Arc<ExtHostManager>>) -> Json<ExtHostStatus> {
    mgr.stop().await;
    Json(mgr.status().await)
}

async fn handle_logs(
    State(mgr): State<Arc<ExtHostManager>>,
    Query(query): Query<LogsQuery>,
) -> Json<Value> {
    let lines = mgr.logs(query.limit.unwrap_or(100)).await;
    Json(json!({ "lines": lines }))
}

async fn handle_list_extensions(
    State(mgr): State<Arc<ExtHostManager>>,
) -> Result<Json<Vec<InstalledExtension>>, ExtHostError> {
    Ok(Json(mgr.list_extensions().await?))
}

async fn handle_install_vsix(
    State(mgr): State<Arc<ExtHostManager>>,
    request: Request,
) -> Result<(StatusCode, Json<InstalledExtension>), ExtHostError> {
    let is_multipart = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.to_ascii_lowercase().starts_with("multipart/form-data"));

    let archive_bytes = if is_multipart {
        let mut multipart = Multipart::from_request(request, &())
            .await
            .map_err(|e| ExtHostError::InvalidVsix(format!("Invalid multipart body: {e}")))?;
        let mut found: Option<Vec<u8>> = None;
        while let Some(field) = multipart
            .next_field()
            .await
            .map_err(|e| ExtHostError::InvalidVsix(format!("Failed reading upload part: {e}")))?
        {
            let name = field.name().unwrap_or_default().to_string();
            let has_filename = field.file_name().is_some();
            if matches!(name.as_str(), "file" | "vsix" | "extension") || has_filename {
                let data = field
                    .bytes()
                    .await
                    .map_err(|e| ExtHostError::InvalidVsix(format!("Upload read failed: {e}")))?;
                found = Some(data.to_vec());
                break;
            }
        }
        found.ok_or_else(|| {
            ExtHostError::InvalidVsix("Multipart upload must include a .vsix file field".to_string())
        })?
    } else {
        let body = Bytes::from_request(request, &())
            .await
            .map_err(|e| ExtHostError::InvalidVsix(format!("Failed reading raw body: {e}")))?;
        body.to_vec()
    };

    let installed = mgr.install_vsix_bytes(archive_bytes).await?;
    Ok((StatusCode::CREATED, Json(installed)))
}

async fn handle_install_openvsx(
    State(mgr): State<Arc<ExtHostManager>>,
    Json(req): Json<OpenVsxInstallRequest>,
) -> Result<(StatusCode, Json<InstalledExtension>), ExtHostError> {
    let installed = mgr.install_from_openvsx(req).await?;
    Ok((StatusCode::CREATED, Json(installed)))
}

async fn handle_uninstall_extension(
    State(mgr): State<Arc<ExtHostManager>>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, ExtHostError> {
    let removed = mgr.uninstall_extension(&id).await?;
    Ok(Json(json!({ "uninstalled": true, "folder": removed })))
}

async fn wait_for_stop(stop_rx: &mut watch::Receiver<bool>) {
    let _ = stop_rx.wait_for(|flag| *flag).await;
}

async fn reserve_loopback_port() -> Result<u16, ExtHostError> {
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|e| ExtHostError::Internal(format!("Failed to bind IPC port: {e}")))?;
    listener
        .local_addr()
        .map(|a| a.port())
        .map_err(|e| ExtHostError::Internal(format!("Failed to inspect IPC port: {e}")))
}

fn extract_vsix_archive(
    extensions_dir: &Path,
    archive_bytes: &[u8],
) -> Result<InstalledExtension, ExtHostError> {
    fs::create_dir_all(extensions_dir)
        .map_err(|e| ExtHostError::Internal(format!("Failed to create extensions dir: {e}")))?;

    let mut archive = ZipArchive::new(Cursor::new(archive_bytes))
        .map_err(|e| ExtHostError::InvalidVsix(format!("corrupt zip archive: {e}")))?;

    if archive.len() > MAX_VSIX_ENTRIES {
        return Err(ExtHostError::InvalidVsix(format!(
            "archive contains too many entries (max {MAX_VSIX_ENTRIES})"
        )));
    }

    let manifest = read_manifest_from_archive(&mut archive)?;
    let publisher = sanitize_identifier(&manifest.publisher)?.to_ascii_lowercase();
    let name = sanitize_identifier(&manifest.name)?.to_ascii_lowercase();
    let version = sanitize_identifier(&manifest.version)?;
    let id = format!("{publisher}.{name}");
    let folder = format!("{id}-{version}");

    let staging_dir = extensions_dir.join(format!(".staging-{folder}-{}", generate_hex_token(6)));
    fs::create_dir_all(&staging_dir)
        .map_err(|e| ExtHostError::Internal(format!("Failed to create staging dir: {e}")))?;

    let extract_result = (|| -> Result<(), ExtHostError> {
        let mut total_written = 0u64;
        for idx in 0..archive.len() {
            let entry = archive
                .by_index(idx)
                .map_err(|e| ExtHostError::InvalidVsix(format!("zip entry error: {e}")))?;

            if entry.is_symlink() || is_zip_symlink(entry.unix_mode()) {
                continue;
            }

            let Some(enclosed) = entry.enclosed_name() else {
                return Err(ExtHostError::InvalidVsix(
                    "archive contains illegal path traversal entry".to_string(),
                ));
            };

            let Ok(rel) = enclosed.strip_prefix("extension") else {
                continue;
            };
            if rel.as_os_str().is_empty() {
                continue;
            }

            let dest = staging_dir.join(rel);
            if entry.is_dir() {
                fs::create_dir_all(&dest)
                    .map_err(|e| ExtHostError::Internal(format!("mkdir failed: {e}")))?;
                continue;
            }

            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| ExtHostError::Internal(format!("mkdir parent failed: {e}")))?;
            }

            let remaining = MAX_VSIX_EXTRACTED_BYTES.saturating_sub(total_written);
            let mut limited = entry.take(remaining.saturating_add(1));
            let mut out = fs::File::create(&dest)
                .map_err(|e| ExtHostError::Internal(format!("file create failed: {e}")))?;
            let copied = std::io::copy(&mut limited, &mut out)
                .map_err(|e| ExtHostError::InvalidVsix(format!("decompression failed: {e}")))?;
            total_written = total_written.saturating_add(copied);
            if total_written > MAX_VSIX_EXTRACTED_BYTES {
                return Err(ExtHostError::InvalidVsix(format!(
                    "decompressed payload exceeds {} MiB limit",
                    MAX_VSIX_EXTRACTED_BYTES / (1024 * 1024)
                )));
            }
        }
        Ok(())
    })();

    if let Err(err) = extract_result {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(err);
    }

    let final_dir = extensions_dir.join(&folder);
    let backup_dir = extensions_dir.join(format!(".backup-{folder}-{}", generate_hex_token(6)));
    let had_existing = final_dir.exists();
    if had_existing {
        fs::rename(&final_dir, &backup_dir).map_err(|e| {
            let _ = fs::remove_dir_all(&staging_dir);
            ExtHostError::Internal(format!("Failed preparing extension upgrade: {e}"))
        })?;
    }

    if let Err(err) = fs::rename(&staging_dir, &final_dir) {
        let _ = fs::remove_dir_all(&staging_dir);
        if had_existing {
            let _ = fs::rename(&backup_dir, &final_dir);
        }
        return Err(ExtHostError::Internal(format!(
            "Failed committing extracted extension: {err}"
        )));
    }
    if had_existing {
        let _ = fs::remove_dir_all(&backup_dir);
    }

    let installed_all = scan_installed_extensions(extensions_dir)?;
    write_extensions_registry(extensions_dir, &installed_all)?;

    Ok(InstalledExtension {
        id,
        folder,
        publisher,
        name,
        version,
        display_name: manifest.display_name,
        description: manifest.description,
        main: manifest.main,
        browser: manifest.browser,
        path: final_dir.to_string_lossy().into_owned(),
        installed_at_epoch: unix_now_secs(),
    })
}

fn read_manifest_from_archive(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
) -> Result<ExtensionPackageManifest, ExtHostError> {
    let entry = archive
        .by_name("extension/package.json")
        .map_err(|_| ExtHostError::InvalidVsix("missing extension/package.json".to_string()))?;
    let mut raw = String::new();
    entry
        .take(2 * 1024 * 1024)
        .read_to_string(&mut raw)
        .map_err(|e| ExtHostError::InvalidVsix(format!("unreadable package.json: {e}")))?;
    serde_json::from_str(&raw)
        .map_err(|e| ExtHostError::InvalidVsix(format!("invalid package.json: {e}")))
}

fn scan_installed_extensions(extensions_dir: &Path) -> Result<Vec<InstalledExtension>, ExtHostError> {
    if !extensions_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut items = Vec::new();
    let entries = fs::read_dir(extensions_dir)
        .map_err(|e| ExtHostError::Internal(format!("Failed reading extensions dir: {e}")))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let folder = entry.file_name().to_string_lossy().into_owned();
        if folder.starts_with('.') || !path.is_dir() {
            continue;
        }
        let manifest_path = path.join("package.json");
        let Ok(raw) = fs::read_to_string(&manifest_path) else {
            continue;
        };
        let Ok(manifest) = serde_json::from_str::<ExtensionPackageManifest>(&raw) else {
            continue;
        };
        let publisher = manifest.publisher.to_ascii_lowercase();
        let name = manifest.name.to_ascii_lowercase();
        let installed_at_epoch = fs::metadata(&manifest_path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        items.push(InstalledExtension {
            id: format!("{publisher}.{name}"),
            folder,
            publisher,
            name,
            version: manifest.version,
            display_name: manifest.display_name,
            description: manifest.description,
            main: manifest.main,
            browser: manifest.browser,
            path: path.to_string_lossy().into_owned(),
            installed_at_epoch,
        });
    }
    items.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.version.cmp(&b.version)));
    Ok(items)
}

fn write_extensions_registry(
    extensions_dir: &Path,
    installed: &[InstalledExtension],
) -> Result<(), ExtHostError> {
    let entries: Vec<Value> = installed
        .iter()
        .map(|ext| {
            json!({
                "identifier": { "id": ext.id },
                "version": ext.version,
                "location": {
                    "$mid": 1,
                    "path": ext.path,
                    "scheme": "file"
                },
                "relativeLocation": ext.folder,
                "metadata": {
                    "installedTimestamp": ext.installed_at_epoch.saturating_mul(1000),
                    "source": "vsix"
                }
            })
        })
        .collect();
    let encoded = serde_json::to_vec_pretty(&entries)
        .map_err(|e| ExtHostError::Internal(format!("Failed encoding extensions.json: {e}")))?;
    write_file_atomic(&extensions_dir.join("extensions.json"), &encoded, 0o644)
        .map_err(|e| ExtHostError::Internal(format!("Failed writing extensions.json: {e}")))
}

fn sanitize_identifier(raw: &str) -> Result<String, ExtHostError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 || trimmed.contains("..") {
        return Err(ExtHostError::InvalidExtensionId(trimmed.to_string()));
    }
    let valid = trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'));
    if !valid || trimmed.starts_with('.') || trimmed.starts_with('-') {
        return Err(ExtHostError::InvalidExtensionId(trimmed.to_string()));
    }
    Ok(trimmed.to_string())
}

fn is_zip_symlink(unix_mode: Option<u32>) -> bool {
    unix_mode.is_some_and(|mode| (mode & 0o170000) == 0o120000)
}

#[cfg(unix)]
async fn terminate_node_child(child: &mut Child) {
    if let Some(pid) = child.id() {
        // SAFETY: sending SIGTERM directly to the owned Extension Host child PID.
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
        if time::timeout(Duration::from_secs(3), child.wait())
            .await
            .is_ok()
        {
            return;
        }
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
}

#[cfg(not(unix))]
async fn terminate_node_child(child: &mut Child) {
    let _ = child.kill().await;
    let _ = child.wait().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::EnginePathsInput;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn build_sample_vsix(extra_entry: Option<(&str, &[u8])>) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default();
            zip.start_file("extension/package.json", opts).unwrap();
            zip.write_all(
                br#"{"publisher":"CodeDroid","name":"sample-theme","version":"1.2.3","displayName":"Sample Theme"}"#,
            )
            .unwrap();
            zip.start_file("extension/themes/dark.json", opts).unwrap();
            zip.write_all(br#"{"name":"Dark"}"#).unwrap();
            if let Some((path, bytes)) = extra_entry {
                zip.start_file(path, opts).unwrap();
                zip.write_all(bytes).unwrap();
            }
            zip.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[tokio::test]
    async fn installs_lists_and_uninstalls_vsix_and_blocks_zip_slip() {
        let base = std::env::temp_dir().join(format!("codedroid-vsix-{}", generate_hex_token(6)));
        let (cfg, _) = EngineConfig::initialize(EnginePathsInput {
            native_lib_dir: base.join("jni"),
            prefix_dir: base.join("prefix"),
            web_root_dir: base.join("web"),
            extensions_dir: base.join("ext"),
            default_workspace_dir: base.join("ws"),
        })
        .unwrap();
        let cfg = Arc::new(cfg);
        let mgr = ExtHostManager::new(Arc::clone(&cfg)).unwrap();

        let bad_vsix = build_sample_vsix(Some(("../../evil.txt", b"pwn")));
        assert!(matches!(
            mgr.install_vsix_bytes(bad_vsix).await,
            Err(ExtHostError::InvalidVsix(_))
        ));

        let good_vsix = build_sample_vsix(None);
        let installed = mgr.install_vsix_bytes(good_vsix).await.unwrap();
        assert_eq!(installed.folder, "codedroid.sample-theme-1.2.3");
        assert!(cfg.extensions_dir.join("extensions.json").is_file());
        assert_eq!(mgr.list_extensions().await.unwrap().len(), 1);

        mgr.uninstall_extension("codedroid.sample-theme").await.unwrap();
        assert!(mgr.list_extensions().await.unwrap().is_empty());

        let _ = fs::remove_dir_all(&base);
    }
}
