use anyhow::{anyhow, Context, Result};
use axum::{
    extract::{Request, State},
    http::{header, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use rand::{rngs::OsRng, RngCore};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fmt, fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU16, Ordering},
        Arc,
    },
};
use subtle::ConstantTimeEq;
use tokio::process::Command;
use url::Url;

pub const DEFAULT_BIND_HOST: &str = "127.0.0.1";
pub const SESSION_COOKIE_NAME: &str = "codedroid_token";
pub const DEFAULT_DEEP_LINK_REDIRECT: &str = "codedroid://auth/callback";
pub const DEFAULT_OAUTH_SCOPES: &str = "openid email profile offline_access";
pub const NODE_MAX_OLD_SPACE_MB: &str = "256";

/// Environment variables carrying raw pay-as-you-go API keys that are stripped
/// whenever `agy` runs so inference consumes only the subscription OAuth session.
pub const STRIPPED_API_KEY_ENV_VARS: &[&str] = &[
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "AGY_API_KEY",
];

const MANAGED_NATIVE_BINARIES: &[(&str, &str)] = &[
    ("node", "libnode.so"),
    ("rg", "librg.so"),
    ("git", "libgit.so"),
    ("bash", "libbash.so"),
    ("pkg", "libpkg.so"),
    ("apt", "libpkg.so"),
    ("apt-get", "libpkg.so"),
    ("dpkg", "libpkg.so"),
    ("curl", "libcurl_bin.so"),
    ("tar", "libtar.so"),
    ("gzip", "libgzip.so"),
    ("xz", "libxz.so"),
    ("zstd", "libzstd_bin.so"),
    ("busybox", "libbusybox.so"),
    ("sh", "libbusybox.so"),
    ("ls", "libbusybox.so"),
    ("cat", "libbusybox.so"),
    ("cp", "libbusybox.so"),
    ("mv", "libbusybox.so"),
    ("rm", "libbusybox.so"),
    ("mkdir", "libbusybox.so"),
    ("rmdir", "libbusybox.so"),
    ("touch", "libbusybox.so"),
    ("chmod", "libbusybox.so"),
    ("ln", "libbusybox.so"),
    ("grep", "libbusybox.so"),
    ("egrep", "libbusybox.so"),
    ("fgrep", "libbusybox.so"),
    ("find", "libbusybox.so"),
    ("sed", "libbusybox.so"),
    ("awk", "libbusybox.so"),
    ("head", "libbusybox.so"),
    ("tail", "libbusybox.so"),
    ("wc", "libbusybox.so"),
    ("pwd", "libbusybox.so"),
    ("clear", "libbusybox.so"),
    ("which", "libbusybox.so"),
    ("uname", "libbusybox.so"),
    ("ps", "libbusybox.so"),
    ("top", "libbusybox.so"),
    ("env", "libbusybox.so"),
    ("id", "libbusybox.so"),
    ("echo", "libbusybox.so"),
    ("printf", "libbusybox.so"),
    ("tr", "libbusybox.so"),
    ("cut", "libbusybox.so"),
    ("sort", "libbusybox.so"),
    ("uniq", "libbusybox.so"),
    ("xargs", "libbusybox.so"),
    ("dirname", "libbusybox.so"),
    ("basename", "libbusybox.so"),
    ("realpath", "libbusybox.so"),
    ("readlink", "libbusybox.so"),
    ("stat", "libbusybox.so"),
    ("du", "libbusybox.so"),
    ("df", "libbusybox.so"),
    ("free", "libbusybox.so"),
    ("uptime", "libbusybox.so"),
    ("whoami", "libbusybox.so"),
    ("hostname", "libbusybox.so"),
    ("date", "libbusybox.so"),
    ("sleep", "libbusybox.so"),
    ("kill", "libbusybox.so"),
    ("pkill", "libbusybox.so"),
    ("tee", "libbusybox.so"),
    ("diff", "libbusybox.so"),
    ("vi", "libbusybox.so"),
    ("less", "libbusybox.so"),
    ("more", "libbusybox.so"),
    ("md5sum", "libbusybox.so"),
    ("sha256sum", "libbusybox.so"),
    ("base64", "libbusybox.so"),
    ("unzip", "libbusybox.so"),
    ("mktemp", "libbusybox.so"),
    ("wget", "libbusybox.so"),
    ("python3", "libpython3.so"),
    ("python", "libpython3.so"),
    ("go", "libgo.so"),
    ("gofmt", "libgofmt.so"),
    ("yaegi", "libyaegi.so"),
    ("xdg-open", "libxdgopen.so"),
    ("termux-open-url", "libxdgopen.so"),
];

const GO_TOOL_BINARIES: &[(&str, &str)] = &[
    ("compile", "libgo_compile.so"),
    ("link", "libgo_link.so"),
    ("asm", "libgo_asm.so"),
    ("vet", "libgo_vet.so"),
];

const GIT_HTTP_HELPER_LIB: &str = "libgitremotehttp.so";

const AGY_NATIVE_LIB: &str = "libagy.so";
const XDGOPEN_NATIVE_LIB: &str = "libxdgopen.so";
const NO_PROXY_VALUE: &str = "127.0.0.1,localhost,::1";

const AGY_JS_CANDIDATES: &[&str] = &[
    "bin/agy.js",
    "bin/agy.mjs",
    "bin/agy.cjs",
    "dist/cli.js",
    "dist/index.js",
    "cli.js",
    "index.js",
];

#[derive(Debug, Clone)]
pub struct EnginePathsInput {
    pub native_lib_dir: PathBuf,
    pub prefix_dir: PathBuf,
    pub web_root_dir: PathBuf,
    pub extensions_dir: PathBuf,
    pub default_workspace_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthConfig {
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub auth_endpoint: Option<String>,
    #[serde(default)]
    pub token_endpoint: Option<String>,
    #[serde(default)]
    pub userinfo_endpoint: Option<String>,
    #[serde(default)]
    pub revoke_endpoint: Option<String>,
    #[serde(default = "default_redirect_uri")]
    pub redirect_uri: String,
    #[serde(default = "default_scopes")]
    pub scopes: String,
    #[serde(default)]
    pub extra_params: BTreeMap<String, String>,
}

fn default_redirect_uri() -> String {
    DEFAULT_DEEP_LINK_REDIRECT.to_string()
}

fn default_scopes() -> String {
    DEFAULT_OAUTH_SCOPES.to_string()
}

impl Default for OAuthConfig {
    fn default() -> Self {
        Self {
            client_id: None,
            auth_endpoint: None,
            token_endpoint: None,
            userinfo_endpoint: None,
            revoke_endpoint: None,
            redirect_uri: default_redirect_uri(),
            scopes: default_scopes(),
            extra_params: BTreeMap::new(),
        }
    }
}

impl OAuthConfig {
    pub fn load(config_path: &Path) -> Result<Self> {
        let mut cfg = if config_path.is_file() {
            let raw = fs::read_to_string(config_path).with_context(|| {
                format!("Failed to read OAuth configuration at {}", config_path.display())
            })?;
            serde_json::from_str::<OAuthConfig>(&raw).with_context(|| {
                format!("Failed to parse OAuth configuration JSON at {}", config_path.display())
            })?
        } else {
            Self::default()
        };

        apply_opt_env(&mut cfg.client_id, "CODEDROID_OAUTH_CLIENT_ID");
        apply_opt_env(&mut cfg.auth_endpoint, "CODEDROID_OAUTH_AUTH_ENDPOINT");
        apply_opt_env(&mut cfg.token_endpoint, "CODEDROID_OAUTH_TOKEN_ENDPOINT");
        apply_opt_env(&mut cfg.userinfo_endpoint, "CODEDROID_OAUTH_USERINFO_ENDPOINT");
        apply_opt_env(&mut cfg.revoke_endpoint, "CODEDROID_OAUTH_REVOKE_ENDPOINT");

        if let Some(redirect) = read_non_empty_env("CODEDROID_OAUTH_REDIRECT_URI") {
            cfg.redirect_uri = redirect;
        }
        if let Some(scopes) = read_non_empty_env("CODEDROID_OAUTH_SCOPES") {
            cfg.scopes = scopes;
        }

        for (label, value) in [
            ("auth_endpoint", cfg.auth_endpoint.as_deref()),
            ("token_endpoint", cfg.token_endpoint.as_deref()),
            ("userinfo_endpoint", cfg.userinfo_endpoint.as_deref()),
            ("revoke_endpoint", cfg.revoke_endpoint.as_deref()),
        ] {
            if let Some(url_str) = value {
                validate_endpoint_url(label, url_str)?;
            }
        }

        if cfg.redirect_uri.trim().is_empty() {
            cfg.redirect_uri = default_redirect_uri();
        }
        if cfg.scopes.trim().is_empty() {
            cfg.scopes = default_scopes();
        }

        Ok(cfg)
    }

    pub fn is_pkce_configured(&self) -> bool {
        self.client_id.as_deref().is_some_and(|s| !s.trim().is_empty())
            && self.auth_endpoint.as_deref().is_some_and(|s| !s.trim().is_empty())
            && self.token_endpoint.as_deref().is_some_and(|s| !s.trim().is_empty())
    }
}

pub fn validate_endpoint_url(label: &str, raw: &str) -> Result<Url> {
    let parsed = Url::parse(raw.trim())
        .with_context(|| format!("Invalid URL for OAuth {label}: {raw}"))?;
    let is_https = parsed.scheme() == "https";
    let is_loopback_http = parsed.scheme() == "http"
        && matches!(
            parsed.host_str(),
            Some("127.0.0.1") | Some("localhost") | Some("[::1]")
        );
    if !is_https && !is_loopback_http {
        return Err(anyhow!(
            "OAuth {label} must use HTTPS (or loopback HTTP for local testing)"
        ));
    }
    Ok(parsed)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum BinaryLinkStatus {
    Linked {
        name: String,
        link_path: PathBuf,
        target_path: PathBuf,
    },
    Wrapped {
        name: String,
        wrapper_path: PathBuf,
        mode: AgyRuntimeMode,
    },
    Missing {
        name: String,
        expected_target: PathBuf,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgyRuntimeMode {
    NativeBinary {
        binary_path: PathBuf,
    },
    NodeEntrypoint {
        node_path: PathBuf,
        script_path: PathBuf,
    },
    PendingExtraction {
        expected_native: PathBuf,
        expected_bundle_dir: PathBuf,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BootstrapReport {
    pub prefix_dir: PathBuf,
    pub bin_dir: PathBuf,
    pub xdg_config_home: PathBuf,
    pub agy_credentials_path: PathBuf,
    pub attachments_dir: PathBuf,
    pub agy_mode: AgyRuntimeMode,
    pub binaries: Vec<BinaryLinkStatus>,
}

pub struct EngineConfig {
    pub bind_host: String,
    pub native_lib_dir: PathBuf,
    pub prefix_dir: PathBuf,
    pub bin_dir: PathBuf,
    pub etc_dir: PathBuf,
    pub lib_dir: PathBuf,
    pub xdg_config_home: PathBuf,
    pub agy_config_dir: PathBuf,
    pub agy_credentials_path: PathBuf,
    pub agy_runtime_dir: PathBuf,
    pub auth_bin_dir: PathBuf,
    pub codedroid_config_dir: PathBuf,
    pub oauth_config_path: PathBuf,
    pub preferences_path: PathBuf,
    pub runtime_env_path: PathBuf,
    pub profile_path: PathBuf,
    pub home_dir: PathBuf,
    pub tmp_dir: PathBuf,
    pub attachments_dir: PathBuf,
    pub termux_usr_dir: PathBuf,
    pub web_root_dir: PathBuf,
    pub extensions_dir: PathBuf,
    pub default_workspace_dir: PathBuf,
    pub oauth: OAuthConfig,
    session_token: String,
    session_token_digest: [u8; 32],
    proxy_token: String,
    bound_port: AtomicU16,
    proxy_port: AtomicU16,
}

impl fmt::Debug for EngineConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EngineConfig")
            .field("bind_host", &self.bind_host)
            .field("bound_port", &self.bound_port())
            .field("native_lib_dir", &self.native_lib_dir)
            .field("prefix_dir", &self.prefix_dir)
            .field("xdg_config_home", &self.xdg_config_home)
            .field("web_root_dir", &self.web_root_dir)
            .field("extensions_dir", &self.extensions_dir)
            .field("default_workspace_dir", &self.default_workspace_dir)
            .field("session_token", &"[REDACTED]")
            .finish()
    }
}

impl EngineConfig {
    pub fn initialize(input: EnginePathsInput) -> Result<(Self, BootstrapReport)> {
        let prefix_dir = normalize_absolute(&input.prefix_dir)?;
        let native_lib_dir = normalize_absolute(&input.native_lib_dir)?;
        let web_root_dir = normalize_absolute(&input.web_root_dir)?;
        let extensions_dir = normalize_absolute(&input.extensions_dir)?;
        let default_workspace_dir = normalize_absolute(&input.default_workspace_dir)?;

        let bin_dir = prefix_dir.join("bin");
        let etc_dir = prefix_dir.join("etc");
        let lib_dir = prefix_dir.join("lib");
        let xdg_config_home = etc_dir.clone();
        let agy_config_dir = xdg_config_home.join("agy");
        let agy_credentials_path = agy_config_dir.join("credentials.json");
        let agy_runtime_dir = lib_dir.join("agy");
        let auth_bin_dir = lib_dir.join("auth-bin");
        let codedroid_config_dir = xdg_config_home.join("codedroid");
        let oauth_config_path = codedroid_config_dir.join("oauth.json");
        let preferences_path = codedroid_config_dir.join("preferences.json");
        let runtime_env_path = codedroid_config_dir.join("runtime.env");
        let profile_path = etc_dir.join("profile");
        let home_dir = prefix_dir.join("home");
        let tmp_dir = prefix_dir.join("tmp");
        let attachments_dir = tmp_dir.join("attachments");
        let termux_usr_dir = prefix_dir.join("usr");

        for dir in [
            &prefix_dir,
            &bin_dir,
            &etc_dir,
            &lib_dir,
            &agy_config_dir,
            &agy_runtime_dir,
            &auth_bin_dir,
            &codedroid_config_dir,
            &home_dir,
            &tmp_dir,
            &attachments_dir,
            &termux_usr_dir,
            &termux_usr_dir.join("bin"),
            &termux_usr_dir.join("lib"),
            &termux_usr_dir.join("etc"),
            &termux_usr_dir.join("share"),
            &prefix_dir.join("var/lib/pkg/installed"),
            &prefix_dir.join("var/lib/pkg/cache"),
            &extensions_dir,
            &default_workspace_dir,
        ] {
            ensure_dir(dir)?;
        }

        restrict_dir_mode(&agy_config_dir)?;
        restrict_dir_mode(&codedroid_config_dir)?;
        restrict_dir_mode(&attachments_dir)?;

        let oauth = OAuthConfig::load(&oauth_config_path)?;
        let session_token = generate_hex_token(32);
        let session_token_digest: [u8; 32] = Sha256::digest(session_token.as_bytes()).into();
        let proxy_token = generate_hex_token(24);

        let config = Self {
            bind_host: DEFAULT_BIND_HOST.to_string(),
            native_lib_dir,
            prefix_dir,
            bin_dir,
            etc_dir,
            lib_dir,
            xdg_config_home,
            agy_config_dir,
            agy_credentials_path,
            agy_runtime_dir,
            auth_bin_dir,
            codedroid_config_dir,
            oauth_config_path,
            preferences_path,
            runtime_env_path,
            profile_path,
            home_dir,
            tmp_dir,
            attachments_dir,
            termux_usr_dir,
            web_root_dir,
            extensions_dir,
            default_workspace_dir,
            oauth,
            session_token,
            session_token_digest,
            proxy_token,
            bound_port: AtomicU16::new(0),
            proxy_port: AtomicU16::new(0),
        };

        let report = config.bootstrap_sandbox()?;
        config.apply_process_env();

        Ok((config, report))
    }

    pub fn bootstrap_sandbox(&self) -> Result<BootstrapReport> {
        let mut binaries = Vec::with_capacity(MANAGED_NATIVE_BINARIES.len() + 1);

        for (bin_name, lib_name) in MANAGED_NATIVE_BINARIES {
            let link_path = self.bin_dir.join(bin_name);
            let target_path = self.native_lib_dir.join(lib_name);
            if target_path.is_file() {
                sync_symlink(&link_path, &target_path)?;
                binaries.push(BinaryLinkStatus::Linked {
                    name: (*bin_name).to_string(),
                    link_path,
                    target_path,
                });
            } else {
                binaries.push(BinaryLinkStatus::Missing {
                    name: (*bin_name).to_string(),
                    expected_target: target_path,
                });
            }
        }

        let xdgopen_native = self.native_lib_dir.join(XDGOPEN_NATIVE_LIB);
        if xdgopen_native.is_file() {
            for alias in ["xdg-open", "termux-open-url", "sensible-browser", "am"] {
                let _ = sync_symlink(&self.auth_bin_dir.join(alias), &xdgopen_native);
            }
        }

        self.bootstrap_git_helpers();
        self.bootstrap_python_runtime();
        self.bootstrap_go_runtime();
        self.bootstrap_termux_layout();

        let agy_mode = self.detect_agy_runtime();
        let agy_bin_path = self.bin_dir.join("agy");
        let agy_wrapper_path = self.codedroid_config_dir.join("agy-wrapper.sh");

        let wrapper_script = self.render_agy_wrapper_script(&agy_mode);
        write_executable_file(&agy_wrapper_path, wrapper_script.as_bytes())?;

        match &agy_mode {
            AgyRuntimeMode::NativeBinary { binary_path } => {
                // Direct symlink into nativeLibraryDir stays W^X/SELinux-compliant
                // under Android 10+ (targetSdk >= 29) when execve'd directly.
                sync_symlink(&agy_bin_path, binary_path)?;
                binaries.push(BinaryLinkStatus::Linked {
                    name: "agy".to_string(),
                    link_path: agy_bin_path,
                    target_path: binary_path.clone(),
                });
            }
            AgyRuntimeMode::NodeEntrypoint { .. } | AgyRuntimeMode::PendingExtraction { .. } => {
                write_executable_file(&agy_bin_path, wrapper_script.as_bytes())?;
                binaries.push(BinaryLinkStatus::Wrapped {
                    name: "agy".to_string(),
                    wrapper_path: agy_bin_path,
                    mode: agy_mode.clone(),
                });
            }
        }

        let profile_contents = self.render_shell_profile(&agy_mode);
        write_file_atomic(&self.profile_path, profile_contents.as_bytes(), 0o644)?;
        let rc_loader = format!(
            "if [ -r {} ]; then\n  . {}\nfi\n",
            shell_quote(&path_to_string(&self.profile_path)),
            shell_quote(&path_to_string(&self.profile_path))
        );
        write_file_atomic(&self.home_dir.join(".bash_profile"), rc_loader.as_bytes(), 0o644)?;
        write_file_atomic(&self.home_dir.join(".bashrc"), rc_loader.as_bytes(), 0o644)?;

        Ok(BootstrapReport {
            prefix_dir: self.prefix_dir.clone(),
            bin_dir: self.bin_dir.clone(),
            xdg_config_home: self.xdg_config_home.clone(),
            agy_credentials_path: self.agy_credentials_path.clone(),
            attachments_dir: self.attachments_dir.clone(),
            agy_mode,
            binaries,
        })
    }

    pub fn detect_agy_runtime(&self) -> AgyRuntimeMode {
        let native_agy = self.native_lib_dir.join(AGY_NATIVE_LIB);
        if native_agy.is_file() {
            return AgyRuntimeMode::NativeBinary {
                binary_path: native_agy,
            };
        }

        for extracted in [
            self.lib_dir.join("agy-bin").join("agy"),
            self.agy_runtime_dir.join("agy-native"),
        ] {
            if extracted.is_file() {
                return AgyRuntimeMode::NativeBinary {
                    binary_path: extracted,
                };
            }
        }

        let node_path = self.native_lib_dir.join("libnode.so");
        let candidate_roots = [
            self.agy_runtime_dir.clone(),
            self.web_root_dir
                .parent()
                .map(|p| p.join("agy"))
                .unwrap_or_else(|| self.agy_runtime_dir.clone()),
        ];

        for root in &candidate_roots {
            if let Some(script_path) = resolve_node_entrypoint(root) {
                if node_path.is_file() {
                    return AgyRuntimeMode::NodeEntrypoint {
                        node_path,
                        script_path,
                    };
                }
            }
        }

        AgyRuntimeMode::PendingExtraction {
            expected_native: native_agy,
            expected_bundle_dir: self.agy_runtime_dir.clone(),
        }
    }

    /// Constructs a `tokio::process::Command` targeting the executable directly
    /// inside `nativeLibraryDir` (`libagy.so` or `libnode.so`) to satisfy Android 10+
    /// W^X and SELinux `execute_no_trans` restrictions on `app_data_file`.
    pub fn bridge_config_path(&self) -> PathBuf {
        self.codedroid_config_dir.join("bridge.json")
    }

    pub fn build_agy_command(&self) -> Result<Command> {
        let mut cmd = match self.detect_agy_runtime() {
            AgyRuntimeMode::NativeBinary { binary_path } => Command::new(binary_path),
            AgyRuntimeMode::NodeEntrypoint {
                node_path,
                script_path,
            } => {
                let mut node_cmd = Command::new(node_path);
                node_cmd
                    .arg(format!("--max-old-space-size={NODE_MAX_OLD_SPACE_MB}"))
                    .arg(script_path);
                node_cmd
            }
            AgyRuntimeMode::PendingExtraction {
                expected_native,
                expected_bundle_dir,
            } => {
                return Err(anyhow!(
                    "Antigravity CLI runtime not found. Expected native binary at {} or Node.js bundle under {} (with libnode.so in {})",
                    expected_native.display(),
                    expected_bundle_dir.display(),
                    self.native_lib_dir.display()
                ));
            }
        };

        for (key, value) in self.child_env() {
            cmd.env(key, value);
        }
        for key in STRIPPED_API_KEY_ENV_VARS {
            cmd.env_remove(key);
        }
        cmd.env("AGY_AUTH_MODE", "subscription");
        cmd.env("AGY_CREDENTIALS_FILE", &self.agy_credentials_path);
        cmd.env("GEMINI_FORCE_FILE_STORAGE", "true");

        Ok(cmd)
    }

    pub fn git_binary(&self) -> Option<PathBuf> {
        self.resolve_managed_binary("libgit.so", "git")
    }

    pub fn node_binary(&self) -> Option<PathBuf> {
        self.resolve_managed_binary("libnode.so", "node")
    }

    pub fn bash_binary(&self) -> Option<PathBuf> {
        self.resolve_managed_binary("libbash.so", "bash")
    }

    pub fn python_binary(&self) -> Option<PathBuf> {
        self.resolve_managed_binary("libpython3.so", "python3")
    }

    pub fn go_binary(&self) -> Option<PathBuf> {
        self.resolve_managed_binary("libgo.so", "go")
    }

    pub fn yaegi_binary(&self) -> Option<PathBuf> {
        self.resolve_managed_binary("libyaegi.so", "yaegi")
    }

    pub fn pkg_binary(&self) -> Option<PathBuf> {
        self.resolve_managed_binary("libpkg.so", "pkg")
    }

    pub fn curl_binary(&self) -> Option<PathBuf> {
        let usr_curl = self.termux_usr_dir.join("bin/curl");
        if usr_curl.is_file() {
            return Some(usr_curl);
        }
        self.resolve_managed_binary("libcurl_bin.so", "curl")
    }

    pub fn tar_binary(&self) -> Option<PathBuf> {
        self.resolve_managed_binary("libtar.so", "tar")
    }

    pub fn gzip_binary(&self) -> Option<PathBuf> {
        self.resolve_managed_binary("libgzip.so", "gzip")
    }

    pub fn xz_binary(&self) -> Option<PathBuf> {
        self.resolve_managed_binary("libxz.so", "xz")
    }

    pub fn zstd_binary(&self) -> Option<PathBuf> {
        self.resolve_managed_binary("libzstd_bin.so", "zstd")
    }

    pub fn count_installed_pkg_packages(&self) -> usize {
        let dir = self.prefix_dir.join("var/lib/pkg/installed");
        let Ok(entries) = fs::read_dir(dir) else {
            return 0;
        };
        entries
            .flatten()
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("json"))
            .count()
    }

    fn bootstrap_termux_layout(&self) {
        let usr_bin = self.termux_usr_dir.join("bin");
        let _ = ensure_dir(&usr_bin);
        // Seed minimal fallback symlinks inside `$TERMUX_PREFIX/bin` only when absent so
        // rewritten `#!/.../usr/bin/env` scripts work immediately, while letting `pkg install`
        // cleanly replace them with full Termux packages later.
        for name in ["env", "sh", "bash"] {
            let link = usr_bin.join(name);
            let target = self.bin_dir.join(name);
            if link.symlink_metadata().is_err() && target.exists() {
                let _ = sync_symlink(&link, &target);
            }
        }
        // 1:1 Termux home shortcuts: `~/workspace` and `~/storage/shared`.
        let ws_link = self.home_dir.join("workspace");
        if self.default_workspace_dir.is_dir() {
            let _ = sync_symlink(&ws_link, &self.default_workspace_dir);
        }
        let sdcard = Path::new("/storage/emulated/0");
        if sdcard.is_dir() {
            let storage_dir = self.home_dir.join("storage");
            if ensure_dir(&storage_dir).is_ok() {
                let _ = sync_symlink(&storage_dir.join("shared"), sdcard);
            }
        }
    }

    fn git_exec_dir(&self) -> PathBuf {
        self.prefix_dir.join("libexec/git-core")
    }

    fn runtimes_dir(&self) -> PathBuf {
        self.lib_dir.join("runtimes")
    }

    fn python_dynload_dir(&self) -> PathBuf {
        self.lib_dir.join("python-dynload")
    }

    fn go_root_dir(&self) -> PathBuf {
        self.lib_dir.join("go")
    }

    fn npm_dir(&self) -> PathBuf {
        self.lib_dir.join("npm")
    }

    fn bootstrap_git_helpers(&self) {
        let git_http = self.native_lib_dir.join(GIT_HTTP_HELPER_LIB);
        let git_bin = self.native_lib_dir.join("libgit.so");
        if !git_http.is_file() && !git_bin.is_file() {
            return;
        }
        let exec_dir = self.git_exec_dir();
        if ensure_dir(&exec_dir).is_err() {
            return;
        }
        if git_bin.is_file() {
            let _ = sync_symlink(&exec_dir.join("git"), &git_bin);
        }
        if git_http.is_file() {
            for name in [
                "git-remote-http",
                "git-remote-https",
                "git-remote-ftp",
                "git-remote-ftps",
            ] {
                let _ = sync_symlink(&exec_dir.join(name), &git_http);
            }
        }
    }

    fn bootstrap_python_runtime(&self) {
        let runtimes = self.runtimes_dir();
        let stdlib_zip = runtimes.join("python-stdlib.zip");
        let manifest_path = runtimes.join("py-dynload.json");

        let mut zip_link_name = "python314.zip".to_string();
        if manifest_path.is_file() {
            if let Ok(raw) = fs::read_to_string(&manifest_path) {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) {
                    if let Some(name) = parsed.get("zip_name").and_then(|v| v.as_str()) {
                        let clean = name.trim();
                        if !clean.is_empty() && !clean.contains('/') && !clean.contains('\\') {
                            zip_link_name = clean.to_string();
                        }
                    }

                    let abi_key = if cfg!(target_arch = "x86_64") {
                        "x86_64"
                    } else {
                        "arm64-v8a"
                    };
                    let abi_map = parsed
                        .get("abis")
                        .and_then(|v| v.get(abi_key))
                        .and_then(|v| v.as_object())
                        .or_else(|| parsed.get(abi_key).and_then(|v| v.as_object()));

                    if let Some(map) = abi_map {
                        let dynload_dir = self.python_dynload_dir();
                        if ensure_dir(&dynload_dir).is_ok() {
                            for (lib_name, orig_val) in map {
                                let Some(orig_name) = orig_val.as_str() else {
                                    continue;
                                };
                                if orig_name.contains('/') || orig_name.contains('\\') {
                                    continue;
                                }
                                let target = self.native_lib_dir.join(lib_name);
                                if target.is_file() {
                                    let _ = sync_symlink(&dynload_dir.join(orig_name), &target);
                                }
                            }
                        }
                    }
                }
            }
        }

        if stdlib_zip.is_file() {
            let _ = sync_symlink(&self.lib_dir.join(&zip_link_name), &stdlib_zip);
        }
    }

    fn bootstrap_go_runtime(&self) {
        let go_bin = self.native_lib_dir.join("libgo.so");
        if !go_bin.is_file() {
            return;
        }
        let go_root = self.go_root_dir();
        let go_arch = if cfg!(target_arch = "x86_64") {
            "amd64"
        } else {
            "arm64"
        };
        let go_bin_dir = go_root.join("bin");
        let go_tool_dir = go_root.join(format!("pkg/tool/android_{go_arch}"));
        let _ = ensure_dir(&go_bin_dir);
        let _ = ensure_dir(&go_tool_dir);
        let _ = sync_symlink(&go_bin_dir.join("go"), &go_bin);

        let gofmt_bin = self.native_lib_dir.join("libgofmt.so");
        if gofmt_bin.is_file() {
            let _ = sync_symlink(&go_bin_dir.join("gofmt"), &gofmt_bin);
        }
        for (tool_name, lib_name) in GO_TOOL_BINARIES {
            let target = self.native_lib_dir.join(lib_name);
            if target.is_file() {
                let _ = sync_symlink(&go_tool_dir.join(tool_name), &target);
            }
        }
    }

    fn resolve_managed_binary(&self, native_lib_name: &str, bin_name: &str) -> Option<PathBuf> {
        let native = self.native_lib_dir.join(native_lib_name);
        if native.is_file() {
            return Some(native);
        }
        let linked = self.bin_dir.join(bin_name);
        if linked.is_file() {
            return Some(linked);
        }
        None
    }

    pub fn session_token(&self) -> &str {
        &self.session_token
    }

    pub fn verify_session_token(&self, candidate: &str) -> bool {
        if candidate.is_empty() {
            return false;
        }
        let candidate_digest: [u8; 32] = Sha256::digest(candidate.as_bytes()).into();
        bool::from(self.session_token_digest.ct_eq(&candidate_digest))
    }

    pub fn is_native_agy(&self) -> bool {
        matches!(self.detect_agy_runtime(), AgyRuntimeMode::NativeBinary { .. })
    }

    pub fn auth_bin_path_env(&self) -> String {
        let auth_bin = self.auth_bin_dir.to_string_lossy();
        let sep = if cfg!(windows) { ";" } else { ":" };
        format!("{auth_bin}{sep}{}", self.composed_path())
    }

    pub fn proxy_token(&self) -> &str {
        &self.proxy_token
    }

    pub fn set_proxy_port(&self, port: u16) -> Result<()> {
        self.proxy_port.store(port, Ordering::Release);
        self.write_runtime_env()
    }

    pub fn proxy_port(&self) -> u16 {
        self.proxy_port.load(Ordering::Acquire)
    }

    pub fn proxy_url(&self) -> Option<String> {
        let port = self.proxy_port();
        if port == 0 {
            return None;
        }
        Some(format!(
            "http://codedroid:{}@{}:{port}",
            self.proxy_token, self.bind_host
        ))
    }

    pub fn set_bound_port(&self, port: u16) -> Result<()> {
        self.bound_port.store(port, Ordering::Release);
        self.write_runtime_env()
    }

    fn write_runtime_env(&self) -> Result<()> {
        let mut env_body = format!(
            "export CODEDROID_HOST={}\nexport CODEDROID_PORT='{}'\n",
            shell_quote(&self.bind_host),
            self.bound_port()
        );
        if let Some(proxy) = self.proxy_url() {
            let q_proxy = shell_quote(&proxy);
            let q_no_proxy = shell_quote(NO_PROXY_VALUE);
            env_body.push_str(&format!(
                "export HTTPS_PROXY={q_proxy}\nexport HTTP_PROXY={q_proxy}\n\
                 export https_proxy={q_proxy}\nexport http_proxy={q_proxy}\n\
                 export NO_PROXY={q_no_proxy}\nexport no_proxy={q_no_proxy}\n"
            ));
        }
        write_private_file(&self.runtime_env_path, env_body.as_bytes())
    }

    pub fn bound_port(&self) -> u16 {
        self.bound_port.load(Ordering::Acquire)
    }

    pub fn loopback_callback_uri(&self) -> Result<String> {
        let port = self.bound_port();
        if port == 0 {
            return Err(anyhow!("Local loopback HTTP listener is not bound yet"));
        }
        Ok(format!("http://{}:{}/api/auth/callback", self.bind_host, port))
    }

    pub fn composed_path(&self) -> String {
        let usr_bin = self.termux_usr_dir.join("bin");
        let usr_bin_s = usr_bin.to_string_lossy();
        let bin = self.bin_dir.to_string_lossy();
        let sep = if cfg!(windows) { ";" } else { ":" };
        let head_pair = format!("{usr_bin_s}{sep}{bin}");
        match std::env::var("PATH") {
            Ok(existing) if !existing.is_empty() => {
                if existing.starts_with(&head_pair) {
                    existing
                } else {
                    format!("{head_pair}{sep}{existing}")
                }
            }
            _ => {
                if cfg!(target_os = "android") {
                    format!("{head_pair}:/system/bin:/system/xbin")
                } else {
                    head_pair
                }
            }
        }
    }

    pub fn composed_ld_library_path(&self) -> String {
        let usr_lib = self.termux_usr_dir.join("lib");
        let usr_lib_s = usr_lib.to_string_lossy();
        let native = self.native_lib_dir.to_string_lossy();
        let head = format!("{usr_lib_s}:{native}");
        match std::env::var("LD_LIBRARY_PATH") {
            Ok(existing) if !existing.is_empty() => {
                if existing.starts_with(&head) {
                    existing
                } else {
                    format!("{head}:{existing}")
                }
            }
            _ => head,
        }
    }

    pub fn ca_bundle_path(&self) -> Option<PathBuf> {
        let pkg_ca = self.termux_usr_dir.join("etc/tls/cert.pem");
        if pkg_ca.is_file() {
            return Some(pkg_ca);
        }
        let bundled = self.agy_runtime_dir.join("certs/ca-certificates.crt");
        if bundled.is_file() {
            return Some(bundled);
        }
        None
    }

    pub fn child_env(&self) -> BTreeMap<String, String> {
        let mut env = BTreeMap::new();
        env.insert("PREFIX".to_string(), path_to_string(&self.termux_usr_dir));
        env.insert("TERMUX_PREFIX".to_string(), path_to_string(&self.termux_usr_dir));
        env.insert("SINGULARITY_PREFIX".to_string(), path_to_string(&self.prefix_dir));
        env.insert(
            "SINGULARITY_NATIVE_LIB_DIR".to_string(),
            path_to_string(&self.native_lib_dir),
        );
        env.insert("HOME".to_string(), path_to_string(&self.home_dir));
        env.insert(
            "XDG_CONFIG_HOME".to_string(),
            path_to_string(&self.xdg_config_home),
        );
        env.insert(
            "XDG_CACHE_HOME".to_string(),
            path_to_string(&self.tmp_dir.join("cache")),
        );
        env.insert("TMPDIR".to_string(), path_to_string(&self.tmp_dir));
        env.insert("TMP".to_string(), path_to_string(&self.tmp_dir));
        env.insert("TEMP".to_string(), path_to_string(&self.tmp_dir));
        env.insert("PATH".to_string(), self.composed_path());
        env.insert(
            "TERMINFO".to_string(),
            path_to_string(&self.termux_usr_dir.join("share/terminfo")),
        );
        env.insert(
            "PKG_CONFIG_PATH".to_string(),
            path_to_string(&self.termux_usr_dir.join("lib/pkgconfig")),
        );
        env.insert(
            "CPATH".to_string(),
            path_to_string(&self.termux_usr_dir.join("include")),
        );
        env.insert(
            "LIBRARY_PATH".to_string(),
            path_to_string(&self.termux_usr_dir.join("lib")),
        );
        #[cfg(unix)]
        env.insert("LD_LIBRARY_PATH".to_string(), self.composed_ld_library_path());
        if let Some(ca_path) = self.ca_bundle_path() {
            let ca = path_to_string(&ca_path);
            env.insert("SSL_CERT_FILE".to_string(), ca.clone());
            env.insert("NODE_EXTRA_CA_CERTS".to_string(), ca.clone());
            env.insert("GIT_SSL_CAINFO".to_string(), ca.clone());
            env.insert("CURL_CA_BUNDLE".to_string(), ca);
        }
        let git_exec = self.git_exec_dir();
        if git_exec.is_dir() {
            env.insert("GIT_EXEC_PATH".to_string(), path_to_string(&git_exec));
        }
        let py_zip = self.runtimes_dir().join("python-stdlib.zip");
        let py_dyn = self.python_dynload_dir();
        if py_zip.is_file() || self.python_binary().is_some() {
            let sep = if cfg!(windows) { ";" } else { ":" };
            let mut py_paths = Vec::new();
            if py_dyn.is_dir() {
                py_paths.push(path_to_string(&py_dyn));
            }
            if py_zip.is_file() {
                py_paths.push(path_to_string(&py_zip));
            }
            if !py_paths.is_empty() {
                env.insert("PYTHONPATH".to_string(), py_paths.join(sep));
            }
            env.insert("PYTHONHOME".to_string(), path_to_string(&self.prefix_dir));
            env.insert("PYTHONDONTWRITEBYTECODE".to_string(), "1".to_string());
            env.insert("PYTHONUTF8".to_string(), "1".to_string());
        }
        if self.go_binary().is_some() || self.go_root_dir().join("src").is_dir() {
            let go_arch = if cfg!(target_arch = "x86_64") {
                "amd64"
            } else {
                "arm64"
            };
            env.insert("GOROOT".to_string(), path_to_string(&self.go_root_dir()));
            env.insert("GOPATH".to_string(), path_to_string(&self.home_dir.join("go")));
            env.insert(
                "GOCACHE".to_string(),
                path_to_string(&self.tmp_dir.join("go-cache")),
            );
            env.insert(
                "GOMODCACHE".to_string(),
                path_to_string(&self.home_dir.join("go/pkg/mod")),
            );
            env.insert("CGO_ENABLED".to_string(), "0".to_string());
            env.insert("GOOS".to_string(), "android".to_string());
            env.insert("GOARCH".to_string(), go_arch.to_string());
            env.insert("GOTOOLCHAIN".to_string(), "local".to_string());
        }
        #[cfg(unix)]
        if Path::new("/system/etc/security/cacerts").is_dir() {
            env.insert(
                "SSL_CERT_DIR".to_string(),
                "/system/etc/security/cacerts".to_string(),
            );
        }
        if let Some(proxy) = self.proxy_url() {
            env.insert("HTTPS_PROXY".to_string(), proxy.clone());
            env.insert("HTTP_PROXY".to_string(), proxy.clone());
            env.insert("https_proxy".to_string(), proxy.clone());
            env.insert("http_proxy".to_string(), proxy);
            env.insert("NO_PROXY".to_string(), NO_PROXY_VALUE.to_string());
            env.insert("no_proxy".to_string(), NO_PROXY_VALUE.to_string());
        }
        env.insert(
            "CODEDROID_ATTACHMENTS_DIR".to_string(),
            path_to_string(&self.attachments_dir),
        );
        env.insert("LANG".to_string(), "C.UTF-8".to_string());
        let port = self.bound_port();
        if port > 0 {
            env.insert("CODEDROID_HOST".to_string(), self.bind_host.clone());
            env.insert("CODEDROID_PORT".to_string(), port.to_string());
        }
        env
    }

    pub fn sensitive_directories(&self) -> Vec<PathBuf> {
        #[allow(unused_mut)]
        let mut dirs = vec![
            canonical_or_clone(&self.agy_config_dir),
            canonical_or_clone(&self.codedroid_config_dir),
        ];
        #[cfg(target_os = "android")]
        {
            for p in [
                "/data/data/dev.codedroid/shared_prefs",
                "/data/user/0/dev.codedroid/shared_prefs",
                "/data/data/dev.singularity.app/shared_prefs",
                "/data/user/0/dev.singularity.app/shared_prefs",
            ] {
                dirs.push(canonical_or_clone(Path::new(p)));
            }
        }
        dirs
    }

    fn apply_process_env(&self) {
        #[cfg(not(test))]
        {
            std::env::set_var("PREFIX", &self.prefix_dir);
            std::env::set_var("HOME", &self.home_dir);
            std::env::set_var("XDG_CONFIG_HOME", &self.xdg_config_home);
            std::env::set_var("TMPDIR", &self.tmp_dir);
            std::env::set_var("PATH", self.composed_path());
        }
    }

    fn render_agy_wrapper_script(&self, mode: &AgyRuntimeMode) -> String {
        let shebang = if cfg!(target_os = "android") {
            "#!/system/bin/sh"
        } else {
            "#!/bin/sh"
        };
        let prefix = shell_quote(&path_to_string(&self.prefix_dir));
        let bin_dir = shell_quote(&path_to_string(&self.bin_dir));
        let home = shell_quote(&path_to_string(&self.home_dir));
        let xdg = shell_quote(&path_to_string(&self.xdg_config_home));
        let tmp = shell_quote(&path_to_string(&self.tmp_dir));
        let runtime_env = shell_quote(&path_to_string(&self.runtime_env_path));
        let creds = shell_quote(&path_to_string(&self.agy_credentials_path));
        let native_lib = shell_quote(&path_to_string(&self.native_lib_dir));
        let ca_export = self
            .ca_bundle_path()
            .map(|p| {
                let q = shell_quote(&path_to_string(&p));
                format!("export SSL_CERT_FILE={q}\nexport NODE_EXTRA_CA_CERTS={q}\n")
            })
            .unwrap_or_default();

        let exec_line = match mode {
            AgyRuntimeMode::NativeBinary { binary_path } => {
                format!("exec {} \"$@\"", shell_quote(&path_to_string(binary_path)))
            }
            AgyRuntimeMode::NodeEntrypoint {
                node_path,
                script_path,
            } => {
                format!(
                    "exec {} --max-old-space-size={} {} \"$@\"",
                    shell_quote(&path_to_string(node_path)),
                    NODE_MAX_OLD_SPACE_MB,
                    shell_quote(&path_to_string(script_path))
                )
            }
            AgyRuntimeMode::PendingExtraction {
                expected_native,
                expected_bundle_dir,
            } => {
                let msg = format!(
                    "codedroid: agy CLI runtime is not installed yet (expected {} or {})",
                    expected_native.display(),
                    expected_bundle_dir.display()
                );
                format!("echo {} >&2\nexit 127", shell_quote(&msg))
            }
        };

        format!(
            "{shebang}\n\
             set -eu\n\
             export PREFIX={prefix}\n\
             export HOME={home}\n\
             export XDG_CONFIG_HOME={xdg}\n\
             export TMPDIR={tmp}\n\
             export PATH={bin_dir}:\"${{PATH:-/system/bin:/system/xbin}}\"\n\
             export LD_LIBRARY_PATH={native_lib}${{LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}}\n\
             {ca_export}\
             export AGY_AUTH_MODE='subscription'\n\
             export AGY_CREDENTIALS_FILE={creds}\n\
             export GEMINI_FORCE_FILE_STORAGE='true'\n\
             unset GEMINI_API_KEY GOOGLE_API_KEY OPENAI_API_KEY ANTHROPIC_API_KEY AGY_API_KEY\n\
             if [ -r {runtime_env} ]; then\n\
               . {runtime_env}\n\
             fi\n\
             case \"${{1:-}}\" in\n\
               auth|login|logout|models|-h|--help|-v|--version)\n\
                 ;;\n\
               *)\n\
                 if [ ! -s {creds} ]; then\n\
                   echo 'CodeDroid: subscription login required. Sign in via the Agent Prompt Board or run `agy auth login`.' >&2\n\
                   exit 77\n\
                 fi\n\
                 ;;\n\
             esac\n\
             {exec_line}\n"
        )
    }

    fn render_shell_profile(&self, mode: &AgyRuntimeMode) -> String {
        let shell_bin = if cfg!(target_os = "android") {
            "/system/bin/sh"
        } else {
            "/bin/sh"
        };
        let prefix = shell_quote(&path_to_string(&self.prefix_dir));
        let termux_usr = shell_quote(&path_to_string(&self.termux_usr_dir));
        let usr_bin = shell_quote(&path_to_string(&self.termux_usr_dir.join("bin")));
        let usr_lib = shell_quote(&path_to_string(&self.termux_usr_dir.join("lib")));
        let bin_dir = shell_quote(&path_to_string(&self.bin_dir));
        let home = shell_quote(&path_to_string(&self.home_dir));
        let xdg = shell_quote(&path_to_string(&self.xdg_config_home));
        let tmp = shell_quote(&path_to_string(&self.tmp_dir));
        let runtime_env = shell_quote(&path_to_string(&self.runtime_env_path));
        let wrapper = shell_quote(&path_to_string(&self.codedroid_config_dir.join("agy-wrapper.sh")));
        let native_lib = shell_quote(&path_to_string(&self.native_lib_dir));
        let ca_export = self
            .ca_bundle_path()
            .map(|p| {
                let q = shell_quote(&path_to_string(&p));
                format!(
                    "export SSL_CERT_FILE={q}\n\
                     export NODE_EXTRA_CA_CERTS={q}\n\
                     export GIT_SSL_CAINFO={q}\n\
                     export CURL_CA_BUNDLE={q}\n"
                )
            })
            .unwrap_or_default();
        let cert_dir_export = if cfg!(target_os = "android") {
            "export SSL_CERT_DIR='/system/etc/security/cacerts'\n"
        } else {
            ""
        };
        let git_exec_export = {
            let dir = self.git_exec_dir();
            if dir.is_dir() {
                format!("export GIT_EXEC_PATH={}\n", shell_quote(&path_to_string(&dir)))
            } else {
                String::new()
            }
        };
        let python_export = {
            let py_zip = self.runtimes_dir().join("python-stdlib.zip");
            let py_dyn = self.python_dynload_dir();
            if py_zip.is_file() || self.python_binary().is_some() {
                let mut py_paths = Vec::new();
                if py_dyn.is_dir() {
                    py_paths.push(path_to_string(&py_dyn));
                }
                if py_zip.is_file() {
                    py_paths.push(path_to_string(&py_zip));
                }
                let py_path_line = if !py_paths.is_empty() {
                    format!("export PYTHONPATH={}\n", shell_quote(&py_paths.join(":")))
                } else {
                    String::new()
                };
                format!(
                    "export PYTHONHOME={prefix}\n\
                     {py_path_line}\
                     export PYTHONDONTWRITEBYTECODE='1'\n\
                     export PYTHONUTF8='1'\n"
                )
            } else {
                String::new()
            }
        };
        let go_export = if self.go_binary().is_some() || self.go_root_dir().join("src").is_dir() {
            let go_arch = if cfg!(target_arch = "x86_64") {
                "amd64"
            } else {
                "arm64"
            };
            format!(
                "export GOROOT={}\n\
                 export GOPATH={}\n\
                 export GOCACHE={}\n\
                 export GOMODCACHE={}\n\
                 export CGO_ENABLED='0'\n\
                 export GOOS='android'\n\
                 export GOARCH='{go_arch}'\n\
                 export GOTOOLCHAIN='local'\n",
                shell_quote(&path_to_string(&self.go_root_dir())),
                shell_quote(&path_to_string(&self.home_dir.join("go"))),
                shell_quote(&path_to_string(&self.tmp_dir.join("go-cache"))),
                shell_quote(&path_to_string(&self.home_dir.join("go/pkg/mod"))),
            )
        } else {
            String::new()
        };
        let npm_fn = {
            let npm_cli = self.npm_dir().join("bin/npm-cli.js");
            let npx_cli = self.npm_dir().join("bin/npx-cli.js");
            if npm_cli.is_file() || self.node_binary().is_some() {
                format!(
                    "npm() {{\n  if [ -f {npm} ]; then node {npm} \"$@\"; else echo 'Preparing npm runtime, try again in a moment...' >&2; return 1; fi\n}}\n\
                     npx() {{\n  if [ -f {npx} ]; then node {npx} \"$@\"; else echo 'Preparing npx runtime, try again in a moment...' >&2; return 1; fi\n}}\n",
                    npm = shell_quote(&path_to_string(&npm_cli)),
                    npx = shell_quote(&path_to_string(&npx_cli)),
                )
            } else {
                String::new()
            }
        };
        let agy_fn = match mode {
            AgyRuntimeMode::NativeBinary { .. } => String::new(),
            _ => format!("agy() {{\n  {shell_bin} {wrapper} \"$@\"\n}}\n"),
        };

        format!(
            "export PREFIX={termux_usr}\n\
             export TERMUX_PREFIX={termux_usr}\n\
             export SINGULARITY_PREFIX={prefix}\n\
             export SINGULARITY_NATIVE_LIB_DIR={native_lib}\n\
             export HOME={home}\n\
             export XDG_CONFIG_HOME={xdg}\n\
             export TMPDIR={tmp}\n\
             export PATH={usr_bin}:{bin_dir}:\"${{PATH:-/system/bin:/system/xbin}}\"\n\
             export LD_LIBRARY_PATH={usr_lib}:{native_lib}${{LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}}\n\
             export TERMINFO={termux_usr}/share/terminfo\n\
             export PKG_CONFIG_PATH={usr_lib}/pkgconfig\n\
             export CPATH={termux_usr}/include\n\
             export LIBRARY_PATH={usr_lib}\n\
             {ca_export}\
             {cert_dir_export}\
             if [ -f {termux_usr}/etc/tls/cert.pem ]; then\n\
               export SSL_CERT_FILE={termux_usr}/etc/tls/cert.pem\n\
               export CURL_CA_BUNDLE={termux_usr}/etc/tls/cert.pem\n\
               export GIT_SSL_CAINFO={termux_usr}/etc/tls/cert.pem\n\
             fi\n\
             {git_exec_export}\
             if [ -d {termux_usr}/libexec/git-core ]; then\n\
               export GIT_EXEC_PATH={termux_usr}/libexec/git-core\n\
             fi\n\
             {python_export}\
             if [ -x {usr_bin}/python ] && [ -z \"${{PYTHONPATH:-}}\" ]; then\n\
               export PYTHONHOME={termux_usr}\n\
             fi\n\
             {go_export}\
             if [ -d {usr_lib}/go ]; then\n\
               export GOROOT={usr_lib}/go\n\
               export GOPATH={home}/go\n\
             fi\n\
             export TERM='xterm-256color'\n\
             export COLORTERM='truecolor'\n\
             export LANG='C.UTF-8'\n\
             export PROMPT_DIRTRIM=2\n\
             if [ -r {runtime_env} ]; then\n\
               . {runtime_env}\n\
             fi\n\
             alias ls='ls --color=auto'\n\
             alias ll='ls -alFh --color=auto'\n\
             alias la='ls -A --color=auto'\n\
             alias grep='grep --color=auto'\n\
             sudo() {{\n\
               if [ $# -eq 0 ]; then\n\
                 echo 'Termux native sandbox (no root required). Install packages with: pkg install <name>'\n\
               else\n\
                 \"$@\"\n\
               fi\n\
             }}\n\
             {npm_fn}\
             {agy_fn}\
             if [ -n \"${{PS1:-}}\" ]; then\n\
               PS1='\\[\\e[1;32m\\]\\w\\[\\e[0m\\] \\$ '\n\
               if [ -z \"${{TERMUX_MOTD_SHOWN:-}}\" ]; then\n\
                 export TERMUX_MOTD_SHOWN=1\n\
                 printf '\\033[1;37mWelcome to Termux!\\033[0m\\n\\n'\n\
                 printf '\\033[0;37mWorking with packages:\\033[0m\\n'\n\
                 printf ' * Search:  \\033[1;36mpkg search <query>\\033[0m\\n'\n\
                 printf ' * Install: \\033[1;36mpkg install <package>\\033[0m\\n'\n\
                 printf ' * Upgrade: \\033[1;36mpkg upgrade\\033[0m\\n'\n\
                 printf ' * List:    \\033[1;36mpkg list-installed\\033[0m\\n\\n'\n\
               fi\n\
             fi\n"
        )
    }
}

pub fn extract_request_token(request: &Request) -> Option<String> {
    extract_bearer_or_header(request)
        .or_else(|| extract_query_token(request))
        .or_else(|| extract_cookie_token(request))
}

pub fn extract_query_token(request: &Request) -> Option<String> {
    let query = request.uri().query()?;
    url::form_urlencoded::parse(query.as_bytes()).find_map(|(k, v)| {
        if k == "token" && !v.is_empty() {
            Some(v.into_owned())
        } else {
            None
        }
    })
}

fn extract_cookie_token(request: &Request) -> Option<String> {
    for header_val in request.headers().get_all(header::COOKIE) {
        let Ok(raw) = header_val.to_str() else {
            continue;
        };
        for pair in raw.split(';') {
            let Some((name, value)) = pair.split_once('=') else {
                continue;
            };
            if name.trim() == SESSION_COOKIE_NAME {
                let trimmed = value.trim().trim_matches('"');
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

pub async fn require_session_token(
    State(config): State<Arc<EngineConfig>>,
    request: Request,
    next: Next,
) -> Response {
    match extract_request_token(&request) {
        Some(token) if config.verify_session_token(&token) => next.run(request).await,
        _ => (
            StatusCode::UNAUTHORIZED,
            Json(json!({
                "code": "UNAUTHORIZED",
                "message": "Missing or invalid CodeDroid session token"
            })),
        )
            .into_response(),
    }
}

fn extract_bearer_or_header(request: &Request) -> Option<String> {
    if let Some(auth_val) = request.headers().get(header::AUTHORIZATION) {
        if let Ok(raw) = auth_val.to_str() {
            if let Some(stripped) = raw.strip_prefix("Bearer ").or_else(|| raw.strip_prefix("bearer ")) {
                let trimmed = stripped.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    if let Some(custom) = request.headers().get("x-codedroid-token") {
        if let Ok(raw) = custom.to_str() {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

pub fn generate_hex_token(byte_len: usize) -> String {
    let mut buf = vec![0u8; byte_len];
    OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
}

pub fn unix_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn unix_now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn write_private_file(path: &Path, content: &[u8]) -> Result<()> {
    write_file_atomic(path, content, 0o600)
}

pub fn write_executable_file(path: &Path, content: &[u8]) -> Result<()> {
    write_file_atomic(path, content, 0o755)
}

#[allow(unused_variables)]
pub fn write_file_atomic(path: &Path, content: &[u8], unix_mode: u32) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow!("Cannot write file without parent directory: {}", path.display()))?;
    ensure_dir(parent)?;

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp_path = parent.join(format!(".tmp-{file_name}-{}", generate_hex_token(8)));

    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(unix_mode);
    }

    let write_result = (|| -> Result<()> {
        let mut file = options.open(&tmp_path).with_context(|| {
            format!("Failed to create temporary file {}", tmp_path.display())
        })?;
        file.write_all(content)?;
        file.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(unix_mode))?;
        }
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        #[cfg(windows)]
        {
            if path.exists() {
                let _ = fs::remove_file(path);
                if fs::rename(&tmp_path, path).is_ok() {
                    return Ok(());
                }
            }
        }
        let _ = fs::remove_file(&tmp_path);
        return Err(err).with_context(|| {
            format!(
                "Failed to replace {} atomically from {}",
                path.display(),
                tmp_path.display()
            )
        });
    }

    Ok(())
}

pub fn shred_and_remove_file(path: &Path) -> Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(err)
                .with_context(|| format!("Failed to inspect file for removal: {}", path.display()));
        }
    };

    if metadata.is_file() {
        if let Ok(mut file) = fs::OpenOptions::new().write(true).open(path) {
            let zeros = [0u8; 4096];
            let mut remaining = metadata.len();
            while remaining > 0 {
                let chunk = remaining.min(zeros.len() as u64) as usize;
                if file.write_all(&zeros[..chunk]).is_err() {
                    break;
                }
                remaining -= chunk as u64;
            }
            let _ = file.sync_all();
            let _ = file.set_len(0);
        }
    }

    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| format!("Failed to remove {}", path.display())),
    }
}

#[cfg(unix)]
pub fn tighten_file_mode(path: &Path, unix_mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let meta = fs::metadata(path)?;
    if meta.permissions().mode() & 0o777 != unix_mode {
        fs::set_permissions(path, fs::Permissions::from_mode(unix_mode))?;
    }
    Ok(())
}

#[cfg(not(unix))]
pub fn tighten_file_mode(_path: &Path, _unix_mode: u32) -> Result<()> {
    Ok(())
}

#[cfg(unix)]
fn restrict_dir_mode(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .with_context(|| format!("Failed to chmod 0700 {}", path.display()))
}

#[cfg(not(unix))]
fn restrict_dir_mode(_path: &Path) -> Result<()> {
    Ok(())
}

#[cfg(unix)]
fn sync_symlink(link_path: &Path, target_path: &Path) -> Result<()> {
    use std::os::unix::fs::symlink;
    if let Ok(existing_target) = fs::read_link(link_path) {
        if existing_target == target_path {
            return Ok(());
        }
    }
    let parent = link_path
        .parent()
        .ok_or_else(|| anyhow!("Symlink has no parent directory: {}", link_path.display()))?;
    let name = link_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("bin");
    let tmp_link = parent.join(format!(".tmp-link-{name}-{}", generate_hex_token(6)));
    symlink(target_path, &tmp_link).with_context(|| {
        format!(
            "Failed to create temporary symlink {} -> {}",
            tmp_link.display(),
            target_path.display()
        )
    })?;
    if let Err(err) = fs::rename(&tmp_link, link_path) {
        let _ = fs::remove_file(&tmp_link);
        return Err(err).with_context(|| {
            format!(
                "Failed to replace symlink {} -> {}",
                link_path.display(),
                target_path.display()
            )
        });
    }
    Ok(())
}

#[cfg(windows)]
fn sync_symlink(link_path: &Path, target_path: &Path) -> Result<()> {
    if let Ok(existing_target) = fs::read_link(link_path) {
        if existing_target == target_path {
            return Ok(());
        }
    }
    if fs::symlink_metadata(link_path).is_ok() {
        let _ = fs::remove_file(link_path);
    }
    if std::os::windows::fs::symlink_file(target_path, link_path).is_err() {
        fs::hard_link(target_path, link_path)
            .or_else(|_| fs::copy(target_path, link_path).map(|_| ()))
            .with_context(|| {
                format!(
                    "Failed to materialize binary shim {} -> {}",
                    link_path.display(),
                    target_path.display()
                )
            })?;
    }
    Ok(())
}

fn resolve_node_entrypoint(root: &Path) -> Option<PathBuf> {
    if !root.is_dir() {
        return None;
    }

    let pkg_json_path = root.join("package.json");
    if pkg_json_path.is_file() {
        if let Ok(raw) = fs::read_to_string(&pkg_json_path) {
            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) {
                let rel_bin = match parsed.get("bin") {
                    Some(serde_json::Value::String(s)) => Some(s.as_str()),
                    Some(serde_json::Value::Object(map)) => map
                        .get("agy")
                        .and_then(|v| v.as_str())
                        .or_else(|| map.values().find_map(|v| v.as_str())),
                    _ => None,
                };
                if let Some(rel) = rel_bin {
                    if let Some(resolved) = safe_join_relative(root, rel) {
                        if resolved.is_file() {
                            return Some(resolved);
                        }
                    }
                }
            }
        }
    }

    for candidate in AGY_JS_CANDIDATES {
        let full = root.join(candidate);
        if full.is_file() {
            return Some(full);
        }
    }

    None
}

fn safe_join_relative(root: &Path, relative: &str) -> Option<PathBuf> {
    let rel_path = Path::new(relative);
    if rel_path.is_absolute() {
        return None;
    }
    let joined = root.join(rel_path);
    let canon_root = fs::canonicalize(root).ok()?;
    let canon_joined = fs::canonicalize(joined).ok()?;
    if canon_joined.starts_with(&canon_root) {
        Some(canon_joined)
    } else {
        None
    }
}

fn ensure_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path)
        .with_context(|| format!("Failed to create directory {}", path.display()))
}

fn normalize_absolute(path: &Path) -> Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(anyhow!("Configured path cannot be empty"));
    }
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

fn canonical_or_clone(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn path_to_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}

fn read_non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn apply_opt_env(slot: &mut Option<String>, name: &str) {
    if let Some(val) = read_non_empty_env(name) {
        *slot = Some(val);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("codedroid-cfg-{label}-{}", generate_hex_token(6)));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn initializes_sandbox_and_verifies_session_token_constant_time() {
        let base = temp_test_dir("init");
        let native = base.join("jni");
        let agy_dir = base.join("prefix/lib/agy/bin");
        fs::create_dir_all(&native).unwrap();
        fs::create_dir_all(&agy_dir).unwrap();
        fs::write(native.join("libnode.so"), b"fake-node-elf").unwrap();
        fs::write(native.join("librg.so"), b"fake-rg-elf").unwrap();
        fs::write(agy_dir.join("agy.js"), b"console.log('ok');").unwrap();

        let (cfg, report) = EngineConfig::initialize(EnginePathsInput {
            native_lib_dir: native.clone(),
            prefix_dir: base.join("prefix"),
            web_root_dir: base.join("web"),
            extensions_dir: base.join("extensions"),
            default_workspace_dir: base.join("workspace"),
        })
        .unwrap();

        assert_eq!(cfg.session_token().len(), 64);
        assert!(cfg.verify_session_token(cfg.session_token()));
        assert!(!cfg.verify_session_token("invalid"));
        assert!(!cfg.verify_session_token(""));
        assert!(matches!(report.agy_mode, AgyRuntimeMode::NodeEntrypoint { .. }));
        assert!(cfg.bin_dir.join("node").exists());
        assert!(cfg.bin_dir.join("rg").exists());
        assert!(cfg.bin_dir.join("agy").exists());
        assert!(cfg.profile_path.is_file());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn prefers_native_libagy_when_present() {
        let base = temp_test_dir("native-agy");
        let native = base.join("jni");
        fs::create_dir_all(&native).unwrap();
        let libagy = native.join("libagy.so");
        fs::write(&libagy, b"fake-agy-elf").unwrap();

        let (cfg, report) = EngineConfig::initialize(EnginePathsInput {
            native_lib_dir: native,
            prefix_dir: base.join("prefix"),
            web_root_dir: base.join("web"),
            extensions_dir: base.join("extensions"),
            default_workspace_dir: base.join("workspace"),
        })
        .unwrap();

        assert_eq!(
            report.agy_mode,
            AgyRuntimeMode::NativeBinary {
                binary_path: libagy
            }
        );
        assert!(cfg.bin_dir.join("agy").exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_non_https_remote_oauth_endpoint() {
        assert!(validate_endpoint_url("auth_endpoint", "http://example.com/oauth").is_err());
        assert!(validate_endpoint_url("auth_endpoint", "https://example.com/oauth").is_ok());
        assert!(validate_endpoint_url("auth_endpoint", "http://127.0.0.1:8080/oauth").is_ok());
    }

    #[test]
    fn bootstraps_git_https_python_go_yaegi_and_npm_runtimes() {
        let base = temp_test_dir("runtimes");
        let native = base.join("jni");
        let prefix = base.join("prefix");
        let runtimes = prefix.join("lib/runtimes");
        let npm_bin = prefix.join("lib/npm/bin");
        fs::create_dir_all(&native).unwrap();
        fs::create_dir_all(&runtimes).unwrap();
        fs::create_dir_all(&npm_bin).unwrap();

        for lib in [
            "libnode.so",
            "libgit.so",
            "libgitremotehttp.so",
            "libbash.so",
            "libpython3.so",
            "libpydyn_math.so",
            "libgo.so",
            "libgofmt.so",
            "libgo_compile.so",
            "libgo_link.so",
            "libgo_asm.so",
            "libgo_vet.so",
            "libyaegi.so",
        ] {
            fs::write(native.join(lib), b"fake-elf").unwrap();
        }
        fs::write(runtimes.join("python-stdlib.zip"), b"PK\x05\x06").unwrap();
        let abi_key = if cfg!(target_arch = "x86_64") {
            "x86_64"
        } else {
            "arm64-v8a"
        };
        let manifest = serde_json::json!({
            "zip_name": "python314.zip",
            "abis": {
                abi_key: {
                    "libpydyn_math.so": "math.cpython-314-linux-android.so"
                }
            }
        });
        fs::write(
            runtimes.join("py-dynload.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        fs::write(npm_bin.join("npm-cli.js"), b"console.log('npm');").unwrap();
        fs::write(npm_bin.join("npx-cli.js"), b"console.log('npx');").unwrap();

        let (cfg, _report) = EngineConfig::initialize(EnginePathsInput {
            native_lib_dir: native,
            prefix_dir: prefix.clone(),
            web_root_dir: base.join("web"),
            extensions_dir: base.join("extensions"),
            default_workspace_dir: base.join("workspace"),
        })
        .unwrap();

        assert!(cfg.bin_dir.join("python3").exists());
        assert!(cfg.bin_dir.join("python").exists());
        assert!(cfg.bin_dir.join("go").exists());
        assert!(cfg.bin_dir.join("gofmt").exists());
        assert!(cfg.bin_dir.join("yaegi").exists());
        assert!(prefix.join("libexec/git-core/git-remote-https").exists());
        assert!(prefix.join("lib/python314.zip").exists());
        assert!(prefix
            .join("lib/python-dynload/math.cpython-314-linux-android.so")
            .exists());
        let go_arch = if cfg!(target_arch = "x86_64") {
            "amd64"
        } else {
            "arm64"
        };
        assert!(prefix
            .join(format!("lib/go/pkg/tool/android_{go_arch}/compile"))
            .exists());

        let env = cfg.child_env();
        assert!(env.contains_key("GIT_EXEC_PATH"));
        assert!(env.contains_key("PYTHONPATH"));
        assert_eq!(env.get("CGO_ENABLED").map(String::as_str), Some("0"));
        assert!(env.contains_key("GOROOT"));

        let profile = fs::read_to_string(&cfg.profile_path).unwrap();
        assert!(profile.contains("npm()"));
        assert!(profile.contains("npx()"));
        assert!(profile.contains("GIT_EXEC_PATH"));
        assert!(profile.contains("PYTHONPATH"));
        assert!(profile.contains("GOROOT"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn detects_extracted_compressed_agy_and_termux_pkg_layout() {
        let base = std::env::temp_dir().join(format!(
            "codedroid-cfg-xz-agy-{}",
            generate_hex_token(6)
        ));
        let native = base.join("jni");
        let prefix = base.join("prefix");
        let agy_bin_dir = prefix.join("lib").join("agy-bin");
        fs::create_dir_all(&native).unwrap();
        fs::create_dir_all(&agy_bin_dir).unwrap();
        fs::write(native.join("libxz.so"), b"fake-xz").unwrap();
        fs::write(native.join("libpkg.so"), b"fake-pkg").unwrap();
        fs::write(native.join("libcurl_bin.so"), b"fake-curl").unwrap();
        fs::write(agy_bin_dir.join("agy"), b"fake-extracted-agy").unwrap();

        let (cfg, report) = EngineConfig::initialize(EnginePathsInput {
            native_lib_dir: native,
            prefix_dir: prefix,
            web_root_dir: base.join("web"),
            extensions_dir: base.join("extensions"),
            default_workspace_dir: base.join("workspace"),
        })
        .unwrap();

        assert!(matches!(
            report.agy_mode,
            AgyRuntimeMode::NativeBinary { ref binary_path } if binary_path.ends_with("agy")
        ));
        assert!(cfg.xz_binary().is_some());
        assert!(cfg.pkg_binary().is_some());
        assert!(cfg.curl_binary().is_some());
        assert!(cfg.termux_usr_dir.join("bin").is_dir());
        assert!(cfg.termux_usr_dir.join("lib").is_dir());
        assert!(cfg.composed_path().contains("usr"));

        let _ = fs::remove_dir_all(&base);
    }
}
