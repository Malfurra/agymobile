pub mod ws_pty;

use crate::config::{generate_hex_token, unix_now_secs, EngineConfig};
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicI32, AtomicU16, Ordering},
        Arc, Mutex,
    },
};
use thiserror::Error;
use tokio::sync::{broadcast, RwLock};
use tracing::info;

const MAX_SESSIONS: usize = 16;
const SCROLLBACK_CAPACITY_BYTES: usize = 64 * 1024;
const OUTPUT_BROADCAST_CAPACITY: usize = 256;
const DEFAULT_COLS: u16 = 80;
const DEFAULT_ROWS: u16 = 24;
const MIN_DIMENSION: u16 = 2;
const MAX_DIMENSION: u16 = 500;

#[derive(Debug, Error)]
pub enum PtyError {
    #[error("Invalid PTY session identifier: {0}")]
    InvalidSessionId(String),
    #[error("Invalid working directory: {0}")]
    InvalidWorkingDir(String),
    #[error("PTY session not found: {0}")]
    SessionNotFound(String),
    #[error("Maximum concurrent terminal sessions ({MAX_SESSIONS}) reached")]
    TooManySessions,
    #[error("Unsupported POSIX signal: {0}")]
    InvalidSignal(String),
    #[error("PTY session is closed")]
    SessionClosed,
    #[error("PTY operation failed: {0}")]
    Io(String),
}

impl IntoResponse for PtyError {
    fn into_response(self) -> Response {
        let (status, code) = match &self {
            Self::InvalidSessionId(_) | Self::InvalidWorkingDir(_) | Self::InvalidSignal(_) => {
                (StatusCode::BAD_REQUEST, "INVALID_PTY_REQUEST")
            }
            Self::SessionNotFound(_) => (StatusCode::NOT_FOUND, "PTY_NOT_FOUND"),
            Self::TooManySessions => (StatusCode::TOO_MANY_REQUESTS, "PTY_LIMIT_REACHED"),
            Self::SessionClosed => (StatusCode::GONE, "PTY_CLOSED"),
            Self::Io(_) => (StatusCode::INTERNAL_SERVER_ERROR, "PTY_IO_ERROR"),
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

#[derive(Debug, Clone)]
pub enum PtyEvent {
    Output(Bytes),
    Exit(Option<i32>),
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CreateSessionOptions {
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub cols: Option<u16>,
    #[serde(default)]
    pub rows: Option<u16>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub shell_mode: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionInfo {
    pub session_id: String,
    pub cwd: String,
    pub shell: String,
    pub cols: u16,
    pub rows: u16,
    pub alive: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub created_at_epoch: u64,
}

struct SharedState {
    scrollback: Mutex<VecDeque<u8>>,
    tx: broadcast::Sender<PtyEvent>,
    alive: AtomicBool,
    exit_code: Mutex<Option<i32>>,
    child_pid: AtomicI32,
}

impl SharedState {
    fn new(pid: i32) -> Self {
        let (tx, _) = broadcast::channel(OUTPUT_BROADCAST_CAPACITY);
        Self {
            scrollback: Mutex::new(VecDeque::with_capacity(4096)),
            tx,
            alive: AtomicBool::new(true),
            exit_code: Mutex::new(None),
            child_pid: AtomicI32::new(pid),
        }
    }

    fn push_output(&self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        if let Ok(mut buf) = self.scrollback.lock() {
            if data.len() >= SCROLLBACK_CAPACITY_BYTES {
                buf.clear();
                let start = data.len() - SCROLLBACK_CAPACITY_BYTES;
                buf.extend(&data[start..]);
            } else {
                let overflow = (buf.len() + data.len()).saturating_sub(SCROLLBACK_CAPACITY_BYTES);
                if overflow > 0 {
                    buf.drain(..overflow);
                }
                buf.extend(data);
            }
        }
        let _ = self.tx.send(PtyEvent::Output(Bytes::copy_from_slice(data)));
    }

    fn mark_exited(&self, code: Option<i32>) {
        self.child_pid.store(0, Ordering::Release);
        if self.alive.swap(false, Ordering::AcqRel) {
            if let Ok(mut slot) = self.exit_code.lock() {
                *slot = code;
            }
            let _ = self.tx.send(PtyEvent::Exit(code));
        }
    }

    fn snapshot_scrollback(&self, max_bytes: usize) -> Vec<u8> {
        let Ok(buf) = self.scrollback.lock() else {
            return Vec::new();
        };
        let len = buf.len();
        let take = len.min(max_bytes);
        let skip = len - take;
        buf.iter().skip(skip).copied().collect()
    }
}

pub struct PtySession {
    session_id: String,
    cwd: PathBuf,
    shell: String,
    cols: AtomicU16,
    rows: AtomicU16,
    created_at_epoch: u64,
    shared: Arc<SharedState>,
    backend: platform::PlatformPty,
}

impl PtySession {
    pub fn info(&self) -> SessionInfo {
        let exit_code = self.shared.exit_code.lock().ok().and_then(|g| *g);
        SessionInfo {
            session_id: self.session_id.clone(),
            cwd: self.cwd.to_string_lossy().into_owned(),
            shell: self.shell.clone(),
            cols: self.cols.load(Ordering::Acquire),
            rows: self.rows.load(Ordering::Acquire),
            alive: self.shared.alive.load(Ordering::Acquire),
            exit_code,
            created_at_epoch: self.created_at_epoch,
        }
    }

    pub fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::Acquire)
    }

    pub fn subscribe(&self, include_replay: bool) -> (Vec<u8>, broadcast::Receiver<PtyEvent>, bool) {
        let rx = self.shared.tx.subscribe();
        let replay = if include_replay {
            self.shared.snapshot_scrollback(SCROLLBACK_CAPACITY_BYTES)
        } else {
            Vec::new()
        };
        let alive = self.shared.alive.load(Ordering::Acquire);
        (replay, rx, alive)
    }

    pub fn recent_output(&self, max_bytes: usize, strip_ansi_codes: bool) -> String {
        let raw = self
            .shared
            .snapshot_scrollback(max_bytes.min(SCROLLBACK_CAPACITY_BYTES));
        let text = String::from_utf8_lossy(&raw);
        if strip_ansi_codes {
            strip_ansi(&text)
        } else {
            text.into_owned()
        }
    }

    pub async fn write(&self, data: Vec<u8>) -> Result<(), PtyError> {
        if !self.is_alive() {
            return Err(PtyError::SessionClosed);
        }
        if data.is_empty() {
            return Ok(());
        }
        self.backend.write(&self.shared, data).await
    }

    pub fn resize(&self, cols: u16, rows: u16) -> Result<(u16, u16), PtyError> {
        let clamped_cols = cols.clamp(MIN_DIMENSION, MAX_DIMENSION);
        let clamped_rows = rows.clamp(MIN_DIMENSION, MAX_DIMENSION);
        self.backend.resize(clamped_cols, clamped_rows)?;
        self.cols.store(clamped_cols, Ordering::Release);
        self.rows.store(clamped_rows, Ordering::Release);
        Ok((clamped_cols, clamped_rows))
    }

    pub fn send_signal(&self, name: &str) -> Result<(), PtyError> {
        self.backend.send_signal(&self.shared, name)
    }

    pub async fn terminate(&self) {
        self.backend.terminate(&self.shared).await;
    }
}

pub struct PtyManager {
    config: Arc<EngineConfig>,
    sessions: RwLock<HashMap<String, Arc<PtySession>>>,
}

impl PtyManager {
    pub fn new(config: Arc<EngineConfig>) -> Self {
        Self {
            config,
            sessions: RwLock::new(HashMap::new()),
        }
    }

    pub async fn create_session(
        &self,
        opts: CreateSessionOptions,
    ) -> Result<Arc<PtySession>, PtyError> {
        let session_id = match opts.session_id.as_deref() {
            Some(raw) => validate_session_id(raw)?,
            None => format!("term-{}", generate_hex_token(6)),
        };

        let mut sessions = self.sessions.write().await;
        if let Some(existing) = sessions.get(&session_id) {
            if existing.is_alive() {
                if let (Some(c), Some(r)) = (opts.cols, opts.rows) {
                    let _ = existing.resize(c, r);
                }
                return Ok(Arc::clone(existing));
            }
            sessions.remove(&session_id);
        }

        if sessions.len() >= MAX_SESSIONS {
            sessions.retain(|_, s| s.is_alive());
        }
        if sessions.len() >= MAX_SESSIONS {
            return Err(PtyError::TooManySessions);
        }

        let cwd = self.resolve_cwd(opts.cwd.as_deref())?;
        let cols = opts.cols.unwrap_or(DEFAULT_COLS).clamp(MIN_DIMENSION, MAX_DIMENSION);
        let rows = opts.rows.unwrap_or(DEFAULT_ROWS).clamp(MIN_DIMENSION, MAX_DIMENSION);

        let command = opts
            .command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let shell_mode = opts
            .shell_mode
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let (shell, shared, backend) = platform::spawn_shell(
            &self.config,
            &session_id,
            &cwd,
            cols,
            rows,
            command,
            shell_mode,
        )?;

        let session = Arc::new(PtySession {
            session_id: session_id.clone(),
            cwd,
            shell,
            cols: AtomicU16::new(cols),
            rows: AtomicU16::new(rows),
            created_at_epoch: unix_now_secs(),
            shared,
            backend,
        });

        sessions.insert(session_id.clone(), Arc::clone(&session));
        info!(session_id = %session_id, cols = cols, rows = rows, "Started PTY terminal session");
        Ok(session)
    }

    pub async fn get_or_create_session(
        &self,
        session_id: &str,
        cwd: Option<String>,
        cols: Option<u16>,
        rows: Option<u16>,
        shell_mode: Option<String>,
    ) -> Result<Arc<PtySession>, PtyError> {
        let validated = validate_session_id(session_id)?;
        if let Some(existing) = self.sessions.read().await.get(&validated).cloned() {
            if existing.is_alive() {
                if let (Some(c), Some(r)) = (cols, rows) {
                    let _ = existing.resize(c, r);
                }
                return Ok(existing);
            }
            // Preserve finished one-shot runner sessions (`run-*`) so a late-connecting
            // WebSocket still receives the buffered output and real exit code instead of
            // discarding the output and spawning an empty interactive shell.
            if validated.starts_with("run-") {
                return Ok(existing);
            }
        }
        self.create_session(CreateSessionOptions {
            session_id: Some(validated),
            cwd,
            cols,
            rows,
            command: None,
            shell_mode,
        })
        .await
    }

    pub async fn get_session(&self, session_id: &str) -> Result<Arc<PtySession>, PtyError> {
        let validated = validate_session_id(session_id)?;
        self.sessions
            .read()
            .await
            .get(&validated)
            .cloned()
            .ok_or(PtyError::SessionNotFound(validated))
    }

    pub async fn list_sessions(&self) -> Vec<SessionInfo> {
        let mut list: Vec<SessionInfo> = self
            .sessions
            .read()
            .await
            .values()
            .map(|s| s.info())
            .collect();
        list.sort_by_key(|s| s.created_at_epoch);
        list
    }

    pub async fn close_session(&self, session_id: &str) -> Result<(), PtyError> {
        let validated = validate_session_id(session_id)?;
        let removed = self
            .sessions
            .write()
            .await
            .remove(&validated)
            .ok_or_else(|| PtyError::SessionNotFound(validated.clone()))?;
        removed.terminate().await;
        info!(session_id = %validated, "Closed PTY terminal session");
        Ok(())
    }

    pub async fn close_all(&self) {
        let drained: Vec<Arc<PtySession>> = self
            .sessions
            .write()
            .await
            .drain()
            .map(|(_, s)| s)
            .collect();
        for session in drained {
            session.terminate().await;
        }
    }

    fn resolve_cwd(&self, requested: Option<&str>) -> Result<PathBuf, PtyError> {
        let raw = match requested.map(str::trim).filter(|s| !s.is_empty()) {
            Some(p) => PathBuf::from(p),
            None => self.config.default_workspace_dir.clone(),
        };
        let canonical = std::fs::canonicalize(&raw)
            .map_err(|e| PtyError::InvalidWorkingDir(format!("{} ({e})", raw.display())))?;
        if !canonical.is_dir() {
            return Err(PtyError::InvalidWorkingDir(format!(
                "{} is not a directory",
                canonical.display()
            )));
        }
        if self
            .config
            .sensitive_directories()
            .iter()
            .any(|dir| canonical.starts_with(dir))
        {
            return Err(PtyError::InvalidWorkingDir(
                "cannot launch shell inside private CodeDroid configuration directory".to_string(),
            ));
        }
        // If Android scoped storage blocks listing the requested folder (e.g. before
        // MANAGE_EXTERNAL_STORAGE is granted), fall back to the writable sandbox home
        // so `ls` and tools work cleanly without Permission denied.
        if std::fs::read_dir(&canonical).is_err() {
            if std::fs::read_dir(&self.config.default_workspace_dir).is_ok() {
                return Ok(self.config.default_workspace_dir.clone());
            }
            return Ok(self.config.home_dir.clone());
        }
        Ok(canonical)
    }
}

pub fn validate_session_id(raw: &str) -> Result<String, PtyError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(PtyError::InvalidSessionId(
            "session_id must be 1..=64 characters".to_string(),
        ));
    }
    let ok = trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !ok || trimmed.starts_with('.') {
        return Err(PtyError::InvalidSessionId(format!(
            "unsupported characters in '{trimmed}'"
        )));
    }
    Ok(trimmed.to_string())
}

pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(unix)]
mod platform {
    use super::{PtyError, SharedState};
    use crate::config::EngineConfig;
    use std::{
        fs::File,
        io::{Read, Write},
        os::{
            fd::{AsRawFd, FromRawFd, OwnedFd},
            unix::process::CommandExt,
        },
        path::{Path, PathBuf},
        process::Stdio,
        sync::{atomic::Ordering, Arc, Mutex},
        time::Duration,
    };
    use tokio::sync::Mutex as AsyncMutex;

    pub(super) enum PlatformPty {
        Pty {
            master_ctl: Arc<Mutex<Option<OwnedFd>>>,
            writer: Arc<AsyncMutex<Option<File>>>,
        },
        Pipe {
            stdin_writer: Arc<AsyncMutex<Option<std::process::ChildStdin>>>,
        },
    }

    impl PlatformPty {
        pub(super) async fn write(&self, shared: &SharedState, data: Vec<u8>) -> Result<(), PtyError> {
            match self {
                Self::Pty { writer, .. } => {
                    let writer_arc = Arc::clone(writer);
                    let mut guard = writer_arc.lock().await;
                    let Some(file) = guard.as_mut() else {
                        return Err(PtyError::SessionClosed);
                    };
                    let cloned = file
                        .try_clone()
                        .map_err(|e| PtyError::Io(format!("failed to duplicate PTY writer fd: {e}")))?;
                    drop(guard);

                    tokio::task::spawn_blocking(move || {
                        let mut f = cloned;
                        f.write_all(&data)
                            .map_err(|e| PtyError::Io(format!("PTY write error: {e}")))
                    })
                    .await
                    .map_err(|e| PtyError::Io(format!("PTY write task failed: {e}")))?
                }
                Self::Pipe { stdin_writer } => {
                    // In pipe fallback mode there is no kernel TTY line discipline to turn
                    // Ctrl+C (0x03) into SIGINT; intercept it and signal child processes directly.
                    if data == [0x03] {
                        let _ = self.send_signal(shared, "SIGINT");
                        return Ok(());
                    }
                    let writer_arc = Arc::clone(stdin_writer);
                    let mut guard = writer_arc.lock().await;
                    let Some(stdin) = guard.as_mut() else {
                        return Err(PtyError::SessionClosed);
                    };
                    stdin
                        .write_all(&data)
                        .and_then(|_| stdin.flush())
                        .map_err(|e| PtyError::Io(format!("pipe write error: {e}")))
                }
            }
        }

        pub(super) fn resize(&self, cols: u16, rows: u16) -> Result<(), PtyError> {
            match self {
                Self::Pty { master_ctl, .. } => {
                    let guard = master_ctl
                        .lock()
                        .map_err(|_| PtyError::Io("PTY control lock poisoned".to_string()))?;
                    let Some(fd) = guard.as_ref() else {
                        return Err(PtyError::SessionClosed);
                    };
                    let ws = libc::winsize {
                        ws_row: rows,
                        ws_col: cols,
                        ws_xpixel: 0,
                        ws_ypixel: 0,
                    };
                    // SAFETY: `fd` is a valid open PTY master descriptor owned by `guard`.
                    let rc = unsafe { libc::ioctl(fd.as_raw_fd(), libc::TIOCSWINSZ as _, &ws) };
                    if rc != 0 {
                        return Err(PtyError::Io(format!(
                            "TIOCSWINSZ failed: {}",
                            std::io::Error::last_os_error()
                        )));
                    }
                    Ok(())
                }
                Self::Pipe { .. } => Ok(()),
            }
        }

        pub(super) fn send_signal(&self, shared: &SharedState, name: &str) -> Result<(), PtyError> {
            let sig = match name.to_ascii_uppercase().as_str() {
                "SIGINT" | "INT" => libc::SIGINT,
                "SIGTERM" | "TERM" => libc::SIGTERM,
                "SIGHUP" | "HUP" => libc::SIGHUP,
                "SIGQUIT" | "QUIT" => libc::SIGQUIT,
                "SIGTSTP" | "TSTP" => libc::SIGTSTP,
                "SIGCONT" | "CONT" => libc::SIGCONT,
                "SIGKILL" | "KILL" => libc::SIGKILL,
                other => return Err(PtyError::InvalidSignal(other.to_string())),
            };
            let pid = shared.child_pid.load(Ordering::Acquire);
            if pid <= 0 {
                return Err(PtyError::SessionClosed);
            }
            match self {
                Self::Pty { master_ctl, .. } => {
                    // Signal the actual foreground process group (e.g. `python3 -m http.server`)
                    // rather than only the shell's own process group.
                    let fg_pgid = master_ctl
                        .lock()
                        .ok()
                        .and_then(|g| g.as_ref().map(|fd| unsafe { libc::tcgetpgrp(fd.as_raw_fd()) }))
                        .filter(|&pgid| pgid > 0);
                    if let Some(pgid) = fg_pgid {
                        unsafe {
                            libc::kill(-pgid, sig);
                        }
                    } else {
                        unsafe {
                            libc::kill(-(pid as libc::pid_t), sig);
                        }
                    }
                    // Also send signal to any direct/nested children if SIGINT didn't reach a
                    // process that created its own pgid.
                    if sig == libc::SIGINT {
                        let descendants = collect_descendant_pids(pid);
                        for child_pid in descendants {
                            unsafe {
                                libc::kill(child_pid as libc::pid_t, sig);
                            }
                        }
                    }
                }
                Self::Pipe { .. } => {
                    // In pipe mode, signal child processes first so the interactive shell survives Ctrl+C.
                    let descendants = collect_descendant_pids(pid);
                    if !descendants.is_empty() && sig == libc::SIGINT {
                        for child_pid in descendants {
                            unsafe {
                                libc::kill(child_pid as libc::pid_t, sig);
                            }
                        }
                    } else {
                        unsafe {
                            libc::kill(-(pid as libc::pid_t), sig);
                        }
                    }
                }
            }
            Ok(())
        }

        pub(super) async fn terminate(&self, shared: &SharedState) {
            let pid = shared.child_pid.load(Ordering::Acquire);
            if pid > 0 {
                // SAFETY: `pid` is the process group leader of the spawned child.
                unsafe {
                    libc::kill(-(pid as libc::pid_t), libc::SIGHUP);
                }
                for _ in 0..10 {
                    if !shared.alive.load(Ordering::Acquire) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                let pid_after = shared.child_pid.load(Ordering::Acquire);
                if pid_after > 0 {
                    unsafe {
                        libc::kill(-(pid_after as libc::pid_t), libc::SIGTERM);
                    }
                    tokio::time::sleep(Duration::from_millis(200)).await;
                }
                let pid_final = shared.child_pid.load(Ordering::Acquire);
                if pid_final > 0 {
                    unsafe {
                        libc::kill(-(pid_final as libc::pid_t), libc::SIGKILL);
                    }
                }
            }
            match self {
                Self::Pty { master_ctl, writer } => {
                    *writer.lock().await = None;
                    if let Ok(mut ctl) = master_ctl.lock() {
                        *ctl = None;
                    }
                }
                Self::Pipe { stdin_writer } => {
                    *stdin_writer.lock().await = None;
                }
            }
        }
    }

    pub(super) fn spawn_shell(
        config: &EngineConfig,
        session_id: &str,
        cwd: &Path,
        cols: u16,
        rows: u16,
        command: Option<&str>,
        shell_mode: Option<&str>,
    ) -> Result<(String, Arc<SharedState>, PlatformPty), PtyError> {
        let ws = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let mut master_raw: libc::c_int = -1;
        let mut slave_raw: libc::c_int = -1;
        // SAFETY: passing valid stack pointers to `openpty`.
        let rc = unsafe {
            libc::openpty(
                &mut master_raw,
                &mut slave_raw,
                std::ptr::null_mut(),
                std::ptr::null(),
                &ws,
            )
        };
        if rc != 0 {
            // Android 10-15 SELinux `untrusted_app` policies on some OEM ROMs deny
            // `/dev/pts` slave opening. Seamlessly fall back to piped stdio so Run &
            // Debug and terminal execution still work reliably on every Android phone.
            return spawn_piped_shell(config, session_id, cwd, command, shell_mode);
        }

        // SAFETY: `openpty` returned 0 so both descriptors are valid and newly owned.
        let master_fd = unsafe { OwnedFd::from_raw_fd(master_raw) };
        let slave_fd = unsafe { OwnedFd::from_raw_fd(slave_raw) };
        set_cloexec(master_fd.as_raw_fd());
        set_cloexec(slave_fd.as_raw_fd());

        let slave_in = slave_fd
            .try_clone()
            .map_err(|e| PtyError::Io(format!("clone slave stdin fd: {e}")))?;
        let slave_out = slave_fd
            .try_clone()
            .map_err(|e| PtyError::Io(format!("clone slave stdout fd: {e}")))?;
        let slave_err = slave_fd;

        let (mut cmd, shell_display) =
            build_unix_shell_command(config, session_id, cwd, command, shell_mode);
        cmd.stdin(Stdio::from(slave_in))
            .stdout(Stdio::from(slave_out))
            .stderr(Stdio::from(slave_err));

        // SAFETY: Closure performs strictly async-signal-safe syscalls after fork.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                for sig in [
                    libc::SIGPIPE,
                    libc::SIGINT,
                    libc::SIGQUIT,
                    libc::SIGTSTP,
                    libc::SIGTTIN,
                    libc::SIGTTOU,
                ] {
                    libc::signal(sig, libc::SIG_DFL);
                }
                Ok(())
            });
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| PtyError::Io(format!("failed to spawn shell {shell_display}: {e}")))?;
        let pid = child.id() as i32;
        let shared = Arc::new(SharedState::new(pid));

        let read_fd = master_fd
            .try_clone()
            .map_err(|e| PtyError::Io(format!("clone master reader fd: {e}")))?;
        let write_fd = master_fd
            .try_clone()
            .map_err(|e| PtyError::Io(format!("clone master writer fd: {e}")))?;

        let read_shared = Arc::clone(&shared);
        let thread_suffix: String = session_id.chars().take(8).collect();
        let (read_done_tx, read_done_rx) = std::sync::mpsc::channel::<()>();
        let _ = std::thread::Builder::new()
            .name(format!("pty-r-{thread_suffix}"))
            .spawn(move || {
                let mut reader = File::from(read_fd);
                let mut buf = [0u8; 8192];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => read_shared.push_output(&buf[..n]),
                        Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                let _ = read_done_tx.send(());
            });

        let wait_shared = Arc::clone(&shared);
        let master_ctl = Arc::new(Mutex::new(Some(master_fd)));
        let ctl_for_wait = Arc::clone(&master_ctl);
        let _ = std::thread::Builder::new()
            .name(format!("pty-w-{thread_suffix}"))
            .spawn(move || {
                let code = child.wait().ok().and_then(|s| s.code());
                // Allow the PTY reader thread to drain buffered output before emitting Exit.
                let _ = read_done_rx.recv_timeout(Duration::from_millis(250));
                wait_shared.mark_exited(code);
                if let Ok(mut ctl) = ctl_for_wait.lock() {
                    *ctl = None;
                }
            });

        Ok((
            shell_display,
            shared,
            PlatformPty::Pty {
                master_ctl,
                writer: Arc::new(AsyncMutex::new(Some(File::from(write_fd)))),
            },
        ))
    }

    fn spawn_piped_shell(
        config: &EngineConfig,
        session_id: &str,
        cwd: &Path,
        command: Option<&str>,
        shell_mode: Option<&str>,
    ) -> Result<(String, Arc<SharedState>, PlatformPty), PtyError> {
        let (mut cmd, shell_display) =
            build_unix_shell_command(config, session_id, cwd, command, shell_mode);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        // SAFETY: `setsid` and default signal handlers are async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                let _ = libc::setsid();
                for sig in [libc::SIGPIPE, libc::SIGINT, libc::SIGQUIT] {
                    libc::signal(sig, libc::SIG_DFL);
                }
                Ok(())
            });
        }

        let mut child = cmd.spawn().map_err(|e| {
            PtyError::Io(format!("failed to spawn shell {shell_display}: {e}"))
        })?;
        let pid = child.id() as i32;
        let shared = Arc::new(SharedState::new(pid));
        let stdin_pipe = child.stdin.take();
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let thread_suffix: String = session_id.chars().take(8).collect();

        let (out_done_tx, out_done_rx) = std::sync::mpsc::channel::<()>();
        if let Some(mut stdout) = stdout_pipe {
            let s = Arc::clone(&shared);
            let tx = out_done_tx.clone();
            let _ = std::thread::Builder::new()
                .name(format!("pipe-o-{thread_suffix}"))
                .spawn(move || {
                    let mut buf = [0u8; 8192];
                    loop {
                        match stdout.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => s.push_output(&buf[..n]),
                            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                            Err(_) => break,
                        }
                    }
                    let _ = tx.send(());
                });
        } else {
            let _ = out_done_tx.send(());
        }
        let (err_done_tx, err_done_rx) = std::sync::mpsc::channel::<()>();
        if let Some(mut stderr) = stderr_pipe {
            let s = Arc::clone(&shared);
            let tx = err_done_tx.clone();
            let _ = std::thread::Builder::new()
                .name(format!("pipe-e-{thread_suffix}"))
                .spawn(move || {
                    let mut buf = [0u8; 8192];
                    loop {
                        match stderr.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => s.push_output(&buf[..n]),
                            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                            Err(_) => break,
                        }
                    }
                    let _ = tx.send(());
                });
        } else {
            let _ = err_done_tx.send(());
        }

        let wait_shared = Arc::clone(&shared);
        let _ = std::thread::Builder::new()
            .name(format!("pipe-w-{thread_suffix}"))
            .spawn(move || {
                let code = child.wait().ok().and_then(|s| s.code());
                let _ = out_done_rx.recv_timeout(Duration::from_millis(250));
                let _ = err_done_rx.recv_timeout(Duration::from_millis(250));
                wait_shared.mark_exited(code);
            });

        Ok((
            shell_display,
            shared,
            PlatformPty::Pipe {
                stdin_writer: Arc::new(AsyncMutex::new(stdin_pipe)),
            },
        ))
    }

    fn collect_descendant_pids(root_pid: i32) -> Vec<i32> {
        let mut children_by_ppid: std::collections::HashMap<i32, Vec<i32>> =
            std::collections::HashMap::new();
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return Vec::new();
        };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let Ok(pid) = name.parse::<i32>() else {
                continue;
            };
            let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            let Some(rparen) = stat.rfind(')') else {
                continue;
            };
            let after = stat[rparen + 1..].trim();
            let mut fields = after.split_whitespace();
            let _state = fields.next();
            if let Some(ppid_str) = fields.next() {
                if let Ok(ppid) = ppid_str.parse::<i32>() {
                    children_by_ppid.entry(ppid).or_default().push(pid);
                }
            }
        }
        let mut result = Vec::new();
        let mut stack = vec![root_pid];
        let mut seen = std::collections::HashSet::new();
        seen.insert(root_pid);
        while let Some(cur) = stack.pop() {
            if let Some(kids) = children_by_ppid.get(&cur) {
                for &kid in kids {
                    if seen.insert(kid) {
                        result.push(kid);
                        stack.push(kid);
                    }
                }
            }
        }
        result
    }

    fn build_unix_shell_command(
        config: &EngineConfig,
        session_id: &str,
        cwd: &Path,
        command: Option<&str>,
        shell_mode: Option<&str>,
    ) -> (std::process::Command, String) {
        let prefer_ubuntu = !matches!(shell_mode, Some(m) if m.eq_ignore_ascii_case("host"));
        if prefer_ubuntu {
            if let Some(spec) = crate::ubuntu::build_ubuntu_proot_launch(config, cwd, command) {
                let mut cmd = std::process::Command::new(&spec.program);
                cmd.arg0(&spec.argv0)
                    .args(&spec.args)
                    .current_dir(cwd)
                    .env("TERM", "xterm-256color")
                    .env("COLORTERM", "truecolor")
                    .env("CODEDROID_TERMINAL_ID", session_id);
                for (k, v) in spec.env_overrides {
                    cmd.env(k, v);
                }
                for k in spec.env_remove {
                    cmd.env_remove(k);
                }
                return (cmd, "ubuntu-24.04".to_string());
            }
        }

        let (shell_bin, shell_argv0, shell_args) = resolve_unix_shell(config, command);
        let shell_display = shell_bin.to_string_lossy().into_owned();
        let mut cmd = std::process::Command::new(&shell_bin);
        cmd.arg0(&shell_argv0)
            .args(&shell_args)
            .current_dir(cwd)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("SHELL", &shell_display)
            .env("ENV", &config.profile_path)
            .env("CODEDROID_TERMINAL_ID", session_id);
        for (k, v) in config.child_env() {
            cmd.env(k, v);
        }
        (cmd, shell_display)
    }

    fn resolve_unix_shell(
        config: &EngineConfig,
        command: Option<&str>,
    ) -> (PathBuf, String, Vec<String>) {
        if let Some(cmd_str) = command {
            let profile = config.profile_path.to_string_lossy().replace('\'', "'\"'\"'");
            let script = format!("if [ -r '{profile}' ]; then . '{profile}'; fi\n{cmd_str}");
            if let Some(bash) = config.bash_binary() {
                return (bash, "bash".to_string(), vec!["-c".to_string(), script]);
            }
            let system_sh = if cfg!(target_os = "android") {
                PathBuf::from("/system/bin/sh")
            } else {
                PathBuf::from("/bin/sh")
            };
            return (system_sh, "sh".to_string(), vec!["-c".to_string(), script]);
        }
        if let Some(bash) = config.bash_binary() {
            return (
                bash,
                "bash".to_string(),
                vec![
                    "--rcfile".to_string(),
                    config.profile_path.to_string_lossy().into_owned(),
                    "-i".to_string(),
                ],
            );
        }
        let system_sh = if cfg!(target_os = "android") {
            PathBuf::from("/system/bin/sh")
        } else {
            PathBuf::from("/bin/sh")
        };
        (system_sh, "sh".to_string(), vec!["-i".to_string()])
    }

    fn set_cloexec(fd: libc::c_int) {
        // SAFETY: manipulating descriptor flags on a valid open fd.
        unsafe {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags >= 0 {
                libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
            }
        }
    }
}

#[cfg(not(unix))]
mod platform {
    use super::{PtyError, SharedState};
    use crate::config::EngineConfig;
    use std::{
        path::Path,
        process::Stdio,
        sync::Arc,
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        process::Command,
        sync::{mpsc, oneshot, Mutex},
    };

    pub(super) struct PlatformPty {
        stdin_tx: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
        kill_tx: Mutex<Option<oneshot::Sender<()>>>,
    }

    impl PlatformPty {
        pub(super) async fn write(&self, _shared: &SharedState, data: Vec<u8>) -> Result<(), PtyError> {
            let sender = self.stdin_tx.lock().await.clone();
            let Some(tx) = sender else {
                return Err(PtyError::SessionClosed);
            };
            tx.send(data).await.map_err(|_| PtyError::SessionClosed)
        }

        pub(super) fn resize(&self, _cols: u16, _rows: u16) -> Result<(), PtyError> {
            Ok(())
        }

        pub(super) fn send_signal(&self, shared: &SharedState, name: &str) -> Result<(), PtyError> {
            if !matches!(
                name.to_ascii_uppercase().as_str(),
                "SIGINT" | "INT" | "SIGTERM" | "TERM" | "SIGHUP" | "HUP" | "SIGQUIT" | "QUIT" | "SIGKILL" | "KILL"
            ) {
                return Err(PtyError::InvalidSignal(name.to_string()));
            }
            if !shared.alive.load(std::sync::atomic::Ordering::Acquire) {
                return Err(PtyError::SessionClosed);
            }
            Ok(())
        }

        pub(super) async fn terminate(&self, _shared: &SharedState) {
            *self.stdin_tx.lock().await = None;
            if let Some(tx) = self.kill_tx.lock().await.take() {
                let _ = tx.send(());
            }
        }
    }

    pub(super) fn spawn_shell(
        config: &EngineConfig,
        session_id: &str,
        cwd: &Path,
        _cols: u16,
        _rows: u16,
        command: Option<&str>,
        _shell_mode: Option<&str>,
    ) -> Result<(String, Arc<SharedState>, PlatformPty), PtyError> {
        let shell = std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string());
        let mut cmd = Command::new(&shell);
        if let Some(cmd_str) = command {
            cmd.args(["/Q", "/C", cmd_str]);
        } else {
            cmd.arg("/Q");
        }
        cmd.current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("CODEDROID_TERMINAL_ID", session_id)
            .kill_on_drop(true);
        for (k, v) in config.child_env() {
            cmd.env(k, v);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| PtyError::Io(format!("failed to spawn host shell {shell}: {e}")))?;
        let pid = child.id().unwrap_or(0) as i32;
        let shared = Arc::new(SharedState::new(pid));

        let (stdin_tx, mut stdin_rx) = mpsc::channel::<Vec<u8>>(128);
        if let Some(mut stdin) = child.stdin.take() {
            tokio::spawn(async move {
                while let Some(chunk) = stdin_rx.recv().await {
                    if stdin.write_all(&chunk).await.is_err() {
                        break;
                    }
                    let _ = stdin.flush().await;
                }
            });
        }

        if let Some(mut stdout) = child.stdout.take() {
            let s = Arc::clone(&shared);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n) = stdout.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    s.push_output(&buf[..n]);
                }
            });
        }

        if let Some(mut stderr) = child.stderr.take() {
            let s = Arc::clone(&shared);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n) = stderr.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    s.push_output(&buf[..n]);
                }
            });
        }

        let (kill_tx, mut kill_rx) = oneshot::channel::<()>();
        let wait_shared = Arc::clone(&shared);
        tokio::spawn(async move {
            let status = tokio::select! {
                res = child.wait() => res.ok(),
                _ = &mut kill_rx => {
                    let _ = child.kill().await;
                    child.wait().await.ok()
                }
            };
            wait_shared.mark_exited(status.and_then(|s| s.code()));
        });

        Ok((
            shell,
            shared,
            PlatformPty {
                stdin_tx: Mutex::new(Some(stdin_tx)),
                kill_tx: Mutex::new(Some(kill_tx)),
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::EnginePathsInput;

    #[test]
    fn validates_session_ids_and_strips_ansi() {
        assert!(validate_session_id("main-1").is_ok());
        assert!(validate_session_id("../escape").is_err());
        assert!(validate_session_id("").is_err());
        assert_eq!(strip_ansi("\x1b[32mok\x1b[0m\x1b]0;title\x07!"), "ok!");
    }

    #[tokio::test]
    async fn spawns_and_closes_terminal_session() {
        let base = std::env::temp_dir().join(format!("codedroid-pty-{}", generate_hex_token(6)));
        let (cfg, _) = EngineConfig::initialize(EnginePathsInput {
            native_lib_dir: base.join("jni"),
            prefix_dir: base.join("prefix"),
            web_root_dir: base.join("web"),
            extensions_dir: base.join("ext"),
            default_workspace_dir: base.join("ws"),
        })
        .unwrap();
        let manager = PtyManager::new(Arc::new(cfg));
        let session = manager
            .create_session(CreateSessionOptions {
                session_id: Some("term-test".to_string()),
                cols: Some(100),
                rows: Some(30),
                cwd: None,
                command: None,
                shell_mode: Some("host".to_string()),
            })
            .await
            .unwrap();

        assert_eq!(session.resize(120, 40).unwrap(), (120, 40));
        assert_eq!(manager.list_sessions().await.len(), 1);
        manager.close_session("term-test").await.unwrap();
        assert!(manager.list_sessions().await.is_empty());

        let _ = std::fs::remove_dir_all(&base);
    }
}
