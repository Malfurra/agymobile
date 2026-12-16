use crate::{
    auth::{AuthError, AuthManager, UsageQuery, UsageReport},
    config::{
        generate_hex_token, unix_now_millis, unix_now_secs, write_private_file, EngineConfig,
    },
};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path as AxumPath, Query, State,
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};
use thiserror::Error;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    sync::{broadcast, oneshot, watch, Mutex, RwLock},
    time,
};
use tracing::{info, warn};

const MAX_ATTACHMENTS: usize = 64;
const MAX_SINGLE_FILE_BYTES: u64 = 100 * 1024 * 1024;
const MAX_EVENTS_PER_RUN: usize = 2048;
const BROADCAST_CAPACITY: usize = 512;
const MAX_RETAINED_RUNS: usize = 32;
const RUN_RETENTION_SECS: u64 = 900;
const MODELS_CACHE_TTL_SECS: u64 = 300;
const MODELS_QUERY_TIMEOUT_SECS: u64 = 12;
const MAX_STREAM_CHUNK_BYTES: usize = 64 * 1024;
const MAX_WORKSPACE_SCAN_ENTRIES: usize = 4000;
const DEFAULT_MODEL_ID: &str = "auto";
const WS_PING_INTERVAL_SECS: u64 = 25;

const SKIPPED_SCAN_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    ".gradle",
    "build",
    ".next",
    "dist",
    "__pycache__",
    ".venv",
    "venv",
];

#[derive(Debug, Error)]
pub enum AgentError {
    #[error(transparent)]
    Auth(#[from] AuthError),
    #[error("Subscription quota has been exceeded: {0}")]
    QuotaExceeded(String),
    #[error("Prompt must not be empty")]
    EmptyPrompt,
    #[error("Invalid model identifier: {0}")]
    InvalidModel(String),
    #[error("Invalid bridge configuration: {0}")]
    InvalidBridgeConfig(String),
    #[error("Invalid workspace directory: {0}")]
    InvalidWorkspace(String),
    #[error("Invalid attachment path ({path}): {reason}")]
    InvalidAttachment { path: String, reason: String },
    #[error("Too many attachments (maximum {MAX_ATTACHMENTS})")]
    TooManyAttachments,
    #[error("Agent run not found: {0}")]
    RunNotFound(String),
    #[error("Failed to launch Antigravity CLI: {0}")]
    SpawnFailed(String),
    #[error("Internal agent runner error: {0}")]
    Internal(String),
}

impl IntoResponse for AgentError {
    fn into_response(self) -> Response {
        match self {
            Self::Auth(err) => err.into_response(),
            other => {
                let (status, code) = match &other {
                    Self::QuotaExceeded(_) => (StatusCode::TOO_MANY_REQUESTS, "QUOTA_EXCEEDED"),
                    Self::EmptyPrompt => (StatusCode::BAD_REQUEST, "EMPTY_PROMPT"),
                    Self::InvalidModel(_) => (StatusCode::BAD_REQUEST, "INVALID_MODEL"),
                    Self::InvalidBridgeConfig(_) => (StatusCode::BAD_REQUEST, "INVALID_BRIDGE_CONFIG"),
                    Self::InvalidWorkspace(_) => (StatusCode::BAD_REQUEST, "INVALID_WORKSPACE"),
                    Self::InvalidAttachment { .. } => (StatusCode::BAD_REQUEST, "INVALID_ATTACHMENT"),
                    Self::TooManyAttachments => (StatusCode::BAD_REQUEST, "TOO_MANY_ATTACHMENTS"),
                    Self::RunNotFound(_) => (StatusCode::NOT_FOUND, "RUN_NOT_FOUND"),
                    Self::SpawnFailed(_) => (StatusCode::SERVICE_UNAVAILABLE, "AGY_SPAWN_FAILED"),
                    Self::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "AGENT_INTERNAL_ERROR"),
                    Self::Auth(_) => unreachable!(),
                };
                (
                    status,
                    Json(json!({
                        "code": code,
                        "message": other.to_string()
                    })),
                )
                    .into_response()
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported_efforts: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelsResponse {
    pub models: Vec<ModelInfo>,
    pub selected_model: String,
    pub selected_effort: String,
    pub selected_mode: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentPreferences {
    pub selected_model: String,
    #[serde(default = "default_effort")]
    pub selected_effort: String,
    #[serde(default = "default_mode")]
    pub selected_mode: String,
}

fn default_effort() -> String {
    "xhigh".to_string()
}

fn default_mode() -> String {
    "planning".to_string()
}

impl Default for AgentPreferences {
    fn default() -> Self {
        Self {
            selected_model: DEFAULT_MODEL_ID.to_string(),
            selected_effort: default_effort(),
            selected_mode: default_mode(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredBridgeConfig {
    #[serde(default)]
    enabled: bool,
    #[serde(default = "default_bridge_url")]
    url: String,
    #[serde(default)]
    token: String,
    #[serde(default)]
    route_all: bool,
}

fn default_bridge_url() -> String {
    "http://10.0.2.2:18787".to_string()
}

impl Default for StoredBridgeConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            url: default_bridge_url(),
            token: String::new(),
            route_all: false,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BridgeConfigView {
    pub enabled: bool,
    pub url: String,
    pub has_token: bool,
    pub route_all: bool,
}

#[derive(Debug, Deserialize)]
pub struct UpdateBridgeConfigRequest {
    pub enabled: bool,
    pub url: String,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub route_all: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ActiveSelectionContext {
    pub path: String,
    #[serde(default)]
    pub start_line: Option<u32>,
    #[serde(default)]
    pub end_line: Option<u32>,
    pub content: String,
}

#[derive(Debug, Deserialize)]
pub struct StartRunRequest {
    pub prompt: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub conversation_id: Option<String>,
    #[serde(default)]
    pub workspace_dir: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub active_selection: Option<ActiveSelectionContext>,
    #[serde(default)]
    pub terminal_output: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RevertFilesRequest {
    #[serde(default)]
    pub workspace_dir: Option<String>,
    pub files: Vec<ModifiedFileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidatedAttachment {
    pub path: PathBuf,
    pub display_name: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub badge: String,
    pub source: String,
}

#[derive(Debug, Deserialize)]
pub struct ValidateFilesRequest {
    #[serde(default)]
    pub workspace_dir: Option<String>,
    pub files: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ValidateFilesResponse {
    pub attachments: Vec<ValidatedAttachment>,
    pub rejected: Vec<RejectedAttachment>,
}

#[derive(Debug, Serialize)]
pub struct RejectedAttachment {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct ModelsQuery {
    #[serde(default)]
    pub refresh: bool,
}

#[derive(Debug, Default, Deserialize)]
pub struct WorkspaceFilesQuery {
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct AttachTextRequest {
    pub filename: String,
    pub content: String,
    #[serde(default)]
    pub badge: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct WorkspaceFileMatch {
    pub path: String,
    pub relative_path: String,
    pub name: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub badge: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct StreamQuery {
    #[serde(default)]
    pub after_seq: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Running,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModifiedFileEntry {
    pub path: String,
    pub absolute_path: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEventPayload {
    Started {
        model: String,
        workspace_dir: String,
        attachments: Vec<ValidatedAttachment>,
    },
    Conversation {
        conversation_id: String,
    },
    Output {
        stream: String,
        text: String,
    },
    Thinking {
        text: String,
    },
    ToolCall {
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        input: serde_json::Value,
    },
    ToolResult {
        #[serde(skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        is_error: bool,
        output: serde_json::Value,
    },
    FileChange {
        path: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        absolute_path: Option<String>,
        status: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        diff: Option<String>,
    },
    ModifiedFiles {
        files: Vec<ModifiedFileEntry>,
    },
    Usage {
        data: serde_json::Value,
    },
    Error {
        message: String,
    },
    Completed {
        status: RunState,
        #[serde(skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        duration_ms: u64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentStreamEvent {
    pub seq: u64,
    pub run_id: String,
    pub timestamp_ms: u64,
    #[serde(flatten)]
    pub payload: AgentEventPayload,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunSummary {
    pub run_id: String,
    pub ws_url: String,
    pub model: String,
    pub workspace_dir: String,
    pub attachments: Vec<ValidatedAttachment>,
    pub status: RunState,
    pub started_at_epoch: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at_epoch: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub last_seq: u64,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientWsCommand {
    Cancel,
    Ping,
}

struct CachedModels {
    models: Vec<ModelInfo>,
    source: String,
    fetched_at: Instant,
}

struct RunBuffer {
    next_seq: u64,
    status: RunState,
    finished_at_epoch: Option<u64>,
    exit_code: Option<i32>,
    events: VecDeque<AgentStreamEvent>,
}

struct RunSession {
    run_id: String,
    model: String,
    workspace_dir: PathBuf,
    attachments: Vec<ValidatedAttachment>,
    started_at_epoch: u64,
    buffer: Mutex<RunBuffer>,
    tx: broadcast::Sender<AgentStreamEvent>,
    cancel_tx: Mutex<Option<oneshot::Sender<()>>>,
}

impl RunSession {
    async fn emit(&self, payload: AgentEventPayload) -> AgentStreamEvent {
        let mut guard = self.buffer.lock().await;
        guard.next_seq += 1;
        let event = AgentStreamEvent {
            seq: guard.next_seq,
            run_id: self.run_id.clone(),
            timestamp_ms: unix_now_millis(),
            payload,
        };
        if guard.events.len() >= MAX_EVENTS_PER_RUN {
            guard.events.pop_front();
        }
        guard.events.push_back(event.clone());
        let _ = self.tx.send(event.clone());
        event
    }

    async fn finish(&self, status: RunState, exit_code: Option<i32>, duration_ms: u64) {
        let mut guard = self.buffer.lock().await;
        guard.status = status;
        guard.exit_code = exit_code;
        guard.finished_at_epoch = Some(unix_now_secs());
        guard.next_seq += 1;
        let event = AgentStreamEvent {
            seq: guard.next_seq,
            run_id: self.run_id.clone(),
            timestamp_ms: unix_now_millis(),
            payload: AgentEventPayload::Completed {
                status,
                exit_code,
                duration_ms,
            },
        };
        if guard.events.len() >= MAX_EVENTS_PER_RUN {
            guard.events.pop_front();
        }
        guard.events.push_back(event.clone());
        let _ = self.tx.send(event);
    }

    async fn subscribe_from(
        &self,
        after_seq: u64,
    ) -> (Vec<AgentStreamEvent>, broadcast::Receiver<AgentStreamEvent>, bool) {
        let guard = self.buffer.lock().await;
        let backlog = guard
            .events
            .iter()
            .filter(|ev| ev.seq > after_seq)
            .cloned()
            .collect();
        let rx = self.tx.subscribe();
        let finished = guard.status != RunState::Running;
        (backlog, rx, finished)
    }

    async fn summary(&self) -> RunSummary {
        let guard = self.buffer.lock().await;
        RunSummary {
            run_id: self.run_id.clone(),
            ws_url: format!("/ws/agent/{}", self.run_id),
            model: self.model.clone(),
            workspace_dir: self.workspace_dir.to_string_lossy().into_owned(),
            attachments: self.attachments.clone(),
            status: guard.status,
            started_at_epoch: self.started_at_epoch,
            finished_at_epoch: guard.finished_at_epoch,
            exit_code: guard.exit_code,
            last_seq: guard.next_seq,
        }
    }

    async fn request_cancel(&self) -> bool {
        if let Some(tx) = self.cancel_tx.lock().await.take() {
            let _ = tx.send(());
            return true;
        }
        false
    }
}

pub struct AgentRunner {
    config: Arc<EngineConfig>,
    auth: Arc<AuthManager>,
    runs: RwLock<HashMap<String, Arc<RunSession>>>,
    models_cache: Mutex<Option<CachedModels>>,
    models_fetch_lock: Mutex<()>,
    preferences: RwLock<AgentPreferences>,
}

impl AgentRunner {
    pub fn new(config: Arc<EngineConfig>, auth: Arc<AuthManager>) -> Self {
        let preferences = load_preferences(&config.preferences_path);
        Self {
            config,
            auth,
            runs: RwLock::new(HashMap::new()),
            models_cache: Mutex::new(None),
            models_fetch_lock: Mutex::new(()),
            preferences: RwLock::new(preferences),
        }
    }

    pub async fn list_models(&self, force_refresh: bool) -> ModelsResponse {
        let prefs = self.preferences.read().await.clone();
        if !force_refresh {
            let cache = self.models_cache.lock().await;
            if let Some(entry) = cache.as_ref() {
                if entry.fetched_at.elapsed() < Duration::from_secs(MODELS_CACHE_TTL_SECS) {
                    return ModelsResponse {
                        models: entry.models.clone(),
                        selected_model: prefs.selected_model,
                        selected_effort: prefs.selected_effort,
                        selected_mode: prefs.selected_mode,
                        source: entry.source.clone(),
                    };
                }
            }
        }

        let _fetch_guard = self.models_fetch_lock.lock().await;
        if !force_refresh {
            let cache = self.models_cache.lock().await;
            if let Some(entry) = cache.as_ref() {
                if entry.fetched_at.elapsed() < Duration::from_secs(MODELS_CACHE_TTL_SECS) {
                    return ModelsResponse {
                        models: entry.models.clone(),
                        selected_model: prefs.selected_model,
                        selected_effort: prefs.selected_effort,
                        selected_mode: prefs.selected_mode,
                        source: entry.source.clone(),
                    };
                }
            }
        }

        let (models, source) = match self.query_cli_models().await {
            Some(list) if !list.is_empty() => (list, "agy_cli".to_string()),
            _ => (default_models(), "fallback".to_string()),
        };

        *self.models_cache.lock().await = Some(CachedModels {
            models: models.clone(),
            source: source.clone(),
            fetched_at: Instant::now(),
        });

        ModelsResponse {
            models,
            selected_model: prefs.selected_model,
            selected_effort: prefs.selected_effort,
            selected_mode: prefs.selected_mode,
            source,
        }
    }

    pub async fn get_preferences(&self) -> AgentPreferences {
        self.preferences.read().await.clone()
    }

    pub async fn set_preferences(&self, prefs: AgentPreferences) -> Result<AgentPreferences, AgentError> {
        let model = normalize_native_model_id(&validate_model_id(&prefs.selected_model)?);
        let effort = normalize_effort(&prefs.selected_effort);
        let mode = normalize_mode(&prefs.selected_mode);
        let updated = AgentPreferences {
            selected_model: model,
            selected_effort: effort,
            selected_mode: mode,
        };
        let encoded = serde_json::to_vec_pretty(&updated)
            .map_err(|e| AgentError::Internal(format!("Failed to serialize preferences: {e}")))?;
        write_private_file(&self.config.preferences_path, &encoded)
            .map_err(|e| AgentError::Internal(format!("Failed to write preferences: {e}")))?;
        *self.preferences.write().await = updated.clone();
        Ok(updated)
    }

    pub fn get_bridge_config(&self) -> BridgeConfigView {
        let cfg = load_bridge_config(&self.config.bridge_config_path());
        BridgeConfigView {
            enabled: cfg.enabled,
            url: cfg.url,
            has_token: !cfg.token.trim().is_empty(),
            route_all: cfg.route_all,
        }
    }

    pub async fn set_bridge_config(
        &self,
        req: UpdateBridgeConfigRequest,
    ) -> Result<BridgeConfigView, AgentError> {
        let trimmed_url = req.url.trim().trim_end_matches('/').to_string();
        if !trimmed_url.is_empty() {
            let parsed = url::Url::parse(&trimmed_url).map_err(|e| {
                AgentError::InvalidBridgeConfig(format!("Invalid bridge URL: {e}"))
            })?;
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(AgentError::InvalidBridgeConfig(
                    "Bridge URL must use http:// or https://".to_string(),
                ));
            }
        }
        let existing = load_bridge_config(&self.config.bridge_config_path());
        let next_token = match req.token {
            Some(ref t) if !t.trim().is_empty() => t.trim().to_string(),
            _ => existing.token,
        };
        let stored = StoredBridgeConfig {
            enabled: req.enabled,
            url: if trimmed_url.is_empty() {
                default_bridge_url()
            } else {
                trimmed_url
            },
            token: next_token,
            route_all: req.route_all,
        };
        let encoded = serde_json::to_vec_pretty(&stored)
            .map_err(|e| AgentError::Internal(format!("Failed to encode bridge config: {e}")))?;
        write_private_file(&self.config.bridge_config_path(), &encoded)
            .map_err(|e| AgentError::Internal(format!("Failed to save bridge config: {e}")))?;
        // Invalidate cached models so next list picks up live host `agy models`.
        *self.models_cache.lock().await = None;
        Ok(BridgeConfigView {
            enabled: stored.enabled,
            url: stored.url,
            has_token: !stored.token.is_empty(),
            route_all: stored.route_all,
        })
    }

    pub async fn test_bridge(&self) -> Result<serde_json::Value, AgentError> {
        let stored = load_bridge_config(&self.config.bridge_config_path());
        let url = format!("{}/v1/status", stored.url.trim_end_matches('/'));
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(6))
            .build()
            .map_err(|e| AgentError::Internal(e.to_string()))?;
        let mut req = client.get(&url);
        if !stored.token.is_empty() {
            req = req.bearer_auth(&stored.token);
        }
        let resp = req.send().await.map_err(|e| {
            AgentError::SpawnFailed(format!(
                "Cannot reach Companion Bridge at {}: {e}",
                stored.url
            ))
        })?;
        let status = resp.status();
        let body: serde_json::Value = resp.json().await.unwrap_or_else(|_| {
            json!({ "message": format!("HTTP {status}") })
        });
        if !status.is_success() {
            let msg = body
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Bridge authentication or status failed");
            return Err(AgentError::SpawnFailed(format!("HTTP {status}: {msg}")));
        }
        Ok(body)
    }

    pub async fn validate_files(
        &self,
        workspace_override: Option<&str>,
        files: &[String],
    ) -> Result<ValidateFilesResponse, AgentError> {
        if files.len() > MAX_ATTACHMENTS {
            return Err(AgentError::TooManyAttachments);
        }
        let workspace_dir = self.resolve_workspace_dir(workspace_override).await?;
        let mut attachments = Vec::new();
        let mut rejected = Vec::new();

        for raw in files {
            match self.validate_single_attachment(&workspace_dir, raw).await {
                Ok(att) => attachments.push(att),
                Err(err) => rejected.push(RejectedAttachment {
                    path: raw.clone(),
                    reason: err.to_string(),
                }),
            }
        }

        Ok(ValidateFilesResponse {
            attachments,
            rejected,
        })
    }

    pub async fn attach_text_context(
        &self,
        req: AttachTextRequest,
    ) -> Result<ValidatedAttachment, AgentError> {
        let content = req.content;
        if content.trim().is_empty() {
            return Err(AgentError::InvalidAttachment {
                path: req.filename,
                reason: "context content is empty".to_string(),
            });
        }
        if content.len() > 2 * 1024 * 1024 {
            return Err(AgentError::InvalidAttachment {
                path: req.filename,
                reason: "context content exceeds 2 MiB limit".to_string(),
            });
        }
        let raw_base = Path::new(req.filename.trim())
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("context.txt");
        let sanitized: String = raw_base
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .take(80)
            .collect();
        let display_name = if sanitized.is_empty() || sanitized.starts_with('.') {
            "context.txt".to_string()
        } else {
            sanitized
        };

        let ctx_dir = self.config.attachments_dir.join("context");
        fs::create_dir_all(&ctx_dir).map_err(|e| {
            AgentError::Internal(format!("Failed to create context attachments dir: {e}"))
        })?;
        let token = generate_hex_token(6);
        let out_path = ctx_dir.join(format!("{token}-{display_name}"));
        write_private_file(&out_path, content.as_bytes()).map_err(|e| {
            AgentError::Internal(format!("Failed to write context attachment: {e}"))
        })?;
        let canonical = fs::canonicalize(&out_path).unwrap_or(out_path);
        let badge = req
            .badge
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(6).collect::<String>().to_ascii_uppercase())
            .unwrap_or_else(|| file_badge(&canonical, false));

        Ok(ValidatedAttachment {
            path: canonical,
            display_name,
            is_dir: false,
            size_bytes: content.len() as u64,
            badge,
            source: "device_context".to_string(),
        })
    }

    pub async fn search_workspace_files(
        &self,
        query: WorkspaceFilesQuery,
    ) -> Result<Vec<WorkspaceFileMatch>, AgentError> {
        let sensitive = self.config.sensitive_directories();
        let raw_q = query.q.trim().to_string();
        let scope = query
            .scope
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let limit = query.limit.unwrap_or(30).clamp(1, 100);

        // Universal absolute-path autocomplete (`@/...` or `scope=root|storage`)
        let is_abs_query = raw_q.starts_with('/')
            || raw_q.starts_with("~/")
            || (cfg!(windows)
                && raw_q.len() >= 3
                && raw_q.as_bytes()[1] == b':'
                && (raw_q.as_bytes()[2] == b'\\' || raw_q.as_bytes()[2] == b'/'));

        if is_abs_query || scope == "root" || scope == "storage" {
            let effective_q = if is_abs_query {
                raw_q
            } else if scope == "storage" {
                if raw_q.is_empty() {
                    "/storage/".to_string()
                } else {
                    format!("/storage/{raw_q}")
                }
            } else if raw_q.is_empty() {
                "/".to_string()
            } else {
                format!("/{raw_q}")
            };
            let home_dir = self.config.prefix_dir.clone();
            return tokio::task::spawn_blocking(move || {
                browse_absolute_path_matches(&effective_q, &home_dir, &sensitive, limit)
            })
            .await
            .map_err(|e| AgentError::Internal(format!("Device path browse task failed: {e}")));
        }

        if scope == "sdcard" {
            let sd_root = resolve_shared_storage_root();
            let needle = raw_q.to_lowercase();
            return tokio::task::spawn_blocking(move || {
                let Some(root) = sd_root else {
                    return Vec::new();
                };
                if needle.is_empty() {
                    let prefix = format!("{}/", root.to_string_lossy().trim_end_matches('/'));
                    return browse_absolute_path_matches(&prefix, &root, &sensitive, limit);
                }
                scan_directory_bfs(&root, &needle, &sensitive, limit, 4, true)
            })
            .await
            .map_err(|e| AgentError::Internal(format!("Shared storage scan task failed: {e}")));
        }

        let workspace_dir = self.resolve_workspace_dir(query.workspace.as_deref()).await?;
        let needle = raw_q.to_lowercase();

        tokio::task::spawn_blocking(move || {
            scan_directory_bfs(&workspace_dir, &needle, &sensitive, limit, 12, false)
        })
        .await
        .map_err(|e| AgentError::Internal(format!("Workspace scan task failed: {e}")))
    }

    pub async fn start_run(self: &Arc<Self>, req: StartRunRequest) -> Result<RunSummary, AgentError> {
        let prompt = req.prompt.trim().to_string();
        if prompt.is_empty() {
            return Err(AgentError::EmptyPrompt);
        }

        // Enforce active subscription login before spawning `agy`.
        let session_creds = self.auth.ensure_valid_session().await?;
        if session_creds.quota_status.status == "exceeded" {
            return Err(AgentError::QuotaExceeded(session_creds.quota_status.summary));
        }

        let (requested_model, effort, mode) = {
            let prefs = self.preferences.read().await;
            let model = match req.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(m) => m.to_string(),
                None => prefs.selected_model.clone(),
            };
            let effort = normalize_effort(
                req.effort
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&prefs.selected_effort),
            );
            let mode = normalize_mode(
                req.mode
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&prefs.selected_mode),
            );
            (model, effort, mode)
        };
        let model = validate_model_id(&requested_model)?;

        let workspace_dir = self
            .resolve_workspace_dir(req.workspace_dir.as_deref())
            .await?;

        let extra_context_count = usize::from(req.active_selection.is_some())
            + usize::from(
                req.terminal_output
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty()),
            );
        if req.files.len() + extra_context_count > MAX_ATTACHMENTS {
            return Err(AgentError::TooManyAttachments);
        }

        let mut attachments = Vec::with_capacity(req.files.len() + extra_context_count);
        let mut seen_paths = std::collections::HashSet::new();
        for raw_file in &req.files {
            let validated = self.validate_single_attachment(&workspace_dir, raw_file).await?;
            if seen_paths.insert(validated.path.clone()) {
                attachments.push(validated);
            }
        }

        let run_id = generate_hex_token(16);
        let scratch_dir = if extra_context_count > 0 {
            let dir = self.config.attachments_dir.join(format!("run-{run_id}"));
            fs::create_dir_all(&dir)
                .map_err(|e| AgentError::Internal(format!("Failed to create context dir: {e}")))?;
            if let Some(sel) = &req.active_selection {
                let range = match (sel.start_line, sel.end_line) {
                    (Some(s), Some(e)) => format!("L{s}-L{e}"),
                    (Some(s), None) => format!("L{s}"),
                    _ => "selection".to_string(),
                };
                let body = format!("# File: {} ({range})\n\n{}\n", sel.path, sel.content);
                let out_path = dir.join("active-selection.txt");
                write_private_file(&out_path, body.as_bytes()).map_err(|e| {
                    AgentError::Internal(format!("Failed to write editor selection context: {e}"))
                })?;
                attachments.push(ValidatedAttachment {
                    path: out_path,
                    display_name: format!("{} ({range})", basename_of(&sel.path)),
                    is_dir: false,
                    size_bytes: body.len() as u64,
                    badge: "SEL".to_string(),
                    source: "editor_selection".to_string(),
                });
            }
            if let Some(term) = req.terminal_output.as_deref().filter(|s| !s.trim().is_empty()) {
                let out_path = dir.join("terminal-output.log");
                write_private_file(&out_path, term.as_bytes()).map_err(|e| {
                    AgentError::Internal(format!("Failed to write terminal output context: {e}"))
                })?;
                attachments.push(ValidatedAttachment {
                    path: out_path,
                    display_name: "terminal-output.log".to_string(),
                    is_dir: false,
                    size_bytes: term.len() as u64,
                    badge: "TERM".to_string(),
                    source: "terminal_output".to_string(),
                });
            }
            Some(dir)
        } else {
            None
        };

        let mut cmd = self
            .config
            .build_agy_command()
            .map_err(|e| {
                cleanup_scratch(scratch_dir.as_deref());
                AgentError::SpawnFailed(e.to_string())
            })?;

        let effective_model = normalize_native_model_id(&model);
        let conversation_id = req
            .conversation_id
            .as_deref()
            .map(str::trim)
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 128
                    && !s.starts_with('-')
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            })
            .map(ToOwned::to_owned);
        cmd.current_dir(&workspace_dir);

        if self.config.is_native_agy() {
            let mut extra_dirs: Vec<PathBuf> = Vec::new();
            let mut context_refs: Vec<String> = Vec::new();
            for att in &attachments {
                let parent = if att.is_dir {
                    att.path.clone()
                } else {
                    att.path
                        .parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| workspace_dir.clone())
                };
                if !parent.starts_with(&workspace_dir) && !extra_dirs.contains(&parent) {
                    extra_dirs.push(parent);
                }
                let display_ref = att
                    .path
                    .strip_prefix(&workspace_dir)
                    .map(|rel| rel.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_else(|_| att.path.to_string_lossy().into_owned());
                context_refs.push(format!("- {display_ref}"));
            }

            let mode_prefix = if mode == "planning" {
                "[Planning Mode: Outline a concise step-by-step plan before applying edits.]\n\n"
            } else {
                ""
            };
            let full_prompt = if context_refs.is_empty() {
                format!("{mode_prefix}{prompt}")
            } else {
                format!(
                    "{mode_prefix}Attached context files/folders:\n{}\n\nUser request:\n{prompt}",
                    context_refs.join("\n")
                )
            };

            cmd.arg("-p")
                .arg(&full_prompt)
                .arg("--output-format")
                .arg("stream-json")
                .arg("--dangerously-skip-permissions");

            if let Some(ref conv_id) = conversation_id {
                cmd.arg("--conversation").arg(conv_id);
            }
            if effective_model != "auto" {
                cmd.arg("--model").arg(&effective_model);
            }
            if let Some(native_effort) = native_agy_effort_for_model(&effective_model, &effort) {
                cmd.arg("--effort").arg(native_effort);
            }
            for dir in extra_dirs.iter().take(16) {
                cmd.arg("--add-dir").arg(dir);
            }
            #[cfg(unix)]
            if let Some(sd_root) = resolve_shared_storage_root() {
                if !workspace_dir.starts_with(&sd_root)
                    && !sd_root.starts_with(&workspace_dir)
                    && !extra_dirs.iter().any(|d| d == &sd_root)
                {
                    cmd.arg("--add-dir").arg(&sd_root);
                }
            }
        } else {
            cmd.arg("--model")
                .arg(&effective_model)
                .arg("--effort")
                .arg(&effort)
                .arg("--mode")
                .arg(&mode);
            if !attachments.is_empty() {
                cmd.arg("--files");
                for att in &attachments {
                    cmd.arg(&att.path);
                }
            }
            cmd.arg("--prompt").arg(&prompt);
        }

        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("NO_COLOR", "1")
            .env("TERM", "dumb")
            .kill_on_drop(true);

        // Skip spawning `git status` entirely when the workspace has no `.git` repository,
        // avoiding unnecessary subprocess latency before spawning `agy`.
        let has_git = has_git_ancestor(&workspace_dir);
        let pre_git_snapshot = if has_git {
            capture_git_status(self.config.git_binary().as_deref(), &workspace_dir).await
        } else {
            None
        };

        let child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) => {
                cleanup_scratch(scratch_dir.as_deref());
                return Err(AgentError::SpawnFailed(format!(
                    "failed to spawn agy subprocess: {err}"
                )));
            }
        };

        // Persist preferences asynchronously so we return 202 Accepted without disk-sync delay.
        {
            let runner_prefs = Arc::clone(self);
            let next_prefs = AgentPreferences {
                selected_model: model.clone(),
                selected_effort: effort,
                selected_mode: mode,
            };
            tokio::spawn(async move {
                let _ = runner_prefs.set_preferences(next_prefs).await;
            });
        }

        let (tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        let (cancel_tx, cancel_rx) = oneshot::channel();
        let session = Arc::new(RunSession {
            run_id: run_id.clone(),
            model: model.clone(),
            workspace_dir: workspace_dir.clone(),
            attachments: attachments.clone(),
            started_at_epoch: unix_now_secs(),
            buffer: Mutex::new(RunBuffer {
                next_seq: 0,
                status: RunState::Running,
                finished_at_epoch: None,
                exit_code: None,
                events: VecDeque::with_capacity(64),
            }),
            tx,
            cancel_tx: Mutex::new(Some(cancel_tx)),
        });

        session
            .emit(AgentEventPayload::Started {
                model: model.clone(),
                workspace_dir: workspace_dir.to_string_lossy().into_owned(),
                attachments,
            })
            .await;

        self.prune_and_insert_run(Arc::clone(&session)).await;

        let summary = session.summary().await;
        let git_bin = self.config.git_binary();
        let logout_rx = self.auth.subscribe_logout();
        tokio::spawn(supervise_run(
            session,
            child,
            cancel_rx,
            logout_rx,
            git_bin,
            workspace_dir,
            pre_git_snapshot,
            scratch_dir,
        ));

        info!(run_id = %run_id, model = %model, "Spawned supervised agy agent run");
        Ok(summary)
    }

    pub async fn get_usage(&self, force_refresh: bool) -> Result<UsageReport, AgentError> {
        Ok(self.auth.fetch_usage_report(force_refresh).await?)
    }

    pub async fn revert_files(&self, req: RevertFilesRequest) -> Result<serde_json::Value, AgentError> {
        let workspace_dir = self
            .resolve_workspace_dir(req.workspace_dir.as_deref())
            .await?;
        let git_bin = self.config.git_binary();
        let mut reverted = 0usize;

        for entry in req.files.iter().take(64) {
            let candidate = {
                let p = Path::new(entry.path.trim());
                if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    workspace_dir.join(p)
                }
            };
            if self.is_sensitive_path(&candidate) {
                continue;
            }
            let status_lower = entry.status.to_ascii_lowercase();
            if status_lower == "added" || status_lower == "created" {
                if let Ok(canon) = tokio::fs::canonicalize(&candidate).await {
                    if canon.starts_with(&workspace_dir) && canon.is_file() {
                        if tokio::fs::remove_file(&canon).await.is_ok() {
                            reverted += 1;
                        }
                    }
                }
            } else if let Some(ref git) = git_bin {
                let rel = candidate
                    .strip_prefix(&workspace_dir)
                    .unwrap_or(&candidate)
                    .to_string_lossy()
                    .replace('\\', "/");
                if !rel.is_empty() && !rel.starts_with("..") {
                    let out = Command::new(git)
                        .current_dir(&workspace_dir)
                        .args(["checkout", "--", &rel])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                        .await;
                    if matches!(out, Ok(st) if st.success()) {
                        reverted += 1;
                    }
                }
            }
        }

        Ok(json!({ "reverted": reverted }))
    }

    pub async fn list_runs(&self) -> Vec<RunSummary> {
        let sessions: Vec<Arc<RunSession>> = self.runs.read().await.values().cloned().collect();
        let mut summaries = Vec::with_capacity(sessions.len());
        for s in sessions {
            summaries.push(s.summary().await);
        }
        summaries.sort_by(|a, b| b.started_at_epoch.cmp(&a.started_at_epoch));
        summaries
    }

    pub async fn get_run(&self, run_id: &str) -> Result<RunSummary, AgentError> {
        let session = self.lookup_run(run_id).await?;
        Ok(session.summary().await)
    }

    pub async fn cancel_run(&self, run_id: &str) -> Result<RunSummary, AgentError> {
        let session = self.lookup_run(run_id).await?;
        session.request_cancel().await;
        Ok(session.summary().await)
    }

    pub async fn cancel_all_runs(&self) {
        let sessions: Vec<Arc<RunSession>> = self.runs.read().await.values().cloned().collect();
        for session in sessions {
            session.request_cancel().await;
        }
    }

    async fn lookup_run(&self, run_id: &str) -> Result<Arc<RunSession>, AgentError> {
        self.runs
            .read()
            .await
            .get(run_id)
            .cloned()
            .ok_or_else(|| AgentError::RunNotFound(run_id.to_string()))
    }

    async fn prune_and_insert_run(&self, session: Arc<RunSession>) {
        let now = unix_now_secs();
        let mut map = self.runs.write().await;

        let mut finished_keys: Vec<(u64, String)> = Vec::new();
        for (id, existing) in map.iter() {
            let guard = existing.buffer.lock().await;
            if let Some(done_at) = guard.finished_at_epoch {
                finished_keys.push((done_at, id.clone()));
            }
        }
        finished_keys.sort_by_key(|(done_at, _)| *done_at);

        for (done_at, id) in &finished_keys {
            if now.saturating_sub(*done_at) > RUN_RETENTION_SECS {
                map.remove(id);
            }
        }
        for (_, id) in finished_keys {
            if map.len() < MAX_RETAINED_RUNS {
                break;
            }
            map.remove(&id);
        }

        map.insert(session.run_id.clone(), session);
    }

    async fn resolve_workspace_dir(&self, override_path: Option<&str>) -> Result<PathBuf, AgentError> {
        let raw = match override_path.map(str::trim).filter(|s| !s.is_empty()) {
            Some(p) => PathBuf::from(p),
            None => self.config.default_workspace_dir.clone(),
        };
        let canonical = tokio::fs::canonicalize(&raw).await.map_err(|e| {
            AgentError::InvalidWorkspace(format!("{} ({e})", raw.display()))
        })?;
        let meta = tokio::fs::metadata(&canonical).await.map_err(|e| {
            AgentError::InvalidWorkspace(format!("{} ({e})", canonical.display()))
        })?;
        if !meta.is_dir() {
            return Err(AgentError::InvalidWorkspace(format!(
                "{} is not a directory",
                canonical.display()
            )));
        }
        if self.is_sensitive_path(&canonical) {
            return Err(AgentError::InvalidWorkspace(
                "private CodeDroid configuration directory cannot be opened as an agent workspace"
                    .to_string(),
            ));
        }
        Ok(canonical)
    }

    async fn validate_single_attachment(
        &self,
        workspace_dir: &Path,
        raw: &str,
    ) -> Result<ValidatedAttachment, AgentError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(AgentError::InvalidAttachment {
                path: raw.to_string(),
                reason: "path is empty".to_string(),
            });
        }
        let candidate = {
            let p = Path::new(trimmed);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                workspace_dir.join(p)
            }
        };

        let canonical = tokio::fs::canonicalize(&candidate).await.map_err(|e| {
            AgentError::InvalidAttachment {
                path: trimmed.to_string(),
                reason: format!("file does not exist or is unreadable ({e})"),
            }
        })?;

        if self.is_sensitive_path(&canonical) {
            return Err(AgentError::InvalidAttachment {
                path: trimmed.to_string(),
                reason: "access to private credentials/config directory is denied".to_string(),
            });
        }

        let source = self.classify_allowed_root(&canonical, workspace_dir).ok_or_else(|| {
            AgentError::InvalidAttachment {
                path: trimmed.to_string(),
                reason: "path is outside allowed workspace/device locations".to_string(),
            }
        })?;

        let meta = tokio::fs::metadata(&canonical).await.map_err(|e| {
            AgentError::InvalidAttachment {
                path: trimmed.to_string(),
                reason: format!("cannot stat path ({e})"),
            }
        })?;

        let is_dir = meta.is_dir();
        if !is_dir && !meta.is_file() {
            return Err(AgentError::InvalidAttachment {
                path: trimmed.to_string(),
                reason: "only regular files and directories can be attached".to_string(),
            });
        }

        let size_bytes = if is_dir { 0 } else { meta.len() };
        if size_bytes > MAX_SINGLE_FILE_BYTES {
            return Err(AgentError::InvalidAttachment {
                path: trimmed.to_string(),
                reason: format!(
                    "file size ({size_bytes} bytes) exceeds 100 MiB attachment limit"
                ),
            });
        }

        let display_name = canonical
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(trimmed)
            .to_string();

        Ok(ValidatedAttachment {
            badge: file_badge(&canonical, is_dir),
            path: canonical,
            display_name,
            is_dir,
            size_bytes,
            source,
        })
    }

    fn classify_allowed_root(&self, canonical: &Path, workspace_dir: &Path) -> Option<String> {
        if canonical.starts_with(workspace_dir) {
            return Some("workspace".to_string());
        }
        if let Ok(att_root) = fs::canonicalize(&self.config.attachments_dir) {
            if canonical.starts_with(&att_root) {
                return Some("imported_uri".to_string());
            }
        }
        #[cfg(unix)]
        {
            for external in ["/storage/emulated/0", "/sdcard"] {
                if let Ok(ext_root) = fs::canonicalize(external) {
                    if canonical.starts_with(&ext_root) {
                        return Some("shared_storage".to_string());
                    }
                }
            }
            for mount_root in ["/storage", "/mnt"] {
                if canonical.starts_with(mount_root) {
                    return Some("external_storage".to_string());
                }
            }
            for app_root in [
                "/data/app",
                "/system/app",
                "/system/priv-app",
                "/product/app",
                "/product/priv-app",
                "/system_ext/app",
                "/system_ext/priv-app",
                "/vendor/app",
            ] {
                if canonical.starts_with(app_root) {
                    return Some("installed_app".to_string());
                }
            }
            // Any other OS-readable file/dir (e.g. /system, /etc, /proc, /vendor, /tmp)
            // is permitted as long as `is_sensitive_path` already cleared it.
            return Some("device_fs".to_string());
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    fn is_sensitive_path(&self, canonical: &Path) -> bool {
        self.config
            .sensitive_directories()
            .iter()
            .any(|dir| canonical.starts_with(dir))
    }

    async fn query_cli_models(&self) -> Option<Vec<ModelInfo>> {
        let mut cmd = self.config.build_agy_command().ok()?;
        if self.config.is_native_agy() {
            cmd.arg("models");
        } else {
            cmd.args(["models", "list", "--json"]);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env("NO_COLOR", "1")
            .kill_on_drop(true);

        let output = time::timeout(Duration::from_secs(MODELS_QUERY_TIMEOUT_SECS), cmd.output())
            .await
            .ok()?
            .ok()?;
        if !output.status.success() {
            return None;
        }
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&output.stdout) {
            if let Some(list) = parse_models_json(&value) {
                if !list.is_empty() {
                    return Some(ensure_auto_model_present(list));
                }
            }
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let parsed = parse_models_text(&text)?;
        if parsed.is_empty() {
            None
        } else {
            Some(ensure_auto_model_present(parsed))
        }
    }
}

pub fn router(runner: Arc<AgentRunner>) -> Router {
    Router::new()
        .route("/api/agent/models", get(handle_list_models))
        .route("/api/agent/usage", get(handle_get_usage))
        .route("/api/agent/revert", post(handle_revert_files))
        .route(
            "/api/agent/preferences",
            get(handle_get_preferences).put(handle_put_preferences),
        )
        .route(
            "/api/agent/bridge",
            get(handle_get_bridge).put(handle_put_bridge),
        )
        .route("/api/agent/bridge/test", post(handle_test_bridge))
        .route("/api/agent/validate-files", post(handle_validate_files))
        .route("/api/agent/attach-text", post(handle_attach_text))
        .route("/api/agent/files", get(handle_search_files))
        .route("/api/agent/run", post(handle_start_run))
        .route("/api/agent/runs", get(handle_list_runs))
        .route("/api/agent/runs/:run_id", get(handle_get_run))
        .route("/api/agent/runs/:run_id/cancel", post(handle_cancel_run))
        .route("/ws/agent/:run_id", get(handle_ws_stream))
        .with_state(runner)
}

async fn handle_list_models(
    State(runner): State<Arc<AgentRunner>>,
    Query(query): Query<ModelsQuery>,
) -> Json<ModelsResponse> {
    Json(runner.list_models(query.refresh).await)
}

async fn handle_get_usage(
    State(runner): State<Arc<AgentRunner>>,
    Query(query): Query<UsageQuery>,
) -> Result<Json<UsageReport>, AgentError> {
    Ok(Json(runner.get_usage(query.refresh).await?))
}

async fn handle_revert_files(
    State(runner): State<Arc<AgentRunner>>,
    Json(req): Json<RevertFilesRequest>,
) -> Result<Json<serde_json::Value>, AgentError> {
    Ok(Json(runner.revert_files(req).await?))
}

async fn handle_get_preferences(
    State(runner): State<Arc<AgentRunner>>,
) -> Json<AgentPreferences> {
    Json(runner.get_preferences().await)
}

async fn handle_put_preferences(
    State(runner): State<Arc<AgentRunner>>,
    Json(prefs): Json<AgentPreferences>,
) -> Result<Json<AgentPreferences>, AgentError> {
    Ok(Json(runner.set_preferences(prefs).await?))
}

async fn handle_get_bridge(State(runner): State<Arc<AgentRunner>>) -> Json<BridgeConfigView> {
    Json(runner.get_bridge_config())
}

async fn handle_put_bridge(
    State(runner): State<Arc<AgentRunner>>,
    Json(req): Json<UpdateBridgeConfigRequest>,
) -> Result<Json<BridgeConfigView>, AgentError> {
    Ok(Json(runner.set_bridge_config(req).await?))
}

async fn handle_test_bridge(
    State(runner): State<Arc<AgentRunner>>,
) -> Result<Json<serde_json::Value>, AgentError> {
    Ok(Json(runner.test_bridge().await?))
}

async fn handle_validate_files(
    State(runner): State<Arc<AgentRunner>>,
    Json(req): Json<ValidateFilesRequest>,
) -> Result<Json<ValidateFilesResponse>, AgentError> {
    Ok(Json(
        runner
            .validate_files(req.workspace_dir.as_deref(), &req.files)
            .await?,
    ))
}

async fn handle_attach_text(
    State(runner): State<Arc<AgentRunner>>,
    Json(req): Json<AttachTextRequest>,
) -> Result<Json<ValidatedAttachment>, AgentError> {
    Ok(Json(runner.attach_text_context(req).await?))
}

async fn handle_search_files(
    State(runner): State<Arc<AgentRunner>>,
    Query(query): Query<WorkspaceFilesQuery>,
) -> Result<Json<Vec<WorkspaceFileMatch>>, AgentError> {
    Ok(Json(runner.search_workspace_files(query).await?))
}

async fn handle_start_run(
    State(runner): State<Arc<AgentRunner>>,
    Json(req): Json<StartRunRequest>,
) -> Result<(StatusCode, Json<RunSummary>), AgentError> {
    let summary = runner.start_run(req).await?;
    Ok((StatusCode::ACCEPTED, Json(summary)))
}

async fn handle_list_runs(State(runner): State<Arc<AgentRunner>>) -> Json<Vec<RunSummary>> {
    Json(runner.list_runs().await)
}

async fn handle_get_run(
    State(runner): State<Arc<AgentRunner>>,
    AxumPath(run_id): AxumPath<String>,
) -> Result<Json<RunSummary>, AgentError> {
    Ok(Json(runner.get_run(&run_id).await?))
}

async fn handle_cancel_run(
    State(runner): State<Arc<AgentRunner>>,
    AxumPath(run_id): AxumPath<String>,
) -> Result<Json<RunSummary>, AgentError> {
    Ok(Json(runner.cancel_run(&run_id).await?))
}

async fn handle_ws_stream(
    State(runner): State<Arc<AgentRunner>>,
    AxumPath(run_id): AxumPath<String>,
    Query(query): Query<StreamQuery>,
    ws: WebSocketUpgrade,
) -> Result<Response, AgentError> {
    let session = runner.lookup_run(&run_id).await?;
    Ok(ws.on_upgrade(move |socket| serve_run_websocket(socket, session, query.after_seq)))
}

async fn serve_run_websocket(socket: WebSocket, session: Arc<RunSession>, after_seq: u64) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (backlog, mut rx, already_finished) = session.subscribe_from(after_seq).await;
    let mut last_sent_seq = after_seq;

    for event in backlog {
        last_sent_seq = event.seq;
        let Ok(encoded) = serde_json::to_string(&event) else {
            continue;
        };
        if ws_tx.send(Message::Text(encoded)).await.is_err() {
            return;
        }
    }

    if already_finished {
        let _ = ws_tx.send(Message::Close(None)).await;
        return;
    }

    let mut ping_interval = time::interval(Duration::from_secs(WS_PING_INTERVAL_SECS));
    ping_interval.tick().await;

    loop {
        tokio::select! {
            recv = rx.recv() => {
                match recv {
                    Ok(event) => {
                        if event.seq <= last_sent_seq {
                            continue;
                        }
                        last_sent_seq = event.seq;
                        let is_terminal = matches!(event.payload, AgentEventPayload::Completed { .. });
                        if let Ok(encoded) = serde_json::to_string(&event) {
                            if ws_tx.send(Message::Text(encoded)).await.is_err() {
                                break;
                            }
                        }
                        if is_terminal {
                            let _ = ws_tx.send(Message::Close(None)).await;
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        let notice = AgentStreamEvent {
                            seq: last_sent_seq,
                            run_id: session.run_id.clone(),
                            timestamp_ms: unix_now_millis(),
                            payload: AgentEventPayload::Error {
                                message: format!("Stream receiver lagged and skipped {skipped} events"),
                            },
                        };
                        if let Ok(encoded) = serde_json::to_string(&notice) {
                            if ws_tx.send(Message::Text(encoded)).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = ws_rx.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        if let Ok(cmd) = serde_json::from_str::<ClientWsCommand>(&text) {
                            match cmd {
                                ClientWsCommand::Cancel => {
                                    session.request_cancel().await;
                                }
                                ClientWsCommand::Ping => {
                                    if ws_tx.send(Message::Pong(Vec::new())).await.is_err() {
                                        break;
                                    }
                                }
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
}

async fn supervise_run(
    session: Arc<RunSession>,
    mut child: Child,
    mut cancel_rx: oneshot::Receiver<()>,
    mut logout_rx: watch::Receiver<u64>,
    git_bin: Option<PathBuf>,
    workspace_dir: PathBuf,
    pre_git_snapshot: Option<BTreeMap<String, String>>,
    scratch_dir: Option<PathBuf>,
) {
    let started = Instant::now();
    let stdout_task = child.stdout.take().map(|out| {
        tokio::spawn(pump_stream(
            Arc::clone(&session),
            out,
            "stdout",
            true,
            workspace_dir.clone(),
        ))
    });
    let stderr_task = child.stderr.take().map(|err| {
        tokio::spawn(pump_stream(
            Arc::clone(&session),
            err,
            "stderr",
            false,
            workspace_dir.clone(),
        ))
    });

    let mut cancelled = false;
    let exit_result = tokio::select! {
        status = child.wait() => status,
        _ = &mut cancel_rx => {
            cancelled = true;
            terminate_child_gracefully(&mut child).await
        }
        Ok(()) = logout_rx.changed() => {
            cancelled = true;
            session
                .emit(AgentEventPayload::Error {
                    message: "Run cancelled because the subscription account signed out".to_string(),
                })
                .await;
            terminate_child_gracefully(&mut child).await
        }
    };

    if let Some(task) = stdout_task {
        let _ = task.await;
    }
    if let Some(task) = stderr_task {
        let _ = task.await;
    }

    if let Some(before) = pre_git_snapshot {
        if let Some(after) = capture_git_status(git_bin.as_deref(), &workspace_dir).await {
            let changed = diff_git_snapshots(&before, &after, &workspace_dir);
            if !changed.is_empty() {
                session
                    .emit(AgentEventPayload::ModifiedFiles { files: changed })
                    .await;
            }
        }
    }

    let duration_ms = started.elapsed().as_millis() as u64;
    let (final_state, exit_code) = match exit_result {
        Ok(status) => {
            let code = status.code();
            let state = if cancelled {
                RunState::Cancelled
            } else if status.success() {
                RunState::Completed
            } else {
                RunState::Failed
            };
            (state, code)
        }
        Err(err) => {
            warn!(run_id = %session.run_id, "Error awaiting agy process: {err}");
            session
                .emit(AgentEventPayload::Error {
                    message: format!("Process wait failed: {err}"),
                })
                .await;
            (
                if cancelled {
                    RunState::Cancelled
                } else {
                    RunState::Failed
                },
                None,
            )
        }
    };

    session.finish(final_state, exit_code, duration_ms).await;
    cleanup_scratch(scratch_dir.as_deref());
}

#[derive(Default)]
struct StreamParseState {
    received_text_delta: bool,
    started_tool_steps: std::collections::HashSet<u64>,
}

enum StreamLineAction {
    Events(Vec<AgentEventPayload>),
    Ignore,
    PlainText,
}

async fn pump_stream<R>(
    session: Arc<RunSession>,
    reader: R,
    stream_name: &'static str,
    parse_structured: bool,
    workspace_dir: PathBuf,
) where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut buf_reader = BufReader::new(reader);
    let mut buf = Vec::with_capacity(1024);
    let mut parse_state = StreamParseState::default();

    loop {
        buf.clear();
        let read = match read_bounded_line(&mut buf_reader, &mut buf, MAX_STREAM_CHUNK_BYTES).await {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) => {
                session
                    .emit(AgentEventPayload::Error {
                        message: format!("Failed reading {stream_name}: {err}"),
                    })
                    .await;
                break;
            }
        };

        let mut text = String::from_utf8_lossy(&buf[..read]).into_owned();
        if stream_name == "stderr" {
            let cleaned = crate::auth::clean_agy_error_text(&text);
            if cleaned.is_empty() {
                continue;
            }
            text = format!("{cleaned}\n");
        }
        if parse_structured {
            match parse_stream_line(&text, &workspace_dir, &mut parse_state) {
                StreamLineAction::Events(events) => {
                    for ev in events {
                        session.emit(ev).await;
                    }
                    continue;
                }
                StreamLineAction::Ignore => continue,
                StreamLineAction::PlainText => {}
            }
        }

        session
            .emit(AgentEventPayload::Output {
                stream: stream_name.to_string(),
                text,
            })
            .await;
    }
}

async fn read_bounded_line<R>(
    reader: &mut BufReader<R>,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> std::io::Result<usize>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut total = 0;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(total);
        }
        let remaining = max_bytes - total;
        let slice = &available[..available.len().min(remaining)];
        if let Some(pos) = slice.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            out.extend_from_slice(&slice[..take]);
            reader.consume(take);
            return Ok(total + take);
        }
        let take = slice.len();
        out.extend_from_slice(slice);
        reader.consume(take);
        total += take;
        if total >= max_bytes {
            return Ok(total);
        }
    }
}

fn parse_stream_line(
    line: &str,
    workspace_dir: &Path,
    state: &mut StreamParseState,
) -> StreamLineAction {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return StreamLineAction::Ignore;
    }
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return StreamLineAction::PlainText;
    }

    let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
        return StreamLineAction::PlainText;
    };

    if let Some(event_kind) = val.get("event").and_then(|v| v.as_str()) {
        match event_kind {
            "init" => {
                if let Some(conv_id) = val
                    .get("conversation_id")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                {
                    return StreamLineAction::Events(vec![AgentEventPayload::Conversation {
                        conversation_id: conv_id.to_string(),
                    }]);
                }
                return StreamLineAction::Ignore;
            }
            "ping" | "session" => return StreamLineAction::Ignore,
            "step_update" => {
                let mut events = Vec::new();
                if let Some(step) = val.get("step_update") {
                    let step_type = step
                        .get("step_type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let step_state = step
                        .get("state")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_ascii_uppercase();
                    let step_index = step.get("step_index").and_then(|v| v.as_u64()).unwrap_or(0);

                    if let Some(thought) = step
                        .get("thinking_delta")
                        .or_else(|| step.get("reasoning_delta"))
                        .or_else(|| step.get("thought"))
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        events.push(AgentEventPayload::Thinking {
                            text: thought.to_string(),
                        });
                    }

                    match step_type.as_str() {
                        "thinking" | "thought" | "reasoning" => {
                            if let Some(delta) = step
                                .get("text_delta")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.is_empty())
                            {
                                events.push(AgentEventPayload::Thinking {
                                    text: delta.to_string(),
                                });
                            }
                        }
                        "agent_response" => {
                            if let Some(delta) = step
                                .get("text_delta")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.is_empty())
                            {
                                state.received_text_delta = true;
                                events.push(AgentEventPayload::Output {
                                    stream: "stdout".to_string(),
                                    text: delta.to_string(),
                                });
                            }
                        }
                        "tool" => {
                            let tool_info = step.get("tool_info");
                            let name = tool_info
                                .and_then(|t| t.get("name"))
                                .or_else(|| step.get("tool_name"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("tool")
                                .to_string();
                            let id = Some(format!("step-{step_index}"));
                            let params = tool_info
                                .and_then(|t| t.get("parameters"))
                                .cloned()
                                .unwrap_or(serde_json::Value::Null);

                            if step_state == "ACTIVE" {
                                if state.started_tool_steps.insert(step_index) {
                                    events.push(AgentEventPayload::ToolCall {
                                        name,
                                        id,
                                        input: params,
                                    });
                                }
                            } else if step_state == "DONE" {
                                if state.started_tool_steps.insert(step_index) {
                                    events.push(AgentEventPayload::ToolCall {
                                        name: name.clone(),
                                        id: id.clone(),
                                        input: params,
                                    });
                                }
                                let err_val = tool_info
                                    .and_then(|t| t.get("error"))
                                    .filter(|v| !v.is_null());
                                let is_error = err_val.is_some();
                                let output = err_val
                                    .or_else(|| tool_info.and_then(|t| t.get("output")))
                                    .cloned()
                                    .unwrap_or(serde_json::Value::Null);
                                events.push(AgentEventPayload::ToolResult {
                                    name: Some(name),
                                    id,
                                    is_error,
                                    output,
                                });
                            }
                        }
                        _ => {}
                    }

                    if let Some(usage) = step.get("usage").filter(|v| !v.is_null()) {
                        if step_state == "DONE" && step_type != "user_input" {
                            events.push(AgentEventPayload::Usage {
                                data: usage.clone(),
                            });
                        }
                    }
                }
                return if events.is_empty() {
                    StreamLineAction::Ignore
                } else {
                    StreamLineAction::Events(events)
                };
            }
            "result" => {
                let mut events = Vec::new();
                if let Some(res) = val.get("result") {
                    if let Some(conv_id) = res
                        .get("conversation_id")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                    {
                        events.push(AgentEventPayload::Conversation {
                            conversation_id: conv_id.to_string(),
                        });
                    }
                    let status = res
                        .get("status")
                        .and_then(|v| v.as_str())
                        .unwrap_or("SUCCESS");
                    if !status.eq_ignore_ascii_case("SUCCESS") {
                        if let Some(err_msg) = res
                            .get("error")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.trim().is_empty())
                        {
                            events.push(AgentEventPayload::Error {
                                message: err_msg.to_string(),
                            });
                        }
                    } else if !state.received_text_delta {
                        if let Some(response_text) = res
                            .get("response")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                        {
                            state.received_text_delta = true;
                            events.push(AgentEventPayload::Output {
                                stream: "stdout".to_string(),
                                text: response_text.to_string(),
                            });
                        }
                    }
                    if let Some(usage) = res.get("usage").filter(|v| !v.is_null()) {
                        events.push(AgentEventPayload::Usage {
                            data: usage.clone(),
                        });
                    }
                }
                return if events.is_empty() {
                    StreamLineAction::Ignore
                } else {
                    StreamLineAction::Events(events)
                };
            }
            _ => {}
        }
    }

    if let Some(ev) = try_parse_structured_event(trimmed, workspace_dir) {
        return StreamLineAction::Events(vec![ev]);
    }

    // Do not dump unrecognized protocol JSON objects as raw markdown text.
    if val.get("event").is_some() || val.get("type").is_some() {
        return StreamLineAction::Ignore;
    }

    StreamLineAction::PlainText
}

fn try_parse_structured_event(line: &str, workspace_dir: &Path) -> Option<AgentEventPayload> {
    let trimmed = line.trim();
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return None;
    }
    let val: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let kind = val
        .get("type")
        .or_else(|| val.get("event"))
        .and_then(|v| v.as_str())?
        .to_lowercase();

    match kind.as_str() {
        "text" | "delta" | "chunk" | "message" | "assistant" => {
            let text = val
                .get("text")
                .or_else(|| val.get("delta"))
                .or_else(|| val.get("content"))
                .and_then(|v| v.as_str())?
                .to_string();
            Some(AgentEventPayload::Output {
                stream: "stdout".to_string(),
                text,
            })
        }
        "thinking" | "thought" | "reasoning" => {
            let text = val
                .get("text")
                .or_else(|| val.get("content"))
                .and_then(|v| v.as_str())?
                .to_string();
            Some(AgentEventPayload::Thinking { text })
        }
        "tool_use" | "tool_call" | "tool_start" => {
            let name = val
                .get("name")
                .or_else(|| val.get("tool"))
                .and_then(|v| v.as_str())
                .unwrap_or("tool")
                .to_string();
            let id = val.get("id").and_then(|v| v.as_str()).map(ToOwned::to_owned);
            let input = val
                .get("input")
                .or_else(|| val.get("arguments"))
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            Some(AgentEventPayload::ToolCall { name, id, input })
        }
        "tool_result" | "tool_end" | "tool_output" => {
            let name = val
                .get("name")
                .or_else(|| val.get("tool"))
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned);
            let id = val
                .get("id")
                .or_else(|| val.get("tool_use_id"))
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned);
            let is_error = val
                .get("is_error")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let output = val
                .get("output")
                .or_else(|| val.get("result"))
                .or_else(|| val.get("content"))
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            Some(AgentEventPayload::ToolResult {
                name,
                id,
                is_error,
                output,
            })
        }
        "file_change" | "file_modified" | "file_edit" | "diff" => {
            let path = val.get("path").and_then(|v| v.as_str())?.to_string();
            let absolute_path = {
                let p = Path::new(&path);
                let joined = if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    workspace_dir.join(p)
                };
                Some(joined.to_string_lossy().into_owned())
            };
            let status = val
                .get("status")
                .or_else(|| val.get("action"))
                .and_then(|v| v.as_str())
                .unwrap_or("modified")
                .to_string();
            let diff = val
                .get("diff")
                .or_else(|| val.get("patch"))
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned);
            Some(AgentEventPayload::FileChange {
                path,
                absolute_path,
                status,
                diff,
            })
        }
        "usage" | "metrics" => Some(AgentEventPayload::Usage {
            data: val.get("usage").cloned().unwrap_or(val),
        }),
        "error" => {
            let message = val
                .get("message")
                .or_else(|| val.get("error"))
                .and_then(|v| v.as_str())
                .unwrap_or(trimmed)
                .to_string();
            Some(AgentEventPayload::Error { message })
        }
        _ => None,
    }
}

#[cfg(unix)]
async fn terminate_child_gracefully(child: &mut Child) -> std::io::Result<std::process::ExitStatus> {
    if let Some(pid) = child.id() {
        // SAFETY: sending SIGTERM to the direct child PID currently owned by `child`.
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGTERM);
        }
        if let Ok(status) = time::timeout(Duration::from_secs(3), child.wait()).await {
            return status;
        }
    }
    child.kill().await?;
    child.wait().await
}

#[cfg(not(unix))]
async fn terminate_child_gracefully(child: &mut Child) -> std::io::Result<std::process::ExitStatus> {
    child.kill().await?;
    child.wait().await
}

async fn capture_git_status(
    git_bin: Option<&Path>,
    workspace_dir: &Path,
) -> Option<BTreeMap<String, String>> {
    let git = git_bin?;
    let output = time::timeout(
        Duration::from_secs(4),
        Command::new(git)
            .current_dir(workspace_dir)
            .args(["status", "--porcelain=v1", "-uall"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output(),
    )
    .await
    .ok()?
    .ok()?;

    if !output.status.success() {
        return None;
    }

    let text = String::from_utf8_lossy(&output.stdout);
    let mut snapshot = BTreeMap::new();
    for line in text.lines() {
        if line.len() < 4 {
            continue;
        }
        let code = line[..2].trim().to_string();
        let raw_path = line[3..].trim();
        let path = raw_path
            .split(" -> ")
            .last()
            .unwrap_or(raw_path)
            .trim_matches('"')
            .to_string();
        let abs = workspace_dir.join(&path);
        let stamp = fs::metadata(&abs)
            .ok()
            .map(|m| {
                let mtime = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                format!("{code}:{}:{mtime}", m.len())
            })
            .unwrap_or(code);
        snapshot.insert(path, stamp);
    }
    Some(snapshot)
}

fn diff_git_snapshots(
    before: &BTreeMap<String, String>,
    after: &BTreeMap<String, String>,
    workspace_dir: &Path,
) -> Vec<ModifiedFileEntry> {
    let mut changed = Vec::new();
    for (path, stamp) in after {
        if before.get(path) != Some(stamp) {
            let code = stamp.split(':').next().unwrap_or("M");
            let status = match code {
                "??" | "A" => "added",
                "D" => "deleted",
                "R" => "renamed",
                _ => "modified",
            };
            changed.push(ModifiedFileEntry {
                absolute_path: workspace_dir.join(path).to_string_lossy().into_owned(),
                path: path.clone(),
                status: status.to_string(),
            });
        }
    }
    changed
}

fn split_model_effort_suffix(raw_id: &str) -> (String, Option<&'static str>) {
    let trimmed = raw_id.trim();
    for (suffix, effort) in [
        ("-xhigh", "xhigh"),
        ("-extra-high", "xhigh"),
        ("-extra", "xhigh"),
        ("-max", "max"),
        ("-high", "high"),
        ("-medium", "medium"),
        ("-med", "medium"),
        ("-low", "low"),
    ] {
        if let Some(base) = trimmed.strip_suffix(suffix) {
            if !base.is_empty() {
                return (base.to_string(), Some(effort));
            }
        }
    }
    (trimmed.to_string(), None)
}

fn strip_effort_from_label(raw_label: &str) -> (String, Option<&'static str>) {
    let trimmed = raw_label.trim();
    for (suffix, effort) in [
        ("(Extra High)", "xhigh"),
        ("(XHigh)", "xhigh"),
        ("(Extra)", "xhigh"),
        ("(Max)", "max"),
        ("(High)", "high"),
        ("(Medium)", "medium"),
        ("(Low)", "low"),
    ] {
        if let Some(prefix) = trimmed.strip_suffix(suffix) {
            return (prefix.trim().to_string(), Some(effort));
        }
        let lower = trimmed.to_ascii_lowercase();
        let pat = suffix.to_ascii_lowercase();
        if lower.ends_with(&pat) {
            let cut = trimmed.len().saturating_sub(suffix.len());
            return (trimmed[..cut].trim().to_string(), Some(effort));
        }
    }
    (trimmed.to_string(), None)
}

fn default_efforts_for_model(model_id: &str) -> Vec<String> {
    let lower = model_id.to_ascii_lowercase();
    if lower == "auto" || lower.contains("orchestrat") {
        return Vec::new();
    }
    if lower.starts_with("gemini-4-neon") || lower.starts_with("gemini-4-hydrogen") {
        return vec![
            "low".to_string(),
            "medium".to_string(),
            "high".to_string(),
            "xhigh".to_string(),
        ];
    }
    if lower.starts_with("gemini-") || lower.starts_with("claude-") {
        return vec!["low".to_string(), "medium".to_string(), "high".to_string()];
    }
    Vec::new()
}

fn push_effort_ordered(list: &mut Vec<String>, effort: &str) {
    if !list.iter().any(|e| e == effort) {
        list.push(effort.to_string());
    }
    list.sort_by_key(|e| match e.as_str() {
        "low" => 0,
        "medium" => 1,
        "high" => 2,
        "xhigh" => 3,
        "max" => 4,
        _ => 5,
    });
}

fn collapse_model_variants(raw_items: Vec<ModelInfo>) -> Vec<ModelInfo> {
    let mut ordered: Vec<ModelInfo> = Vec::new();
    let mut index_by_id: HashMap<String, usize> = HashMap::new();

    for item in raw_items {
        let (base_id_raw, id_effort) = split_model_effort_suffix(&item.id);
        let base_id = normalize_native_model_id(&base_id_raw);
        let (clean_label, label_effort) = strip_effort_from_label(&item.label);
        let detected_effort = id_effort.or(label_effort);

        if let Some(&idx) = index_by_id.get(&base_id) {
            let entry = &mut ordered[idx];
            if let Some(eff) = detected_effort {
                push_effort_ordered(&mut entry.supported_efforts, eff);
            }
            for eff in item.supported_efforts {
                push_effort_ordered(&mut entry.supported_efforts, &eff);
            }
            continue;
        }

        let mut efforts = item.supported_efforts;
        if let Some(eff) = detected_effort {
            push_effort_ordered(&mut efforts, eff);
        }
        if efforts.is_empty() {
            efforts = default_efforts_for_model(&base_id);
        }
        let display_label = if clean_label.is_empty() || clean_label == item.id {
            prettify_model_id(&base_id)
        } else {
            clean_label
        };

        index_by_id.insert(base_id.clone(), ordered.len());
        ordered.push(ModelInfo {
            id: base_id.clone(),
            label: display_label,
            provider: item.provider.or_else(|| infer_provider(&base_id)),
            description: item.description,
            context_window: item.context_window,
            supported_efforts: efforts,
        });
    }

    ordered
}

fn parse_models_json(value: &serde_json::Value) -> Option<Vec<ModelInfo>> {
    let items = value
        .as_array()
        .or_else(|| value.get("models").and_then(|v| v.as_array()))
        .or_else(|| value.get("data").and_then(|v| v.as_array()))?;

    let mut parsed = Vec::with_capacity(items.len());
    for item in items {
        if let Some(id) = item.as_str() {
            if validate_model_id(id).is_ok() {
                parsed.push(ModelInfo {
                    id: id.to_string(),
                    label: id.to_string(),
                    provider: infer_provider(id),
                    description: None,
                    context_window: None,
                    supported_efforts: Vec::new(),
                });
            }
            continue;
        }
        let Some(id) = item
            .get("id")
            .or_else(|| item.get("model"))
            .or_else(|| item.get("name"))
            .and_then(|v| v.as_str())
        else {
            continue;
        };
        if validate_model_id(id).is_err() {
            continue;
        }
        let label = item
            .get("label")
            .or_else(|| item.get("display_name"))
            .or_else(|| item.get("displayName"))
            .or_else(|| item.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or(id)
            .to_string();
        let provider = item
            .get("provider")
            .and_then(|v| v.as_str())
            .map(ToOwned::to_owned)
            .or_else(|| infer_provider(id));
        let description = item
            .get("description")
            .and_then(|v| v.as_str())
            .map(ToOwned::to_owned);
        let context_window = item
            .get("context_window")
            .or_else(|| item.get("contextWindow"))
            .and_then(|v| v.as_u64());
        let supported_efforts = item
            .get("supported_efforts")
            .or_else(|| item.get("efforts"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        parsed.push(ModelInfo {
            id: id.to_string(),
            label,
            provider,
            description,
            context_window,
            supported_efforts,
        });
    }
    Some(collapse_model_variants(parsed))
}

fn ensure_auto_model_present(mut list: Vec<ModelInfo>) -> Vec<ModelInfo> {
    if !list.iter().any(|m| m.id == "auto") {
        list.insert(
            0,
            ModelInfo {
                id: "auto".to_string(),
                label: "Auto".to_string(),
                provider: Some("antigravity".to_string()),
                description: Some("Automatic best model for your Google plan".to_string()),
                context_window: None,
                supported_efforts: Vec::new(),
            },
        );
    }
    list
}

fn parse_models_text(stdout: &str) -> Option<Vec<ModelInfo>> {
    let mut parsed = Vec::new();
    for raw_line in stdout.lines() {
        let clean = strip_ansi_simple(raw_line).trim().to_string();
        if clean.is_empty()
            || clean.starts_with("Fetching ")
            || clean.starts_with("Available ")
            || clean.chars().all(|c| matches!(c, '-' | '=' | '─' | ' '))
        {
            continue;
        }
        let line = clean
            .trim_start_matches(|c: char| matches!(c, '*' | '•' | '-' | ' ' | '\t'))
            .trim();
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("model ") || lower.starts_with("slug ") || lower == "models" {
            continue;
        }

        // Format A: "Display Name (model-slug)"
        if let Some((prefix, rest)) = line.rsplit_once('(') {
            if let Some(inside) = rest.strip_suffix(')') {
                let candidate = inside.trim();
                if candidate.contains('-') && validate_model_id(candidate).is_ok() {
                    let label = prefix.trim();
                    parsed.push(ModelInfo {
                        id: candidate.to_string(),
                        label: if label.is_empty() {
                            candidate.to_string()
                        } else {
                            label.to_string()
                        },
                        provider: infer_provider(candidate),
                        description: None,
                        context_window: None,
                        supported_efforts: Vec::new(),
                    });
                    continue;
                }
            }
        }

        // Format B: "model-slug   Display Label / Description" or "model-slug - Description"
        let mut parts = line.splitn(2, char::is_whitespace);
        let first = parts.next().unwrap_or("").trim();
        let rest = parts
            .next()
            .unwrap_or("")
            .trim()
            .trim_start_matches(|c: char| matches!(c, '-' | '–' | '|' | ':' | ' '))
            .trim();
        if (first.contains('-') || first == "auto") && validate_model_id(first).is_ok() {
            let label = if !rest.is_empty() && rest.len() <= 48 {
                rest.to_string()
            } else {
                prettify_model_id(first)
            };
            let description = if rest.is_empty() || rest == label {
                None
            } else {
                Some(rest.to_string())
            };
            parsed.push(ModelInfo {
                id: first.to_string(),
                label,
                provider: infer_provider(first),
                description,
                context_window: None,
                supported_efforts: Vec::new(),
            });
        }
    }
    if parsed.is_empty() {
        None
    } else {
        Some(collapse_model_variants(parsed))
    }
}

fn has_git_ancestor(dir: &Path) -> bool {
    let mut cur = Some(dir);
    let mut depth = 0usize;
    while let Some(p) = cur {
        if p.join(".git").exists() {
            return true;
        }
        depth += 1;
        if depth >= 8 {
            break;
        }
        cur = p.parent();
    }
    false
}

fn strip_ansi_simple(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for next in chars.by_ref() {
                if ('@'..='~').contains(&next) {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn prettify_model_id(id: &str) -> String {
    match id {
        "auto" => "Auto".to_string(),
        "gemini-4-neon" => "Gemini 4 Neon".to_string(),
        "gemini-4-carbon" => "Gemini 4 Carbon".to_string(),
        "gemini-4-hydrogen" => "Gemini 4 Hydrogen".to_string(),
        "gemini-4-argon" => "Gemini 4 Argon".to_string(),
        "gemini-pro-orchestrator" => "Orchestrator".to_string(),
        "claude-opus-5-5" => "Claude Opus 5.5 (thinking)".to_string(),
        "claude-sonnet-5-5" => "Claude Sonnet 5.5 (thinking)".to_string(),
        "gemini-3.1-pro" => "Gemini 3.1 Pro".to_string(),
        "gemini-3.8-flash" => "Gemini 3.8 Flash".to_string(),
        _ => id.to_string(),
    }
}

fn normalize_native_model_id(raw: &str) -> String {
    let (base, _) = split_model_effort_suffix(raw);
    match base.as_str() {
        "gemini-4-orchestra" => "gemini-pro-orchestrator".to_string(),
        "claude-opus-4-6" => "claude-opus-5-5".to_string(),
        "claude-sonnet-4-6" => "claude-sonnet-5-5".to_string(),
        "gemini-3.1-pro-preview" => "gemini-3.1-pro".to_string(),
        other => other.to_string(),
    }
}

fn native_agy_effort_for_model(model_id: &str, effort: &str) -> Option<&'static str> {
    let lower = model_id.to_ascii_lowercase();
    if lower == "auto" || lower.contains("orchestrat") {
        return None;
    }
    let supports_xhigh = lower.starts_with("gemini-4-neon") || lower.starts_with("gemini-4-hydrogen");
    match effort {
        "low" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "xhigh" | "max" => {
            if supports_xhigh {
                Some("xhigh")
            } else {
                Some("high")
            }
        }
        _ => Some("high"),
    }
}

fn default_models() -> Vec<ModelInfo> {
    vec![
        ModelInfo {
            id: "auto".to_string(),
            label: "Auto".to_string(),
            provider: Some("antigravity".to_string()),
            description: Some("Automatic best model for your Google plan".to_string()),
            context_window: None,
            supported_efforts: Vec::new(),
        },
        ModelInfo {
            id: "gemini-4-neon".to_string(),
            label: "Gemini 4 Neon".to_string(),
            provider: Some("antigravity".to_string()),
            description: Some("Frontier deep reasoning & coding".to_string()),
            context_window: None,
            supported_efforts: default_efforts_for_model("gemini-4-neon"),
        },
        ModelInfo {
            id: "gemini-4-carbon".to_string(),
            label: "Gemini 4 Carbon".to_string(),
            provider: Some("antigravity".to_string()),
            description: Some("Fast high-capability reasoning & edits".to_string()),
            context_window: None,
            supported_efforts: default_efforts_for_model("gemini-4-carbon"),
        },
        ModelInfo {
            id: "gemini-4-hydrogen".to_string(),
            label: "Gemini 4 Hydrogen".to_string(),
            provider: Some("antigravity".to_string()),
            description: Some("Fast everyday coding model".to_string()),
            context_window: None,
            supported_efforts: default_efforts_for_model("gemini-4-hydrogen"),
        },
        ModelInfo {
            id: "gemini-pro-orchestrator".to_string(),
            label: "Orchestrator".to_string(),
            provider: Some("antigravity".to_string()),
            description: Some("Planner + Executor multi-step orchestration".to_string()),
            context_window: None,
            supported_efforts: Vec::new(),
        },
        ModelInfo {
            id: "claude-opus-5-5".to_string(),
            label: "Claude Opus 5.5 (thinking)".to_string(),
            provider: Some("anthropic".to_string()),
            description: Some("Deep architecture & complex debugging".to_string()),
            context_window: None,
            supported_efforts: default_efforts_for_model("claude-opus-5-5"),
        },
        ModelInfo {
            id: "claude-sonnet-5-5".to_string(),
            label: "Claude Sonnet 5.5 (thinking)".to_string(),
            provider: Some("anthropic".to_string()),
            description: Some("Balanced frontier software engineering".to_string()),
            context_window: None,
            supported_efforts: default_efforts_for_model("claude-sonnet-5-5"),
        },
        ModelInfo {
            id: "gemini-3.1-pro".to_string(),
            label: "Gemini 3.1 Pro".to_string(),
            provider: Some("google".to_string()),
            description: Some("Deep reasoning and multi-file coding".to_string()),
            context_window: None,
            supported_efforts: default_efforts_for_model("gemini-3.1-pro"),
        },
        ModelInfo {
            id: "gemini-3.8-flash".to_string(),
            label: "Gemini 3.8 Flash".to_string(),
            provider: Some("google".to_string()),
            description: Some("Latest high-speed Flash coding model".to_string()),
            context_window: None,
            supported_efforts: default_efforts_for_model("gemini-3.8-flash"),
        },
    ]
}

fn infer_provider(model_id: &str) -> Option<String> {
    let lower = model_id.to_lowercase();
    if lower.contains("neon")
        || lower.contains("carbon")
        || lower.contains("hydrogen")
        || lower.contains("orchestr")
        || lower.contains("argon")
        || lower == "auto"
    {
        Some("antigravity".to_string())
    } else if lower.starts_with("gemini") {
        Some("google".to_string())
    } else if lower.starts_with("claude") {
        Some("anthropic".to_string())
    } else if lower.starts_with("gpt") || lower.starts_with('o') {
        Some("openai".to_string())
    } else {
        None
    }
}

fn normalize_effort(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "low" => "low".to_string(),
        "medium" => "medium".to_string(),
        "high" => "high".to_string(),
        "max" => "max".to_string(),
        _ => "xhigh".to_string(),
    }
}

fn normalize_mode(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "fast" => "fast".to_string(),
        _ => "planning".to_string(),
    }
}

pub fn validate_model_id(raw: &str) -> Result<String, AgentError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(AgentError::InvalidModel(
            "model ID must be between 1 and 128 characters".to_string(),
        ));
    }
    if trimmed.starts_with('-') {
        return Err(AgentError::InvalidModel(
            "model ID must not start with '-'".to_string(),
        ));
    }
    let valid = trimmed.chars().all(|c| {
        c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '/' | '@')
    });
    if !valid {
        return Err(AgentError::InvalidModel(format!(
            "unsupported characters in '{trimmed}'"
        )));
    }
    Ok(trimmed.to_string())
}

fn load_bridge_config(path: &Path) -> StoredBridgeConfig {
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<StoredBridgeConfig>(&raw).ok())
        .unwrap_or_default()
}

fn load_preferences(path: &Path) -> AgentPreferences {
    let Ok(raw) = fs::read_to_string(path) else {
        return AgentPreferences::default();
    };
    serde_json::from_str::<AgentPreferences>(&raw)
        .ok()
        .filter(|p| validate_model_id(&p.selected_model).is_ok())
        .map(|mut p| {
            p.selected_model = normalize_native_model_id(&p.selected_model);
            p
        })
        .unwrap_or_default()
}

fn file_badge(path: &Path, is_dir: bool) -> String {
    if is_dir {
        return "DIR".to_string();
    }
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.chars().take(6).collect::<String>().to_ascii_uppercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "FILE".to_string())
}

fn basename_of(raw: &str) -> &str {
    Path::new(raw)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(raw)
}

fn fuzzy_score(needle: &str, rel_path: &str, name: &str, is_dir: bool) -> Option<i32> {
    if needle.is_empty() {
        return Some(if is_dir { 10 } else { 20 });
    }
    let name_lower = name.to_lowercase();
    let rel_lower = rel_path.to_lowercase();

    if name_lower == needle {
        return Some(1000);
    }
    if name_lower.starts_with(needle) {
        return Some(800);
    }
    if name_lower.contains(needle) {
        return Some(600);
    }
    if rel_lower.contains(needle) {
        return Some(400);
    }

    let mut needle_chars = needle.chars().peekable();
    let mut score = 0i32;
    let mut consecutive = 0i32;
    for ch in rel_lower.chars() {
        if needle_chars.peek() == Some(&ch) {
            needle_chars.next();
            consecutive += 1;
            score += 10 + consecutive * 5;
        } else {
            consecutive = 0;
        }
    }
    if needle_chars.peek().is_none() {
        Some(score)
    } else {
        None
    }
}

fn resolve_shared_storage_root() -> Option<PathBuf> {
    #[cfg(unix)]
    {
        for candidate in ["/storage/emulated/0", "/sdcard"] {
            let p = Path::new(candidate);
            if p.is_dir() && fs::read_dir(p).is_ok() {
                return Some(fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()));
            }
        }
    }
    None
}

fn browse_absolute_path_matches(
    raw_query: &str,
    home_dir: &Path,
    sensitive: &[PathBuf],
    limit: usize,
) -> Vec<WorkspaceFileMatch> {
    let mut expanded = raw_query.trim().to_string();
    if expanded.starts_with("~/") {
        let rest = expanded.trim_start_matches("~/");
        expanded = format!("{}/{rest}", home_dir.to_string_lossy().trim_end_matches('/'));
    }
    #[cfg(unix)]
    if expanded == "/sdcard" || expanded.starts_with("/sdcard/") {
        if Path::new("/storage/emulated/0").is_dir() {
            let suffix = expanded.strip_prefix("/sdcard").unwrap_or("");
            expanded = format!("/storage/emulated/0{suffix}");
        }
    }

    let ends_with_sep = expanded.ends_with('/') || (cfg!(windows) && expanded.ends_with('\\'));
    let (dir_path, needle) = if ends_with_sep {
        (PathBuf::from(&expanded), String::new())
    } else {
        let p = Path::new(&expanded);
        let parent = p
            .parent()
            .filter(|par| !par.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("/"));
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_lowercase();
        (parent, name)
    };

    let canon_dir = match fs::canonicalize(&dir_path) {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    if sensitive.iter().any(|s| canon_dir.starts_with(s)) {
        return Vec::new();
    }

    let Ok(entries) = fs::read_dir(&canon_dir) else {
        return Vec::new();
    };

    let mut scored: Vec<(i32, WorkspaceFileMatch)> = Vec::new();
    let mut seen = 0usize;
    for entry in entries.flatten() {
        if seen >= 2000 {
            break;
        }
        seen += 1;
        let path = entry.path();
        if sensitive.iter().any(|s| path.starts_with(s)) {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let (is_dir, size_bytes) = if ft.is_symlink() {
            let Ok(target) = fs::canonicalize(&path) else {
                continue;
            };
            if sensitive.iter().any(|s| target.starts_with(s)) {
                continue;
            }
            let Ok(meta) = fs::metadata(&target) else {
                continue;
            };
            (meta.is_dir(), if meta.is_dir() { 0 } else { meta.len() })
        } else {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            (meta.is_dir(), if meta.is_dir() { 0 } else { meta.len() })
        };

        let name = entry.file_name().to_string_lossy().into_owned();
        let abs_str = path.to_string_lossy().replace('\\', "/");
        if let Some(mut score) = fuzzy_score(&needle, &name, &name, is_dir) {
            if is_dir && needle.is_empty() {
                score += 25;
            }
            scored.push((
                score,
                WorkspaceFileMatch {
                    path: abs_str.clone(),
                    relative_path: abs_str,
                    badge: file_badge(&path, is_dir),
                    name,
                    is_dir,
                    size_bytes,
                },
            ));
        }
    }

    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.is_dir.cmp(&a.1.is_dir))
            .then_with(|| a.1.name.to_lowercase().cmp(&b.1.name.to_lowercase()))
    });
    scored.truncate(limit);
    scored.into_iter().map(|(_, item)| item).collect()
}

fn scan_directory_bfs(
    root: &Path,
    needle: &str,
    sensitive: &[PathBuf],
    limit: usize,
    max_depth: usize,
    use_abs_rel: bool,
) -> Vec<WorkspaceFileMatch> {
    let mut scored: Vec<(i32, WorkspaceFileMatch)> = Vec::new();
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    queue.push_back((root.to_path_buf(), 0));
    let mut visited = 0usize;

    while let Some((dir, depth)) = queue.pop_front() {
        if visited >= MAX_WORKSPACE_SCAN_ENTRIES {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if visited >= MAX_WORKSPACE_SCAN_ENTRIES {
                break;
            }
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_dir = file_type.is_dir();
            if is_dir
                && (SKIPPED_SCAN_DIRS.contains(&name.as_str())
                    || (use_abs_rel
                        && matches!(name.as_str(), ".thumbnails" | ".cache" | "obb" | "LOST.DIR")))
            {
                continue;
            }
            if sensitive.iter().any(|s| path.starts_with(s)) {
                continue;
            }
            visited += 1;

            let rel = if use_abs_rel {
                path.to_string_lossy().replace('\\', "/")
            } else {
                path.strip_prefix(root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/")
            };

            if let Some(score) = fuzzy_score(needle, &rel, &name, is_dir) {
                let size_bytes = if is_dir {
                    0
                } else {
                    entry.metadata().map(|m| m.len()).unwrap_or(0)
                };
                scored.push((
                    score,
                    WorkspaceFileMatch {
                        path: path.to_string_lossy().into_owned(),
                        relative_path: rel,
                        badge: file_badge(&path, is_dir),
                        name,
                        is_dir,
                        size_bytes,
                    },
                ));
            }

            if is_dir && depth < max_depth {
                queue.push_back((path, depth + 1));
            }
        }
    }

    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.relative_path.len().cmp(&b.1.relative_path.len()))
            .then_with(|| a.1.relative_path.cmp(&b.1.relative_path))
    });
    scored.truncate(limit);
    scored.into_iter().map(|(_, item)| item).collect()
}

fn cleanup_scratch(dir: Option<&Path>) {
    if let Some(path) = dir {
        let _ = fs::remove_dir_all(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::EnginePathsInput;

    fn setup_runner() -> (PathBuf, Arc<EngineConfig>, Arc<AuthManager>, Arc<AgentRunner>) {
        let base = std::env::temp_dir().join(format!("codedroid-agent-{}", generate_hex_token(6)));
        let (cfg, _) = EngineConfig::initialize(EnginePathsInput {
            native_lib_dir: base.join("jni"),
            prefix_dir: base.join("prefix"),
            web_root_dir: base.join("web"),
            extensions_dir: base.join("ext"),
            default_workspace_dir: base.join("ws"),
        })
        .unwrap();
        let cfg = Arc::new(cfg);
        let auth = Arc::new(AuthManager::new(Arc::clone(&cfg)).unwrap());
        let runner = Arc::new(AgentRunner::new(Arc::clone(&cfg), Arc::clone(&auth)));
        (base, cfg, auth, runner)
    }

    #[test]
    fn validates_model_identifiers() {
        assert!(validate_model_id("gemini-3.1-pro").is_ok());
        assert!(validate_model_id("claude-opus-4-6").is_ok());
        assert!(validate_model_id("--malicious-flag").is_err());
        assert!(validate_model_id("bad model;rm").is_err());
        assert!(validate_model_id("").is_err());
    }

    #[tokio::test]
    async fn blocks_unauthenticated_run_and_sensitive_attachments() {
        let (base, cfg, _auth, runner) = setup_runner();
        let ws_file = cfg.default_workspace_dir.join("main.rs");
        fs::write(&ws_file, b"fn main() {}").unwrap();
        let imported = cfg.attachments_dir.join("mockup.png");
        fs::write(&imported, b"png").unwrap();
        let secret = cfg.agy_config_dir.join("credentials.json");
        fs::write(&secret, b"{}").unwrap();

        let err = runner
            .start_run(StartRunRequest {
                prompt: "Explain main.rs".to_string(),
                model: Some("gemini-3.1-pro".to_string()),
                effort: None,
                mode: None,
                conversation_id: None,
                workspace_dir: None,
                files: vec!["main.rs".to_string()],
                active_selection: None,
                terminal_output: None,
            })
            .await
            .unwrap_err();
        assert!(matches!(err, AgentError::Auth(AuthError::NotAuthenticated)));

        let checked = runner
            .validate_files(
                None,
                &[
                    "main.rs".to_string(),
                    imported.to_string_lossy().into_owned(),
                    secret.to_string_lossy().into_owned(),
                ],
            )
            .await
            .unwrap();
        assert_eq!(checked.attachments.len(), 2);
        assert_eq!(checked.rejected.len(), 1);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn parses_structured_jsonl_stream_events() {
        let ws = Path::new("/workspace");
        let ev = try_parse_structured_event(
            r#"{"type":"file_change","path":"src/lib.rs","status":"modified"}"#,
            ws,
        );
        assert!(matches!(ev, Some(AgentEventPayload::FileChange { .. })));

        let plain = try_parse_structured_event("Hello world\n", ws);
        assert!(plain.is_none());

        let mut state = StreamParseState::default();
        match parse_stream_line(
            r#"{"event":"init","conversation_id":"abc","init":{"cwd":"/ws"}}"#,
            ws,
            &mut state,
        ) {
            StreamLineAction::Events(evs) => {
                assert_eq!(evs.len(), 1);
                assert!(matches!(
                    &evs[0],
                    AgentEventPayload::Conversation { conversation_id } if conversation_id == "abc"
                ));
            }
            _ => panic!("expected conversation event from init"),
        }
        assert!(matches!(
            parse_stream_line(
                r#"{"event":"init","init":{"cwd":"/ws"}}"#,
                ws,
                &mut state
            ),
            StreamLineAction::Ignore
        ));
        match parse_stream_line(
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"agent_response","text_delta":"Hi!"}}"#,
            ws,
            &mut state,
        ) {
            StreamLineAction::Events(evs) => {
                assert_eq!(evs.len(), 1);
                assert!(matches!(
                    &evs[0],
                    AgentEventPayload::Output { text, .. } if text == "Hi!"
                ));
            }
            _ => panic!("expected agent_response delta event"),
        }
        // Duplicate response in terminal result should be suppressed once delta was streamed.
        assert!(matches!(
            parse_stream_line(
                r#"{"event":"result","result":{"status":"SUCCESS","response":"Hi!"}}"#,
                ws,
                &mut state
            ),
            StreamLineAction::Ignore
        ));

        // Model variant collapsing & effort clamping
        let collapsed = parse_models_text(
            "gemini-4-neon-xhigh  Gemini 4 Neon (XHigh)\n\
             gemini-4-neon-high   Gemini 4 Neon (High)\n\
             gemini-4-neon-medium Gemini 4 Neon (Medium)\n\
             gemini-4-neon-low    Gemini 4 Neon (Low)\n",
        )
        .unwrap();
        assert_eq!(collapsed.len(), 1);
        assert_eq!(collapsed[0].id, "gemini-4-neon");
        assert_eq!(collapsed[0].label, "Gemini 4 Neon");
        assert_eq!(collapsed[0].supported_efforts, vec!["low", "medium", "high", "xhigh"]);
        assert_eq!(native_agy_effort_for_model("gemini-4-neon", "xhigh"), Some("xhigh"));
        assert_eq!(native_agy_effort_for_model("gemini-4-carbon", "xhigh"), Some("high"));
        assert_eq!(native_agy_effort_for_model("gemini-pro-orchestrator", "high"), None);
    }

    #[tokio::test]
    async fn supports_absolute_path_search_and_context_text_attachment() {
        let (base, cfg, _auth, runner) = setup_runner();
        let ext_dir = base.join("phone_sim").join("Download");
        fs::create_dir_all(&ext_dir).unwrap();
        let sample = ext_dir.join("notes-report.txt");
        fs::write(&sample, b"hello device").unwrap();

        let query_prefix = format!("{}/", ext_dir.to_string_lossy().replace('\\', "/"));
        let matches = runner
            .search_workspace_files(WorkspaceFilesQuery {
                workspace: None,
                q: query_prefix,
                scope: None,
                limit: Some(20),
            })
            .await
            .unwrap();
        assert!(matches.iter().any(|m| m.name == "notes-report.txt"));

        // Text context attachment sanitizes path traversal filenames and lands under attachments_dir
        let ctx_att = runner
            .attach_text_context(AttachTextRequest {
                filename: "../../com.example.app.json".to_string(),
                content: r#"{"package":"com.example.app"}"#.to_string(),
                badge: Some("APP".to_string()),
            })
            .await
            .unwrap();
        assert_eq!(ctx_att.display_name, "com.example.app.json");
        assert_eq!(ctx_att.badge, "APP");
        assert!(ctx_att.path.exists());

        // Sensitive directories must remain inaccessible via absolute path search
        let secret = cfg.agy_config_dir.join("credentials.json");
        fs::write(&secret, b"{}").unwrap();
        let secret_query = format!("{}/", cfg.agy_config_dir.to_string_lossy().replace('\\', "/"));
        let secret_matches = runner
            .search_workspace_files(WorkspaceFilesQuery {
                workspace: None,
                q: secret_query,
                scope: None,
                limit: Some(20),
            })
            .await
            .unwrap();
        assert!(secret_matches.is_empty());

        let _ = fs::remove_dir_all(&base);
    }
}
