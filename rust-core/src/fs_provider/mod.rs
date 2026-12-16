pub mod watcher;

use crate::config::{write_file_atomic, EngineConfig};
use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use base64::{engine::general_purpose::STANDARD as BASE64_STD, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs,
    io::ErrorKind,
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use thiserror::Error;
use tokio::{io::AsyncReadExt, process::Command, time};

pub const FILE_TYPE_UNKNOWN: u8 = 0;
pub const FILE_TYPE_FILE: u8 = 1;
pub const FILE_TYPE_DIRECTORY: u8 = 2;
pub const FILE_TYPE_SYMLINK: u8 = 64;
pub const FILE_PERMISSION_READONLY: u8 = 1;

const DEFAULT_MAX_READ_BYTES: usize = 32 * 1024 * 1024;
const GIT_SHOW_TIMEOUT_SECS: u64 = 5;

#[derive(Debug, Error)]
pub enum FsError {
    #[error("File or directory not found: {0}")]
    FileNotFound(String),
    #[error("File or directory already exists: {0}")]
    FileExists(String),
    #[error("Target path is a directory: {0}")]
    FileIsADirectory(String),
    #[error("Target path is not a directory: {0}")]
    FileNotADirectory(String),
    #[error("Permission denied: {0}")]
    NoPermissions(String),
    #[error("Invalid filesystem RPC request: {0}")]
    InvalidArgument(String),
    #[error("Filesystem operation unavailable: {0}")]
    Unavailable(String),
}

impl FsError {
    /// Returns error codes aligned with VS Code's `FileSystemProviderErrorCode`.
    pub fn vscode_code(&self) -> &'static str {
        match self {
            Self::FileNotFound(_) => "FileNotFound",
            Self::FileExists(_) => "FileExists",
            Self::FileIsADirectory(_) => "FileIsADirectory",
            Self::FileNotADirectory(_) => "FileNotADirectory",
            Self::NoPermissions(_) => "NoPermissions",
            Self::InvalidArgument(_) => "InvalidArgument",
            Self::Unavailable(_) => "Unavailable",
        }
    }

    pub fn status_code(&self) -> StatusCode {
        match self {
            Self::FileNotFound(_) => StatusCode::NOT_FOUND,
            Self::FileExists(_) => StatusCode::CONFLICT,
            Self::FileIsADirectory(_)
            | Self::FileNotADirectory(_)
            | Self::InvalidArgument(_) => StatusCode::BAD_REQUEST,
            Self::NoPermissions(_) => StatusCode::FORBIDDEN,
            Self::Unavailable(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn from_io(err: std::io::Error, path: &Path) -> Self {
        let display = path.display().to_string();
        match err.kind() {
            ErrorKind::NotFound => Self::FileNotFound(display),
            ErrorKind::AlreadyExists => Self::FileExists(display),
            ErrorKind::PermissionDenied => Self::NoPermissions(display),
            _ => {
                #[cfg(unix)]
                if err.raw_os_error() == Some(libc::EISDIR) {
                    return Self::FileIsADirectory(display);
                } else if err.raw_os_error() == Some(libc::ENOTDIR) {
                    return Self::FileNotADirectory(display);
                }
                Self::Unavailable(format!("{display}: {err}"))
            }
        }
    }
}

impl IntoResponse for FsError {
    fn into_response(self) -> Response {
        (
            self.status_code(),
            Json(json!({
                "code": self.vscode_code(),
                "message": self.to_string()
            })),
        )
            .into_response()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileStat {
    #[serde(rename = "type")]
    pub file_type: u8,
    pub ctime: u64,
    pub mtime: u64,
    pub size: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permissions: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectoryEntry {
    pub name: String,
    #[serde(rename = "type")]
    pub file_type: u8,
    pub size: u64,
    pub mtime: u64,
}

#[derive(Debug, Serialize)]
pub struct GitDiffPayload {
    pub path: String,
    pub relative_path: String,
    pub is_new: bool,
    pub is_binary: bool,
    pub original: String,
    pub modified: String,
}

#[derive(Deserialize)]
pub struct RpcEnvelope {
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Deserialize)]
struct PathParam {
    path: String,
}

#[derive(Deserialize)]
struct ReadFileParam {
    path: String,
    #[serde(default)]
    encoding: Option<String>,
    #[serde(default)]
    max_bytes: Option<usize>,
}

#[derive(Deserialize)]
struct WriteFileParam {
    path: String,
    content: String,
    #[serde(default)]
    encoding: Option<String>,
    #[serde(default = "default_true")]
    create: bool,
    #[serde(default = "default_true")]
    overwrite: bool,
    #[serde(default = "default_true")]
    atomic: bool,
    #[serde(default)]
    create_parents: bool,
}

#[derive(Deserialize)]
struct DeleteParam {
    path: String,
    #[serde(default)]
    recursive: bool,
}

#[derive(Deserialize)]
struct TransferParam {
    from: String,
    to: String,
    #[serde(default)]
    overwrite: bool,
}

#[derive(Deserialize)]
struct MkdirParam {
    path: String,
    #[serde(default = "default_true")]
    recursive: bool,
}

#[derive(Deserialize)]
pub struct DiffQuery {
    pub path: String,
    #[serde(default)]
    pub workspace: Option<String>,
}

fn default_true() -> bool {
    true
}

pub struct FsProvider {
    config: Arc<EngineConfig>,
}

impl FsProvider {
    pub fn new(config: Arc<EngineConfig>) -> Self {
        Self { config }
    }

    pub async fn dispatch_rpc(&self, method: &str, params: Value) -> Result<Value, FsError> {
        match method {
            "fs.stat" => {
                let p: PathParam = parse_params(params)?;
                let stat = self.stat(&p.path).await?;
                to_value(stat)
            }
            "fs.readDirectory" => {
                let p: PathParam = parse_params(params)?;
                let entries = self.read_directory(&p.path).await?;
                to_value(entries)
            }
            "fs.readFile" => {
                let p: ReadFileParam = parse_params(params)?;
                let max_bytes = p
                    .max_bytes
                    .unwrap_or(DEFAULT_MAX_READ_BYTES)
                    .min(DEFAULT_MAX_READ_BYTES);
                let bytes = self.read_file(&p.path, max_bytes).await?;
                let size = bytes.len();
                match p.encoding.as_deref() {
                    Some("utf8") | Some("utf-8") => {
                        let text = String::from_utf8(bytes).map_err(|_| {
                            FsError::InvalidArgument("File content is not valid UTF-8".to_string())
                        })?;
                        Ok(json!({ "encoding": "utf8", "content": text, "size": size }))
                    }
                    _ => Ok(json!({
                        "encoding": "base64",
                        "content": BASE64_STD.encode(bytes),
                        "size": size
                    })),
                }
            }
            "fs.writeFile" => {
                let p: WriteFileParam = parse_params(params)?;
                let bytes = match p.encoding.as_deref() {
                    Some("utf8") | Some("utf-8") => p.content.into_bytes(),
                    _ => BASE64_STD.decode(p.content.as_bytes()).map_err(|e| {
                        FsError::InvalidArgument(format!("Invalid base64 content: {e}"))
                    })?,
                };
                self.write_file(&p.path, &bytes, p.create, p.overwrite, p.atomic, p.create_parents)
                    .await?;
                let stat = self.stat(&p.path).await?;
                to_value(stat)
            }
            "fs.delete" => {
                let p: DeleteParam = parse_params(params)?;
                self.delete(&p.path, p.recursive).await?;
                Ok(json!({ "deleted": true }))
            }
            "fs.rename" => {
                let p: TransferParam = parse_params(params)?;
                self.rename(&p.from, &p.to, p.overwrite).await?;
                Ok(json!({ "renamed": true }))
            }
            "fs.copy" => {
                let p: TransferParam = parse_params(params)?;
                self.copy(&p.from, &p.to, p.overwrite).await?;
                Ok(json!({ "copied": true }))
            }
            "fs.mkdir" => {
                let p: MkdirParam = parse_params(params)?;
                self.mkdir(&p.path, p.recursive).await?;
                Ok(json!({ "created": true }))
            }
            "fs.realpath" => {
                let p: PathParam = parse_params(params)?;
                let resolved = self.resolve_existing_path(&p.path)?;
                Ok(json!({ "path": resolved.to_string_lossy() }))
            }
            "fs.gitOriginal" => {
                let q: DiffQuery = parse_params(params)?;
                let payload = self.read_git_diff_pair(&q.path, q.workspace.as_deref()).await?;
                to_value(payload)
            }
            _ => Err(FsError::InvalidArgument(format!("Unknown fs RPC method: {method}"))),
        }
    }

    pub fn resolve_existing_path(&self, raw: &str) -> Result<PathBuf, FsError> {
        let candidate = self.normalize_candidate(raw)?;
        let canonical = fs::canonicalize(&candidate).map_err(|e| FsError::from_io(e, &candidate))?;
        self.ensure_not_sensitive(&canonical)?;
        Ok(canonical)
    }

    pub fn resolve_target_path(&self, raw: &str) -> Result<PathBuf, FsError> {
        let candidate = self.normalize_candidate(raw)?;
        let mut cursor = candidate.as_path();
        let mut tail: Vec<std::ffi::OsString> = Vec::new();

        let anchor = loop {
            if cursor.exists() {
                break fs::canonicalize(cursor).map_err(|e| FsError::from_io(e, cursor))?;
            }
            let Some(name) = cursor.file_name() else {
                break cursor.to_path_buf();
            };
            tail.push(name.to_os_string());
            let Some(parent) = cursor.parent() else {
                break PathBuf::new();
            };
            cursor = parent;
        };

        let mut resolved = anchor;
        for segment in tail.into_iter().rev() {
            resolved.push(segment);
        }
        self.ensure_not_sensitive(&resolved)?;
        Ok(resolved)
    }

    pub async fn stat(&self, raw: &str) -> Result<FileStat, FsError> {
        let candidate = self.resolve_target_path(raw)?;
        let sensitive = self.config.sensitive_directories();
        tokio::task::spawn_blocking(move || {
            let sym_meta =
                fs::symlink_metadata(&candidate).map_err(|e| FsError::from_io(e, &candidate))?;
            let is_symlink = sym_meta.file_type().is_symlink();
            let meta = if is_symlink {
                let target = fs::canonicalize(&candidate)
                    .map_err(|e| FsError::from_io(e, &candidate))?;
                if sensitive.iter().any(|s| target.starts_with(s)) {
                    return Err(FsError::NoPermissions(candidate.display().to_string()));
                }
                fs::metadata(&target).map_err(|e| FsError::from_io(e, &candidate))?
            } else {
                sym_meta
            };
            Ok(metadata_to_stat(&meta, is_symlink))
        })
        .await
        .map_err(|e| FsError::Unavailable(e.to_string()))?
    }

    pub async fn read_directory(&self, raw: &str) -> Result<Vec<DirectoryEntry>, FsError> {
        let dir = self.resolve_existing_path(raw)?;
        let sensitive = self.config.sensitive_directories();
        tokio::task::spawn_blocking(move || {
            let meta = fs::metadata(&dir).map_err(|e| FsError::from_io(e, &dir))?;
            if !meta.is_dir() {
                return Err(FsError::FileNotADirectory(dir.display().to_string()));
            }
            let mut result = Vec::new();
            let read_dir = fs::read_dir(&dir).map_err(|e| FsError::from_io(e, &dir))?;
            for entry in read_dir {
                let Ok(entry) = entry else {
                    continue;
                };
                let path = entry.path();
                if sensitive.iter().any(|s| path.starts_with(s)) {
                    continue;
                }
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                let is_symlink = file_type.is_symlink();
                let effective_meta = if is_symlink {
                    match fs::canonicalize(&path).and_then(|t| {
                        if sensitive.iter().any(|s| t.starts_with(s)) {
                            Err(std::io::Error::from(ErrorKind::PermissionDenied))
                        } else {
                            fs::metadata(t)
                        }
                    }) {
                        Ok(m) => m,
                        Err(_) => continue,
                    }
                } else {
                    match entry.metadata() {
                        Ok(m) => m,
                        Err(_) => continue,
                    }
                };
                let stat = metadata_to_stat(&effective_meta, is_symlink);
                result.push(DirectoryEntry {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    file_type: stat.file_type,
                    size: stat.size,
                    mtime: stat.mtime,
                });
            }
            result.sort_by(|a, b| {
                let a_dir = (a.file_type & FILE_TYPE_DIRECTORY) != 0;
                let b_dir = (b.file_type & FILE_TYPE_DIRECTORY) != 0;
                b_dir
                    .cmp(&a_dir)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
            Ok(result)
        })
        .await
        .map_err(|e| FsError::Unavailable(e.to_string()))?
    }

    pub async fn read_file(&self, raw: &str, max_bytes: usize) -> Result<Vec<u8>, FsError> {
        let path = self.resolve_existing_path(raw)?;
        let meta = tokio::fs::metadata(&path)
            .await
            .map_err(|e| FsError::from_io(e, &path))?;
        if meta.is_dir() {
            return Err(FsError::FileIsADirectory(path.display().to_string()));
        }
        if meta.len() > max_bytes as u64 {
            return Err(FsError::InvalidArgument(format!(
                "File {} ({} bytes) exceeds read limit of {} bytes",
                path.display(),
                meta.len(),
                max_bytes
            )));
        }
        let file = tokio::fs::File::open(&path)
            .await
            .map_err(|e| FsError::from_io(e, &path))?;
        let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes).min(256 * 1024));
        let mut limited = file.take((max_bytes as u64).saturating_add(1));
        limited
            .read_to_end(&mut buf)
            .await
            .map_err(|e| FsError::from_io(e, &path))?;
        if buf.len() > max_bytes {
            return Err(FsError::InvalidArgument(format!(
                "File {} exceeds read limit of {} bytes",
                path.display(),
                max_bytes
            )));
        }
        Ok(buf)
    }

    pub async fn write_file(
        &self,
        raw: &str,
        content: &[u8],
        create: bool,
        overwrite: bool,
        atomic: bool,
        create_parents: bool,
    ) -> Result<(), FsError> {
        let target = self.resolve_target_path(raw)?;
        let data = content.to_vec();
        tokio::task::spawn_blocking(move || {
            let existing_meta = match fs::metadata(&target) {
                Ok(meta) => {
                    if meta.is_dir() {
                        return Err(FsError::FileIsADirectory(target.display().to_string()));
                    }
                    if !overwrite {
                        return Err(FsError::FileExists(target.display().to_string()));
                    }
                    Some(meta)
                }
                Err(err) if err.kind() == ErrorKind::NotFound => {
                    if !create {
                        return Err(FsError::FileNotFound(target.display().to_string()));
                    }
                    None
                }
                Err(err) => return Err(FsError::from_io(err, &target)),
            };

            if let Some(parent) = target.parent() {
                if !parent.exists() {
                    if create_parents {
                        fs::create_dir_all(parent).map_err(|e| FsError::from_io(e, parent))?;
                    } else {
                        return Err(FsError::FileNotFound(parent.display().to_string()));
                    }
                }
            }

            if atomic {
                let mode = existing_unix_mode(existing_meta.as_ref()).unwrap_or(0o644);
                write_file_atomic(&target, &data, mode)
                    .map_err(|e| FsError::Unavailable(e.to_string()))?;
            } else {
                fs::write(&target, &data).map_err(|e| FsError::from_io(e, &target))?;
            }
            Ok(())
        })
        .await
        .map_err(|e| FsError::Unavailable(e.to_string()))?
    }

    pub async fn delete(&self, raw: &str, recursive: bool) -> Result<(), FsError> {
        let target = self.resolve_target_path(raw)?;
        if target == Path::new("/") {
            return Err(FsError::NoPermissions("Refusing to delete root directory".to_string()));
        }
        tokio::task::spawn_blocking(move || {
            let meta = fs::symlink_metadata(&target).map_err(|e| FsError::from_io(e, &target))?;
            if meta.file_type().is_dir() && !meta.file_type().is_symlink() {
                if recursive {
                    fs::remove_dir_all(&target).map_err(|e| FsError::from_io(e, &target))?;
                } else {
                    fs::remove_dir(&target).map_err(|e| FsError::from_io(e, &target))?;
                }
            } else {
                fs::remove_file(&target).map_err(|e| FsError::from_io(e, &target))?;
            }
            Ok(())
        })
        .await
        .map_err(|e| FsError::Unavailable(e.to_string()))?
    }

    pub async fn rename(&self, from_raw: &str, to_raw: &str, overwrite: bool) -> Result<(), FsError> {
        let from = self.resolve_target_path(from_raw)?;
        let to = self.resolve_target_path(to_raw)?;
        tokio::task::spawn_blocking(move || {
            let src_meta = fs::symlink_metadata(&from).map_err(|e| FsError::from_io(e, &from))?;
            if from == to {
                return Ok(());
            }
            if src_meta.is_dir() && to.starts_with(&from) {
                return Err(FsError::InvalidArgument(
                    "Cannot move a directory inside itself".to_string(),
                ));
            }
            if let Ok(dst_meta) = fs::symlink_metadata(&to) {
                if !overwrite {
                    return Err(FsError::FileExists(to.display().to_string()));
                }
                if dst_meta.is_dir() && !dst_meta.file_type().is_symlink() {
                    fs::remove_dir_all(&to).map_err(|e| FsError::from_io(e, &to))?;
                } else {
                    fs::remove_file(&to).map_err(|e| FsError::from_io(e, &to))?;
                }
            }
            if let Some(parent) = to.parent() {
                if !parent.exists() {
                    return Err(FsError::FileNotFound(parent.display().to_string()));
                }
            }
            match fs::rename(&from, &to) {
                Ok(()) => Ok(()),
                Err(err) if is_cross_device(&err) => {
                    copy_recursive(&from, &to)?;
                    if src_meta.is_dir() && !src_meta.file_type().is_symlink() {
                        fs::remove_dir_all(&from).map_err(|e| FsError::from_io(e, &from))?;
                    } else {
                        fs::remove_file(&from).map_err(|e| FsError::from_io(e, &from))?;
                    }
                    Ok(())
                }
                Err(err) => Err(FsError::from_io(err, &to)),
            }
        })
        .await
        .map_err(|e| FsError::Unavailable(e.to_string()))?
    }

    pub async fn copy(&self, from_raw: &str, to_raw: &str, overwrite: bool) -> Result<(), FsError> {
        let from = self.resolve_existing_path(from_raw)?;
        let to = self.resolve_target_path(to_raw)?;
        tokio::task::spawn_blocking(move || {
            let src_meta = fs::metadata(&from).map_err(|e| FsError::from_io(e, &from))?;
            if from == to || (src_meta.is_dir() && to.starts_with(&from)) {
                return Err(FsError::InvalidArgument(
                    "Cannot copy a directory onto or inside itself".to_string(),
                ));
            }
            if let Ok(dst_meta) = fs::symlink_metadata(&to) {
                if !overwrite {
                    return Err(FsError::FileExists(to.display().to_string()));
                }
                if dst_meta.is_dir() && !dst_meta.file_type().is_symlink() {
                    fs::remove_dir_all(&to).map_err(|e| FsError::from_io(e, &to))?;
                } else {
                    fs::remove_file(&to).map_err(|e| FsError::from_io(e, &to))?;
                }
            }
            copy_recursive(&from, &to)
        })
        .await
        .map_err(|e| FsError::Unavailable(e.to_string()))?
    }

    pub async fn mkdir(&self, raw: &str, recursive: bool) -> Result<(), FsError> {
        let target = self.resolve_target_path(raw)?;
        tokio::task::spawn_blocking(move || {
            if recursive {
                if let Ok(meta) = fs::metadata(&target) {
                    if !meta.is_dir() {
                        return Err(FsError::FileExists(target.display().to_string()));
                    }
                    return Ok(());
                }
                fs::create_dir_all(&target).map_err(|e| FsError::from_io(e, &target))
            } else {
                fs::create_dir(&target).map_err(|e| FsError::from_io(e, &target))
            }
        })
        .await
        .map_err(|e| FsError::Unavailable(e.to_string()))?
    }

    pub async fn read_git_diff_pair(
        &self,
        raw_path: &str,
        workspace_override: Option<&str>,
    ) -> Result<GitDiffPayload, FsError> {
        let workspace = match workspace_override.map(str::trim).filter(|s| !s.is_empty()) {
            Some(ws) => self.resolve_existing_path(ws)?,
            None => self.resolve_existing_path(&self.config.default_workspace_dir.to_string_lossy())?,
        };
        let target = {
            let p = Path::new(raw_path.trim());
            if p.is_absolute() {
                self.resolve_target_path(raw_path)?
            } else {
                self.resolve_target_path(&workspace.join(p).to_string_lossy())?
            }
        };

        let rel_path = target
            .strip_prefix(&workspace)
            .unwrap_or(&target)
            .to_string_lossy()
            .replace('\\', "/");

        let modified_bytes = match tokio::fs::read(&target).await {
            Ok(b) => b,
            Err(err) if err.kind() == ErrorKind::NotFound => Vec::new(),
            Err(err) => return Err(FsError::from_io(err, &target)),
        };

        let mut original_bytes = None;
        if let Some(git_bin) = self.config.git_binary() {
            let spec = format!("HEAD:{rel_path}");
            let out = time::timeout(
                Duration::from_secs(GIT_SHOW_TIMEOUT_SECS),
                Command::new(git_bin)
                    .current_dir(&workspace)
                    .args(["show", &spec])
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .output(),
            )
            .await;
            if let Ok(Ok(output)) = out {
                if output.status.success() {
                    original_bytes = Some(output.stdout);
                }
            }
        }

        let is_new = original_bytes.is_none();
        let orig_raw = original_bytes.unwrap_or_default();
        let is_binary = looks_binary(&orig_raw) || looks_binary(&modified_bytes);

        Ok(GitDiffPayload {
            path: target.to_string_lossy().into_owned(),
            relative_path: rel_path,
            is_new,
            is_binary,
            original: if is_binary {
                String::new()
            } else {
                String::from_utf8_lossy(&orig_raw).into_owned()
            },
            modified: if is_binary {
                String::new()
            } else {
                String::from_utf8_lossy(&modified_bytes).into_owned()
            },
        })
    }

    fn normalize_candidate(&self, raw: &str) -> Result<PathBuf, FsError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.contains('\0') {
            return Err(FsError::InvalidArgument("Invalid or empty file path".to_string()));
        }
        let cleaned = trimmed.strip_prefix("file://").unwrap_or(trimmed);
        let path = Path::new(cleaned);
        let joined = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.config.default_workspace_dir.join(path)
        };
        Ok(lexical_normalize(&joined))
    }

    fn ensure_not_sensitive(&self, resolved: &Path) -> Result<(), FsError> {
        if self
            .config
            .sensitive_directories()
            .iter()
            .any(|dir| resolved.starts_with(dir))
        {
            return Err(FsError::NoPermissions(
                "Access to private CodeDroid credentials/config directory is denied".to_string(),
            ));
        }
        Ok(())
    }
}

pub fn router(fs_provider: Arc<FsProvider>) -> Router {
    Router::new()
        .route("/api/fs/rpc", post(handle_rpc))
        .route("/api/fs/diff", get(handle_diff))
        .with_state(fs_provider)
}

async fn handle_rpc(
    State(provider): State<Arc<FsProvider>>,
    Json(req): Json<RpcEnvelope>,
) -> Result<Json<Value>, FsError> {
    let result = provider.dispatch_rpc(&req.method, req.params).await?;
    Ok(Json(json!({ "ok": true, "result": result })))
}

async fn handle_diff(
    State(provider): State<Arc<FsProvider>>,
    Query(query): Query<DiffQuery>,
) -> Result<Json<GitDiffPayload>, FsError> {
    let payload = provider
        .read_git_diff_pair(&query.path, query.workspace.as_deref())
        .await?;
    Ok(Json(payload))
}

fn copy_recursive(from: &Path, to: &Path) -> Result<(), FsError> {
    let sym_meta = fs::symlink_metadata(from).map_err(|e| FsError::from_io(e, from))?;
    if sym_meta.file_type().is_symlink() {
        let target = fs::read_link(from).map_err(|e| FsError::from_io(e, from))?;
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, to).map_err(|e| FsError::from_io(e, to))?;
            return Ok(());
        }
        #[cfg(windows)]
        {
            let res = if fs::metadata(from).is_ok_and(|m| m.is_dir()) {
                std::os::windows::fs::symlink_dir(&target, to)
            } else {
                std::os::windows::fs::symlink_file(&target, to)
            };
            res.map_err(|e| FsError::from_io(e, to))?;
            return Ok(());
        }
    }

    if sym_meta.is_dir() {
        fs::create_dir_all(to).map_err(|e| FsError::from_io(e, to))?;
        for entry in fs::read_dir(from).map_err(|e| FsError::from_io(e, from))? {
            let entry = entry.map_err(|e| FsError::from_io(e, from))?;
            copy_recursive(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else {
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(|e| FsError::from_io(e, parent))?;
        }
        fs::copy(from, to).map_err(|e| FsError::from_io(e, to))?;
    }
    Ok(())
}

fn metadata_to_stat(meta: &fs::Metadata, is_symlink: bool) -> FileStat {
    let mut file_type = if meta.is_dir() {
        FILE_TYPE_DIRECTORY
    } else if meta.is_file() {
        FILE_TYPE_FILE
    } else {
        FILE_TYPE_UNKNOWN
    };
    if is_symlink {
        file_type |= FILE_TYPE_SYMLINK;
    }
    let mtime = meta.modified().map(system_time_ms).unwrap_or(0);
    let ctime = meta.created().map(system_time_ms).unwrap_or(mtime);
    let permissions = meta
        .permissions()
        .readonly()
        .then_some(FILE_PERMISSION_READONLY);
    FileStat {
        file_type,
        ctime,
        mtime,
        size: if meta.is_dir() { 0 } else { meta.len() },
        permissions,
    }
}

fn system_time_ms(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

fn looks_binary(bytes: &[u8]) -> bool {
    let sample = &bytes[..bytes.len().min(8192)];
    sample.contains(&0)
}

#[cfg(unix)]
fn existing_unix_mode(meta: Option<&fs::Metadata>) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    meta.map(|m| m.permissions().mode() & 0o777)
}

#[cfg(not(unix))]
fn existing_unix_mode(_meta: Option<&fs::Metadata>) -> Option<u32> {
    None
}

#[cfg(unix)]
fn is_cross_device(err: &std::io::Error) -> bool {
    err.raw_os_error() == Some(libc::EXDEV)
}

#[cfg(not(unix))]
fn is_cross_device(err: &std::io::Error) -> bool {
    err.raw_os_error() == Some(17)
}

fn parse_params<T: for<'de> Deserialize<'de>>(value: Value) -> Result<T, FsError> {
    serde_json::from_value(value)
        .map_err(|e| FsError::InvalidArgument(format!("Invalid RPC params: {e}")))
}

fn to_value<T: Serialize>(value: T) -> Result<Value, FsError> {
    serde_json::to_value(value).map_err(|e| FsError::Unavailable(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{generate_hex_token, EnginePathsInput};

    fn make_provider() -> (PathBuf, Arc<EngineConfig>, FsProvider) {
        let base = std::env::temp_dir().join(format!("codedroid-fs-{}", generate_hex_token(6)));
        let (cfg, _) = EngineConfig::initialize(EnginePathsInput {
            native_lib_dir: base.join("jni"),
            prefix_dir: base.join("prefix"),
            web_root_dir: base.join("web"),
            extensions_dir: base.join("ext"),
            default_workspace_dir: base.join("ws"),
        })
        .unwrap();
        let cfg = Arc::new(cfg);
        let provider = FsProvider::new(Arc::clone(&cfg));
        (base, cfg, provider)
    }

    #[tokio::test]
    async fn performs_crud_and_blocks_sensitive_directories() {
        let (base, cfg, provider) = make_provider();

        provider
            .write_file("src/hello.txt", b"hello codedroid", true, true, true, true)
            .await
            .unwrap();
        let bytes = provider.read_file("src/hello.txt", 1024).await.unwrap();
        assert_eq!(bytes, b"hello codedroid");

        let exists_err = provider
            .write_file("src/hello.txt", b"nope", true, false, true, false)
            .await;
        assert!(matches!(exists_err, Err(FsError::FileExists(_))));

        provider.copy("src/hello.txt", "src/copied.txt", false).await.unwrap();
        provider.rename("src/copied.txt", "src/moved.txt", false).await.unwrap();
        let entries = provider.read_directory("src").await.unwrap();
        assert_eq!(entries.len(), 2);

        let secret_path = cfg.agy_config_dir.join("credentials.json");
        let denied = provider
            .write_file(&secret_path.to_string_lossy(), b"x", true, true, true, false)
            .await;
        assert!(matches!(denied, Err(FsError::NoPermissions(_))));

        provider.delete("src", true).await.unwrap();
        assert!(matches!(provider.stat("src").await, Err(FsError::FileNotFound(_))));

        let _ = fs::remove_dir_all(&base);
    }
}
