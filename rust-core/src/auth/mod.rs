use crate::config::{
    generate_hex_token, shred_and_remove_file, tighten_file_mode, unix_now_secs,
    write_private_file, AgyRuntimeMode, EngineConfig, DEFAULT_DEEP_LINK_REDIRECT,
};
use axum::{
    extract::{Query, State},
    http::{header, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use base64::{
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD},
    Engine as _,
};
use rand::{rngs::OsRng, RngCore};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fmt, fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};
use thiserror::Error;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Child,
    sync::{watch, Mutex, RwLock},
    task::JoinHandle,
    time,
};
use tracing::{debug, info, warn};
use url::Url;

const PKCE_SESSION_TTL_SECS: u64 = 600;
const MAX_PENDING_SESSIONS: usize = 16;
const REFRESH_LEEWAY_SECS: u64 = 120;
const DEFAULT_TOKEN_TTL_SECS: u64 = 3600;
const BACKGROUND_REFRESH_INTERVAL_SECS: u64 = 60;
const HTTP_TIMEOUT_SECS: u64 = 20;
const REVOKE_TIMEOUT_SECS: u64 = 6;
const CLI_HANDSHAKE_URL_TIMEOUT_SECS: u64 = 20;
const NATIVE_CLI_LOGIN_URL_TIMEOUT_SECS: u64 = 18;
const CLI_STATUS_TIMEOUT_SECS: u64 = 30;
const ACP_INIT_TIMEOUT_SECS: u64 = 20;
const ACP_LOGOUT_TIMEOUT_SECS: u64 = 15;
#[cfg(not(test))]
#[allow(dead_code)]
const ACP_WARMUP_TIMEOUT_SECS: u64 = 25;
const NATIVE_AGY_STRIPPED_RUNTIME_VARS: &[&str] = &[
    "PYTHONHOME",
    "PYTHONPATH",
    "PYTHONDONTWRITEBYTECODE",
    "PYTHONUTF8",
    "GOROOT",
    "GOPATH",
    "GOCACHE",
    "GOMODCACHE",
    "CGO_ENABLED",
    "GOOS",
    "GOARCH",
    "GOTOOLCHAIN",
    "GIT_EXEC_PATH",
    "LD_LIBRARY_PATH",
];
const AVATAR_TIMEOUT_SECS: u64 = 10;
const MAX_AVATAR_BYTES: usize = 2 * 1024 * 1024;
const GOOGLE_USERINFO_URL: &str = "https://www.googleapis.com/oauth2/v2/userinfo";
pub const NATIVE_AGY_AUTH_TYPE: &str = "antigravity_native_oauth";

#[derive(Debug, Error)]
pub enum AuthError {
    #[error("Subscription sign-in required. Authenticate with your subscription account before running the agent.")]
    NotAuthenticated,
    #[error("Subscription session expired and must be re-authenticated: {0}")]
    RefreshRejected(String),
    #[error("OAuth PKCE endpoints are not configured. Provide client_id, auth_endpoint, and token_endpoint via $XDG_CONFIG_HOME/codedroid/oauth.json or CODEDROID_OAUTH_* environment variables.")]
    OAuthNotConfigured,
    #[error("Invalid redirect URI: {0}")]
    InvalidRedirectUri(String),
    #[error("Invalid or expired OAuth state parameter")]
    InvalidState,
    #[error("Authorization provider rejected login ({error}): {description}")]
    ProviderDenied { error: String, description: String },
    #[error("Missing authorization code in OAuth callback")]
    MissingCode,
    #[error("Token exchange failed: {0}")]
    TokenExchangeFailed(String),
    #[error("Subscription account inactive: {0}")]
    SubscriptionInactive(String),
    #[error("{message}")]
    EligibilityRequired {
        message: String,
        verify_url: Option<String>,
    },
    #[error("Subscription credentials payload is invalid: {0}")]
    InvalidCredentials(String),
    #[error("Antigravity CLI browser login handshake failed: {0}")]
    CliHandshakeFailed(String),
    #[error("{0}")]
    Internal(String),
}

impl AuthError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotAuthenticated => "AUTH_REQUIRED",
            Self::RefreshRejected(_) => "REAUTH_REQUIRED",
            Self::OAuthNotConfigured => "OAUTH_NOT_CONFIGURED",
            Self::InvalidRedirectUri(_) => "INVALID_REDIRECT_URI",
            Self::InvalidState => "INVALID_OAUTH_STATE",
            Self::ProviderDenied { .. } => "PROVIDER_DENIED",
            Self::MissingCode => "MISSING_AUTH_CODE",
            Self::TokenExchangeFailed(_) => "TOKEN_EXCHANGE_FAILED",
            Self::SubscriptionInactive(_) => "SUBSCRIPTION_INACTIVE",
            Self::EligibilityRequired { .. } => "ELIGIBILITY_REQUIRED",
            Self::InvalidCredentials(_) => "INVALID_CREDENTIALS",
            Self::CliHandshakeFailed(_) => "CLI_HANDSHAKE_FAILED",
            Self::Internal(_) => "AUTH_INTERNAL_ERROR",
        }
    }

    pub fn status_code(&self) -> StatusCode {
        match self {
            Self::NotAuthenticated | Self::RefreshRejected(_) => StatusCode::UNAUTHORIZED,
            Self::SubscriptionInactive(_) | Self::EligibilityRequired { .. } => {
                StatusCode::FORBIDDEN
            }
            Self::InvalidRedirectUri(_)
            | Self::InvalidState
            | Self::ProviderDenied { .. }
            | Self::MissingCode
            | Self::InvalidCredentials(_) => StatusCode::BAD_REQUEST,
            Self::OAuthNotConfigured => StatusCode::UNPROCESSABLE_ENTITY,
            Self::TokenExchangeFailed(_) | Self::CliHandshakeFailed(_) => StatusCode::BAD_GATEWAY,
            Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

impl IntoResponse for AuthError {
    fn into_response(self) -> Response {
        let status = self.status_code();
        let code = self.code();
        let body = match &self {
            Self::EligibilityRequired {
                message,
                verify_url,
            } => json!({
                "code": code,
                "message": message,
                "verify_url": verify_url,
            }),
            _ => json!({
                "code": code,
                "message": self.to_string(),
            }),
        };
        (status, [(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QuotaStatus {
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_at_epoch: Option<u64>,
    pub summary: String,
}

impl Default for QuotaStatus {
    fn default() -> Self {
        Self {
            status: "unknown".to_string(),
            used: None,
            limit: None,
            remaining: None,
            reset_at_epoch: None,
            summary: "Quota status synced on next request".to_string(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct StoredCredentials {
    #[serde(default = "default_auth_type")]
    pub auth_type: String,
    #[serde(default)]
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default = "default_token_type")]
    pub token_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_token: Option<String>,
    #[serde(default)]
    pub issued_at_epoch: u64,
    pub expires_at_epoch: u64,
    #[serde(default)]
    pub updated_at_epoch: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_tier: Option<String>,
    #[serde(default)]
    pub quota_status: QuotaStatus,
}

fn default_auth_type() -> String {
    "subscription_oauth".to_string()
}

fn default_token_type() -> String {
    "Bearer".to_string()
}

impl fmt::Debug for StoredCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredCredentials")
            .field("auth_type", &self.auth_type)
            .field("access_token", &"[REDACTED]")
            .field("refresh_token", &self.refresh_token.as_ref().map(|_| "[REDACTED]"))
            .field("id_token", &self.id_token.as_ref().map(|_| "[REDACTED]"))
            .field("expires_at_epoch", &self.expires_at_epoch)
            .field("email", &self.email)
            .field("subscription_tier", &self.subscription_tier)
            .field("quota_status", &self.quota_status.status)
            .finish()
    }
}

impl StoredCredentials {
    pub fn is_native_agy_session(&self) -> bool {
        self.auth_type.eq_ignore_ascii_case(NATIVE_AGY_AUTH_TYPE)
    }

    pub fn validate(&self) -> Result<(), AuthError> {
        if self.auth_type.eq_ignore_ascii_case("api_key") {
            return Err(AuthError::InvalidCredentials(
                "raw API keys are disabled; use subscription OAuth login".to_string(),
            ));
        }
        if !self.is_native_agy_session() && self.access_token.trim().is_empty() {
            return Err(AuthError::InvalidCredentials(
                "access_token must not be empty".to_string(),
            ));
        }
        Ok(())
    }

    pub fn is_expired_at(&self, now: u64, leeway_secs: u64) -> bool {
        if self.is_native_agy_session() || self.expires_at_epoch == 0 {
            return false;
        }
        now.saturating_add(leeway_secs) >= self.expires_at_epoch
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthCapabilities {
    pub pkce_configured: bool,
    pub cli_handshake_available: bool,
    pub deep_link_redirect: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loopback_redirect: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthStatus {
    pub authenticated: bool,
    pub requires_reauth: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subscription_tier: Option<String>,
    pub quota_status: QuotaStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at_epoch: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub capabilities: AuthCapabilities,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RedirectMode {
    #[default]
    DeepLink,
    Loopback,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LoginFlowPreference {
    #[default]
    Auto,
    OAuthPkce,
    AgyCli,
}

#[derive(Debug, Default, Deserialize)]
pub struct LoginRequest {
    #[serde(default)]
    pub redirect_mode: RedirectMode,
    #[serde(default)]
    pub redirect_uri: Option<String>,
    #[serde(default)]
    pub flow: LoginFlowPreference,
    #[serde(default)]
    pub login_hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginResponse {
    pub auth_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redirect_uri: Option<String>,
    pub expires_in_secs: u64,
    pub flow: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct CallbackParams {
    pub code: Option<String>,
    pub state: Option<String>,
    pub error: Option<String>,
    pub error_description: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct StatusQuery {
    #[serde(default)]
    pub refresh_cli: bool,
}

struct PendingAuthSession {
    code_verifier: String,
    redirect_uri: String,
    created_at_epoch: u64,
    expires_at_epoch: u64,
}

impl fmt::Debug for PendingAuthSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingAuthSession")
            .field("code_verifier", &"[REDACTED]")
            .field("redirect_uri", &self.redirect_uri)
            .field("expires_at_epoch", &self.expires_at_epoch)
            .finish()
    }
}

#[derive(Default)]
struct AuthStateInner {
    credentials: Option<StoredCredentials>,
    credentials_mtime: Option<SystemTime>,
    requires_reauth: bool,
    last_error: Option<String>,
}

#[derive(Deserialize)]
struct OAuthTokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    token_type: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    id_token: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    subscription_tier: Option<String>,
}

#[derive(Deserialize)]
struct OAuthErrorBody {
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_description: Option<String>,
}

#[derive(Default)]
struct AccountClaims {
    subject: Option<String>,
    email: Option<String>,
    display_name: Option<String>,
    avatar_url: Option<String>,
    subscription_tier: Option<String>,
    subscription_active: Option<bool>,
    quota_status: Option<QuotaStatus>,
}

#[derive(Clone)]
struct CachedAvatar {
    source_url: String,
    content_type: String,
    bytes: Vec<u8>,
    tag: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageLimitItem {
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_text: Option<String>,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageGroup {
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models_subtitle: Option<String>,
    pub limits: Vec<UsageLimitItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsageReport {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credits: Option<String>,
    pub groups: Vec<UsageGroup>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_text: Option<String>,
    pub fetched_at_epoch: u64,
}

#[derive(Debug, Default, Deserialize)]
pub struct UsageQuery {
    #[serde(default)]
    pub refresh: bool,
}

pub struct AuthManager {
    config: Arc<EngineConfig>,
    http: Client,
    avatar_http: Client,
    state: RwLock<AuthStateInner>,
    avatar_cache: RwLock<Option<CachedAvatar>>,
    pending: Mutex<HashMap<String, PendingAuthSession>>,
    refresh_lock: Mutex<()>,
    cli_login_child: Mutex<Option<Child>>,
    native_login_task: Mutex<Option<JoinHandle<()>>>,
    usage_cache: Mutex<Option<(UsageReport, Instant)>>,
    usage_fetch_lock: Mutex<()>,
    logout_tx: watch::Sender<u64>,
}

impl AuthManager {
    pub fn new(config: Arc<EngineConfig>) -> Result<Self, AuthError> {
        let http = Client::builder()
            .timeout(Duration::from_secs(HTTP_TIMEOUT_SECS))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("CodeDroid/0.1.0")
            .build()
            .map_err(|e| AuthError::Internal(format!("Failed to initialize HTTP client: {e}")))?;

        let avatar_http = Client::builder()
            .timeout(Duration::from_secs(AVATAR_TIMEOUT_SECS))
            .redirect(reqwest::redirect::Policy::limited(5))
            .user_agent("CodeDroid/0.1.0")
            .build()
            .map_err(|e| AuthError::Internal(format!("Failed to initialize avatar client: {e}")))?;

        let (mut credentials, mut credentials_mtime, last_error) =
            load_credentials_from_disk(&config.agy_credentials_path);
        if config.is_native_agy()
            && credentials
                .as_ref()
                .is_some_and(|c| !c.is_native_agy_session())
        {
            info!("Clearing legacy non-native credentials so native Antigravity OAuth can sync");
            let _ = shred_and_remove_file(&config.agy_credentials_path);
            credentials = None;
            credentials_mtime = None;
        }
        // If credentials.json is missing but native `libagy.so` already has a saved Google
        // OAuth token under `$HOME/.gemini`, automatically restore the signed-in session on boot
        // so the user never gets logged out across app restarts.
        if credentials.is_none() && config.is_native_agy() {
            let hints = discover_native_google_profile_hints(
                &config.home_dir,
                &config.xdg_config_home,
                &config.agy_credentials_path,
            );
            if hints.access_token.is_some() || hints.email.is_some() {
                let now = unix_now_secs();
                let recovered = StoredCredentials {
                    auth_type: NATIVE_AGY_AUTH_TYPE.to_string(),
                    access_token: String::new(),
                    refresh_token: None,
                    token_type: default_token_type(),
                    scope: None,
                    id_token: None,
                    issued_at_epoch: now,
                    expires_at_epoch: 0,
                    updated_at_epoch: now,
                    subject: None,
                    email: hints.email,
                    display_name: hints.display_name,
                    avatar_url: hints
                        .avatar_url
                        .filter(|u| is_allowed_google_avatar_url(u))
                        .map(|u| normalize_google_avatar_url(&u)),
                    subscription_tier: hints
                        .subscription_tier
                        .and_then(|t| normalize_paid_tier_name(&t)),
                    quota_status: QuotaStatus {
                        status: "active".to_string(),
                        summary: "Google Account synced via Antigravity".to_string(),
                        ..QuotaStatus::default()
                    },
                };
                credentials_mtime = persist_credentials_to_disk(&config.agy_credentials_path, &recovered)
                    .ok()
                    .flatten();
                credentials = Some(recovered);
            }
        }
        let cached_avatar = load_cached_avatar_from_disk(&config.agy_config_dir);
        let cached_usage = load_cached_usage_from_disk(&config.agy_config_dir)
            .map(|report| (report, Instant::now()));
        let (logout_tx, _) = watch::channel(0u64);

        Ok(Self {
            config,
            http,
            avatar_http,
            state: RwLock::new(AuthStateInner {
                credentials,
                credentials_mtime,
                requires_reauth: false,
                last_error,
            }),
            avatar_cache: RwLock::new(cached_avatar),
            pending: Mutex::new(HashMap::new()),
            refresh_lock: Mutex::new(()),
            cli_login_child: Mutex::new(None),
            native_login_task: Mutex::new(None),
            usage_cache: Mutex::new(cached_usage),
            usage_fetch_lock: Mutex::new(()),
            logout_tx,
        })
    }

    pub fn subscribe_logout(&self) -> watch::Receiver<u64> {
        self.logout_tx.subscribe()
    }

    #[allow(dead_code)]
    pub fn spawn_native_agy_warmup(self: &Arc<Self>, mut shutdown: watch::Receiver<bool>) {
        #[cfg(not(test))]
        {
            if !self.config.is_native_agy() {
                return;
            }
            let manager = Arc::clone(self);
            tokio::spawn(async move {
                let Ok(mut cmd) = manager.config.build_agy_command() else {
                    return;
                };
                manager.prepare_clean_native_agy_cmd(&mut cmd);
                cmd.arg("--help")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .kill_on_drop(true);
                let Ok(mut child) = cmd.spawn() else {
                    return;
                };
                tokio::select! {
                    _ = shutdown.changed() => {
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                    }
                    _ = time::timeout(Duration::from_secs(ACP_WARMUP_TIMEOUT_SECS), child.wait()) => {
                        if let Ok(None) = child.try_wait() {
                            let _ = child.kill().await;
                            let _ = child.wait().await;
                        }
                        debug!("Completed background page-cache warmup for native agy binary");
                    }
                }
            });
        }
        #[cfg(test)]
        let _ = &mut shutdown;
    }

    fn prepare_clean_native_agy_cmd(&self, cmd: &mut tokio::process::Command) {
        if !self.config.is_native_agy() {
            return;
        }
        let _ = fs::create_dir_all(self.config.home_dir.join(".gemini"));
        for var in NATIVE_AGY_STRIPPED_RUNTIME_VARS {
            cmd.env_remove(var);
        }
    }

    pub fn spawn_refresh_loop(self: &Arc<Self>, mut shutdown: watch::Receiver<bool>) {
        let manager = Arc::clone(self);
        tokio::spawn(async move {
            let mut ticker = time::interval(Duration::from_secs(BACKGROUND_REFRESH_INTERVAL_SECS));
            ticker.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
            // Skip immediate first tick so cold start stays zero-latency.
            ticker.tick().await;

            loop {
                tokio::select! {
                    changed = shutdown.changed() => {
                        if changed.is_err() || *shutdown.borrow() {
                            break;
                        }
                    }
                    _ = ticker.tick() => {
                        manager.sync_from_disk_if_changed().await;
                        let should_refresh = {
                            let guard = manager.state.read().await;
                            match &guard.credentials {
                                Some(creds) => {
                                    creds.refresh_token.is_some()
                                        && creds.is_expired_at(unix_now_secs(), REFRESH_LEEWAY_SECS)
                                }
                                None => false,
                            }
                        };
                        if should_refresh {
                            if let Err(err) = manager.ensure_valid_session().await {
                                warn!("Background subscription token refresh failed: {err}");
                            }
                        }
                    }
                }
            }
            manager.terminate_cli_login().await;
        });
    }

    pub async fn start_login(self: &Arc<Self>, req: LoginRequest) -> Result<LoginResponse, AuthError> {
        let use_cli = match req.flow {
            LoginFlowPreference::OAuthPkce => false,
            LoginFlowPreference::AgyCli => true,
            LoginFlowPreference::Auto => !self.config.oauth.is_pkce_configured(),
        };

        if use_cli {
            if self.config.is_native_agy() {
                return self.start_native_acp_login().await;
            }
            return self.start_cli_browser_handshake().await;
        }

        if !self.config.oauth.is_pkce_configured() {
            return Err(AuthError::OAuthNotConfigured);
        }

        let redirect_uri = self.resolve_redirect_uri(req.redirect_mode, req.redirect_uri)?;
        let code_verifier = random_base64url(48);
        let code_challenge = compute_s256_challenge(&code_verifier);
        let state = random_base64url(32);
        let nonce = random_base64url(24);
        let now = unix_now_secs();

        let auth_endpoint = self
            .config
            .oauth
            .auth_endpoint
            .as_deref()
            .ok_or(AuthError::OAuthNotConfigured)?;
        let client_id = self
            .config
            .oauth
            .client_id
            .as_deref()
            .ok_or(AuthError::OAuthNotConfigured)?;

        let mut url = Url::parse(auth_endpoint)
            .map_err(|e| AuthError::Internal(format!("Invalid auth_endpoint: {e}")))?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("response_type", "code");
            pairs.append_pair("client_id", client_id);
            pairs.append_pair("redirect_uri", &redirect_uri);
            pairs.append_pair("scope", &self.config.oauth.scopes);
            pairs.append_pair("state", &state);
            pairs.append_pair("nonce", &nonce);
            pairs.append_pair("code_challenge", &code_challenge);
            pairs.append_pair("code_challenge_method", "S256");
            pairs.append_pair("access_type", "offline");
            pairs.append_pair("prompt", "consent");
            if let Some(hint) = req.login_hint.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                pairs.append_pair("login_hint", hint);
            }
            for (k, v) in &self.config.oauth.extra_params {
                pairs.append_pair(k, v);
            }
        }

        let mut pending = self.pending.lock().await;
        pending.retain(|_, session| session.expires_at_epoch > now);
        while pending.len() >= MAX_PENDING_SESSIONS {
            if let Some(oldest_key) = pending
                .iter()
                .min_by_key(|(_, session)| session.created_at_epoch)
                .map(|(k, _)| k.clone())
            {
                pending.remove(&oldest_key);
            } else {
                break;
            }
        }
        pending.insert(
            state.clone(),
            PendingAuthSession {
                code_verifier,
                redirect_uri: redirect_uri.clone(),
                created_at_epoch: now,
                expires_at_epoch: now + PKCE_SESSION_TTL_SECS,
            },
        );

        info!(redirect_uri = %redirect_uri, "Created PKCE OAuth authorization session");

        Ok(LoginResponse {
            auth_url: url.into(),
            state: Some(state),
            redirect_uri: Some(redirect_uri),
            expires_in_secs: PKCE_SESSION_TTL_SECS,
            flow: "oauth_pkce".to_string(),
        })
    }

    pub async fn complete_callback_url(&self, callback_url: &str) -> Result<AuthStatus, AuthError> {
        let parsed = Url::parse(callback_url.trim())
            .map_err(|e| AuthError::InvalidRedirectUri(format!("Malformed callback URL: {e}")))?;

        let mut params = CallbackParams::default();
        for (key, value) in parsed.query_pairs() {
            match key.as_ref() {
                "code" => params.code = Some(value.into_owned()),
                "state" => params.state = Some(value.into_owned()),
                "error" => params.error = Some(value.into_owned()),
                "error_description" => params.error_description = Some(value.into_owned()),
                _ => {}
            }
        }

        self.complete_callback(params).await
    }

    pub async fn complete_callback(&self, params: CallbackParams) -> Result<AuthStatus, AuthError> {
        let now = unix_now_secs();
        let state_key = params
            .state
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or(AuthError::InvalidState)?;

        let session = {
            let mut pending = self.pending.lock().await;
            pending.retain(|_, s| s.expires_at_epoch > now);
            pending.remove(state_key)
        }
        .ok_or(AuthError::InvalidState)?;

        if let Some(error) = params.error.filter(|s| !s.trim().is_empty()) {
            let description = params
                .error_description
                .unwrap_or_else(|| "User cancelled or access was denied".to_string());
            let mut guard = self.state.write().await;
            guard.last_error = Some(format!("{error}: {description}"));
            return Err(AuthError::ProviderDenied { error, description });
        }

        let code = params
            .code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or(AuthError::MissingCode)?;

        let token_endpoint = self
            .config
            .oauth
            .token_endpoint
            .as_deref()
            .ok_or(AuthError::OAuthNotConfigured)?;
        let client_id = self
            .config
            .oauth
            .client_id
            .as_deref()
            .ok_or(AuthError::OAuthNotConfigured)?;

        let form = [
            ("grant_type", "authorization_code"),
            ("client_id", client_id),
            ("code", code),
            ("redirect_uri", session.redirect_uri.as_str()),
            ("code_verifier", session.code_verifier.as_str()),
        ];

        let token_resp = self.exchange_token_form(token_endpoint, &form).await?;
        let creds = self
            .build_credentials_from_token(token_resp, None)
            .await?;
        creds.validate()?;

        let mtime = persist_credentials_to_disk(&self.config.agy_credentials_path, &creds)?;
        {
            let mut guard = self.state.write().await;
            guard.credentials = Some(creds);
            guard.credentials_mtime = mtime;
            guard.requires_reauth = false;
            guard.last_error = None;
        }

        info!("Subscription OAuth login completed and persisted (mode 0600)");
        Ok(self.status(false).await)
    }

    pub async fn ensure_valid_session(&self) -> Result<StoredCredentials, AuthError> {
        self.sync_from_disk_if_changed().await;

        let now = unix_now_secs();
        {
            let guard = self.state.read().await;
            if let Some(creds) = &guard.credentials {
                creds.validate()?;
                if !creds.is_expired_at(now, REFRESH_LEEWAY_SECS) {
                    return Ok(creds.clone());
                }
            } else if guard.requires_reauth {
                return Err(AuthError::RefreshRejected(
                    guard
                        .last_error
                        .clone()
                        .unwrap_or_else(|| "please sign in again".to_string()),
                ));
            } else {
                return Err(AuthError::NotAuthenticated);
            }
        }

        // Single-flight refresh lock prevents concurrent rotation races.
        let _refresh_guard = self.refresh_lock.lock().await;
        self.sync_from_disk_if_changed().await;

        let current = {
            let guard = self.state.read().await;
            match &guard.credentials {
                Some(creds) => creds.clone(),
                None => return Err(AuthError::NotAuthenticated),
            }
        };

        let now = unix_now_secs();
        if !current.is_expired_at(now, REFRESH_LEEWAY_SECS) {
            return Ok(current);
        }

        let Some(refresh_token) = current.refresh_token.clone().filter(|t| !t.trim().is_empty()) else {
            if !current.is_expired_at(now, 0) {
                return Ok(current);
            }
            self.mark_reauth_required("Access token expired with no refresh token")
                .await;
            return Err(AuthError::RefreshRejected(
                "access token expired with no refresh token".to_string(),
            ));
        };

        if !self.config.oauth.is_pkce_configured() {
            if let Ok(mut cmd) = self.config.build_agy_command() {
                cmd.args(["auth", "refresh", "--json"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .kill_on_drop(true);
                if matches!(
                    time::timeout(Duration::from_secs(HTTP_TIMEOUT_SECS), cmd.status()).await,
                    Ok(Ok(st)) if st.success()
                ) {
                    self.sync_from_disk_if_changed().await;
                    let refreshed = self.state.read().await.credentials.clone();
                    if let Some(c) = refreshed {
                        if !c.is_expired_at(unix_now_secs(), 0) {
                            return Ok(c);
                        }
                    }
                }
            }
            if !current.is_expired_at(unix_now_secs(), 0) {
                return Ok(current);
            }
            self.mark_reauth_required("Session expired; run subscription sign-in again")
                .await;
            return Err(AuthError::RefreshRejected(
                "subscription session expired; please sign in again".to_string(),
            ));
        }

        let token_endpoint = self.config.oauth.token_endpoint.as_deref().unwrap();
        let client_id = self.config.oauth.client_id.as_deref().unwrap();
        let form = [
            ("grant_type", "refresh_token"),
            ("client_id", client_id),
            ("refresh_token", refresh_token.as_str()),
        ];

        match self.exchange_token_form(token_endpoint, &form).await {
            Ok(token_resp) => {
                let updated = self
                    .build_credentials_from_token(token_resp, Some(&current))
                    .await?;
                updated.validate()?;
                let mtime =
                    persist_credentials_to_disk(&self.config.agy_credentials_path, &updated)?;
                {
                    let mut guard = self.state.write().await;
                    guard.credentials = Some(updated.clone());
                    guard.credentials_mtime = mtime;
                    guard.requires_reauth = false;
                    guard.last_error = None;
                }
                debug!("Refreshed subscription OAuth access token");
                Ok(updated)
            }
            Err(AuthError::RefreshRejected(reason)) => {
                self.mark_reauth_required(&reason).await;
                Err(AuthError::RefreshRejected(reason))
            }
            Err(err) => {
                if !current.is_expired_at(unix_now_secs(), 0) {
                    warn!("Transient refresh failure while access token still active: {err}");
                    let mut guard = self.state.write().await;
                    guard.last_error = Some(err.to_string());
                    Ok(current)
                } else {
                    let mut guard = self.state.write().await;
                    guard.last_error = Some(err.to_string());
                    Err(err)
                }
            }
        }
    }

    pub async fn force_refresh(&self) -> Result<AuthStatus, AuthError> {
        if self.config.is_native_agy() {
            self.sync_native_agy_status().await;
            return Ok(self.status(false).await);
        }

        let _refresh_guard = self.refresh_lock.lock().await;
        self.sync_from_disk_if_changed().await;

        let current = {
            let guard = self.state.read().await;
            guard.credentials.clone().ok_or(AuthError::NotAuthenticated)?
        };

        if let Some(refresh_token) = current.refresh_token.as_deref().filter(|s| !s.is_empty()) {
            if self.config.oauth.is_pkce_configured() {
                let token_endpoint = self.config.oauth.token_endpoint.as_deref().unwrap();
                let client_id = self.config.oauth.client_id.as_deref().unwrap();
                let form = [
                    ("grant_type", "refresh_token"),
                    ("client_id", client_id),
                    ("refresh_token", refresh_token),
                ];
                match self.exchange_token_form(token_endpoint, &form).await {
                    Ok(token_resp) => {
                        let updated = self
                            .build_credentials_from_token(token_resp, Some(&current))
                            .await?;
                        let mtime = persist_credentials_to_disk(
                            &self.config.agy_credentials_path,
                            &updated,
                        )?;
                        let mut guard = self.state.write().await;
                        guard.credentials = Some(updated);
                        guard.credentials_mtime = mtime;
                        guard.requires_reauth = false;
                        guard.last_error = None;
                        return Ok(self.snapshot_status(&guard));
                    }
                    Err(AuthError::RefreshRejected(reason)) => {
                        self.mark_reauth_required(&reason).await;
                        return Err(AuthError::RefreshRejected(reason));
                    }
                    Err(err) => return Err(err),
                }
            }
        }

        if let Some(userinfo_url) = self.config.oauth.userinfo_endpoint.as_deref() {
            let claims = self
                .fetch_userinfo(userinfo_url, &current.access_token)
                .await?;
            let mut updated = current;
            merge_claims(&mut updated, claims)?;
            updated.updated_at_epoch = unix_now_secs();
            let mtime = persist_credentials_to_disk(&self.config.agy_credentials_path, &updated)?;
            let mut guard = self.state.write().await;
            guard.credentials = Some(updated);
            guard.credentials_mtime = mtime;
            guard.last_error = None;
            return Ok(self.snapshot_status(&guard));
        }

        Ok(self.status(true).await)
    }

    pub async fn status(&self, query_cli: bool) -> AuthStatus {
        self.sync_from_disk_if_changed().await;

        if query_cli {
            self.try_overlay_cli_status().await;
        }

        let guard = self.state.read().await;
        self.snapshot_status(&guard)
    }

    pub async fn import_credentials_json(&self, raw_json: &str) -> Result<AuthStatus, AuthError> {
        let incoming: StoredCredentials = parse_flexible_credentials(raw_json)?;
        incoming.validate()?;
        if self.config.is_native_agy() && !incoming.is_native_agy_session() {
            return Err(AuthError::InvalidCredentials(
                "legacy session superseded by native Antigravity Google OAuth".to_string(),
            ));
        }

        let _refresh_guard = self.refresh_lock.lock().await;
        self.sync_from_disk_if_changed().await;

        let mut guard = self.state.write().await;
        let should_replace = match &guard.credentials {
            None => true,
            Some(existing) => {
                incoming.updated_at_epoch >= existing.updated_at_epoch
                    && incoming.expires_at_epoch >= existing.expires_at_epoch
            }
        };

        if should_replace {
            let mtime = persist_credentials_to_disk(&self.config.agy_credentials_path, &incoming)?;
            guard.credentials = Some(incoming);
            guard.credentials_mtime = mtime;
            guard.requires_reauth = false;
            guard.last_error = None;
        }

        Ok(self.snapshot_status(&guard))
    }

    pub async fn export_credentials_json(&self) -> Result<Option<String>, AuthError> {
        self.sync_from_disk_if_changed().await;
        let guard = self.state.read().await;
        match &guard.credentials {
            Some(creds) => serde_json::to_string(creds)
                .map(Some)
                .map_err(|e| AuthError::Internal(format!("Failed to serialize credentials: {e}"))),
            None => Ok(None),
        }
    }

    pub async fn logout(&self) -> Result<AuthStatus, AuthError> {
        self.terminate_cli_login().await;
        self.pending.lock().await.clear();

        let previous = {
            let mut guard = self.state.write().await;
            guard.requires_reauth = false;
            guard.last_error = None;
            guard.credentials_mtime = None;
            guard.credentials.take()
        };

        if let Some(creds) = previous {
            if let (Some(revoke_url), Some(client_id)) = (
                self.config.oauth.revoke_endpoint.as_deref(),
                self.config.oauth.client_id.as_deref(),
            ) {
                let token = creds
                    .refresh_token
                    .as_deref()
                    .unwrap_or(creds.access_token.as_str());
                let _ = self
                    .http
                    .post(revoke_url)
                    .timeout(Duration::from_secs(REVOKE_TIMEOUT_SECS))
                    .form(&[("token", token), ("client_id", client_id)])
                    .send()
                    .await;
            }
        }

        if self.config.is_native_agy() {
            self.logout_native_agy().await;
        }
        *self.usage_cache.lock().await = None;
        let _ = shred_and_remove_file(&self.config.agy_config_dir.join("usage-cache.json"));
        *self.avatar_cache.write().await = None;
        clear_cached_avatar_files(&self.config.agy_config_dir);

        shred_and_remove_file(&self.config.agy_credentials_path)
            .map_err(|e| AuthError::Internal(format!("Failed to erase credentials file: {e}")))?;
        let _ = shred_and_remove_file(&self.config.home_dir.join(".gemini/oauth_creds.json"));
        let _ = shred_and_remove_file(&self.config.home_dir.join(".gemini/google_accounts.json"));
        let next_gen = self.logout_tx.borrow().wrapping_add(1);
        let _ = self.logout_tx.send(next_gen);

        info!("Cleared subscription session and removed credentials file");
        let guard = self.state.read().await;
        Ok(self.snapshot_status(&guard))
    }

    async fn sync_from_disk_if_changed(&self) {
        if let Ok(mut slot) = self.cli_login_child.try_lock() {
            if let Some(child) = slot.as_mut() {
                if matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
                    *slot = None;
                }
            }
        }

        let disk_mtime = fs::metadata(&self.config.agy_credentials_path)
            .and_then(|m| m.modified())
            .ok();

        {
            let guard = self.state.read().await;
            if guard.credentials_mtime == disk_mtime {
                return;
            }
        }

        let (creds, mtime, err_msg) = load_credentials_from_disk(&self.config.agy_credentials_path);
        let mut guard = self.state.write().await;
        guard.credentials_mtime = mtime;
        match creds {
            Some(loaded) => {
                if self.config.is_native_agy() && !loaded.is_native_agy_session() {
                    guard.credentials = None;
                    guard.last_error = None;
                } else {
                    guard.credentials = Some(loaded);
                    guard.requires_reauth = false;
                    guard.last_error = None;
                }
            }
            None => {
                guard.credentials = None;
                guard.last_error = err_msg;
            }
        }
    }

    async fn mark_reauth_required(&self, reason: &str) {
        let mut guard = self.state.write().await;
        guard.credentials = None;
        guard.credentials_mtime = None;
        guard.requires_reauth = true;
        guard.last_error = Some(reason.to_string());
        let _ = shred_and_remove_file(&self.config.agy_credentials_path);
    }

    fn resolve_redirect_uri(
        &self,
        mode: RedirectMode,
        requested: Option<String>,
    ) -> Result<String, AuthError> {
        let deep_link = self.config.oauth.redirect_uri.trim().to_string();
        let loopback = self.config.loopback_callback_uri().ok();

        if let Some(raw) = requested.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let matches_deep_link = raw == deep_link || raw == DEFAULT_DEEP_LINK_REDIRECT;
            let matches_loopback = loopback.as_deref() == Some(raw);
            if matches_deep_link || matches_loopback {
                return Ok(raw.to_string());
            }
            return Err(AuthError::InvalidRedirectUri(
                "redirect_uri must match the registered deep link or active local loopback callback"
                    .to_string(),
            ));
        }

        match mode {
            RedirectMode::DeepLink => Ok(deep_link),
            RedirectMode::Loopback => loopback.ok_or_else(|| {
                AuthError::InvalidRedirectUri("loopback server port is not bound".to_string())
            }),
        }
    }

    async fn exchange_token_form(
        &self,
        token_endpoint: &str,
        form: &[(&str, &str)],
    ) -> Result<OAuthTokenResponse, AuthError> {
        let response = self
            .http
            .post(token_endpoint)
            .header(header::ACCEPT, "application/json")
            .form(form)
            .send()
            .await
            .map_err(|e| AuthError::TokenExchangeFailed(format!("network error: {e}")))?;

        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| AuthError::TokenExchangeFailed(format!("unreadable body: {e}")))?;

        if !status.is_success() {
            if let Ok(err_body) = serde_json::from_str::<OAuthErrorBody>(&body) {
                let code = err_body.error.as_deref().unwrap_or("oauth_error");
                let desc = err_body
                    .error_description
                    .as_deref()
                    .unwrap_or("token request rejected");
                if matches!(code, "invalid_grant" | "invalid_token" | "unauthorized_client") {
                    return Err(AuthError::RefreshRejected(format!("{code}: {desc}")));
                }
                return Err(AuthError::TokenExchangeFailed(format!(
                    "HTTP {status} ({code}): {desc}"
                )));
            }
            return Err(AuthError::TokenExchangeFailed(format!(
                "HTTP {status} from token endpoint"
            )));
        }

        serde_json::from_str::<OAuthTokenResponse>(&body)
            .map_err(|e| AuthError::TokenExchangeFailed(format!("invalid JSON payload: {e}")))
    }

    async fn build_credentials_from_token(
        &self,
        token_resp: OAuthTokenResponse,
        previous: Option<&StoredCredentials>,
    ) -> Result<StoredCredentials, AuthError> {
        let now = unix_now_secs();
        let ttl = token_resp.expires_in.unwrap_or(DEFAULT_TOKEN_TTL_SECS);
        let id_token = token_resp
            .id_token
            .or_else(|| previous.and_then(|p| p.id_token.clone()));

        let mut creds = StoredCredentials {
            auth_type: "subscription_oauth".to_string(),
            access_token: token_resp.access_token,
            refresh_token: token_resp
                .refresh_token
                .filter(|s| !s.trim().is_empty())
                .or_else(|| previous.and_then(|p| p.refresh_token.clone())),
            token_type: token_resp.token_type.unwrap_or_else(default_token_type),
            scope: token_resp
                .scope
                .or_else(|| previous.and_then(|p| p.scope.clone())),
            id_token: id_token.clone(),
            issued_at_epoch: now,
            expires_at_epoch: now.saturating_add(ttl),
            updated_at_epoch: now,
            subject: previous.and_then(|p| p.subject.clone()),
            email: token_resp
                .email
                .or_else(|| previous.and_then(|p| p.email.clone())),
            display_name: previous.and_then(|p| p.display_name.clone()),
            avatar_url: previous.and_then(|p| p.avatar_url.clone()),
            subscription_tier: token_resp
                .subscription_tier
                .or_else(|| previous.and_then(|p| p.subscription_tier.clone())),
            quota_status: previous
                .map(|p| p.quota_status.clone())
                .unwrap_or_default(),
        };

        if let Some(jwt) = id_token.as_deref() {
            if let Some(claims) = parse_jwt_claims(jwt) {
                merge_claims(&mut creds, claims)?;
            }
        }

        if let Some(userinfo_url) = self.config.oauth.userinfo_endpoint.as_deref() {
            match self.fetch_userinfo(userinfo_url, &creds.access_token).await {
                Ok(claims) => merge_claims(&mut creds, claims)?,
                Err(err) => {
                    warn!("Unable to enrich subscription profile from userinfo endpoint: {err}");
                }
            }
        }

        if creds.quota_status.status == "unknown" && creds.subscription_tier.is_some() {
            creds.quota_status = QuotaStatus {
                status: "active".to_string(),
                summary: format!(
                    "Routed via {} subscription",
                    creds.subscription_tier.as_deref().unwrap_or("active")
                ),
                ..QuotaStatus::default()
            };
        }

        Ok(creds)
    }

    async fn fetch_userinfo(
        &self,
        userinfo_url: &str,
        access_token: &str,
    ) -> Result<AccountClaims, AuthError> {
        let resp = self
            .http
            .get(userinfo_url)
            .bearer_auth(access_token)
            .header(header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| AuthError::TokenExchangeFailed(format!("userinfo request failed: {e}")))?;

        if !resp.status().is_success() {
            return Err(AuthError::TokenExchangeFailed(format!(
                "userinfo endpoint returned HTTP {}",
                resp.status()
            )));
        }

        let payload: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| AuthError::TokenExchangeFailed(format!("invalid userinfo JSON: {e}")))?;

        Ok(extract_claims_from_value(&payload))
    }

    async fn start_cli_browser_handshake(&self) -> Result<LoginResponse, AuthError> {
        self.terminate_cli_login().await;

        let mut cmd = self
            .config
            .build_agy_command()
            .map_err(|e| AuthError::CliHandshakeFailed(e.to_string()))?;
        cmd.args(["auth", "login", "--no-browser"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .map_err(|e| AuthError::CliHandshakeFailed(format!("failed to spawn agy: {e}")))?;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(32);

        if let Some(out) = stdout {
            let tx_out = tx.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(out).lines();
                let mut channel_open = true;
                while let Ok(Some(line)) = lines.next_line().await {
                    if channel_open && tx_out.send(line).await.is_err() {
                        channel_open = false;
                    }
                }
            });
        }
        if let Some(err) = stderr {
            let tx_err = tx.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(err).lines();
                let mut channel_open = true;
                while let Ok(Some(line)) = lines.next_line().await {
                    if channel_open && tx_err.send(line).await.is_err() {
                        channel_open = false;
                    }
                }
            });
        }
        drop(tx);

        let mut captured_lines = Vec::new();
        let found_url = time::timeout(Duration::from_secs(CLI_HANDSHAKE_URL_TIMEOUT_SECS), async {
            while let Some(line) = rx.recv().await {
                if let Some(url) = extract_https_url(&line) {
                    return Some(url);
                }
                if captured_lines.len() < 12 {
                    captured_lines.push(line);
                }
            }
            None
        })
        .await
        .ok()
        .flatten();

        let Some(auth_url) = found_url else {
            let _ = child.kill().await;
            let detail = if captured_lines.is_empty() {
                "timed out waiting for authorization URL from `agy auth login --no-browser`"
                    .to_string()
            } else {
                captured_lines.join(" | ")
            };
            return Err(AuthError::CliHandshakeFailed(detail));
        };

        *self.cli_login_child.lock().await = Some(child);
        info!("Captured interactive browser login URL from agy CLI handshake");

        Ok(LoginResponse {
            auth_url,
            state: None,
            redirect_uri: None,
            expires_in_secs: PKCE_SESSION_TTL_SECS,
            flow: "agy_cli".to_string(),
        })
    }

    async fn start_native_acp_login(self: &Arc<Self>) -> Result<LoginResponse, AuthError> {
        match self.start_native_cli_login().await {
            Ok(resp) => return Ok(resp),
            Err(cli_err) => {
                warn!("Fast native `agy login` failed ({cli_err}); falling back to ACP login...");
                match self.start_native_acp_login_once().await {
                    Ok(resp) => return Ok(resp),
                    Err(acp_err) => {
                        return Err(AuthError::CliHandshakeFailed(format!(
                            "{cli_err} | ACP fallback: {acp_err}"
                        )));
                    }
                }
            }
        }
    }

    async fn start_native_cli_login(self: &Arc<Self>) -> Result<LoginResponse, AuthError> {
        self.terminate_cli_login().await;

        let capture_path = self
            .config
            .tmp_dir
            .join(format!("agy-cli-auth-{}.url", generate_hex_token(8)));
        let _ = fs::remove_file(&capture_path);

        let mut cmd = self
            .config
            .build_agy_command()
            .map_err(|e| AuthError::CliHandshakeFailed(e.to_string()))?;
        self.prepare_clean_native_agy_cmd(&mut cmd);
        let browser_shim = self.config.auth_bin_dir.join("xdg-open");
        cmd.arg("login")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("PATH", self.config.auth_bin_path_env())
            .env("DISPLAY", ":0")
            .env("WAYLAND_DISPLAY", "wayland-0")
            .env("XDG_CURRENT_DESKTOP", "GNOME")
            .env("BROWSER", &browser_shim)
            .env("CODEDROID_AUTH_URL_FILE", &capture_path)
            .env("NO_COLOR", "1")
            .env_remove("SSH_CONNECTION")
            .env_remove("SSH_CLIENT")
            .env_remove("SSH_TTY")
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|e| {
            AuthError::CliHandshakeFailed(format!("failed to start native `agy login`: {e}"))
        })?;

        let stdin = child.stdin.take().ok_or_else(|| {
            AuthError::CliHandshakeFailed("native `agy login` stdin unavailable".to_string())
        })?;

        let output_tail: Arc<std::sync::Mutex<Vec<String>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(64);

        if let Some(stdout) = child.stdout.take() {
            let tx_out = tx.clone();
            let tail = Arc::clone(&output_tail);
            tokio::spawn(async move {
                let mut lines = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        if let Ok(mut buf) = tail.lock() {
                            if buf.len() >= 40 {
                                buf.remove(0);
                            }
                            buf.push(trimmed.to_string());
                        }
                        let _ = tx_out.send(line).await;
                    }
                }
            });
        }
        if let Some(stderr) = child.stderr.take() {
            let tx_err = tx.clone();
            let tail = Arc::clone(&output_tail);
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        if let Ok(mut buf) = tail.lock() {
                            if buf.len() >= 40 {
                                buf.remove(0);
                            }
                            buf.push(trimmed.to_string());
                        }
                        let _ = tx_err.send(line).await;
                    }
                }
            });
        }
        drop(tx);

        let deadline =
            tokio::time::Instant::now() + Duration::from_secs(NATIVE_CLI_LOGIN_URL_TIMEOUT_SECS);
        let captured_url: String;
        let mut poll = time::interval(Duration::from_millis(50));

        loop {
            tokio::select! {
                _ = time::sleep_until(deadline) => {
                    let _ = fs::remove_file(&capture_path);
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    return Err(AuthError::CliHandshakeFailed(format_acp_failure_detail(
                        &format!("timed out after {NATIVE_CLI_LOGIN_URL_TIMEOUT_SECS}s waiting for Google sign-in URL from native `agy login`"),
                        None,
                        &output_tail,
                    )));
                }
                _ = poll.tick() => {
                    if let Ok(raw) = fs::read_to_string(&capture_path) {
                        let candidate = raw.trim().to_string();
                        if candidate.starts_with("https://") {
                            let _ = fs::remove_file(&capture_path);
                            captured_url = candidate;
                            break;
                        }
                    }
                }
                maybe_line = rx.recv() => {
                    match maybe_line {
                        Some(line) => {
                            if let Some(url) = extract_google_oauth_url(&line) {
                                let _ = fs::remove_file(&capture_path);
                                captured_url = url;
                                break;
                            }
                        }
                        None => {
                            let _ = fs::remove_file(&capture_path);
                            let status = wait_child_exit_briefly(&mut child).await;
                            let joined_lower = output_tail
                                .lock()
                                .map(|b| b.join("\n").to_ascii_lowercase())
                                .unwrap_or_default();
                            if status.as_ref().is_some_and(|s| s.success())
                                && (joined_lower.contains("already authenticated")
                                    || joined_lower.contains("signed in")
                                    || joined_lower.contains("logged in"))
                            {
                                self.finalize_native_login(&serde_json::Value::Null).await;
                                return Ok(LoginResponse {
                                    auth_url: String::new(),
                                    state: None,
                                    redirect_uri: None,
                                    expires_in_secs: 0,
                                    flow: "agy_native_already_authenticated".to_string(),
                                });
                            }
                            return Err(AuthError::CliHandshakeFailed(format_acp_failure_detail(
                                "native `agy login` exited before returning Google sign-in URL",
                                status,
                                &output_tail,
                            )));
                        }
                    }
                }
            }
        }

        if !url_uses_loopback_redirect(&captured_url) {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(AuthError::CliHandshakeFailed(
                "native `agy login` returned non-loopback redirect URL".to_string(),
            ));
        }

        let manager = Arc::clone(self);
        let tail_bg = Arc::clone(&output_tail);
        let task = tokio::spawn(async move {
            let _keep_stdin = stdin;
            let mut drain = tokio::spawn(async move {
                while let Some(line) = rx.recv().await {
                    debug!(target: "agy_cli_login", "{line}");
                }
            });
            let outcome =
                time::timeout(Duration::from_secs(PKCE_SESSION_TTL_SECS), child.wait()).await;

            match outcome {
                Ok(Ok(status)) if status.success() => {
                    drain.abort();
                    manager.finalize_native_login(&serde_json::Value::Null).await;
                    info!("Native Antigravity Google OAuth login completed via `agy login`");
                }
                Ok(Ok(status)) => {
                    let _ = time::timeout(Duration::from_secs(1), &mut drain).await;
                    let detail = format_acp_failure_detail(
                        "Google sign-in did not complete",
                        Some(status),
                        &tail_bg,
                    );
                    warn!("Native `agy login` exited with failure: {detail}");
                    let mut guard = manager.state.write().await;
                    guard.last_error = Some(detail);
                }
                Ok(Err(err)) => {
                    drain.abort();
                    warn!("Native `agy login` wait error: {err}");
                }
                Err(_) => {
                    drain.abort();
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    warn!("Native `agy login` timed out after {PKCE_SESSION_TTL_SECS}s");
                    let mut guard = manager.state.write().await;
                    guard.last_error =
                        Some("Google sign-in timed out. Please try again.".to_string());
                }
            }
        });

        *self.native_login_task.lock().await = Some(task);
        info!("Started native Antigravity Google OAuth session via `agy login`");

        Ok(LoginResponse {
            auth_url: captured_url,
            state: None,
            redirect_uri: None,
            expires_in_secs: PKCE_SESSION_TTL_SECS,
            flow: "agy_native_login".to_string(),
        })
    }

    async fn start_native_acp_login_once(self: &Arc<Self>) -> Result<LoginResponse, AuthError> {
        self.terminate_cli_login().await;

        let capture_path = self
            .config
            .tmp_dir
            .join(format!("agy-auth-{}.url", generate_hex_token(8)));
        let _ = fs::remove_file(&capture_path);

        let mut cmd = self
            .config
            .build_agy_command()
            .map_err(|e| AuthError::CliHandshakeFailed(e.to_string()))?;
        self.prepare_clean_native_agy_cmd(&mut cmd);
        let browser_shim = self.config.auth_bin_dir.join("xdg-open");
        cmd.args(["acp", "--disable-telemetry"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("PATH", self.config.auth_bin_path_env())
            .env("DISPLAY", ":0")
            .env("WAYLAND_DISPLAY", "wayland-0")
            .env("XDG_CURRENT_DESKTOP", "GNOME")
            .env("BROWSER", &browser_shim)
            .env("CODEDROID_AUTH_URL_FILE", &capture_path)
            .env_remove("SSH_CONNECTION")
            .env_remove("SSH_CLIENT")
            .env_remove("SSH_TTY")
            .kill_on_drop(true);

        let mut child = cmd.spawn().map_err(|e| {
            AuthError::CliHandshakeFailed(format!("failed to start native agy ACP server: {e}"))
        })?;

        let mut stdin = child.stdin.take().ok_or_else(|| {
            AuthError::CliHandshakeFailed("native agy ACP stdin unavailable".to_string())
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            AuthError::CliHandshakeFailed("native agy ACP stdout unavailable".to_string())
        })?;

        let stderr_tail: Arc<std::sync::Mutex<Vec<String>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let (stderr_url_tx, mut stderr_url_rx) = tokio::sync::mpsc::channel::<String>(4);
        if let Some(stderr) = child.stderr.take() {
            let tail = Arc::clone(&stderr_tail);
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                let mut sent_url = false;
                while let Ok(Some(line)) = lines.next_line().await {
                    debug!(target: "agy_acp_auth", "{line}");
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        if let Ok(mut buf) = tail.lock() {
                            if buf.len() >= 40 {
                                buf.remove(0);
                            }
                            buf.push(trimmed.to_string());
                        }
                        if !sent_url {
                            if let Some(url) = extract_google_oauth_url(trimmed) {
                                if stderr_url_tx.try_send(url).is_ok() {
                                    sent_url = true;
                                }
                            }
                        }
                    }
                }
            });
        }

        let mut stdout_lines = BufReader::new(stdout).lines();

        let init_req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": 1,
                "clientCapabilities": {},
                "clientInfo": { "name": "singularity", "version": env!("CARGO_PKG_VERSION") }
            }
        });
        let init_line = format!("{init_req}\n");
        if let Err(err) = stdin.write_all(init_line.as_bytes()).await {
            let status = wait_child_exit_briefly(&mut child).await;
            return Err(AuthError::CliHandshakeFailed(format_acp_failure_detail(
                &format!("failed writing ACP initialize: {err}"),
                status,
                &stderr_tail,
            )));
        }
        let _ = stdin.flush().await;

        enum InitOutcome {
            Ok(String),
            RpcError(String),
            StdoutClosed,
        }

        let init_result = time::timeout(Duration::from_secs(ACP_INIT_TIMEOUT_SECS), async {
            while let Ok(Some(line)) = stdout_lines.next_line().await {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) {
                    if val.get("id").and_then(|v| v.as_i64()) == Some(1) {
                        if let Some(err_obj) = val.get("error") {
                            let msg = err_obj
                                .get("message")
                                .and_then(|v| v.as_str())
                                .unwrap_or("ACP initialize returned an error")
                                .to_string();
                            return InitOutcome::RpcError(msg);
                        }
                        let method_id = resolve_acp_oauth_method_id(&val);
                        return InitOutcome::Ok(method_id);
                    }
                }
            }
            InitOutcome::StdoutClosed
        })
        .await;

        let auth_method_id = match init_result {
            Ok(InitOutcome::Ok(method_id)) => method_id,
            Ok(InitOutcome::RpcError(msg)) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err(AuthError::CliHandshakeFailed(format_acp_failure_detail(
                    &format!("native agy ACP initialize error: {msg}"),
                    None,
                    &stderr_tail,
                )));
            }
            Ok(InitOutcome::StdoutClosed) => {
                let status = wait_child_exit_briefly(&mut child).await;
                return Err(AuthError::CliHandshakeFailed(format_acp_failure_detail(
                    "native agy ACP server failed to initialize",
                    status,
                    &stderr_tail,
                )));
            }
            Err(_) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err(AuthError::CliHandshakeFailed(format_acp_failure_detail(
                    &format!(
                        "native agy ACP server timed out after {ACP_INIT_TIMEOUT_SECS}s during initialize"
                    ),
                    None,
                    &stderr_tail,
                )));
            }
        };

        let auth_req = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "authenticate",
            "params": { "methodId": auth_method_id }
        });
        let auth_line = format!("{auth_req}\n");
        if let Err(err) = stdin.write_all(auth_line.as_bytes()).await {
            let status = wait_child_exit_briefly(&mut child).await;
            return Err(AuthError::CliHandshakeFailed(format_acp_failure_detail(
                &format!("failed sending ACP authenticate request: {err}"),
                status,
                &stderr_tail,
            )));
        }
        let _ = stdin.flush().await;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(CLI_HANDSHAKE_URL_TIMEOUT_SECS);
        let captured_url: String;
        let mut poll = time::interval(Duration::from_millis(50));

        loop {
            tokio::select! {
                _ = time::sleep_until(deadline) => {
                    let _ = fs::remove_file(&capture_path);
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    return Err(AuthError::CliHandshakeFailed(format_acp_failure_detail(
                        &format!("timed out after {CLI_HANDSHAKE_URL_TIMEOUT_SECS}s waiting for Google sign-in URL from native agy"),
                        None,
                        &stderr_tail,
                    )));
                }
                _ = poll.tick() => {
                    if let Ok(raw) = fs::read_to_string(&capture_path) {
                        let candidate = raw.trim().to_string();
                        if candidate.starts_with("https://") {
                            let _ = fs::remove_file(&capture_path);
                            captured_url = candidate;
                            break;
                        }
                    }
                }
                maybe_url = stderr_url_rx.recv() => {
                    if let Some(url) = maybe_url {
                        let _ = fs::remove_file(&capture_path);
                        captured_url = url;
                        break;
                    }
                }
                next_line = stdout_lines.next_line() => {
                    match next_line {
                        Ok(Some(line)) => {
                            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) {
                                if val.get("id").and_then(|v| v.as_i64()) == Some(2) {
                                    let _ = fs::remove_file(&capture_path);
                                    drop(stdin);
                                    let _ = time::timeout(Duration::from_secs(2), child.wait()).await;
                                    if let Some(err_obj) = val.get("error") {
                                        let msg = err_obj
                                            .get("message")
                                            .and_then(|v| v.as_str())
                                            .unwrap_or("Native Google OAuth failed")
                                            .to_string();
                                        return Err(AuthError::CliHandshakeFailed(format_acp_failure_detail(
                                            &msg,
                                            None,
                                            &stderr_tail,
                                        )));
                                    }
                                    let result_val = val.get("result").cloned().unwrap_or(serde_json::Value::Null);
                                    self.finalize_native_login(&result_val).await;
                                    return Ok(LoginResponse {
                                        auth_url: String::new(),
                                        state: None,
                                        redirect_uri: None,
                                        expires_in_secs: 0,
                                        flow: "agy_native_already_authenticated".to_string(),
                                    });
                                }
                            }
                            if let Some(url) = extract_google_oauth_url(&line) {
                                let _ = fs::remove_file(&capture_path);
                                captured_url = url;
                                break;
                            }
                        }
                        Ok(None) | Err(_) => {
                            let _ = fs::remove_file(&capture_path);
                            let status = wait_child_exit_briefly(&mut child).await;
                            return Err(AuthError::CliHandshakeFailed(format_acp_failure_detail(
                                "native agy ACP process exited before starting Google OAuth",
                                status,
                                &stderr_tail,
                            )));
                        }
                    }
                }
            }
        }

        let auth_url = captured_url;

        let manager = Arc::clone(self);
        let task = tokio::spawn(async move {
            // Keep stdin open while waiting for the browser OAuth callback to reach agy's localhost listener.
            let _keep_stdin = stdin;
            let outcome = time::timeout(Duration::from_secs(PKCE_SESSION_TTL_SECS), async {
                while let Ok(Some(line)) = stdout_lines.next_line().await {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) {
                        if val.get("id").and_then(|v| v.as_i64()) == Some(2) {
                            return Some(val);
                        }
                    }
                }
                None
            })
            .await;

            drop(_keep_stdin);
            if time::timeout(Duration::from_secs(2), child.wait())
                .await
                .is_err()
            {
                let _ = child.kill().await;
                let _ = child.wait().await;
            }

            match outcome {
                Ok(Some(val)) => {
                    if let Some(err_obj) = val.get("error") {
                        let msg = err_obj
                            .get("message")
                            .and_then(|v| v.as_str())
                            .unwrap_or("Google sign-in was cancelled or failed")
                            .to_string();
                        warn!("Native agy Google OAuth returned error: {msg}");
                        let mut guard = manager.state.write().await;
                        guard.last_error = Some(msg);
                    } else {
                        let result_val = val.get("result").cloned().unwrap_or(serde_json::Value::Null);
                        manager.finalize_native_login(&result_val).await;
                        info!("Native Antigravity Google OAuth login completed directly on device");
                    }
                }
                Ok(None) => {
                    warn!("Native agy ACP auth process exited before returning authenticate result");
                }
                Err(_) => {
                    warn!("Native agy Google OAuth timed out after {PKCE_SESSION_TTL_SECS}s");
                    let mut guard = manager.state.write().await;
                    guard.last_error = Some("Google sign-in timed out. Please try again.".to_string());
                }
            }
        });

        *self.native_login_task.lock().await = Some(task);
        info!("Started native Antigravity Google OAuth session via local loopback callback");

        Ok(LoginResponse {
            auth_url,
            state: None,
            redirect_uri: None,
            expires_in_secs: PKCE_SESSION_TTL_SECS,
            flow: "agy_native_acp".to_string(),
        })
    }

    async fn finalize_native_login(self: &Arc<Self>, result_val: &serde_json::Value) {
        let mut claims = extract_claims_from_value(result_val);
        if claims.subscription_tier.is_none() {
            claims.subscription_tier = extract_acp_meta_tier(result_val);
        }
        let now = unix_now_secs();
        let existing = self.state.read().await.credentials.clone();
        let creds = StoredCredentials {
            auth_type: NATIVE_AGY_AUTH_TYPE.to_string(),
            access_token: String::new(),
            refresh_token: None,
            token_type: default_token_type(),
            scope: None,
            id_token: None,
            issued_at_epoch: existing.as_ref().map(|c| c.issued_at_epoch).unwrap_or(now),
            expires_at_epoch: 0,
            updated_at_epoch: now,
            subject: claims
                .subject
                .or_else(|| existing.as_ref().and_then(|c| c.subject.clone())),
            email: claims
                .email
                .or_else(|| existing.as_ref().and_then(|c| c.email.clone())),
            display_name: claims
                .display_name
                .or_else(|| existing.as_ref().and_then(|c| c.display_name.clone())),
            avatar_url: claims
                .avatar_url
                .or_else(|| existing.as_ref().and_then(|c| c.avatar_url.clone())),
            subscription_tier: claims
                .subscription_tier
                .and_then(|t| normalize_paid_tier_name(&t))
                .or_else(|| existing.as_ref().and_then(|c| c.subscription_tier.clone())),
            quota_status: claims.quota_status.unwrap_or_else(|| QuotaStatus {
                status: "active".to_string(),
                summary: "Google Account synced via Antigravity".to_string(),
                ..QuotaStatus::default()
            }),
        };

        let mtime = persist_credentials_to_disk(&self.config.agy_credentials_path, &creds)
            .ok()
            .flatten();
        {
            let mut guard = self.state.write().await;
            guard.credentials = Some(creds);
            guard.credentials_mtime = mtime;
            guard.requires_reauth = false;
            guard.last_error = None;
        }

        // Enrich profile, live tier, and quota asynchronously so the Android login sheet
        // can dismiss immediately without waiting on a second CLI invocation.
        let bg = Arc::clone(self);
        tokio::spawn(async move {
            bg.sync_native_agy_status().await;
        });
    }

    pub async fn cached_usage_report(&self) -> Option<UsageReport> {
        self.usage_cache
            .lock()
            .await
            .as_ref()
            .map(|(report, _)| report.clone())
    }

    pub async fn fetch_usage_report(&self, force_refresh: bool) -> Result<UsageReport, AuthError> {
        const USAGE_CACHE_TTL_SECS: u64 = 90;
        if !force_refresh {
            let cache = self.usage_cache.lock().await;
            if let Some((report, fetched_at)) = cache.as_ref() {
                if is_usage_cache_fresh(report, *fetched_at, USAGE_CACHE_TTL_SECS) {
                    return Ok(report.clone());
                }
            }
        }

        let _ = self.ensure_valid_session().await?;

        // Single-flight lock prevents concurrent boot/modal calls from spawning
        // multiple 235 MB `libagy.so usage` processes at the same time on Android.
        let _usage_guard = self.usage_fetch_lock.lock().await;
        if !force_refresh {
            let cache = self.usage_cache.lock().await;
            if let Some((report, fetched_at)) = cache.as_ref() {
                if is_usage_cache_fresh(report, *fetched_at, USAGE_CACHE_TTL_SECS) {
                    return Ok(report.clone());
                }
            }
        }

        // Only query Google profile network endpoint when email or avatar is still missing.
        let needs_profile_sync = {
            let guard = self.state.read().await;
            guard.credentials.as_ref().is_some_and(|c| {
                c.email.is_none() || c.avatar_url.is_none()
            })
        };
        if needs_profile_sync {
            self.sync_google_profile().await;
        }

        if !self.config.is_native_agy() {
            let guard = self.state.read().await;
            let creds = guard.credentials.as_ref();
            return Ok(UsageReport {
                account: creds.and_then(|c| c.email.clone()),
                plan: creds.and_then(|c| c.subscription_tier.clone()),
                credits: None,
                groups: Vec::new(),
                raw_text: creds.map(|c| c.quota_status.summary.clone()),
                fetched_at_epoch: unix_now_secs(),
            });
        }

        let json_out = self.run_native_usage_cmd(&["usage", "--json"]).await?;
        let mut report = parse_usage_report(&json_out);

        // Only run a second plain-text `agy usage` if structured JSON produced zero quota groups.
        // Running a single `agy usage --json` cuts mobile fetch latency in half.
        if report.groups.is_empty() {
            if let Ok(text_out) = self.run_native_usage_cmd(&["usage"]).await {
                let text_report = parse_usage_report(&text_out);
                merge_usage_reports(&mut report, text_report);
            }
        }

        self.apply_usage_report_to_session(&report).await;
        {
            let guard = self.state.read().await;
            if let Some(creds) = guard.credentials.as_ref() {
                if report.account.is_none() {
                    report.account = creds.email.clone();
                }
                if report.plan.is_none() {
                    report.plan = creds.subscription_tier.clone();
                }
            }
        }
        save_cached_usage_to_disk(&self.config.agy_config_dir, &report);
        *self.usage_cache.lock().await = Some((report.clone(), Instant::now()));
        Ok(report)
    }

    async fn run_native_usage_cmd(&self, args: &[&str]) -> Result<String, AuthError> {
        let mut cmd = self
            .config
            .build_agy_command()
            .map_err(|e| AuthError::Internal(e.to_string()))?;
        self.prepare_clean_native_agy_cmd(&mut cmd);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("NO_COLOR", "1")
            .kill_on_drop(true);

        let output = time::timeout(Duration::from_secs(CLI_STATUS_TIMEOUT_SECS), cmd.output())
            .await
            .map_err(|_| AuthError::Internal("Timed out querying Antigravity usage".to_string()))?
            .map_err(|e| AuthError::Internal(format!("Failed running agy usage: {e}")))?;

        let stdout_text = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let stderr_text = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let combined_lower = format!("{stdout_text}\n{stderr_text}").to_lowercase();

        let clearly_unauthed = combined_lower.contains("please sign in")
            || combined_lower.contains("not logged in")
            || combined_lower.contains("not logged into")
            || combined_lower.contains("authentication required");

        if !output.status.success() {
            if clearly_unauthed {
                // Do NOT silently shred the user's saved session file on a transient CLI error;
                // only explicit logout clears credentials so app restarts stay signed in.
                return Err(AuthError::NotAuthenticated);
            }
            let raw_detail = if !stderr_text.is_empty() && !stdout_text.is_empty() {
                format!("{stdout_text}\n{stderr_text}")
            } else if !stderr_text.is_empty() {
                stderr_text
            } else if !stdout_text.is_empty() {
                stdout_text
            } else {
                format!("agy usage exited with status {}", output.status)
            };
            let cleaned = clean_agy_error_text(&raw_detail);
            let verify_url = extract_verification_url(&raw_detail);
            let lower_clean = cleaned.to_ascii_lowercase();
            let is_eligibility = lower_clean.contains("eligibility check failed")
                || lower_clean.contains("not eligible")
                || lower_clean.contains("verify your account")
                || verify_url
                    .as_deref()
                    .is_some_and(|u| u.contains("accounts.google.com"));
            if is_eligibility {
                return Err(AuthError::EligibilityRequired {
                    message: cleaned,
                    verify_url,
                });
            }
            return Err(AuthError::Internal(cleaned));
        }

        Ok(stdout_text)
    }

    async fn apply_usage_report_to_session(&self, report: &UsageReport) {
        let now = unix_now_secs();
        let mut guard = self.state.write().await;
        let prev = guard.credentials.clone();
        let mut creds = match prev {
            Some(c) if c.is_native_agy_session() => c,
            _ => StoredCredentials {
                auth_type: NATIVE_AGY_AUTH_TYPE.to_string(),
                access_token: String::new(),
                refresh_token: None,
                token_type: default_token_type(),
                scope: None,
                id_token: None,
                issued_at_epoch: now,
                expires_at_epoch: 0,
                updated_at_epoch: now,
                subject: None,
                email: None,
                display_name: None,
                avatar_url: None,
                subscription_tier: None,
                quota_status: QuotaStatus {
                    status: "active".to_string(),
                    summary: "Google Account synced via Antigravity".to_string(),
                    ..QuotaStatus::default()
                },
            },
        };

        if let Some(ref account) = report.account {
            creds.email = Some(account.clone());
        }
        if let Some(ref plan) = report.plan {
            if let Some(norm) = normalize_paid_tier_name(plan) {
                creds.subscription_tier = Some(norm);
            }
        }
        creds.quota_status = build_quota_status_from_report(report);
        creds.updated_at_epoch = now;

        let mtime = persist_credentials_to_disk(&self.config.agy_credentials_path, &creds)
            .ok()
            .flatten();
        guard.credentials = Some(creds);
        guard.credentials_mtime = mtime;
        guard.requires_reauth = false;
        guard.last_error = None;
    }

    async fn sync_native_agy_status(&self) {
        // Always sync Google profile (avatar, name, email) first so real PP & identity
        // appear immediately even when account eligibility verification is pending.
        self.sync_google_profile().await;

        // Reuse single-flight cached `fetch_usage_report(false)` instead of spawning
        // duplicate `libagy.so usage` subprocesses.
        let _ = self.fetch_usage_report(false).await;
    }

    pub async fn sync_google_profile(&self) {
        let current = self.state.read().await.credentials.clone();
        let Some(mut creds) = current else {
            return;
        };

        let mut hints = discover_native_google_profile_hints(
            &self.config.home_dir,
            &self.config.xdg_config_home,
            &self.config.agy_credentials_path,
        );

        if hints.access_token.is_none() && creds.access_token.starts_with("ya29.") {
            hints.access_token = Some(creds.access_token.clone());
        }
        if let Some(jwt) = creds.id_token.as_deref() {
            if let Some(claims) = parse_jwt_claims(jwt) {
                if hints.email.is_none() {
                    hints.email = claims.email;
                }
                if hints.display_name.is_none() {
                    hints.display_name = claims.display_name;
                }
                if hints.avatar_url.is_none() {
                    hints.avatar_url = claims.avatar_url;
                }
            }
        }

        let needs_userinfo = hints.avatar_url.is_none()
            || creds.avatar_url.is_none()
            || creds.email.is_none()
            || creds.display_name.is_none();
        if needs_userinfo {
            if let Some(ref access_token) = hints.access_token {
                if let Some(info) = self.fetch_google_userinfo(access_token).await {
                    if info.email.is_some() {
                        hints.email = info.email;
                    }
                    if info.display_name.is_some() {
                        hints.display_name = info.display_name;
                    }
                    if info.avatar_url.is_some() {
                        hints.avatar_url = info.avatar_url;
                    }
                }
            }
        }

        let mut changed = false;
        if let Some(email) = hints.email.filter(|s| !s.is_empty()) {
            if creds.email.as_deref() != Some(email.as_str()) {
                creds.email = Some(email);
                changed = true;
            }
        }
        if let Some(name) = hints.display_name.filter(|s| !s.is_empty()) {
            if creds.display_name.as_deref() != Some(name.as_str()) {
                creds.display_name = Some(name);
                changed = true;
            }
        }
        if let Some(pic) = hints
            .avatar_url
            .filter(|u| is_allowed_google_avatar_url(u))
            .map(|u| normalize_google_avatar_url(&u))
        {
            if creds.avatar_url.as_deref() != Some(pic.as_str()) {
                creds.avatar_url = Some(pic);
                changed = true;
            }
        }
        if let Some(tier) = hints
            .subscription_tier
            .and_then(|t| normalize_paid_tier_name(&t))
        {
            if creds.subscription_tier.as_deref() != Some(tier.as_str()) {
                creds.subscription_tier = Some(tier);
                changed = true;
            }
        }

        let avatar_target = creds.avatar_url.clone();
        if changed {
            creds.updated_at_epoch = unix_now_secs();
            let mtime = persist_credentials_to_disk(&self.config.agy_credentials_path, &creds)
                .ok()
                .flatten();
            let mut guard = self.state.write().await;
            guard.credentials = Some(creds);
            guard.credentials_mtime = mtime;
        }

        if let Some(ref pic_url) = avatar_target {
            self.ensure_avatar_cached(pic_url).await;
        }
    }

    async fn fetch_google_userinfo(&self, access_token: &str) -> Option<AccountClaims> {
        let resp = self
            .http
            .get(GOOGLE_USERINFO_URL)
            .bearer_auth(access_token)
            .header(header::ACCEPT, "application/json")
            .timeout(Duration::from_secs(AVATAR_TIMEOUT_SECS))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let val: serde_json::Value = resp.json().await.ok()?;
        Some(extract_claims_from_value(&val))
    }

    async fn ensure_avatar_cached(&self, picture_url: &str) {
        if !is_allowed_google_avatar_url(picture_url) {
            return;
        }
        {
            let guard = self.avatar_cache.read().await;
            if let Some(existing) = guard.as_ref() {
                if existing.source_url == picture_url && !existing.bytes.is_empty() {
                    return;
                }
            }
        }

        let resp = match self
            .avatar_http
            .get(picture_url)
            .header(header::ACCEPT, "image/webp,image/png,image/jpeg,image/*")
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => r,
            _ => return,
        };

        let content_type = resp
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.split(';').next().unwrap_or("image/jpeg").trim().to_string())
            .filter(|s| s.starts_with("image/"))
            .unwrap_or_else(|| "image/jpeg".to_string());

        let Ok(bytes) = resp.bytes().await else {
            return;
        };
        if bytes.is_empty() || bytes.len() > MAX_AVATAR_BYTES {
            return;
        }

        let digest = Sha256::digest(&bytes);
        let tag = hex::encode(&digest[..6]);
        let cached = CachedAvatar {
            source_url: picture_url.to_string(),
            content_type,
            bytes: bytes.to_vec(),
            tag,
        };
        save_cached_avatar_to_disk(&self.config.agy_config_dir, &cached);
        *self.avatar_cache.write().await = Some(cached);
    }

    pub async fn get_cached_avatar(&self) -> Option<(String, Vec<u8>)> {
        {
            let guard = self.avatar_cache.read().await;
            if let Some(existing) = guard.as_ref() {
                return Some((existing.content_type.clone(), existing.bytes.clone()));
            }
        }
        let pic_url = self
            .state
            .read()
            .await
            .credentials
            .as_ref()
            .and_then(|c| c.avatar_url.clone());
        if let Some(url) = pic_url {
            self.ensure_avatar_cached(&url).await;
            let guard = self.avatar_cache.read().await;
            if let Some(existing) = guard.as_ref() {
                return Some((existing.content_type.clone(), existing.bytes.clone()));
            }
        }
        None
    }

    async fn logout_native_agy(&self) {
        let Ok(mut cmd) = self.config.build_agy_command() else {
            return;
        };
        self.prepare_clean_native_agy_cmd(&mut cmd);
        cmd.args(["acp", "--disable-telemetry"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let Ok(mut child) = cmd.spawn() else {
            return;
        };
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill().await;
            return;
        };
        let mut lines = BufReader::new(stdout).lines();

        let _ = time::timeout(Duration::from_secs(ACP_LOGOUT_TIMEOUT_SECS), async {
            let init = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":1,\"clientCapabilities\":{},\"clientInfo\":{\"name\":\"sukicode\",\"version\":\"0.1.0\"}}}\n";
            let _ = stdin.write_all(init.as_bytes()).await;
            let _ = stdin.flush().await;
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
                    if v.get("id").and_then(|id| id.as_i64()) == Some(1) {
                        break;
                    }
                }
            }
            let logout = "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"logout\",\"params\":{}}\n";
            let _ = stdin.write_all(logout.as_bytes()).await;
            let _ = stdin.flush().await;
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
                    if v.get("id").and_then(|id| id.as_i64()) == Some(2) {
                        break;
                    }
                }
            }
        })
        .await;

        drop(stdin);
        if time::timeout(Duration::from_secs(1), child.wait()).await.is_err() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }

    async fn terminate_cli_login(&self) {
        if let Some(handle) = self.native_login_task.lock().await.take() {
            handle.abort();
        }
        if let Some(mut child) = self.cli_login_child.lock().await.take() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }

    async fn try_overlay_cli_status(&self) {
        if self.config.is_native_agy() {
            self.sync_native_agy_status().await;
            return;
        }

        let Ok(mut cmd) = self.config.build_agy_command() else {
            return;
        };
        cmd.args(["auth", "status", "--json"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        let output = match time::timeout(Duration::from_secs(CLI_STATUS_TIMEOUT_SECS), cmd.output()).await {
            Ok(Ok(out)) if out.status.success() => out,
            _ => return,
        };
        let Ok(val) = serde_json::from_slice::<serde_json::Value>(&output.stdout) else {
            return;
        };
        // `agy auth status --json` may have updated or cleared `subscription_tier` on disk.
        self.sync_from_disk_if_changed().await;
        let claims = extract_claims_from_value(&val);
        let mut guard = self.state.write().await;
        if let Some(creds) = guard.credentials.as_mut() {
            let _ = merge_claims(creds, claims);
        }
    }

    fn snapshot_status(&self, inner: &AuthStateInner) -> AuthStatus {
        let capabilities = AuthCapabilities {
            pkce_configured: self.config.oauth.is_pkce_configured(),
            cli_handshake_available: !matches!(
                self.config.detect_agy_runtime(),
                AgyRuntimeMode::PendingExtraction { .. }
            ),
            deep_link_redirect: self.config.oauth.redirect_uri.clone(),
            loopback_redirect: self.config.loopback_callback_uri().ok(),
        };

        let now = unix_now_secs();
        match &inner.credentials {
            Some(creds) => {
                let usable = creds.is_native_agy_session()
                    || !creds.is_expired_at(now, 0)
                    || creds.refresh_token.is_some();
                let avatar_url = self
                    .avatar_cache
                    .try_read()
                    .ok()
                    .and_then(|g| g.as_ref().map(|a| format!("/api/auth/avatar?v={}", a.tag)))
                    .or_else(|| {
                        creds
                            .avatar_url
                            .as_ref()
                            .filter(|u| is_allowed_google_avatar_url(u))
                            .cloned()
                    });
                AuthStatus {
                    authenticated: usable,
                    requires_reauth: !usable || inner.requires_reauth,
                    email: creds.email.clone(),
                    display_name: creds.display_name.clone(),
                    avatar_url,
                    subscription_tier: creds.subscription_tier.clone(),
                    quota_status: creds.quota_status.clone(),
                    expires_at_epoch: (creds.expires_at_epoch > 0).then_some(creds.expires_at_epoch),
                    auth_method: Some(creds.auth_type.clone()),
                    last_error: inner.last_error.clone(),
                    capabilities,
                }
            }
            None => AuthStatus {
                authenticated: false,
                requires_reauth: inner.requires_reauth,
                email: None,
                display_name: None,
                avatar_url: None,
                subscription_tier: None,
                quota_status: QuotaStatus {
                    status: "unauthenticated".to_string(),
                    summary: "Sign in with your subscription account to enable AI quota routing"
                        .to_string(),
                    ..QuotaStatus::default()
                },
                expires_at_epoch: None,
                auth_method: None,
                last_error: inner.last_error.clone(),
                capabilities,
            },
        }
    }
}

pub fn public_router(auth: Arc<AuthManager>) -> Router {
    Router::new()
        .route("/api/auth/callback", get(handle_loopback_callback))
        .with_state(auth)
}

pub fn protected_router(auth: Arc<AuthManager>) -> Router {
    Router::new()
        .route("/api/auth/login", post(handle_login))
        .route("/api/auth/callback", post(handle_post_callback))
        .route("/api/auth/status", get(handle_status))
        .route("/api/auth/avatar", get(handle_avatar))
        .route("/api/auth/usage", get(handle_usage))
        .route("/api/auth/refresh", post(handle_refresh))
        .route("/api/auth/logout", post(handle_logout))
        .with_state(auth)
}

async fn handle_login(
    State(auth): State<Arc<AuthManager>>,
    payload: Option<Json<LoginRequest>>,
) -> Result<Response, AuthError> {
    let response = auth.start_login(payload.map(|p| p.0).unwrap_or_default()).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(response)).into_response())
}

async fn handle_post_callback(
    State(auth): State<Arc<AuthManager>>,
    Json(params): Json<CallbackParams>,
) -> Result<Response, AuthError> {
    let status = auth.complete_callback(params).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(status)).into_response())
}

async fn handle_loopback_callback(
    State(auth): State<Arc<AuthManager>>,
    Query(params): Query<CallbackParams>,
) -> Response {
    let headers = [
        (header::CACHE_CONTROL, "no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
    ];
    match auth.complete_callback(params).await {
        Ok(status) => {
            let label = html_escape(
                status
                    .email
                    .as_deref()
                    .or(status.display_name.as_deref())
                    .unwrap_or("your subscription account"),
            );
            let html = format!(
                "<!doctype html><html><head><meta charset='utf-8'>\
                 <meta name='viewport' content='width=device-width,initial-scale=1'>\
                 <title>Antigravity Login</title>\
                 <style>body{{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;background:#050506;color:#f1f1f4;\
                 display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;padding:24px;}}\
                 .card{{width:100%;max-width:380px;background:#0f0f12;border:1px solid rgba(255,255,255,0.12);border-radius:16px;padding:28px 24px;text-align:center;}}\
                 .badge{{display:inline-flex;align-items:center;gap:6px;padding:4px 10px;border-radius:999px;background:rgba(66,133,244,0.14);color:#8ab4f8;font-size:12px;font-weight:600;margin-bottom:14px;}}\
                 h2{{margin:0 0 8px;font-size:20px;font-weight:600;letter-spacing:-0.02em;}}\
                 p{{margin:0;color:#9898a2;font-size:13.5px;line-height:1.5;}}\
                 a.btn{{display:inline-block;margin-top:20px;padding:10px 20px;background:#ffffff;color:#0b0b0d;\
                 text-decoration:none;border-radius:10px;font-size:13.5px;font-weight:600;}}</style></head>\
                 <body><div class='card'><div class='badge'>&#x2713; Antigravity Login</div>\
                 <h2>Signed in successfully</h2>\
                 <p>Authenticated as <strong>{label}</strong>. Returning to Singularity…</p>\
                 <a class='btn' href='codedroid://auth/done'>Return to Singularity</a>\
                 </div><script>setTimeout(function(){{window.location.replace('codedroid://auth/done');}},120);</script></body></html>"
            );
            (StatusCode::OK, headers, Html(html)).into_response()
        }
        Err(err) => {
            let escaped = html_escape(&err.to_string());
            let html = format!(
                "<!doctype html><html><head><meta charset='utf-8'>\
                 <meta name='viewport' content='width=device-width,initial-scale=1'>\
                 <title>Antigravity Login</title>\
                 <style>body{{font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',Roboto,sans-serif;background:#050506;color:#f1f1f4;\
                 display:flex;align-items:center;justify-content:center;min-height:100vh;margin:0;padding:24px;}}\
                 .card{{width:100%;max-width:380px;background:#0f0f12;border:1px solid rgba(239,68,68,0.35);border-radius:16px;padding:28px 24px;text-align:center;}}\
                 .badge{{display:inline-flex;align-items:center;gap:6px;padding:4px 10px;border-radius:999px;background:rgba(239,68,68,0.14);color:#fca5a5;font-size:12px;font-weight:600;margin-bottom:14px;}}\
                 h2{{margin:0 0 8px;font-size:20px;font-weight:600;}}\
                 p{{margin:6px 0 0;color:#9898a2;font-size:13px;line-height:1.5;word-break:break-word;}}</style></head>\
                 <body><div class='card'><div class='badge'>Antigravity Login</div>\
                 <h2>Sign-in could not be completed</h2><p>{escaped}</p>\
                 <p>Close this tab and retry Antigravity Login from Singularity.</p></div></body></html>"
            );
            (err.status_code(), headers, Html(html)).into_response()
        }
    }
}

async fn handle_status(
    State(auth): State<Arc<AuthManager>>,
    Query(query): Query<StatusQuery>,
) -> Response {
    let status = auth.status(query.refresh_cli).await;
    ([(header::CACHE_CONTROL, "no-store")], Json(status)).into_response()
}

async fn handle_avatar(State(auth): State<Arc<AuthManager>>) -> Response {
    match auth.get_cached_avatar().await {
        Some((content_type, bytes)) => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, content_type),
                (
                    header::CACHE_CONTROL,
                    "private, max-age=3600".to_string(),
                ),
            ],
            bytes,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn handle_usage(
    State(auth): State<Arc<AuthManager>>,
    Query(query): Query<UsageQuery>,
) -> Result<Response, AuthError> {
    let report = auth.fetch_usage_report(query.refresh).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(report)).into_response())
}

async fn handle_refresh(State(auth): State<Arc<AuthManager>>) -> Result<Response, AuthError> {
    let status = auth.force_refresh().await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(status)).into_response())
}

async fn handle_logout(State(auth): State<Arc<AuthManager>>) -> Result<Response, AuthError> {
    let status = auth.logout().await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(status)).into_response())
}

fn load_credentials_from_disk(
    path: &std::path::Path,
) -> (Option<StoredCredentials>, Option<SystemTime>, Option<String>) {
    let mtime = match fs::metadata(path).and_then(|m| m.modified()) {
        Ok(t) => Some(t),
        Err(_) => return (None, None, None),
    };
    if let Err(err) = tighten_file_mode(path, 0o600) {
        warn!("Could not enforce mode 0600 on {}: {err}", path.display());
    }
    let raw = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) => {
            return (
                None,
                mtime,
                Some(format!("Failed to read credentials file: {err}")),
            );
        }
    };
    match parse_flexible_credentials(&raw).and_then(|c| {
        c.validate()?;
        Ok(c)
    }) {
        Ok(creds) => (Some(creds), mtime, None),
        Err(err) => (None, mtime, Some(err.to_string())),
    }
}

fn persist_credentials_to_disk(
    path: &std::path::Path,
    creds: &StoredCredentials,
) -> Result<Option<SystemTime>, AuthError> {
    let payload = serde_json::to_vec_pretty(creds)
        .map_err(|e| AuthError::Internal(format!("Failed to encode credentials JSON: {e}")))?;
    write_private_file(path, &payload)
        .map_err(|e| AuthError::Internal(format!("Failed to persist credentials (0600): {e}")))?;
    Ok(fs::metadata(path).and_then(|m| m.modified()).ok())
}

fn parse_flexible_credentials(raw_json: &str) -> Result<StoredCredentials, AuthError> {
    if let Ok(direct) = serde_json::from_str::<StoredCredentials>(raw_json) {
        return Ok(direct);
    }

    let val: serde_json::Value = serde_json::from_str(raw_json)
        .map_err(|e| AuthError::InvalidCredentials(format!("malformed JSON: {e}")))?;

    let token_obj = val.get("tokens").unwrap_or(&val);
    let access_token = string_field(token_obj, &["access_token", "accessToken", "token"])
        .ok_or_else(|| AuthError::InvalidCredentials("missing access_token".to_string()))?;
    let refresh_token = string_field(token_obj, &["refresh_token", "refreshToken"]);
    let id_token = string_field(token_obj, &["id_token", "idToken"]);
    let expires_at_epoch = u64_field(token_obj, &["expires_at_epoch", "expires_at", "expiry_date"])
        .map(|ts| if ts > 10_000_000_000 { ts / 1000 } else { ts })
        .unwrap_or(0);
    let claims = extract_claims_from_value(&val);
    let now = unix_now_secs();

    Ok(StoredCredentials {
        auth_type: string_field(&val, &["auth_type", "authType"])
            .unwrap_or_else(default_auth_type),
        access_token,
        refresh_token,
        token_type: string_field(token_obj, &["token_type", "tokenType"])
            .unwrap_or_else(default_token_type),
        scope: string_field(token_obj, &["scope"]),
        id_token,
        issued_at_epoch: u64_field(&val, &["issued_at_epoch", "issued_at"]).unwrap_or(now),
        expires_at_epoch,
        updated_at_epoch: u64_field(&val, &["updated_at_epoch", "updated_at"]).unwrap_or(now),
        subject: claims.subject,
        email: claims.email,
        display_name: claims.display_name,
        avatar_url: claims.avatar_url,
        subscription_tier: claims.subscription_tier,
        quota_status: claims.quota_status.unwrap_or_default(),
    })
}

fn parse_jwt_claims(jwt: &str) -> Option<AccountClaims> {
    let payload_b64 = jwt.split('.').nth(1)?.trim_end_matches('=');
    let decoded = URL_SAFE_NO_PAD.decode(payload_b64).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    Some(extract_claims_from_value(&value))
}

fn extract_claims_from_value(value: &serde_json::Value) -> AccountClaims {
    let account = value
        .get("account")
        .or_else(|| value.get("user"))
        .unwrap_or(value);
    let subscription = value.get("subscription").unwrap_or(account);

    let subscription_active = subscription
        .get("active")
        .and_then(|v| v.as_bool())
        .or_else(|| value.get("subscription_active").and_then(|v| v.as_bool()));

    let quota_status = value.get("quota").or_else(|| value.get("quota_status")).and_then(|q| {
        if let Some(s) = q.as_str() {
            return Some(QuotaStatus {
                status: s.to_lowercase(),
                summary: format!("Quota: {s}"),
                ..QuotaStatus::default()
            });
        }
        let used = u64_field(q, &["used", "consumed"]);
        let limit = u64_field(q, &["limit", "total", "max"]);
        let remaining = u64_field(q, &["remaining"])
            .or_else(|| match (limit, used) {
                (Some(l), Some(u)) => Some(l.saturating_sub(u)),
                _ => None,
            });
        let reset_at_epoch = u64_field(q, &["reset_at_epoch", "reset_at", "resets_at"]);
        let status = string_field(q, &["status", "state"]).unwrap_or_else(|| match (used, limit) {
            (Some(u), Some(l)) if l > 0 && u >= l => "exceeded".to_string(),
            (Some(u), Some(l)) if l > 0 && u * 10 >= l * 9 => "warning".to_string(),
            (Some(_), Some(_)) => "active".to_string(),
            _ => "unknown".to_string(),
        });
        let summary = string_field(q, &["summary", "message"]).unwrap_or_else(|| match (used, limit) {
            (Some(u), Some(l)) => format!("{u} / {l} used"),
            _ => format!("Quota: {status}"),
        });
        Some(QuotaStatus {
            status: status.to_lowercase(),
            used,
            limit,
            remaining,
            reset_at_epoch,
            summary,
        })
    });

    AccountClaims {
        subject: string_field(account, &["sub", "subject", "id"]),
        email: string_field(account, &["email"]),
        display_name: string_field(account, &["name", "display_name", "displayName", "given_name"]),
        avatar_url: string_field(
            account,
            &[
                "picture",
                "avatar_url",
                "avatarUrl",
                "photo_url",
                "photoUrl",
                "profile_picture_url",
                "userProfilePictureUrl",
            ],
        ),
        subscription_tier: string_field(
            subscription,
            &["tier", "plan", "subscription_tier", "plan_name"],
        ),
        subscription_active,
        quota_status,
    }
}

fn merge_claims(creds: &mut StoredCredentials, claims: AccountClaims) -> Result<(), AuthError> {
    if claims.subscription_active == Some(false) {
        return Err(AuthError::SubscriptionInactive(
            "An active subscription plan is required for CodeDroid agent access".to_string(),
        ));
    }
    if claims.subject.is_some() {
        creds.subject = claims.subject;
    }
    if claims.email.is_some() {
        creds.email = claims.email;
    }
    if claims.display_name.is_some() {
        creds.display_name = claims.display_name;
    }
    if claims.avatar_url.is_some() {
        creds.avatar_url = claims.avatar_url;
    }
    if claims.subscription_tier.is_some() {
        creds.subscription_tier = claims.subscription_tier;
    }
    if let Some(quota) = claims.quota_status {
        creds.quota_status = quota;
    }
    Ok(())
}

fn string_field(value: &serde_json::Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        value
            .get(*key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    })
}

fn u64_field(value: &serde_json::Value, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|key| value.get(*key).and_then(|v| v.as_u64()))
}

fn extract_https_url(line: &str) -> Option<String> {
    for token in line.split_whitespace() {
        let trimmed = token.trim_matches(|c: char| matches!(c, '"' | '\'' | '(' | ')' | '<' | '>' | ',' | ';'));
        if trimmed.starts_with("https://") || trimmed.starts_with("http://127.0.0.1") {
            if let Ok(parsed) = Url::parse(trimmed) {
                return Some(parsed.into());
            }
        }
    }
    None
}

fn resolve_acp_oauth_method_id(init_response: &serde_json::Value) -> String {
    if let Some(methods) = init_response
        .pointer("/result/authMethods")
        .and_then(|v| v.as_array())
    {
        let ids: Vec<&str> = methods
            .iter()
            .filter_map(|m| m.get("id").and_then(|v| v.as_str()))
            .collect();
        if let Some(&exact) = ids.iter().find(|&&id| id == "oauth-personal") {
            return exact.to_string();
        }
        if let Some(&matched) = ids.iter().find(|&&id| {
            let lower = id.to_ascii_lowercase();
            lower.contains("oauth") || lower.contains("google")
        }) {
            return matched.to_string();
        }
    }
    "oauth-personal".to_string()
}

fn url_uses_loopback_redirect(raw_url: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url) else {
        return false;
    };
    let Some((_, redirect)) = parsed.query_pairs().find(|(k, _)| k == "redirect_uri") else {
        return false;
    };
    let Ok(redir_url) = Url::parse(redirect.as_ref()) else {
        return false;
    };
    matches!(
        redir_url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("localhost") | Some("127.0.0.1") | Some("[::1]")
    )
}

fn extract_google_oauth_url(line: &str) -> Option<String> {
    let stripped = strip_ansi(line);
    for token in stripped.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '(' | ')')) {
        let trimmed = token.trim_matches(|c: char| matches!(c, ',' | ';' | '[' | ']' | '{' | '}' | '.'));
        if !trimmed.starts_with("https://") {
            continue;
        }
        let Ok(parsed) = Url::parse(trimmed) else {
            continue;
        };
        let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
        let path = parsed.path().to_ascii_lowercase();
        if host == "accounts.google.com"
            && (path.contains("oauth")
                || path.contains("signin")
                || path.contains("auth")
                || path.contains("accountchooser"))
        {
            return Some(parsed.into());
        }
    }
    None
}

fn extract_acp_meta_tier(result_val: &serde_json::Value) -> Option<String> {
    for ptr in [
        "/_meta/antigravity/tier/name",
        "/_meta/antigravity/tier/id",
        "/_meta/antigravity/tier",
        "/_meta/tier/name",
        "/_meta/tier/id",
        "/_meta/tier",
    ] {
        if let Some(raw) = result_val.pointer(ptr).and_then(|v| v.as_str()) {
            if let Some(norm) = normalize_paid_tier_name(raw) {
                return Some(norm);
            }
        }
    }
    None
}

async fn wait_child_exit_briefly(child: &mut Child) -> Option<std::process::ExitStatus> {
    match time::timeout(Duration::from_millis(1200), child.wait()).await {
        Ok(Ok(status)) => Some(status),
        _ => {
            let _ = child.kill().await;
            time::timeout(Duration::from_millis(500), child.wait())
                .await
                .ok()
                .and_then(|r| r.ok())
        }
    }
}

fn format_acp_failure_detail(
    base: &str,
    status: Option<std::process::ExitStatus>,
    stderr_tail: &std::sync::Mutex<Vec<String>>,
) -> String {
    let mut parts = vec![base.to_string()];
    if let Some(st) = status {
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            if let Some(sig) = st.signal() {
                parts.push(format!("signal {sig}"));
            } else if let Some(code) = st.code() {
                parts.push(format!("exit {code}"));
            }
        }
        #[cfg(not(unix))]
        {
            if let Some(code) = st.code() {
                parts.push(format!("exit {code}"));
            }
        }
    }
    if let Ok(lines) = stderr_tail.lock() {
        let joined = lines.join("\n");
        let cleaned = clean_agy_error_text(&joined);
        let meaningful: Vec<&str> = cleaned
            .lines()
            .map(str::trim)
            .filter(|l| {
                let is_glog_info = l.len() >= 6
                    && l.starts_with('I')
                    && l.as_bytes()[1..5].iter().all(|b| b.is_ascii_digit());
                !l.is_empty()
                    && !is_glog_info
                    && !l.contains("Starting ACP server")
                    && !l.contains("Running ACP RPC loop")
                    && !l.contains("ACP Request received")
                    && !l.contains("Sending initialize response")
            })
            .collect();
        if !meaningful.is_empty() {
            let start = meaningful.len().saturating_sub(4);
            let snippet = meaningful[start..].join(" | ");
            let truncated: String = snippet.chars().take(280).collect();
            if !truncated.is_empty() {
                parts.push(truncated);
            }
        }
    }
    parts.join(" — ")
}

fn random_base64url(byte_len: usize) -> String {
    let mut bytes = vec![0u8; byte_len];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn compute_s256_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

fn normalize_paid_tier_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("free") || lower.contains("legacy") || lower == "none" || lower == "google account" {
        return None;
    }
    if lower.contains("ultra") {
        return Some("Ultra".to_string());
    }
    if lower.contains("enterprise") {
        return Some("Enterprise".to_string());
    }
    if lower.contains("team") || lower.contains("business") {
        return Some("Team".to_string());
    }
    if lower.contains("pro") || lower.contains("standard") || lower.contains("plus") {
        return Some("Pro".to_string());
    }
    Some(trimmed.to_string())
}

fn strip_ansi(input: &str) -> String {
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

fn extract_email_from_text(text: &str) -> Option<String> {
    for tok in text.split_whitespace() {
        let clean = tok.trim_matches(|c: char| matches!(c, '(' | ')' | '<' | '>' | ',' | ';' | '"' | '\'' | ':' | '.'));
        if let Some((local, domain)) = clean.split_once('@') {
            if !local.is_empty()
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
                && clean.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+' | '@'))
            {
                return Some(clean.to_string());
            }
        }
    }
    None
}

fn extract_percent_from_str(text: &str) -> Option<f64> {
    for tok in text.split_whitespace() {
        let clean = tok.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | ',' | ';' | '|'));
        if let Some(num_str) = clean.strip_suffix('%') {
            if let Ok(val) = num_str.parse::<f64>() {
                if (0.0..=100.0).contains(&val) {
                    return Some(val);
                }
            }
        }
    }
    None
}

fn merge_usage_reports(base: &mut UsageReport, other: UsageReport) {
    if base.account.is_none() {
        base.account = other.account;
    }
    if base.plan.is_none() {
        base.plan = other.plan;
    }
    if base.credits.is_none() {
        base.credits = other.credits;
    }
    if base.groups.is_empty() && !other.groups.is_empty() {
        base.groups = other.groups;
    }
    if base.raw_text.is_none() {
        base.raw_text = other.raw_text;
    }
}

fn build_quota_status_from_report(report: &UsageReport) -> QuotaStatus {
    let mut parts: Vec<String> = Vec::new();
    let mut min_pct: Option<f64> = None;

    for group in &report.groups {
        let short_name = group
            .title
            .split_whitespace()
            .next()
            .unwrap_or(&group.title);
        if let Some(first_limit) = group.limits.first() {
            if let Some(pct) = first_limit.remaining_percent {
                min_pct = Some(min_pct.map_or(pct, |cur| cur.min(pct)));
                parts.push(format!("{short_name}: {}%", pct.round() as i64));
            } else if let Some(ref rem) = first_limit.remaining_text {
                parts.push(format!("{short_name}: {rem}"));
            }
        }
    }

    let status = match min_pct {
        Some(p) if p <= 0.0 => "exceeded",
        Some(p) if p < 20.0 => "warning",
        _ => "active",
    };

    let summary = if !parts.is_empty() {
        parts.join(" · ")
    } else if let Some(ref plan) = report.plan {
        format!("{plan} active")
    } else {
        "Google Account synced via Antigravity".to_string()
    };

    QuotaStatus {
        status: status.to_string(),
        summary,
        ..QuotaStatus::default()
    }
}

pub fn parse_usage_report(stdout_text: &str) -> UsageReport {
    let clean_raw = strip_ansi(stdout_text).trim().to_string();
    let fetched_at_epoch = unix_now_secs();
    if clean_raw.is_empty() {
        return UsageReport {
            account: None,
            plan: None,
            credits: None,
            groups: Vec::new(),
            raw_text: None,
            fetched_at_epoch,
        };
    }

    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&clean_raw) {
        let mut from_json = parse_usage_json_value(&val, fetched_at_epoch);
        // Case 1: Headless JSON envelope `{ "status": "SUCCESS", "response": "...", "command": { "data": { "groups": [...] } } }`
        if let Some(resp_text) = val
            .get("response")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            if from_json.groups.is_empty() {
                let mut from_text = parse_usage_plain_text(resp_text, fetched_at_epoch);
                merge_usage_reports(&mut from_text, from_json);
                return from_text;
            }
            // Structured `command.data.groups` succeeded — still pull account/plan/raw_text from response text if needed.
            let from_text = parse_usage_plain_text(resp_text, fetched_at_epoch);
            merge_usage_reports(&mut from_json, from_text);
        }
        return from_json;
    }

    parse_usage_plain_text(&clean_raw, fetched_at_epoch)
}

fn parse_usage_json_value(val: &serde_json::Value, fetched_at_epoch: u64) -> UsageReport {
    let claims = extract_claims_from_value(val);
    let account = claims
        .email
        .or_else(|| string_field(val, &["account", "account_name", "user_email", "client_email"]));
    let plan = claims
        .subscription_tier
        .or_else(|| {
            string_field(
                val,
                &[
                    "plan",
                    "plan_name",
                    "tier",
                    "tier_name",
                    "tierDisplayName",
                    "tier_display_name",
                    "user_tier",
                    "userTier",
                    "current_tier",
                    "subscription_tier",
                ],
            )
        })
        .and_then(|raw| normalize_paid_tier_name(&raw).or(Some(raw)));

    let extract_credit_val = |v: &serde_json::Value| -> Option<String> {
        v.as_str()
            .map(ToOwned::to_owned)
            .or_else(|| v.as_u64().map(|n| n.to_string()))
            .or_else(|| v.as_i64().map(|n| n.to_string()))
            .or_else(|| v.as_f64().map(|n| format!("{n:.0}")))
            .or_else(|| {
                v.as_object().and_then(|obj| {
                    obj.get("remaining_credits")
                        .or_else(|| obj.get("total_remaining"))
                        .or_else(|| obj.get("remaining"))
                        .or_else(|| obj.get("available"))
                        .and_then(|inner| {
                            inner
                                .as_str()
                                .map(ToOwned::to_owned)
                                .or_else(|| inner.as_u64().map(|n| n.to_string()))
                                .or_else(|| inner.as_i64().map(|n| n.to_string()))
                                .or_else(|| inner.as_f64().map(|n| format!("{n:.0}")))
                        })
                })
            })
    };

    let credits = val
        .get("credits")
        .or_else(|| val.get("remaining_credits"))
        .or_else(|| val.get("available_credits"))
        .or_else(|| val.get("total_remaining"))
        .and_then(extract_credit_val);

    let quota_root = val
        .pointer("/command/data")
        .or_else(|| val.get("quota"))
        .or_else(|| val.get("quota_summary"))
        .or_else(|| val.get("quotaSummary"))
        .or_else(|| val.get("data"))
        .filter(|v| v.is_object() || v.is_array())
        .unwrap_or(val);

    let mut groups: Vec<UsageGroup> = Vec::new();
    let arrays = [
        val.as_array(),
        val.get("groups").and_then(|v| v.as_array()),
        quota_root.as_array(),
        quota_root.get("groups").and_then(|v| v.as_array()),
        val.get("buckets").and_then(|v| v.as_array()),
        quota_root.get("buckets").and_then(|v| v.as_array()),
        val.get("quotas").and_then(|v| v.as_array()),
        quota_root.get("quotas").and_then(|v| v.as_array()),
        val.get("limits").and_then(|v| v.as_array()),
        val.get("models").and_then(|v| v.as_array()),
        val.get("rows").and_then(|v| v.as_array()),
    ];

    if let Some(items) = arrays.into_iter().flatten().next() {
        for item in items {
            let group_title = string_field(
                item,
                &[
                    "display_name",
                    "displayName",
                    "group",
                    "model_group",
                    "bucket_name",
                    "bucket",
                    "name",
                    "title",
                    "model",
                ],
            )
            .unwrap_or_else(|| "Model Quota".to_string());
            let models_subtitle = item
                .get("models")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| {
                            m.as_str().or_else(|| {
                                m.get("display_name")
                                    .or_else(|| m.get("label"))
                                    .or_else(|| m.get("name"))
                                    .and_then(|x| x.as_str())
                            })
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    string_field(item, &["models_in_group", "description", "subtitle"]).map(|s| {
                        let trimmed = s.trim();
                        if trimmed.to_ascii_lowercase().starts_with("models within this group:") {
                            trimmed.split_once(':').map(|(_, r)| r.trim().to_string()).unwrap_or_else(|| trimmed.to_string())
                        } else {
                            trimmed.to_string()
                        }
                    })
                })
                .filter(|s| !s.is_empty());

            if let Some(sub_limits) = item
                .get("buckets")
                .or_else(|| item.get("limits"))
                .or_else(|| item.get("windows"))
                .and_then(|v| v.as_array())
            {
                let mut limits = Vec::new();
                for lim in sub_limits {
                    if let Some(parsed) = parse_limit_json_item(lim, None) {
                        limits.push(parsed);
                    }
                }
                if !limits.is_empty() {
                    groups.push(UsageGroup {
                        title: group_title,
                        models_subtitle,
                        limits,
                    });
                    continue;
                }
            }

            if let Some(single_limit) = parse_limit_json_item(item, Some(&group_title)) {
                if let Some(existing) = groups
                    .iter_mut()
                    .find(|g| g.title.eq_ignore_ascii_case(&group_title))
                {
                    existing.limits.push(single_limit);
                } else {
                    groups.push(UsageGroup {
                        title: group_title,
                        models_subtitle,
                        limits: vec![single_limit],
                    });
                }
            }
        }
    }

    UsageReport {
        account,
        plan,
        credits,
        groups,
        raw_text: None,
        fetched_at_epoch,
    }
}

fn parse_limit_json_item(
    item: &serde_json::Value,
    fallback_group: Option<&str>,
) -> Option<UsageLimitItem> {
    let label = string_field(
        item,
        &[
            "label",
            "display_name",
            "displayName",
            "refresh_window_label",
            "limit",
            "window",
            "limit_type",
            "bucket_name",
            "bucket_id",
            "name",
            "period",
        ],
    )
    .unwrap_or_else(|| {
        fallback_group
            .map(|_| "Remaining Quota".to_string())
            .unwrap_or_else(|| "Quota Limit".to_string())
    });

    let remaining_percent = item
        .get("remaining_percentage")
        .or_else(|| item.get("remaining_percent"))
        .or_else(|| item.get("percent_remaining"))
        .or_else(|| item.get("percentage"))
        .and_then(|v| v.as_f64())
        .or_else(|| {
            item.get("remaining_fraction")
                .and_then(|v| v.as_f64())
                .map(|f| if f <= 1.0 { f * 100.0 } else { f })
        })
        .or_else(|| {
            item.get("used_percentage")
                .and_then(|v| v.as_f64())
                .map(|u| (100.0 - u).clamp(0.0, 100.0))
        })
        .or_else(|| {
            item.get("remaining")
                .and_then(|v| v.as_f64())
                .map(|n| if n <= 1.0 { n * 100.0 } else { n })
        });

    let remaining_text = remaining_percent
        .map(|p| format!("{p:.2}%"))
        .or_else(|| string_field(item, &["remaining", "remaining_text", "left", "quota_remaining"]));

    let reset_text = string_field(
        item,
        &[
            "reset_time",
            "quota_reset_time",
            "resets_at",
            "resets_in",
            "reset",
            "remaining_time",
        ],
    )
    .or_else(|| {
        item.get("reset_in_seconds")
            .and_then(|v| v.as_u64())
            .map(format_duration_compact)
    });

    let is_disabled = item
        .get("disabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || item
            .get("status")
            .and_then(|v| v.as_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("disabled"));

    if remaining_percent.is_none() && remaining_text.is_none() && reset_text.is_none() && !is_disabled {
        return None;
    }

    let status = string_field(item, &["status", "message", "description"]).unwrap_or_else(|| {
        if is_disabled {
            "Disabled".to_string()
        } else {
            match remaining_percent {
                Some(p) if p <= 0.0 => "Quota exhausted".to_string(),
                Some(p) if p < 20.0 => "Low quota".to_string(),
                _ => "Quota available".to_string(),
            }
        }
    });

    Some(UsageLimitItem {
        label,
        remaining_percent,
        remaining_text,
        reset_text,
        status,
    })
}

fn format_duration_compact(secs: u64) -> String {
    if secs < 60 {
        return format!("Resets in {secs}s");
    }
    let mins = secs / 60;
    if mins < 60 {
        return format!("Resets in {mins}m");
    }
    let hours = mins / 60;
    let rem_mins = mins % 60;
    if hours < 24 {
        return if rem_mins > 0 {
            format!("Resets in {hours}h {rem_mins}m")
        } else {
            format!("Resets in {hours}h")
        };
    }
    let days = hours / 24;
    let rem_hours = hours % 24;
    if rem_hours > 0 {
        format!("Resets in {days}d {rem_hours}h")
    } else {
        format!("Resets in {days}d")
    }
}

fn parse_usage_plain_text(raw: &str, fetched_at_epoch: u64) -> UsageReport {
    let clean = strip_ansi(raw);
    let mut account: Option<String> = extract_email_from_text(&clean);
    let mut plan: Option<String> = None;
    let mut credits: Option<String> = None;
    let mut groups: Vec<UsageGroup> = Vec::new();

    let mut current_group: Option<UsageGroup> = None;
    let mut pending_limit_label: Option<String> = None;

    for raw_line in clean.lines() {
        let line = raw_line.trim();
        if line.is_empty()
            || line.starts_with("Models & Quota")
            || line.chars().all(|c| matches!(c, '-' | '=' | '─' | '═' | ' '))
        {
            continue;
        }
        let lower = line.to_ascii_lowercase();

        if let Some(rest) = line
            .strip_prefix("Account:")
            .or_else(|| line.strip_prefix("Email:"))
        {
            let val = rest.trim();
            if !val.is_empty() {
                account = Some(val.to_string());
            }
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("Your Plan:")
            .or_else(|| line.strip_prefix("Plan:"))
            .or_else(|| line.strip_prefix("Tier:"))
            .or_else(|| line.strip_prefix("Subscription:"))
        {
            let val = rest.trim();
            if !val.is_empty() {
                plan = normalize_paid_tier_name(val).or_else(|| Some(val.to_string()));
            }
            continue;
        }
        if plan.is_none()
            && (lower.contains("google ai ultra")
                || lower.contains("google ai pro")
                || lower.contains("g1-pro-tier")
                || lower.contains("g1-ultra-tier")
                || lower.contains("gcp-ge-ultra-tier"))
        {
            plan = normalize_paid_tier_name(line);
        }
        if let Some(rest) = line
            .strip_prefix("Credits:")
            .or_else(|| line.strip_prefix("AI Credits:"))
        {
            let val = rest.trim();
            if !val.is_empty() {
                credits = Some(val.to_string());
            }
            continue;
        }
        if lower.starts_with("models within this group:") {
            let sub = line.split_once(':').map(|(_, r)| r.trim()).unwrap_or("");
            if let Some(grp) = current_group.as_mut() {
                if !sub.is_empty() {
                    grp.models_subtitle = Some(sub.to_string());
                }
            }
            continue;
        }

        // Inline TSV row from `agy usage`: "Gemini Models\tWeekly Limit Remaining\t38%\t2026-12-13T05:51:38Z"
        if line.contains('\t') {
            let cols: Vec<&str> = line.split('\t').map(str::trim).collect();
            if cols.len() >= 3 && !cols[0].is_empty() && !cols[1].is_empty() {
                let grp_name = cols[0].to_string();
                let lim_label = cols[1].to_string();
                let val_col = cols[2];
                let pct = extract_percent_from_str(val_col);
                let is_disabled = val_col.eq_ignore_ascii_case("disabled");
                if pct.is_some() || is_disabled {
                    let reset_text = cols
                        .get(3)
                        .copied()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned);
                    let item = UsageLimitItem {
                        label: lim_label,
                        remaining_percent: pct,
                        remaining_text: pct
                            .map(|p| format!("{p:.0}%"))
                            .or_else(|| is_disabled.then(|| "Disabled".to_string())),
                        reset_text,
                        status: if is_disabled {
                            "Disabled".to_string()
                        } else if pct.is_some_and(|p| p <= 0.0) {
                            "Quota exhausted".to_string()
                        } else {
                            "Quota available".to_string()
                        },
                    };
                    if let Some(existing) = groups
                        .iter_mut()
                        .find(|g| g.title.eq_ignore_ascii_case(&grp_name))
                    {
                        existing.limits.push(item);
                    } else {
                        groups.push(UsageGroup {
                            title: grp_name,
                            models_subtitle: None,
                            limits: vec![item],
                        });
                    }
                    continue;
                }
            }
        }

        // Table-style single row: "Gemini Models | Weekly | 100% | Resets ..." or multi-space columns
        if let Some(pct) = extract_percent_from_str(line) {
            if let Some(label) = pending_limit_label.take() {
                let grp = current_group.get_or_insert_with(|| UsageGroup {
                    title: "Model Quotas".to_string(),
                    models_subtitle: None,
                    limits: Vec::new(),
                });
                grp.limits.push(UsageLimitItem {
                    label,
                    remaining_percent: Some(pct),
                    remaining_text: Some(format!("{pct:.2}%")),
                    reset_text: extract_reset_clause(line),
                    status: if pct <= 0.0 {
                        "Quota exhausted".to_string()
                    } else {
                        "Quota available".to_string()
                    },
                });
                continue;
            }

            // Inline row like "Gemini Pro   Weekly   100%   Resets in 4d"
            let cols: Vec<&str> = line
                .split('|')
                .flat_map(|s| s.split("  "))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            let (grp_name, lim_label) = if cols.len() >= 3 {
                (cols[0].to_string(), cols[1].to_string())
            } else if let Some(first) = cols.first() {
                (
                    current_group
                        .as_ref()
                        .map(|g| g.title.clone())
                        .unwrap_or_else(|| (*first).to_string()),
                    (*first).to_string(),
                )
            } else {
                ("Model Quotas".to_string(), "Remaining Quota".to_string())
            };

            let reset_text = cols
                .iter()
                .find(|c| c.to_ascii_lowercase().contains("reset"))
                .map(|s| (*s).to_string())
                .or_else(|| extract_reset_clause(line));

            let item = UsageLimitItem {
                label: lim_label,
                remaining_percent: Some(pct),
                remaining_text: Some(format!("{pct:.2}%")),
                reset_text,
                status: if pct <= 0.0 {
                    "Quota exhausted".to_string()
                } else {
                    "Quota available".to_string()
                },
            };

            if let Some(existing) = groups
                .iter_mut()
                .find(|g| g.title.eq_ignore_ascii_case(&grp_name))
            {
                existing.limits.push(item);
            } else if current_group
                .as_ref()
                .is_some_and(|g| g.title.eq_ignore_ascii_case(&grp_name))
            {
                current_group.as_mut().unwrap().limits.push(item);
            } else {
                if let Some(prev) = current_group.take() {
                    if !prev.limits.is_empty() {
                        groups.push(prev);
                    }
                }
                current_group = Some(UsageGroup {
                    title: grp_name,
                    models_subtitle: None,
                    limits: vec![item],
                });
            }
            continue;
        }

        // Status / Reset line directly under a progress bar
        if lower.starts_with("quota ") || lower.starts_with("resets ") || lower.starts_with("reset ") {
            if let Some(grp) = current_group.as_mut() {
                if let Some(last_lim) = grp.limits.last_mut() {
                    if lower.starts_with("reset") {
                        last_lim.reset_text = Some(line.to_string());
                    } else {
                        last_lim.status = line.to_string();
                    }
                    continue;
                }
            }
        }

        // Limit heading (e.g., "Weekly Limit Remaining", "Five Hour Limit Remaining")
        if lower.contains("limit") || lower.contains("weekly") || lower.contains("five hour") || lower.contains("5-hour") || lower.contains("daily") {
            pending_limit_label = Some(line.to_string());
            continue;
        }

        // Group heading (e.g., "GEMINI MODELS", "CLAUDE AND GPT MODELS")
        let is_all_caps_heading = line.len() >= 4
            && line.chars().any(|c| c.is_ascii_alphabetic())
            && line
                .chars()
                .all(|c| !c.is_ascii_lowercase());
        if is_all_caps_heading || lower.ends_with(" models") {
            if let Some(prev) = current_group.take() {
                if !prev.limits.is_empty() {
                    groups.push(prev);
                }
            }
            current_group = Some(UsageGroup {
                title: line.to_string(),
                models_subtitle: None,
                limits: Vec::new(),
            });
            pending_limit_label = None;
        }
    }

    if let Some(last) = current_group {
        if !last.limits.is_empty() {
            groups.push(last);
        }
    }

    if plan.is_none() {
        let lower_all = clean.to_ascii_lowercase();
        if lower_all.contains("google ai ultra") || lower_all.contains("ultra plan") {
            plan = Some("Ultra".to_string());
        } else if lower_all.contains("google ai pro") || lower_all.contains("pro plan") {
            plan = Some("Pro".to_string());
        } else if lower_all.contains("enterprise") {
            plan = Some("Enterprise".to_string());
        }
    }

    UsageReport {
        account,
        plan,
        credits,
        groups,
        raw_text: Some(clean.trim().to_string()),
        fetched_at_epoch,
    }
}

fn extract_reset_clause(line: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let idx = lower.find("reset")?;
    let slice = line[idx..].trim();
    (!slice.is_empty()).then(|| slice.to_string())
}

pub fn is_benign_glog_noise_line(raw_line: &str) -> bool {
    let line = raw_line.trim();
    if line.is_empty() {
        return true;
    }
    if line.contains("Error:") || line.contains("FATAL") || line.contains("panic:") {
        return false;
    }
    if line.contains("logging before google.Init:")
        || line.contains("Initialized Android local timezone")
        || line.contains("server_zerog.go:")
    {
        return true;
    }
    // Standard glog INFO / WARNING prefix: `I1210 13:52:48.970854 ...` or `W1210 ...`
    let bytes = line.as_bytes();
    if bytes.len() >= 18
        && matches!(bytes[0], b'I' | b'W')
        && bytes[1..5].iter().all(|b| b.is_ascii_digit())
        && bytes[5] == b' '
        && line.contains(".go:")
    {
        return true;
    }
    false
}

pub fn clean_agy_error_text(raw: &str) -> String {
    let stripped = strip_ansi(raw);
    let mut kept_lines: Vec<String> = Vec::new();
    let mut saw_benign_noise = false;

    for raw_line in stripped.lines() {
        let mut line = raw_line.trim().to_string();
        if line.is_empty() {
            continue;
        }
        // Strip internal glog startup noise e.g.
        // "ERROR: logging before google.Init: I1210 08:52:48.970854 1 server_zerog.go:66] Initialized Android local timezone to Asia/Jakarta Error: ..."
        if line.contains("logging before google.Init:") || line.contains("server_zerog.go:") {
            saw_benign_noise = true;
            if let Some(pos) = line.find("Error:") {
                line = line[pos..].trim().to_string();
            } else {
                continue;
            }
        } else if is_benign_glog_noise_line(&line) {
            saw_benign_noise = true;
            continue;
        }
        if line.starts_with("Initialized Android local timezone") {
            saw_benign_noise = true;
            continue;
        }
        if let Some(rest) = line.strip_prefix("Error:") {
            line = rest.trim().to_string();
        }
        if !line.is_empty() {
            kept_lines.push(line);
        }
    }

    let joined = kept_lines.join("\n").trim().to_string();
    if joined.is_empty() {
        if saw_benign_noise {
            String::new()
        } else {
            stripped.trim().to_string()
        }
    } else {
        joined
    }
}

pub fn extract_verification_url(raw: &str) -> Option<String> {
    let stripped = strip_ansi(raw);
    let mut fallback_url: Option<String> = None;
    for tok in stripped.split_whitespace() {
        let clean = tok.trim_matches(|c: char| {
            matches!(c, '"' | '\'' | '(' | ')' | '<' | '>' | ',' | ';' | '[' | ']' | '.')
        });
        if !clean.starts_with("https://") {
            continue;
        }
        let Ok(parsed) = Url::parse(clean) else {
            continue;
        };
        let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
        let url_str: String = parsed.into();
        if host == "accounts.google.com"
            || host.ends_with(".google.com")
            || host == "antigravity.google"
            || host.ends_with(".antigravity.google")
        {
            return Some(url_str);
        }
        if fallback_url.is_none() {
            fallback_url = Some(url_str);
        }
    }
    fallback_url
}

#[derive(Default, Debug)]
struct GoogleProfileHints {
    access_token: Option<String>,
    email: Option<String>,
    display_name: Option<String>,
    avatar_url: Option<String>,
    subscription_tier: Option<String>,
}

fn is_allowed_google_avatar_url(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    host == "googleusercontent.com"
        || host.ends_with(".googleusercontent.com")
        || host == "google.com"
        || host.ends_with(".google.com")
}

fn normalize_google_avatar_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains("googleusercontent.com") && !trimmed.contains("=s") {
        format!("{trimmed}=s96-c")
    } else {
        trimmed.to_string()
    }
}

fn discover_native_google_profile_hints(
    home_dir: &Path,
    xdg_config_home: &Path,
    own_creds_path: &Path,
) -> GoogleProfileHints {
    let mut hints = GoogleProfileHints::default();
    let candidate_roots = [
        home_dir.join(".gemini"),
        home_dir.join(".antigravity"),
        home_dir.join(".config"),
        home_dir.join(".local/share"),
        home_dir.join(".cache"),
        xdg_config_home.to_path_buf(),
    ];

    let own_canon = fs::canonicalize(own_creds_path).ok();
    let mut files: Vec<(SystemTime, PathBuf)> = Vec::new();
    let mut visited_dirs = 0usize;

    for root in candidate_roots {
        if !root.is_dir() {
            continue;
        }
        let mut stack = vec![(root, 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            if depth > 4 || visited_dirs > 96 {
                break;
            }
            visited_dirs += 1;
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if ft.is_symlink() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if ft.is_dir() {
                    if matches!(
                        name.as_str(),
                        "codedroid" | "node_modules" | ".git" | "logs" | "tmp" | "cache"
                    ) {
                        continue;
                    }
                    stack.push((path, depth + 1));
                    continue;
                }
                if !ft.is_file() {
                    continue;
                }
                if let Some(ref own) = own_canon {
                    if fs::canonicalize(&path).ok().as_ref() == Some(own) {
                        continue;
                    }
                }
                let looks_auth = name.ends_with(".json")
                    || name.contains("auth")
                    || name.contains("token")
                    || name.contains("cred")
                    || name.contains("keyring")
                    || name.contains("account");
                if !looks_auth {
                    continue;
                }
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                if meta.len() == 0 || meta.len() > 512 * 1024 {
                    continue;
                }
                let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                files.push((mtime, path));
            }
        }
    }

    // Prefer the most recently modified credential files first.
    files.sort_by(|a, b| b.0.cmp(&a.0));

    for (_, path) in files.into_iter().take(48) {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            extract_google_hints_from_value(&val, &mut hints, 0);
        }
        if hints.access_token.is_some()
            && hints.avatar_url.is_some()
            && hints.email.is_some()
            && hints.display_name.is_some()
        {
            break;
        }
    }

    hints
}

fn extract_google_hints_from_value(
    val: &serde_json::Value,
    hints: &mut GoogleProfileHints,
    depth: usize,
) {
    if depth > 5 {
        return;
    }
    match val {
        serde_json::Value::Object(map) => {
            for (k, v) in map {
                let kl = k.to_ascii_lowercase();
                if let Some(s) = v.as_str() {
                    let st = s.trim();
                    if st.is_empty() {
                        continue;
                    }
                    if hints.access_token.is_none()
                        && (kl == "access_token" || kl == "accesstoken" || kl == "token")
                        && st.starts_with("ya29.")
                    {
                        hints.access_token = Some(st.to_string());
                    } else if (kl == "id_token" || kl == "idtoken") && st.contains('.') {
                        if let Some(claims) = parse_jwt_claims(st) {
                            if hints.email.is_none() {
                                hints.email = claims.email;
                            }
                            if hints.display_name.is_none() {
                                hints.display_name = claims.display_name;
                            }
                            if hints.avatar_url.is_none() {
                                hints.avatar_url = claims.avatar_url;
                            }
                        }
                    } else if hints.avatar_url.is_none()
                        && matches!(
                            kl.as_str(),
                            "picture" | "avatar_url" | "avatarurl" | "photo_url" | "profile_picture_url"
                        )
                        && is_allowed_google_avatar_url(st)
                    {
                        hints.avatar_url = Some(st.to_string());
                    } else if hints.email.is_none()
                        && matches!(kl.as_str(), "email" | "user_email" | "account")
                        && st.contains('@')
                    {
                        hints.email = Some(st.to_string());
                    } else if hints.subscription_tier.is_none()
                        && matches!(
                            kl.as_str(),
                            "usertier"
                                | "user_tier"
                                | "tierdisplayname"
                                | "tier_display_name"
                                | "subscription_tier"
                                | "current_tier"
                                | "plan"
                                | "plan_name"
                                | "tier"
                        )
                    {
                        if let Some(norm) = normalize_paid_tier_name(st) {
                            hints.subscription_tier = Some(norm);
                        }
                    } else if hints.display_name.is_none()
                        && matches!(kl.as_str(), "name" | "display_name" | "displayname" | "given_name")
                        && !st.contains('@')
                    {
                        hints.display_name = Some(st.to_string());
                    } else if st.starts_with('{') && st.ends_with('}') {
                        if let Ok(nested) = serde_json::from_str::<serde_json::Value>(st) {
                            extract_google_hints_from_value(&nested, hints, depth + 1);
                        }
                    } else if st.len() >= 24 && st.len() <= 64 * 1024 && !st.contains(' ') {
                        // `authstore.encodeValue` base64-encodes non-JSON payloads; decode safely.
                        if let Some(decoded) = try_decode_base64_json(st) {
                            extract_google_hints_from_value(&decoded, hints, depth + 1);
                        }
                    }
                } else if v.is_object() || v.is_array() {
                    extract_google_hints_from_value(v, hints, depth + 1);
                }
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr.iter().take(32) {
                extract_google_hints_from_value(item, hints, depth + 1);
            }
        }
        _ => {}
    }
}

fn try_decode_base64_json(raw: &str) -> Option<serde_json::Value> {
    let bytes = STANDARD
        .decode(raw)
        .or_else(|_| STANDARD_NO_PAD.decode(raw))
        .or_else(|_| URL_SAFE_NO_PAD.decode(raw))
        .ok()?;
    if bytes.is_empty() || bytes[0] != b'{' {
        return None;
    }
    serde_json::from_slice::<serde_json::Value>(&bytes).ok()
}

fn avatar_files(agy_config_dir: &Path) -> (PathBuf, PathBuf) {
    (
        agy_config_dir.join("avatar.img"),
        agy_config_dir.join("avatar.meta"),
    )
}

fn is_usage_cache_fresh(report: &UsageReport, fetched_at: Instant, ttl_secs: u64) -> bool {
    if report.fetched_at_epoch > 0 {
        unix_now_secs().saturating_sub(report.fetched_at_epoch) < ttl_secs
    } else {
        fetched_at.elapsed() < Duration::from_secs(ttl_secs)
    }
}

fn load_cached_usage_from_disk(agy_config_dir: &Path) -> Option<UsageReport> {
    let path = agy_config_dir.join("usage-cache.json");
    let raw = fs::read_to_string(path).ok()?;
    let report: UsageReport = serde_json::from_str(&raw).ok()?;
    if report.groups.is_empty() && report.raw_text.is_none() {
        return None;
    }
    Some(report)
}

fn save_cached_usage_to_disk(agy_config_dir: &Path, report: &UsageReport) {
    if report.groups.is_empty() && report.raw_text.is_none() {
        return;
    }
    let path = agy_config_dir.join("usage-cache.json");
    if let Ok(encoded) = serde_json::to_vec(report) {
        let _ = write_private_file(&path, &encoded);
    }
}

fn load_cached_avatar_from_disk(agy_config_dir: &Path) -> Option<CachedAvatar> {
    let (img_path, meta_path) = avatar_files(agy_config_dir);
    let meta_raw = fs::read_to_string(&meta_path).ok()?;
    let meta: serde_json::Value = serde_json::from_str(&meta_raw).ok()?;
    let source_url = meta.get("source_url")?.as_str()?.to_string();
    let content_type = meta.get("content_type")?.as_str()?.to_string();
    let tag = meta.get("tag")?.as_str()?.to_string();
    let bytes = fs::read(&img_path).ok()?;
    if bytes.is_empty() || bytes.len() > MAX_AVATAR_BYTES {
        return None;
    }
    Some(CachedAvatar {
        source_url,
        content_type,
        bytes,
        tag,
    })
}

fn save_cached_avatar_to_disk(agy_config_dir: &Path, cached: &CachedAvatar) {
    let (img_path, meta_path) = avatar_files(agy_config_dir);
    let _ = write_private_file(&img_path, &cached.bytes);
    let meta = json!({
        "source_url": cached.source_url,
        "content_type": cached.content_type,
        "tag": cached.tag,
    });
    if let Ok(encoded) = serde_json::to_vec(&meta) {
        let _ = write_private_file(&meta_path, &encoded);
    }
}

fn clear_cached_avatar_files(agy_config_dir: &Path) {
    let (img_path, meta_path) = avatar_files(agy_config_dir);
    let _ = shred_and_remove_file(&img_path);
    let _ = shred_and_remove_file(&meta_path);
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
    use crate::config::{generate_hex_token, EnginePathsInput};

    fn make_test_config(with_oauth: bool) -> (std::path::PathBuf, Arc<EngineConfig>) {
        let base = std::env::temp_dir().join(format!("codedroid-auth-{}", generate_hex_token(6)));
        let cfg_dir = base.join("prefix/etc/codedroid");
        fs::create_dir_all(&cfg_dir).unwrap();
        if with_oauth {
            fs::write(
                cfg_dir.join("oauth.json"),
                r#"{
                    "client_id": "codedroid-mobile",
                    "auth_endpoint": "https://auth.example.com/authorize",
                    "token_endpoint": "https://auth.example.com/token"
                }"#,
            )
            .unwrap();
        }
        let (cfg, _) = EngineConfig::initialize(EnginePathsInput {
            native_lib_dir: base.join("jni"),
            prefix_dir: base.join("prefix"),
            web_root_dir: base.join("web"),
            extensions_dir: base.join("ext"),
            default_workspace_dir: base.join("ws"),
        })
        .unwrap();
        (base, Arc::new(cfg))
    }

    #[test]
    fn parses_native_agy_usage_envelope_and_text_quotas() {
        let envelope = r#"{
            "status": "SUCCESS",
            "response": "Models & Quota\nAccount: dev@gmail.com\nPlan: Google AI Pro\n\nGEMINI MODELS\nModels within this group: Gemini Flash, Gemini Pro\n\nWeekly Limit Remaining\n[██████████] 100.00%\nQuota available\n\nFive Hour Limit Remaining\n[██████████] 82.50%\nResets in 3h 15m\n\nCLAUDE AND GPT MODELS\nModels within this group: Claude Opus, Claude Sonnet\n\nWeekly Limit Remaining\n[██████████] 100.00%\nQuota available\n"
        }"#;
        let report = parse_usage_report(envelope);
        assert_eq!(report.account.as_deref(), Some("dev@gmail.com"));
        assert_eq!(report.plan.as_deref(), Some("Pro"));
        assert_eq!(report.groups.len(), 2);
        assert_eq!(report.groups[0].title, "GEMINI MODELS");
        assert_eq!(
            report.groups[0].models_subtitle.as_deref(),
            Some("Gemini Flash, Gemini Pro")
        );
        assert_eq!(report.groups[0].limits.len(), 2);
        assert_eq!(report.groups[0].limits[0].remaining_percent, Some(100.0));
        assert_eq!(report.groups[0].limits[1].remaining_percent, Some(82.5));
        assert_eq!(
            report.groups[0].limits[1].reset_text.as_deref(),
            Some("Resets in 3h 15m")
        );
    }

    #[test]
    fn pkce_s256_matches_rfc7636_vector() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            compute_s256_challenge(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[tokio::test]
    async fn start_login_generates_pkce_url_and_rejects_foreign_redirect() {
        let (base, cfg) = make_test_config(true);
        let auth = Arc::new(AuthManager::new(cfg).unwrap());

        let resp = auth
            .start_login(LoginRequest {
                redirect_mode: RedirectMode::DeepLink,
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(resp.auth_url.contains("code_challenge_method=S256"));
        assert!(resp.auth_url.contains("client_id=codedroid-mobile"));
        assert!(resp.state.is_some());

        let rejected = auth
            .start_login(LoginRequest {
                redirect_uri: Some("https://evil.example.com/steal".to_string()),
                ..Default::default()
            })
            .await;
        assert!(matches!(rejected, Err(AuthError::InvalidRedirectUri(_))));

        let _ = fs::remove_dir_all(&base);
    }

    #[tokio::test]
    async fn import_export_and_logout_lifecycle_rejects_api_keys() {
        let (base, cfg) = make_test_config(false);
        let auth = AuthManager::new(cfg.clone()).unwrap();

        assert!(matches!(
            auth.ensure_valid_session().await,
            Err(AuthError::NotAuthenticated)
        ));

        let api_key_err = auth
            .import_credentials_json(r#"{"auth_type":"api_key","access_token":"sk-raw"}"#)
            .await;
        assert!(matches!(api_key_err, Err(AuthError::InvalidCredentials(_))));

        let exp = unix_now_secs() + 3600;
        let payload = format!(
            r#"{{"auth_type":"subscription_oauth","access_token":"tok-123","refresh_token":"ref-456","expires_at_epoch":{exp},"email":"dev@example.com","subscription_tier":"pro"}}"#
        );
        let status = auth.import_credentials_json(&payload).await.unwrap();
        assert!(status.authenticated);
        assert_eq!(status.email.as_deref(), Some("dev@example.com"));
        assert_eq!(status.subscription_tier.as_deref(), Some("pro"));
        assert!(cfg.agy_credentials_path.is_file());

        let exported = auth.export_credentials_json().await.unwrap().unwrap();
        assert!(exported.contains("ref-456"));

        let after_logout = auth.logout().await.unwrap();
        assert!(!after_logout.authenticated);
        assert!(!cfg.agy_credentials_path.exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn parses_printmode_quota_json_groups_and_buckets() {
        let json = r#"{
            "account": "dev@gmail.com",
            "tier": "Google AI Ultra",
            "credits": { "remaining_credits": 2500 },
            "quota": {
                "groups": [
                    {
                        "name": "GEMINI MODELS",
                        "models": ["Gemini 4 Neon", "Gemini 3.1 Pro"],
                        "buckets": [
                            { "label": "Weekly Limit Remaining", "remaining_percentage": 96.5, "reset_time": "Resets in 5d" },
                            { "label": "Five Hour Limit Remaining", "remaining_percentage": 80.0, "reset_time": "Resets in 4h 20m" }
                        ]
                    },
                    {
                        "name": "CLAUDE AND GPT MODELS",
                        "models": ["Claude Sonnet 4.6", "Claude Opus 4.6"],
                        "buckets": [
                            { "label": "Weekly Limit Remaining", "remaining_percentage": 100.0 }
                        ]
                    }
                ]
            }
        }"#;
        let report = parse_usage_report(json);
        assert_eq!(report.account.as_deref(), Some("dev@gmail.com"));
        assert_eq!(report.plan.as_deref(), Some("Ultra"));
        assert_eq!(report.credits.as_deref(), Some("2500"));
        assert_eq!(report.groups.len(), 2);
        assert_eq!(report.groups[0].title, "GEMINI MODELS");
        assert_eq!(
            report.groups[0].models_subtitle.as_deref(),
            Some("Gemini 4 Neon, Gemini 3.1 Pro")
        );
        assert_eq!(report.groups[0].limits.len(), 2);
        assert_eq!(report.groups[0].limits[0].remaining_percent, Some(96.5));
        assert_eq!(
            report.groups[0].limits[0].reset_text.as_deref(),
            Some("Resets in 5d")
        );
    }

    #[test]
    fn cleans_glog_noise_and_extracts_eligibility_verify_url() {
        let raw = "ERROR: logging before google.Init: I1210 08:52:48.970854 1 server_zerog.go:66] Initialized Android local timezone to Asia/Jakarta Error: Eligibility check failed: Your current account is not eligible for Antigravity. Verify your account to continue. Please verify your account in your browser to continue: https://accounts.google.com/v3/signin/continue?plt=abc&sarp=1";
        let cleaned = clean_agy_error_text(raw);
        assert!(!cleaned.contains("logging before google.Init"));
        assert!(!cleaned.contains("server_zerog.go"));
        assert!(cleaned.starts_with("Eligibility check failed:"));
        assert_eq!(
            extract_verification_url(raw).as_deref(),
            Some("https://accounts.google.com/v3/signin/continue?plt=abc&sarp=1")
        );
    }

    #[test]
    fn extracts_google_profile_hints_from_nested_and_base64_filestore() {
        let inner = r#"{"access_token":"ya29.test_token_123","email":"yasin@gmail.com","name":"Muhammad Yasin","picture":"https://lh3.googleusercontent.com/a/test-photo"}"#;
        let encoded = STANDARD.encode(inner.as_bytes());
        let val = serde_json::json!({
            "google_credentials": encoded
        });
        let mut hints = GoogleProfileHints::default();
        extract_google_hints_from_value(&val, &mut hints, 0);
        assert_eq!(hints.access_token.as_deref(), Some("ya29.test_token_123"));
        assert_eq!(hints.email.as_deref(), Some("yasin@gmail.com"));
        assert_eq!(hints.display_name.as_deref(), Some("Muhammad Yasin"));
        assert_eq!(
            hints.avatar_url.as_deref(),
            Some("https://lh3.googleusercontent.com/a/test-photo")
        );
    }

    #[test]
    fn parses_your_plan_pro_and_g1_pro_tier_from_usage_and_filestore() {
        let plain = "Account: yasin@gmail.com\nYour Plan: Google AI Pro\n\nGEMINI MODELS\nWeekly Limit Remaining: 98.00%\n";
        let report = parse_usage_report(plain);
        assert_eq!(report.account.as_deref(), Some("yasin@gmail.com"));
        assert_eq!(report.plan.as_deref(), Some("Pro"));

        let state_json = serde_json::json!({
            "userTier": "g1-pro-tier",
            "email": "yasin@gmail.com"
        });
        let mut hints = GoogleProfileHints::default();
        extract_google_hints_from_value(&state_json, &mut hints, 0);
        assert_eq!(hints.subscription_tier.as_deref(), Some("Pro"));
    }

    #[test]
    fn extracts_acp_v15_object_tier_and_google_oauth_url() {
        let res = serde_json::json!({
            "_meta": {
                "antigravity": {
                    "tier": {
                        "name": "Google AI Pro",
                        "id": "g1-pro-tier",
                        "upgradeUri": "https://antigravity.google/g1-upgrade"
                    }
                }
            }
        });
        assert_eq!(extract_acp_meta_tier(&res).as_deref(), Some("Pro"));

        let line = r#"Open this URL: "https://accounts.google.com/o/oauth2/v2/auth?client_id=abc&redirect_uri=http%3A%2F%2F127.0.0.1%3A9999""#;
        assert_eq!(
            extract_google_oauth_url(line).as_deref(),
            Some("https://accounts.google.com/o/oauth2/v2/auth?client_id=abc&redirect_uri=http%3A%2F%2F127.0.0.1%3A9999")
        );
        assert!(extract_google_oauth_url("https://antigravity.google/g1-upgrade").is_none());

        let tail = std::sync::Mutex::new(vec![
            "I1210 13:00:10.872 1 serve.go:30] Starting ACP server".to_string(),
            "Error: failed to bind loopback listener".to_string(),
        ]);
        let detail = format_acp_failure_detail("native agy ACP server failed to initialize", None, &tail);
        assert!(detail.contains("native agy ACP server failed to initialize"));
        assert!(detail.contains("failed to bind loopback listener"));

        // Pure glog Android timezone noise must clean to empty string (never leak into UI stderr).
        let pure_noise = "ERROR: logging before google.Init: I1210 13:52:48.970854 1 server_zerog.go:66] Initialized Android local timezone to Asia/Jakarta\n";
        assert_eq!(clean_agy_error_text(pure_noise), "");

        // v1.5.27 `agy usage --json` structured `command.data.groups` envelope.
        let v15_usage = r#"{
            "status":"SUCCESS",
            "response":"Gemini Models\tWeekly Limit Remaining\t38%\t2026-12-13T05:51:38Z\n",
            "command":{
                "name":"usage",
                "data":{
                    "groups":[
                        {
                            "name":"Gemini Models",
                            "description":"Models within this group: Gemini 4 Neon, Gemini 4 Carbon",
                            "buckets":[
                                {"id":"gemini-weekly","name":"Weekly Limit Remaining","description":"Refreshes in 2 days, 22 hours.","remaining_fraction":0.3802,"reset_time":"2026-12-13T05:51:38Z"}
                            ]
                        }
                    ]
                }
            }
        }"#;
        let parsed = parse_usage_report(v15_usage);
        assert_eq!(parsed.groups.len(), 1);
        assert_eq!(parsed.groups[0].title, "Gemini Models");
        assert_eq!(
            parsed.groups[0].models_subtitle.as_deref(),
            Some("Gemini 4 Neon, Gemini 4 Carbon")
        );
        assert_eq!(
            parsed.groups[0].limits[0].reset_text.as_deref(),
            Some("2026-12-13T05:51:38Z")
        );
        assert!((parsed.groups[0].limits[0].remaining_percent.unwrap() - 38.02).abs() < 0.05);

        // Disk usage cache round-trip and epoch TTL freshness across restarts.
        let tmp_dir = std::env::temp_dir().join(format!("singularity-usage-cache-{}", generate_hex_token(6)));
        let _ = fs::create_dir_all(&tmp_dir);
        let mut stale_report = parsed.clone();
        stale_report.fetched_at_epoch = unix_now_secs().saturating_sub(600);
        save_cached_usage_to_disk(&tmp_dir, &stale_report);
        let reloaded = load_cached_usage_from_disk(&tmp_dir).expect("reloaded usage cache");
        assert_eq!(reloaded.groups.len(), 1);
        assert!(!is_usage_cache_fresh(&reloaded, Instant::now(), 90));

        let mut fresh_report = parsed;
        fresh_report.fetched_at_epoch = unix_now_secs();
        assert!(is_usage_cache_fresh(&fresh_report, Instant::now(), 90));
        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
