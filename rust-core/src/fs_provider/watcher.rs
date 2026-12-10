use crate::config::{generate_hex_token, EngineConfig};
use anyhow::{anyhow, Context, Result};
use notify::{
    event::{ModifyKind, RenameMode},
    Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio::{
    sync::{broadcast, mpsc, watch},
    time,
};
use tracing::warn;

const DEBOUNCE_WINDOW_MS: u64 = 100;
const RAW_CHANNEL_CAPACITY: usize = 2048;
const BROADCAST_CAPACITY: usize = 256;
const MAX_ACTIVE_WATCHES: usize = 128;

const DEFAULT_IGNORED_SEGMENTS: &[&str] = &[
    "node_modules",
    "target",
    ".gradle",
    "__pycache__",
];

/// Matches VS Code's `FileChangeType` wire values.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[repr(u8)]
pub enum FileChangeKind {
    Changed = 1,
    Created = 2,
    Deleted = 3,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileChangeEvent {
    pub path: String,
    #[serde(rename = "type")]
    pub kind: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchBatch {
    pub watch_id: String,
    pub changes: Vec<FileChangeEvent>,
}

#[derive(Debug, Clone)]
struct WatchEntry {
    path: PathBuf,
    recursive: bool,
    excludes: Vec<String>,
}

struct OsWatchRef {
    non_recursive_count: usize,
    recursive_count: usize,
}

impl OsWatchRef {
    fn effective_mode(&self) -> Option<RecursiveMode> {
        if self.recursive_count > 0 {
            Some(RecursiveMode::Recursive)
        } else if self.non_recursive_count > 0 {
            Some(RecursiveMode::NonRecursive)
        } else {
            None
        }
    }
}

pub struct FsWatcher {
    config: Arc<EngineConfig>,
    watcher: Mutex<RecommendedWatcher>,
    entries: Arc<RwLock<HashMap<String, WatchEntry>>>,
    os_refs: Mutex<HashMap<PathBuf, OsWatchRef>>,
    broadcast_tx: broadcast::Sender<WatchBatch>,
}

impl FsWatcher {
    pub fn new(config: Arc<EngineConfig>, shutdown: watch::Receiver<bool>) -> Result<Arc<Self>> {
        let (raw_tx, raw_rx) = mpsc::channel::<Event>(RAW_CHANNEL_CAPACITY);
        let watcher = RecommendedWatcher::new(
            move |res: notify::Result<Event>| match res {
                Ok(event) => {
                    if let Err(err) = raw_tx.try_send(event) {
                        warn!("Dropping filesystem watch event due to backpressure: {err}");
                    }
                }
                Err(err) => {
                    warn!("Underlying filesystem watcher reported error: {err}");
                }
            },
            Config::default(),
        )
        .context("Failed to initialize OS filesystem watcher")?;

        let entries = Arc::new(RwLock::new(HashMap::new()));
        let (broadcast_tx, _) = broadcast::channel(BROADCAST_CAPACITY);
        let sensitive = config.sensitive_directories();

        tokio::spawn(run_debouncer(
            raw_rx,
            Arc::clone(&entries),
            broadcast_tx.clone(),
            sensitive,
            shutdown,
        ));

        Ok(Arc::new(Self {
            config,
            watcher: Mutex::new(watcher),
            entries,
            os_refs: Mutex::new(HashMap::new()),
            broadcast_tx,
        }))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<WatchBatch> {
        self.broadcast_tx.subscribe()
    }

    pub fn watch(
        &self,
        raw_path: &Path,
        recursive: bool,
        excludes: Vec<String>,
    ) -> Result<String> {
        let canonical = std::fs::canonicalize(raw_path).with_context(|| {
            format!("Cannot watch nonexistent or unreadable path: {}", raw_path.display())
        })?;

        if self
            .config
            .sensitive_directories()
            .iter()
            .any(|dir| canonical.starts_with(dir))
        {
            return Err(anyhow!(
                "Watching private CodeDroid configuration directories is forbidden"
            ));
        }

        let watch_id = generate_hex_token(12);
        let watch_recursive = recursive && canonical.is_dir();

        {
            let entries = self
                .entries
                .read()
                .map_err(|_| anyhow!("Watch registry lock poisoned"))?;
            if entries.len() >= MAX_ACTIVE_WATCHES {
                return Err(anyhow!(
                    "Maximum active filesystem watches ({MAX_ACTIVE_WATCHES}) reached"
                ));
            }
        }

        self.acquire_os_watch(&canonical, watch_recursive)?;

        let mut entries = self
            .entries
            .write()
            .map_err(|_| anyhow!("Watch registry lock poisoned"))?;
        entries.insert(
            watch_id.clone(),
            WatchEntry {
                path: canonical,
                recursive: watch_recursive,
                excludes,
            },
        );

        Ok(watch_id)
    }

    pub fn unwatch(&self, watch_id: &str) -> bool {
        let removed = match self.entries.write() {
            Ok(mut map) => map.remove(watch_id),
            Err(_) => return false,
        };
        if let Some(entry) = removed {
            self.release_os_watch(&entry.path, entry.recursive);
            true
        } else {
            false
        }
    }

    pub fn unwatch_many(&self, ids: &HashSet<String>) {
        for id in ids {
            self.unwatch(id);
        }
    }

    pub fn clear_all(&self) {
        let ids: HashSet<String> = match self.entries.read() {
            Ok(map) => map.keys().cloned().collect(),
            Err(_) => return,
        };
        self.unwatch_many(&ids);
    }

    fn acquire_os_watch(&self, path: &Path, recursive: bool) -> Result<()> {
        let mut refs = self
            .os_refs
            .lock()
            .map_err(|_| anyhow!("OS watch refcount lock poisoned"))?;
        let mut watcher = self
            .watcher
            .lock()
            .map_err(|_| anyhow!("OS watcher lock poisoned"))?;

        let entry = refs.entry(path.to_path_buf()).or_insert(OsWatchRef {
            non_recursive_count: 0,
            recursive_count: 0,
        });
        let prev_mode = entry.effective_mode();
        if recursive {
            entry.recursive_count += 1;
        } else {
            entry.non_recursive_count += 1;
        }
        let next_mode = entry.effective_mode().unwrap();

        if prev_mode != Some(next_mode) {
            if prev_mode.is_some() {
                let _ = watcher.unwatch(path);
            }
            if let Err(err) = watcher.watch(path, next_mode) {
                if recursive {
                    entry.recursive_count -= 1;
                } else {
                    entry.non_recursive_count -= 1;
                }
                if entry.effective_mode().is_none() {
                    refs.remove(path);
                } else if let Some(prev) = prev_mode {
                    let _ = watcher.watch(path, prev);
                }
                return Err(err)
                    .with_context(|| format!("Failed to watch path {}", path.display()));
            }
        }

        Ok(())
    }

    fn release_os_watch(&self, path: &Path, recursive: bool) {
        let Ok(mut refs) = self.os_refs.lock() else {
            return;
        };
        let Ok(mut watcher) = self.watcher.lock() else {
            return;
        };
        let Some(entry) = refs.get_mut(path) else {
            return;
        };
        let prev_mode = entry.effective_mode();
        if recursive {
            entry.recursive_count = entry.recursive_count.saturating_sub(1);
        } else {
            entry.non_recursive_count = entry.non_recursive_count.saturating_sub(1);
        }
        let next_mode = entry.effective_mode();

        if prev_mode != next_mode {
            let _ = watcher.unwatch(path);
            match next_mode {
                Some(mode) => {
                    let _ = watcher.watch(path, mode);
                }
                None => {
                    refs.remove(path);
                }
            }
        }
    }
}

async fn run_debouncer(
    mut raw_rx: mpsc::Receiver<Event>,
    entries: Arc<RwLock<HashMap<String, WatchEntry>>>,
    broadcast_tx: broadcast::Sender<WatchBatch>,
    sensitive_dirs: Vec<PathBuf>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut pending: HashMap<PathBuf, FileChangeKind> = HashMap::new();
    let flush_delay = Duration::from_millis(DEBOUNCE_WINDOW_MS);
    let sleep = time::sleep(flush_delay);
    tokio::pin!(sleep);
    let mut timer_armed = false;

    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            maybe_event = raw_rx.recv() => {
                let Some(event) = maybe_event else {
                    break;
                };
                for (path, kind) in classify_notify_event(event) {
                    if sensitive_dirs.iter().any(|s| path.starts_with(s)) {
                        continue;
                    }
                    if is_default_ignored(&path) {
                        continue;
                    }
                    coalesce_change(&mut pending, path, kind);
                }
                if !pending.is_empty() && !timer_armed {
                    sleep.as_mut().reset(time::Instant::now() + flush_delay);
                    timer_armed = true;
                }
            }
            () = &mut sleep, if timer_armed => {
                timer_armed = false;
                if pending.is_empty() {
                    continue;
                }
                let drained: Vec<(PathBuf, FileChangeKind)> = pending.drain().collect();
                dispatch_batches(&drained, &entries, &broadcast_tx);
            }
        }
    }
}

fn dispatch_batches(
    events: &[(PathBuf, FileChangeKind)],
    entries: &Arc<RwLock<HashMap<String, WatchEntry>>>,
    broadcast_tx: &broadcast::Sender<WatchBatch>,
) {
    let snapshot: Vec<(String, WatchEntry)> = match entries.read() {
        Ok(map) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        Err(_) => return,
    };

    for (watch_id, entry) in snapshot {
        let mut matched = Vec::new();
        for (path, kind) in events {
            if !path_matches_entry(path, &entry) {
                continue;
            }
            matched.push(FileChangeEvent {
                path: path.to_string_lossy().into_owned(),
                kind: *kind as u8,
            });
        }
        if !matched.is_empty() {
            let _ = broadcast_tx.send(WatchBatch {
                watch_id,
                changes: matched,
            });
        }
    }
}

fn path_matches_entry(event_path: &Path, entry: &WatchEntry) -> bool {
    let in_scope = if event_path == entry.path {
        true
    } else if entry.recursive {
        event_path.starts_with(&entry.path)
    } else {
        event_path.parent() == Some(entry.path.as_path())
    };
    if !in_scope {
        return false;
    }

    if !entry.excludes.is_empty() {
        let normalized = event_path
            .strip_prefix(&entry.path)
            .unwrap_or(event_path)
            .to_string_lossy()
            .replace('\\', "/");
        for pattern in &entry.excludes {
            let trimmed = pattern.trim_matches(|c| c == '*' || c == '/');
            if !trimmed.is_empty() && normalized.contains(trimmed) {
                return false;
            }
        }
    }

    true
}

fn classify_notify_event(event: Event) -> Vec<(PathBuf, FileChangeKind)> {
    let mut out = Vec::with_capacity(event.paths.len());
    match event.kind {
        EventKind::Create(_) => {
            for p in event.paths {
                out.push((p, FileChangeKind::Created));
            }
        }
        EventKind::Remove(_) => {
            for p in event.paths {
                out.push((p, FileChangeKind::Deleted));
            }
        }
        EventKind::Modify(ModifyKind::Name(RenameMode::From)) => {
            for p in event.paths {
                out.push((p, FileChangeKind::Deleted));
            }
        }
        EventKind::Modify(ModifyKind::Name(RenameMode::To)) => {
            for p in event.paths {
                out.push((p, FileChangeKind::Created));
            }
        }
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => {
            let mut iter = event.paths.into_iter();
            if let Some(from) = iter.next() {
                out.push((from, FileChangeKind::Deleted));
            }
            if let Some(to) = iter.next() {
                out.push((to, FileChangeKind::Created));
            }
        }
        EventKind::Modify(ModifyKind::Name(_)) => {
            for p in event.paths {
                let kind = if p.exists() {
                    FileChangeKind::Created
                } else {
                    FileChangeKind::Deleted
                };
                out.push((p, kind));
            }
        }
        EventKind::Modify(_) => {
            for p in event.paths {
                out.push((p, FileChangeKind::Changed));
            }
        }
        EventKind::Any => {
            for p in event.paths {
                let kind = if p.exists() {
                    FileChangeKind::Changed
                } else {
                    FileChangeKind::Deleted
                };
                out.push((p, kind));
            }
        }
        EventKind::Access(_) | EventKind::Other => {}
    }
    out
}

fn coalesce_change(map: &mut HashMap<PathBuf, FileChangeKind>, path: PathBuf, next: FileChangeKind) {
    match (map.get(&path).copied(), next) {
        (Some(FileChangeKind::Created), FileChangeKind::Changed) => {}
        (Some(FileChangeKind::Created), FileChangeKind::Deleted) => {
            map.remove(&path);
        }
        (Some(FileChangeKind::Deleted), FileChangeKind::Created) => {
            map.insert(path, FileChangeKind::Changed);
        }
        _ => {
            map.insert(path, next);
        }
    }
}

fn is_default_ignored(path: &Path) -> bool {
    let mut saw_git = false;
    for component in path.components() {
        let Some(name) = component.as_os_str().to_str() else {
            continue;
        };
        if DEFAULT_IGNORED_SEGMENTS.contains(&name) {
            return true;
        }
        if saw_git && matches!(name, "objects" | "index.lock" | "logs") {
            return true;
        }
        if name == ".git" {
            saw_git = true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_create_modify_and_delete_bursts() {
        let mut map = HashMap::new();
        let file = PathBuf::from("/ws/a.rs");
        coalesce_change(&mut map, file.clone(), FileChangeKind::Created);
        coalesce_change(&mut map, file.clone(), FileChangeKind::Changed);
        assert_eq!(map.get(&file), Some(&FileChangeKind::Created));

        coalesce_change(&mut map, file.clone(), FileChangeKind::Deleted);
        assert!(!map.contains_key(&file));

        let file2 = PathBuf::from("/ws/b.rs");
        coalesce_change(&mut map, file2.clone(), FileChangeKind::Deleted);
        coalesce_change(&mut map, file2.clone(), FileChangeKind::Created);
        assert_eq!(map.get(&file2), Some(&FileChangeKind::Changed));
    }
}
