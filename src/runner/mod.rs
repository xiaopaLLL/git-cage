mod guard;
pub mod pty_worker;
pub mod tailer;
pub mod worker;

use crate::{
    adapter::CommandSpec,
    event::{AppEvent, ConflictSnapshot, TaskId, VerifyOutcome},
    git::worktree::{WorktreeMetadata, WorktreeRecord},
    observer::{
        conflict::ConflictTarget,
        verifier::{spawn_verify, VerifyHandle, DEFAULT_VERIFY_TIMEOUT},
    },
    sandbox::{SandboxDriver, SandboxGuard, SandboxPolicy},
};
use anyhow::{ensure, Context, Result};
use guard::spawn_sandboxed_worker;
use pty_worker::{PtySpawnConfig, PtyWorker};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    time::{Duration, Instant},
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

#[derive(Debug, Clone)]
pub struct TaskSpec {
    pub id: TaskId,
    pub agent_label: String,
    pub branch: String,
    pub base_commit: Option<String>,
    pub worktree_path: PathBuf,
    pub port: u16,
    pub command: CommandSpec,
    pub extra_env: Vec<(String, String)>,
    pub verify_cmd: Option<String>,
    pub verify_timeout: Duration,
    pub rows: u16,
    pub cols: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskSnapshot {
    pub record: WorktreeRecord,
    pub active: bool,
    pub worktree_exists: bool,
}

impl TaskSpec {
    fn verify_env(&self) -> Vec<(String, String)> {
        self.command
            .extra_env
            .iter()
            .chain(&self.extra_env)
            .cloned()
            .collect()
    }
}

pub struct ManagedTask {
    excluded_paths: Vec<PathBuf>,
    extra_env: Vec<(String, String)>,
    pub id: TaskId,
    pub agent: Option<String>,
    pub branch: String,
    pub base_commit: Option<String>,
    pub worktree_path: PathBuf,
    pub port: u16,
    pub started_at: Instant,
    pub finished_at: Option<Instant>,
    pub status: TaskStatus,
    verify_cmd: Option<String>,
    verify_timeout: Duration,
    pub verify: Option<VerifyOutcome>,
    verify_handle: Option<VerifyHandle>,
    pub changed_files: usize,
    pub has_conflict: bool,
    pub worktree_exists: bool,
    worker: Option<PtyWorker>,
    log_parser: Option<Arc<Mutex<vt100::Parser>>>,
    guard: Option<Box<dyn SandboxGuard>>,
}

impl ManagedTask {
    fn from_metadata(meta: WorktreeMetadata) -> Self {
        let now = Instant::now();
        Self {
            extra_env: Vec::new(),
            excluded_paths: meta.hydrated_copies,
            id: meta.id,
            agent: meta.agent,
            branch: meta.branch,
            base_commit: meta.base_commit,
            worktree_path: meta.path,
            port: meta.port,
            started_at: now,
            finished_at: Some(now),
            status: TaskStatus::Idle,
            verify_cmd: None,
            verify: None,
            verify_handle: None,
            verify_timeout: DEFAULT_VERIFY_TIMEOUT,
            changed_files: 0,
            has_conflict: false,
            worktree_exists: true,
            worker: None,
            log_parser: None,
            guard: None,
        }
    }

    pub fn has_terminal(&self) -> bool {
        self.worker.is_some() || self.log_parser.is_some()
    }

    pub(crate) fn has_run_timing(&self) -> bool {
        self.worker.is_some()
    }

    pub fn is_running(&self) -> bool {
        self.status == TaskStatus::Running
    }

    pub fn is_verifying(&self) -> bool {
        matches!(self.verify, Some(VerifyOutcome::Running))
    }

    pub fn parser(&self) -> Option<Arc<Mutex<vt100::Parser>>> {
        self.worker
            .as_ref()
            .map(PtyWorker::parser)
            .or_else(|| self.log_parser.clone())
    }

    pub(crate) fn set_log_parser(&mut self, parser: Option<Arc<Mutex<vt100::Parser>>>) {
        if self.worker.is_none() {
            self.log_parser = parser;
        }
    }

    pub fn elapsed(&self) -> Duration {
        self.finished_at
            .unwrap_or_else(Instant::now)
            .duration_since(self.started_at)
    }

    pub fn terminate(&mut self) -> Result<()> {
        if let Some(mut handle) = self.verify_handle.take() {
            handle.cancel_and_join();
            self.verify = Some(VerifyOutcome::Failed {
                exit_code: -1,
                output: "Verification cancelled".into(),
            });
        }
        // Inspect descendants before killing the PTY leader reparents them.
        let guarded = self
            .guard
            .take()
            .map(|mut guard| guard.terminate())
            .transpose();
        let killed = self
            .worker
            .take()
            .map(|mut worker| {
                let killed = worker.kill();
                // The PTY waiter may still be finishing process-group cleanup.
                let _ = worker.wait_timeout(Duration::from_millis(500));
                killed
            })
            .transpose();
        if self.is_running() {
            self.status = TaskStatus::Killed;
            self.verify = None;
            self.finished_at = Some(Instant::now());
        }
        killed.with_context(|| format!("Stopping task {}", self.id))?;
        guarded.with_context(|| format!("Terminating sandbox for {}", self.id))?;
        Ok(())
    }
}

fn task_callbacks(
    tx: &mpsc::Sender<AppEvent>,
    id: &str,
) -> (impl Fn() + Send + 'static, impl Fn(i32) + Send + 'static) {
    let dirty_tx = tx.clone();
    let dirty_id = id.to_owned();
    let exit_tx = tx.clone();
    let exit_id = id.to_owned();
    let on_dirty = move || {
        let _ = dirty_tx.send(AppEvent::TerminalDirty(dirty_id.clone()));
    };
    let on_exit = move |exit_code| {
        let _ = exit_tx.send(AppEvent::ProcessExited {
            task_id: exit_id.clone(),
            exit_code,
        });
    };
    (on_dirty, on_exit)
}

enum TaskSandbox<'a> {
    Existing(Option<Box<dyn SandboxGuard>>),
    Launch(&'a dyn SandboxDriver, &'a SandboxPolicy),
}

pub struct TaskManager {
    tasks: Vec<ManagedTask>,
    event_tx: mpsc::Sender<AppEvent>,
    shutdown: Option<SignalShutdown>,
}

impl TaskManager {
    pub fn new(event_tx: mpsc::Sender<AppEvent>) -> Self {
        Self {
            tasks: Vec::new(),
            event_tx,
            shutdown: None,
        }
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

    pub fn spawn_task(
        &mut self,
        spec: TaskSpec,
        guard: Option<Box<dyn SandboxGuard>>,
    ) -> Result<()> {
        self.spawn(spec, TaskSandbox::Existing(guard))
    }

    pub fn spawn_sandboxed_task(
        &mut self,
        spec: TaskSpec,
        driver: &dyn SandboxDriver,
        policy: &SandboxPolicy,
    ) -> Result<()> {
        self.spawn(spec, TaskSandbox::Launch(driver, policy))
    }

    fn spawn(&mut self, spec: TaskSpec, sandbox: TaskSandbox<'_>) -> Result<()> {
        ensure!(
            self.get(&spec.id).is_none(),
            "Duplicate task id {}",
            spec.id
        );
        let extra_env = if spec.verify_cmd.is_some() {
            spec.verify_env()
        } else {
            Vec::new()
        };
        let config = PtySpawnConfig {
            command: spec.command,
            cwd: spec.worktree_path.clone(),
            env: spec.extra_env,
            rows: spec.rows,
            cols: spec.cols,
            scrollback: crate::config::DEFAULT_SCROLLBACK,
        };
        let (on_dirty, on_exit) = task_callbacks(&self.event_tx, &spec.id);
        let started_at = Instant::now();
        let (worker, guard) = match sandbox {
            TaskSandbox::Existing(guard) => {
                PtyWorker::spawn(config, on_dirty, on_exit).map(|worker| (worker, guard))
            }
            TaskSandbox::Launch(driver, policy) => {
                spawn_sandboxed_worker(config, driver, policy, None, on_dirty, on_exit)
                    .map(|(worker, guard)| (worker, Some(guard)))
            }
        }
        .with_context(|| format!("Starting task {}", spec.id))?;
        self.tasks.push(ManagedTask {
            excluded_paths: Vec::new(),
            extra_env,
            id: spec.id,
            agent: Some(spec.agent_label),
            branch: spec.branch,
            base_commit: spec.base_commit,
            worktree_path: spec.worktree_path,
            port: spec.port,
            started_at,
            finished_at: None,
            status: TaskStatus::Running,
            verify: spec.verify_cmd.as_ref().map(|_| VerifyOutcome::Pending),
            verify_cmd: spec.verify_cmd,
            verify_timeout: spec.verify_timeout,
            verify_handle: None,
            changed_files: 0,
            has_conflict: false,
            worktree_exists: true,
            worker: Some(worker),
            log_parser: None,
            guard,
        });
        Ok(())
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
            if !snapshot.active && task.is_verifying() {
                task.verify = Some(VerifyOutcome::Failed {
                    exit_code: -1,
                    output: "Worker exited before verification finished".into(),
                });
            }
            task.status = if snapshot.active {
                task.finished_at = None;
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
            .position(|task| task.id == id && !task.is_running() && !task.is_verifying())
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

    pub fn apply_process_exited(&mut self, task_id: &str, exit_code: i32) {
        let tx = self.event_tx.clone();
        let Some(task) = self.get_mut(task_id).filter(|task| task.is_running()) else {
            return;
        };
        task.status = TaskStatus::Exited(exit_code);
        task.finished_at = Some(Instant::now());
        if exit_code != 0 {
            task.verify = None;
        } else if let Some(cmd) = task.verify_cmd.take() {
            task.verify = Some(VerifyOutcome::Running);
            match spawn_verify(
                task.id.clone(),
                task.worktree_path.clone(),
                cmd,
                std::mem::take(&mut task.extra_env),
                task.verify_timeout,
                tx,
            ) {
                Ok(handle) => task.verify_handle = Some(handle),
                Err(err) => {
                    task.verify = Some(VerifyOutcome::Failed {
                        exit_code: -1,
                        output: format!("{err:#}"),
                    })
                }
            }
        }
    }

    pub fn apply_verify_finished(&mut self, task_id: &str, outcome: VerifyOutcome) {
        if let Some(task) = self
            .get_mut(task_id)
            .filter(|task| task.status != TaskStatus::Killed)
        {
            drop(task.verify_handle.take());
            task.verify = Some(outcome);
        }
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

    pub fn resize_all(&self, rows: u16, cols: u16) {
        for task in &self.tasks {
            if let Some(worker) = &task.worker {
                let _ = worker.resize(rows, cols);
            }
        }
    }

    pub fn any_running(&self) -> bool {
        self.tasks.iter().any(ManagedTask::is_running)
    }

    pub fn terminate_all(&mut self) {
        for task in &mut self.tasks {
            let _ = task.terminate();
        }
    }
}

impl Drop for TaskManager {
    fn drop(&mut self) {
        self.terminate_all();
    }
}

#[cfg(test)]
pub(crate) mod test_support;
