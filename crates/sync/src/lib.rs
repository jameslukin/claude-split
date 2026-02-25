use anyhow::{Context, Result};
use chrono::Utc;
use claude_split_core::{DailyUsage, SplitState, UserId, UserPeriodUsage};
use notify_rs::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use tokio::sync::watch;
use tracing::{debug, error, info, warn};

/// A snapshot of one user's usage, written to the shared sync directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserSnapshot {
    pub user: UserId,
    pub updated_at: chrono::DateTime<Utc>,
    pub session_usage: UserPeriodUsage,
    pub weekly_usage: UserPeriodUsage,
    pub daily_history: Vec<DailyUsage>,
}

/// Manages reading/writing usage snapshots to a shared filesystem path.
/// Each user writes their own `{hostname}.json` file.
/// Both users read all files to build the combined SplitState.
pub struct FileSync {
    sync_dir: PathBuf,
    local_user: UserId,
}

impl FileSync {
    pub fn new(sync_dir: impl Into<PathBuf>, local_user: UserId) -> Result<Self> {
        let sync_dir = sync_dir.into();
        std::fs::create_dir_all(&sync_dir)
            .with_context(|| format!("Failed to create sync dir: {}", sync_dir.display()))?;

        info!("FileSync initialized at {}", sync_dir.display());
        Ok(Self {
            sync_dir,
            local_user,
        })
    }

    /// Path for a user's snapshot file.
    fn snapshot_path(&self, hostname: &str) -> PathBuf {
        self.sync_dir.join(format!("{}.json", hostname))
    }

    /// Write the local user's current usage snapshot.
    pub fn write_snapshot(&self, snapshot: &UserSnapshot) -> Result<()> {
        let path = self.snapshot_path(&self.local_user.hostname);
        let json = serde_json::to_string_pretty(snapshot)
            .context("Failed to serialize snapshot")?;

        // Write atomically via temp file
        let tmp_path = path.with_extension("json.tmp");
        std::fs::write(&tmp_path, &json)
            .with_context(|| format!("Failed to write {}", tmp_path.display()))?;
        std::fs::rename(&tmp_path, &path)
            .with_context(|| format!("Failed to rename to {}", path.display()))?;

        debug!("Wrote snapshot to {}", path.display());
        Ok(())
    }

    /// Read all user snapshots from the sync directory.
    pub fn read_all_snapshots(&self) -> Result<Vec<UserSnapshot>> {
        let mut snapshots = Vec::new();

        let entries = std::fs::read_dir(&self.sync_dir)
            .with_context(|| format!("Failed to read sync dir: {}", self.sync_dir.display()))?;

        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|ext| ext == "json") {
                match std::fs::read_to_string(&path) {
                    Ok(content) => match serde_json::from_str::<UserSnapshot>(&content) {
                        Ok(snapshot) => {
                            debug!("Loaded snapshot for {}", snapshot.user.display_name);
                            snapshots.push(snapshot);
                        }
                        Err(e) => warn!("Failed to parse {}: {}", path.display(), e),
                    },
                    Err(e) => warn!("Failed to read {}: {}", path.display(), e),
                }
            }
        }

        Ok(snapshots)
    }

    /// Build combined SplitState from all snapshots.
    pub fn build_split_state(&self) -> Result<SplitState> {
        let snapshots = self.read_all_snapshots()?;
        let mut state = SplitState::default();

        for snapshot in &snapshots {
            let key = snapshot.user.hostname.clone();
            state
                .session_usage
                .insert(key.clone(), snapshot.session_usage.clone());
            state
                .weekly_usage
                .insert(key.clone(), snapshot.weekly_usage.clone());
            state
                .daily_history
                .insert(key.clone(), snapshot.daily_history.clone());
        }

        state.last_sync = Some(Utc::now());
        Ok(state)
    }

    /// Watch for changes to the sync directory (other user updates).
    /// Returns a channel that fires when any snapshot file changes.
    pub fn watch_changes(&self) -> Result<mpsc::Receiver<()>> {
        let (tx, rx) = mpsc::channel();
        let sync_dir = self.sync_dir.clone();

        let mut watcher = RecommendedWatcher::new(
            move |res: std::result::Result<Event, notify_rs::Error>| {
                match res {
                    Ok(event) => {
                        // Only care about modify/create events on .json files
                        let dominated_by_json = event.paths.iter().any(|p| {
                            p.extension().is_some_and(|ext| ext == "json")
                        });
                        if dominated_by_json {
                            let _ = tx.send(());
                        }
                    }
                    Err(e) => error!("Watch error: {}", e),
                }
            },
            notify_rs::Config::default(),
        )?;

        watcher.watch(&sync_dir, RecursiveMode::NonRecursive)?;

        // Leak the watcher so it lives forever (TUI lifetime)
        std::mem::forget(watcher);

        Ok(rx)
    }
}

/// Lightweight lock file to signal "I'm actively using Claude".
/// Helps the other user see real-time status.
pub struct ActivityLock {
    lock_path: PathBuf,
}

impl ActivityLock {
    pub fn new(sync_dir: &Path, hostname: &str) -> Self {
        Self {
            lock_path: sync_dir.join(format!("{}.active", hostname)),
        }
    }

    pub fn acquire(&self) -> Result<()> {
        let info = serde_json::json!({
            "active_since": Utc::now().to_rfc3339(),
            "pid": std::process::id(),
        });
        std::fs::write(&self.lock_path, info.to_string())?;
        Ok(())
    }

    pub fn release(&self) {
        let _ = std::fs::remove_file(&self.lock_path);
    }

    /// Check if a given user is currently active.
    pub fn is_active(sync_dir: &Path, hostname: &str) -> bool {
        let lock_path = sync_dir.join(format!("{}.active", hostname));
        if !lock_path.exists() {
            return false;
        }
        // Consider stale if older than 5 minutes
        match std::fs::metadata(&lock_path) {
            Ok(meta) => {
                if let Ok(modified) = meta.modified() {
                    let age = std::time::SystemTime::now()
                        .duration_since(modified)
                        .unwrap_or_default();
                    age.as_secs() < 300
                } else {
                    false
                }
            }
            Err(_) => false,
        }
    }
}

impl Drop for ActivityLock {
    fn drop(&mut self) {
        self.release();
    }
}
