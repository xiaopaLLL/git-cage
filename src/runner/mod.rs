mod guard;
pub mod plain;
pub mod pty_worker;
pub mod tailer;
#[doc(hidden)]
pub mod worker;

use crate::{
    event::{ConflictSnapshot, TaskId, VerifyOutcome},
    git::worktree::{WorktreeMetadata, WorktreeRecord},
    observer::conflict::ConflictTarget,
};
use anyhow::Result;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

#[derive(Default)]
pub(crate) struct SignalShutdown {
    pub(crate) flag: Arc<AtomicBool>,
    #[cfg(unix)]
    ids: Vec<signal_hook::SigId>,
}

impl SignalShutdown {
    pub(crate) fn new() -> Result<Self> {
        #[cfg(unix)]
        {
            use anyhow::Context;
            use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
            let mut guard = Self::default();
            for signal in [SIGTERM, SIGHUP, SIGINT] {
                // Check the previous flag value before marking this signal as received.
                guard.ids.push(
                    signal_hook::flag::register_conditional_default(
                        signal,
                        Arc::clone(&guard.flag),
                    )
                    .context("Registering forced shutdown signal")?,
                );
                guard.ids.push(
                    signal_hook::flag::register(signal, Arc::clone(&guard.flag))
                        .context("Registering shutdown signal")?,
                );
            }
            Ok(guard)
        }
        #[cfg(not(unix))]
        Ok(Self::default())
    }

    pub(crate) fn interrupted(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }
}

#[cfg(unix)]
impl Drop for SignalShutdown {
    fn drop(&mut self) {
        for id in self.ids.drain(..) {
            signal_hook::low_level::unregister(id);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskStatus {
    Idle,
    Running,
    Exited(i32),
    Killed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskSnapshot {
    pub record: WorktreeRecord,
    pub active: bool,
    pub worktree_exists: bool,
}

pub struct ManagedTask {
    excluded_paths: Vec<PathBuf>,
    pub id: TaskId,
    pub agent: Option<String>,
    pub branch: String,
    pub base_commit: Option<String>,
    pub worktree_path: PathBuf,
    pub port: u16,
    pub status: TaskStatus,
    pub verify: Option<VerifyOutcome>,
    pub last_error: Option<String>,
    pub started_at_ms: Option<u64>,
    pub finished_at_ms: Option<u64>,
    pub changed_files: usize,
    pub has_conflict: bool,
    pub worktree_exists: bool,
    log_parser: Option<Arc<Mutex<vt100::Parser>>>,
}

impl ManagedTask {
    fn from_metadata(meta: WorktreeMetadata) -> Self {
        Self {
            excluded_paths: meta.hydrated_copies,
            id: meta.id,
            agent: meta.agent,
            branch: meta.branch,
            base_commit: meta.base_commit,
            worktree_path: meta.path,
            port: meta.port,
            status: TaskStatus::Idle,
            verify: None,
            last_error: None,
            started_at_ms: None,
            finished_at_ms: None,
            changed_files: 0,
            has_conflict: false,
            worktree_exists: true,
            log_parser: None,
        }
    }

    pub fn has_terminal(&self) -> bool {
        self.log_parser.is_some()
    }

    pub fn is_running(&self) -> bool {
        self.status == TaskStatus::Running
    }

    pub fn is_verifying(&self) -> bool {
        matches!(self.verify, Some(VerifyOutcome::Running))
    }

    pub fn is_active(&self) -> bool {
        self.is_running() || self.is_verifying()
    }

    pub fn duration_ms(&self) -> Option<u64> {
        let start = self.started_at_ms?;
        let end = self
            .finished_at_ms
            .or_else(|| self.is_active().then(crate::git::worktree::now_unix_ms))?;
        Some(end.saturating_sub(start))
    }

    pub fn parser(&self) -> Option<Arc<Mutex<vt100::Parser>>> {
        self.log_parser.clone()
    }

    pub(crate) fn set_log_parser(&mut self, parser: Option<Arc<Mutex<vt100::Parser>>>) {
        self.log_parser = parser;
    }
}

#[derive(Default)]
pub struct TaskManager {
    tasks: Vec<ManagedTask>,
    shutdown: Option<SignalShutdown>,
}

impl TaskManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn watch_signals(&mut self) -> Result<()> {
        if self.shutdown.is_none() {
            self.shutdown = Some(SignalShutdown::new()?);
        }
        Ok(())
    }

    pub(crate) fn interrupted(&self) -> bool {
        self.shutdown
            .as_ref()
            .is_some_and(SignalShutdown::interrupted)
    }

    pub fn apply_snapshots(&mut self, snapshots: &[TaskSnapshot]) {
        let previous: std::collections::HashMap<_, _> = self
            .tasks
            .iter()
            .map(|task| (task.id.as_str(), task))
            .collect();
        let mut next = Vec::with_capacity(snapshots.len());
        for snapshot in snapshots {
            let record = &snapshot.record;
            let mut task = ManagedTask::from_metadata(record.task.clone());
            task.excluded_paths
                .extend_from_slice(&record.hydrated_symlinks);
            task.worktree_exists = snapshot.worktree_exists;
            task.verify = record.last_verify.clone();
            task.last_error = record.last_error.clone();
            task.started_at_ms = record.started_at_ms;
            task.finished_at_ms = record.finished_at_ms;
            if !snapshot.active && task.is_verifying() {
                task.verify = Some(VerifyOutcome::Failed {
                    exit_code: -1,
                    output: "Worker exited before verification finished".into(),
                });
            }
            task.status = if snapshot.active {
                TaskStatus::Running
            } else if record.killed {
                TaskStatus::Killed
            } else if let Some(code) = record.last_exit_code {
                TaskStatus::Exited(code)
            } else {
                TaskStatus::Idle
            };
            if let Some(prev) = previous.get(task.id.as_str()) {
                task.changed_files = prev.changed_files;
                task.has_conflict = prev.has_conflict;
            }
            next.push(task);
        }
        self.tasks = next;
    }

    pub fn register_existing_worktree(&mut self, meta: WorktreeMetadata) {
        self.tasks.push(ManagedTask::from_metadata(meta));
    }

    pub fn tasks(&self) -> &[ManagedTask] {
        &self.tasks
    }

    pub fn tasks_mut(&mut self) -> &mut [ManagedTask] {
        &mut self.tasks
    }

    pub fn get(&self, id: &str) -> Option<&ManagedTask> {
        self.tasks.iter().find(|task| task.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut ManagedTask> {
        self.tasks.iter_mut().find(|task| task.id == id)
    }

    pub fn remove_task(&mut self, id: &str) -> bool {
        let Some(index) = self
            .tasks
            .iter()
            .position(|task| task.id == id && !task.is_active())
        else {
            return false;
        };
        self.tasks.remove(index);
        true
    }

    pub fn worktree_targets(&self) -> Vec<ConflictTarget> {
        self.tasks
            .iter()
            .filter(|task| task.worktree_exists)
            .map(|task| ConflictTarget {
                excluded_paths: task.excluded_paths.clone(),
                id: task.id.clone(),
                path: task.worktree_path.clone(),
                base_commit: task.base_commit.clone(),
            })
            .collect()
    }

    pub fn apply_conflict_snapshot(&mut self, snapshot: &ConflictSnapshot) {
        for task in &mut self.tasks {
            task.changed_files = snapshot
                .changed_counts
                .get(&task.id)
                .copied()
                .unwrap_or_default();
            task.has_conflict = snapshot
                .conflicts
                .values()
                .any(|ids| ids.contains(&task.id));
        }
    }

    pub fn any_running(&self) -> bool {
        self.tasks.iter().any(ManagedTask::is_running)
    }
}

#[cfg(test)]
pub(crate) mod test_support;
