pub mod pty_worker;

use crate::{
    adapter::CommandSpec,
    event::{AppEvent, ConflictSnapshot, TaskId, VerifyOutcome},
    git::{
        worktree::{self, TaskLease, WorktreeMetadata, WorktreeRecord},
        RepoContext,
    },
    observer::{
        conflict::ConflictTarget,
        verifier::{spawn_verify, VerifyHandle, DEFAULT_VERIFY_TIMEOUT},
    },
    sandbox::{hydrate::HydrationReport, SandboxDriver, SandboxGuard, SandboxPolicy},
};
use anyhow::{ensure, Context, Result};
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

impl TaskSpec {
    pub(crate) fn verify_env(&self) -> Vec<(String, String)> {
        self.command
            .extra_env
            .iter()
            .chain(&self.extra_env)
            .cloned()
            .collect()
    }
}

pub struct ResumedTask {
    pub task_id: TaskId,
    pub agent_label: String,
    pub worker: PtyWorker,
    pub guard: Box<dyn SandboxGuard>,
    pub lease: TaskLease,
    pub verify_cmd: Option<String>,
    pub verify_timeout: Duration,
    pub extra_env: Vec<(String, String)>,
}

pub struct ManagedTask {
    excluded_paths: Vec<PathBuf>,
    extra_env: Vec<(String, String)>,
    pub id: TaskId,
    pub agent_label: String,
    pub branch: String,
    pub base_commit: Option<String>,
    pub worktree_path: PathBuf,
    pub port: u16,
    pub started_at: Instant,
    pub finished_at: Option<Instant>,
    pub status: TaskStatus,
    pub verify_cmd: Option<String>,
    pub verify_timeout: Duration,
    pub verify: Option<VerifyOutcome>,
    verify_handle: Option<VerifyHandle>,
    pub changed_files: usize,
    pub has_conflict: bool,
    worker: Option<PtyWorker>,
    replay_parser: Option<Arc<Mutex<vt100::Parser>>>,
    guard: Option<Box<dyn SandboxGuard>>,
    lease: Option<Arc<TaskLease>>,
}

impl ManagedTask {
    fn from_metadata(meta: WorktreeMetadata) -> Self {
        let now = Instant::now();
        Self {
            extra_env: Vec::new(),
            excluded_paths: meta.hydrated_copies,
            id: meta.id,
            agent_label: meta.agent.unwrap_or_else(|| "worktree".into()),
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
            worker: None,
            replay_parser: None,
            guard: None,
            lease: None,
        }
    }

    pub fn has_pty(&self) -> bool {
        self.worker.is_some() || self.replay_parser.is_some()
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
            .or_else(|| self.replay_parser.clone())
    }

    pub fn elapsed(&self) -> Duration {
        self.finished_at
            .unwrap_or_else(Instant::now)
            .duration_since(self.started_at)
    }

    pub fn pid(&self) -> Option<u32> {
        self.worker.as_ref().and_then(PtyWorker::pid)
    }

    pub fn write_input(&self, bytes: impl Into<Vec<u8>>) -> Result<()> {
        ensure!(self.is_running(), "Task {} is not running", self.id);
        self.worker
            .as_ref()
            .context("Task has no PTY")?
            .write_input(bytes)
    }

    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        if let Some(worker) = &self.worker {
            worker.resize(rows, cols)?;
        } else if let Some(parser) = &self.replay_parser {
            ensure!(rows > 0 && cols > 0, "Terminal dimensions must be positive");
            let mut parser = parser
                .lock()
                .map_err(|_| anyhow::anyhow!("Replay parser lock poisoned"))?;
            // vt100 truncates the bottom on shrink. Scroll those rows into view first.
            let (row, _) = parser.screen().cursor_position();
            if row >= rows {
                let shift = row + 1 - rows;
                parser.process(format!("\x1b[{shift}S").as_bytes());
            }
            parser.screen_mut().set_size(rows, cols);
        }
        Ok(())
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
        self.lease = None;
        killed.with_context(|| format!("Stopping task {}", self.id))?;
        guarded.with_context(|| format!("Terminating sandbox for {}", self.id))?;
        Ok(())
    }
}

// The PTY waiter and an explicit stop can race. Only the winner runs cleanup,
// outside the lock, so a normal exit never blocks the dashboard on signals.
#[derive(Default)]
struct TaskGuard(Arc<Mutex<Option<Box<dyn SandboxGuard>>>>);

impl TaskGuard {
    fn stop(&self) -> Result<()> {
        let guard = self.0.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut guard) = guard {
            guard.terminate()?;
        }
        Ok(())
    }
}

impl SandboxGuard for TaskGuard {
    fn terminate(&mut self) -> Result<()> {
        self.stop()
    }
}

impl Drop for TaskGuard {
    fn drop(&mut self) {
        let _ = self.terminate();
    }
}

pub(crate) fn task_callbacks(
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

pub(crate) fn spawn_sandboxed_worker(
    mut config: PtySpawnConfig,
    driver: &dyn SandboxDriver,
    policy: &SandboxPolicy,
    sink: Option<Box<dyn std::io::Write + Send>>,
    on_dirty: impl Fn() + Send + 'static,
    on_exit: impl Fn(i32) + Send + 'static,
) -> Result<(PtyWorker, Box<dyn SandboxGuard>)> {
    config.command = driver
        .wrap_command(&config.command, policy)
        .context("Wrapping sandbox command")?;
    let mut guard = TaskGuard::default();
    let on_child_exit = TaskGuard(Arc::clone(&guard.0));
    let mut worker = PtyWorker::spawn_with_sink(
        config,
        on_dirty,
        move |code| {
            let _ = on_child_exit.stop();
            on_exit(code);
        },
        sink,
    )
    .inspect_err(|_| {
        // Release pre-launch resources such as the Seatbelt profile.
        let _ = driver.attach_guard(None, policy);
    })?;
    let attached = if driver.tier() == crate::sandbox::SandboxTier::Disabled {
        // Disabling filesystem isolation must still allow signal cleanup.
        crate::sandbox::create_driver(false).attach_guard(worker.pid(), policy)
    } else {
        driver.attach_guard(worker.pid(), policy)
    };
    #[cfg(target_os = "windows")]
    let attached = attached.or_else(|error| {
        if worker.try_exit_code().is_some() {
            Ok(Box::new(crate::sandbox::DisabledGuard) as Box<dyn SandboxGuard>)
        } else {
            Err(error)
        }
    });
    let attached = attached
        .inspect_err(|_| {
            let _ = worker.kill();
        })
        .context("Attaching sandbox guard")?;
    *guard.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(attached);
    // A short command can exit before attach_guard returns.
    if worker.try_exit_code().is_some() {
        guard.terminate()?;
    }
    Ok((worker, Box::new(guard)))
}

enum TaskSandbox<'a> {
    Existing(Option<Box<dyn SandboxGuard>>),
    Launch(&'a dyn SandboxDriver, &'a SandboxPolicy),
}

struct MetadataUpdate {
    id: TaskId,
    exit_code: Option<i32>,
    verify: Option<VerifyOutcome>,
    // Keep cleanup from racing the final metadata write.
    _lease: Option<Arc<TaskLease>>,
}

impl MetadataUpdate {
    fn save(self, ctx: &RepoContext) {
        if let Some(code) = self.exit_code {
            let _ = worktree::record_task_exit(ctx, &self.id, code);
        }
        if let Some(outcome) = self.verify {
            let _ = worktree::record_task_verify(ctx, &self.id, outcome);
        }
    }
}

pub struct TaskManager {
    tasks: Vec<ManagedTask>,
    scrollback: usize,
    repo_ctx: Option<RepoContext>,
    persist_logs: bool,
    max_log_bytes: u64,
    metadata_worker: Option<(mpsc::Sender<MetadataUpdate>, std::thread::JoinHandle<()>)>,
    event_tx: mpsc::Sender<AppEvent>,
    shutdown: Option<SignalShutdown>,
}

impl TaskManager {
    pub fn new(event_tx: mpsc::Sender<AppEvent>) -> Self {
        Self {
            tasks: Vec::new(),
            scrollback: crate::config::DEFAULT_SCROLLBACK,
            repo_ctx: None,
            persist_logs: crate::config::DEFAULT_PERSIST_LOGS,
            max_log_bytes: crate::config::DEFAULT_MAX_LOG_BYTES,
            metadata_worker: None,
            event_tx,
            shutdown: None,
        }
    }

    pub fn with_scrollback(mut self, scrollback: usize) -> Self {
        self.scrollback = scrollback;
        self
    }

    pub fn with_repo_context(mut self, ctx: RepoContext) -> Self {
        self.repo_ctx = Some(ctx);
        self
    }

    pub fn with_log_config(mut self, persist_logs: bool, max_log_bytes: u64) -> Self {
        self.persist_logs = persist_logs;
        self.max_log_bytes = max_log_bytes;
        self
    }

    pub(crate) fn start_dashboard_persistence(&mut self) -> Result<()> {
        let (Some(ctx), None) = (&self.repo_ctx, &self.metadata_worker) else {
            return Ok(());
        };
        let ctx = ctx.clone();
        // Serialize exit and verify updates off the dashboard thread, including fsync.
        let (tx, rx) = mpsc::channel::<MetadataUpdate>();
        let handle = std::thread::Builder::new()
            .name("task-metadata".into())
            .spawn(move || {
                for update in rx {
                    update.save(&ctx);
                }
            })
            .context("Starting metadata writer")?;
        self.metadata_worker = Some((tx, handle));
        Ok(())
    }

    fn persist_result(&mut self, task_id: &str, exit_code: Option<i32>) {
        let Some(task) = self.tasks.iter_mut().find(|task| task.id == task_id) else {
            return;
        };
        let finished = !task.is_running() && !task.is_verifying();
        if let Some(ctx) = &self.repo_ctx {
            let update = MetadataUpdate {
                id: task.id.clone(),
                exit_code,
                verify: task
                    .verify
                    .clone()
                    .filter(|_| exit_code.is_none() || finished),
                _lease: task.lease.clone(),
            };
            if let Some((tx, _)) = &self.metadata_worker {
                let _ = tx.send(update);
            } else {
                update.save(ctx);
            }
        }
        if finished {
            task.lease = None;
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
        self.spawn(spec, TaskSandbox::Existing(guard), None, Vec::new())
    }

    pub fn spawn_sandboxed_task(
        &mut self,
        spec: TaskSpec,
        driver: &dyn SandboxDriver,
        policy: &SandboxPolicy,
    ) -> Result<()> {
        self.spawn(spec, TaskSandbox::Launch(driver, policy), None, Vec::new())
    }

    pub(crate) fn spawn_leased_task(
        &mut self,
        spec: TaskSpec,
        driver: &dyn SandboxDriver,
        policy: &SandboxPolicy,
        lease: TaskLease,
        hydration: HydrationReport,
    ) -> Result<()> {
        ensure!(lease.id() == spec.id, "Wrong lease for task {}", spec.id);
        self.spawn(
            spec,
            TaskSandbox::Launch(driver, policy),
            Some(lease),
            hydration
                .copied
                .into_iter()
                .chain(hydration.symlinked)
                .collect(),
        )
    }

    fn spawn(
        &mut self,
        spec: TaskSpec,
        sandbox: TaskSandbox<'_>,
        lease: Option<TaskLease>,
        excluded_paths: Vec<PathBuf>,
    ) -> Result<()> {
        ensure!(
            self.get(&spec.id).is_none(),
            "Duplicate task id {}",
            spec.id
        );
        let extra_env = spec.verify_env();
        let sink: Option<Box<dyn std::io::Write + Send>> = match &self.repo_ctx {
            Some(ctx) if self.persist_logs => Some(Box::new(worktree::open_log_writer(
                ctx,
                &spec.id,
                self.max_log_bytes,
                false,
            )?)),
            _ => None,
        };
        let config = PtySpawnConfig {
            command: spec.command,
            cwd: spec.worktree_path.clone(),
            env: spec.extra_env,
            rows: spec.rows,
            cols: spec.cols,
            scrollback: self.scrollback,
            initial_output: Vec::new(),
        };
        let (on_dirty, on_exit) = task_callbacks(&self.event_tx, &spec.id);
        let started_at = Instant::now();
        let (worker, guard) = match sandbox {
            TaskSandbox::Existing(guard) => {
                PtyWorker::spawn_with_sink(config, on_dirty, on_exit, sink)
                    .map(|worker| (worker, guard))
            }
            TaskSandbox::Launch(driver, policy) => {
                spawn_sandboxed_worker(config, driver, policy, sink, on_dirty, on_exit)
                    .map(|(worker, guard)| (worker, Some(guard)))
            }
        }
        .with_context(|| format!("Starting task {}", spec.id))?;
        self.tasks.push(ManagedTask {
            excluded_paths,
            extra_env,
            id: spec.id,
            agent_label: spec.agent_label,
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
            worker: Some(worker),
            replay_parser: None,
            guard,
            lease: lease.map(Arc::new),
        });
        Ok(())
    }

    pub fn attach_resumed_task(&mut self, resumed: ResumedTask) -> Result<()> {
        let id = &resumed.task_id;
        ensure!(resumed.lease.id() == id, "Wrong lease for task {id}");
        let task = self
            .get_mut(id)
            .with_context(|| format!("Unknown task {id}"))?;
        ensure!(
            !task.is_running() && !task.is_verifying(),
            "Task {id} is still running or verifying"
        );
        task.agent_label = resumed.agent_label;
        task.worker = Some(resumed.worker);
        task.replay_parser = None;
        task.guard = Some(resumed.guard);
        task.lease = Some(Arc::new(resumed.lease));
        task.extra_env = resumed.extra_env;
        task.verify = resumed.verify_cmd.as_ref().map(|_| VerifyOutcome::Pending);
        task.verify_cmd = resumed.verify_cmd;
        task.verify_timeout = resumed.verify_timeout;
        task.started_at = Instant::now();
        task.finished_at = None;
        task.status = TaskStatus::Running;
        Ok(())
    }

    pub(crate) fn register_resume_target(&mut self, record: &WorktreeRecord) {
        let mut task = ManagedTask::from_metadata(record.task.clone());
        task.excluded_paths
            .extend_from_slice(&record.hydrated_symlinks);
        self.tasks.push(task);
    }

    pub fn register_record(&mut self, record: WorktreeRecord) {
        let mut task = ManagedTask::from_metadata(record.task);
        task.excluded_paths.extend(record.hydrated_symlinks);
        if let Some(code) = record.last_exit_code {
            task.status = TaskStatus::Exited(code);
        }
        task.verify = record.last_verify;
        let log = self
            .repo_ctx
            .as_ref()
            .and_then(|ctx| worktree::read_log(ctx, &task.id).ok().flatten());
        if let Some(bytes) = log.filter(|bytes| !bytes.is_empty()) {
            let mut parser = vt100::Parser::new(24, 80, self.scrollback);
            parser.process(&bytes);
            task.replay_parser = Some(Arc::new(Mutex::new(parser)));
        }
        self.tasks.push(task);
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
        drop(task.verify_handle.take());
        task.status = TaskStatus::Exited(exit_code);
        task.finished_at = Some(Instant::now());
        if exit_code != 0 {
            task.verify = None;
        } else if let Some(cmd) = &task.verify_cmd {
            task.verify = Some(VerifyOutcome::Running);
            match spawn_verify(
                task.id.clone(),
                task.worktree_path.clone(),
                cmd.clone(),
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
        self.persist_result(task_id, Some(exit_code));
    }

    pub fn apply_verify_finished(&mut self, task_id: &str, outcome: VerifyOutcome) {
        if let Some(task) = self
            .get_mut(task_id)
            .filter(|task| task.status != TaskStatus::Killed)
        {
            drop(task.verify_handle.take());
            task.verify = Some(outcome);
            self.persist_result(task_id, None);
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
            let _ = task.resize(rows, cols);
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
        if let Some((tx, handle)) = self.metadata_worker.take() {
            drop(tx);
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use crate::git::{tests::TempRepo, worktree::branch_name};

    #[test]
    fn idle_dashboard_starts_one_metadata_writer() -> Result<()> {
        let repo = TempRepo::new()?;
        let ctx = crate::git::discover(&repo.0)?;
        let (tx, _rx) = mpsc::channel();
        let mut manager = TaskManager::new(tx).with_repo_context(ctx);
        manager.start_dashboard_persistence()?;
        let writer = manager.metadata_worker.as_ref().unwrap().1.thread().id();
        manager.start_dashboard_persistence()?;
        assert_eq!(
            manager.metadata_worker.as_ref().unwrap().1.thread().id(),
            writer
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn second_signal_terminates_child() -> Result<()> {
        use signal_hook::consts::{SIGHUP, SIGTERM};
        use std::{os::unix::process::ExitStatusExt, process::Command};
        const CHILD: &str = "CAGE_TEST_SIGNAL_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let old = SignalShutdown::new()?;
            let previous = Arc::clone(&old.flag);
            let ids = old.ids.clone();
            assert_eq!(ids.len(), 6);
            drop(old);
            for id in ids {
                assert!(!signal_hook::low_level::unregister(id));
            }
            let guard = SignalShutdown::new()?;
            signal_hook::low_level::raise(SIGTERM)?;
            assert!(guard.interrupted());
            assert!(!previous.load(Ordering::Acquire));
            signal_hook::low_level::raise(SIGHUP)?;
            panic!("second signal did not terminate child");
        }
        let repo = TempRepo::new()?;
        let status = Command::new(std::env::current_exe()?)
            .current_dir(&repo.0)
            .args([
                "--exact",
                "runner::test_support::second_signal_terminates_child",
            ])
            .env(CHILD, "1")
            .status()?;
        assert_eq!(status.signal(), Some(SIGHUP));
        Ok(())
    }

    pub fn dashboard_tasks(repo: &TempRepo) -> Result<TaskManager> {
        let (tx, rx) = mpsc::channel();
        let mut manager = TaskManager::new(tx);
        let (program, args) = if cfg!(windows) {
            (
                "cmd",
                vec!["/d", "/c", "echo \x1b[31mhello PTY\x1b[0m& set /p line="],
            )
        } else {
            (
                "sh",
                vec!["-c", r"printf '\033[31mhello PTY\033[0m\n'; read line"],
            )
        };
        manager.spawn_task(
            TaskSpec {
                id: "live".into(),
                agent_label: "local".into(),
                branch: branch_name("live"),
                base_commit: None,
                verify_timeout: DEFAULT_VERIFY_TIMEOUT,
                worktree_path: repo.0.clone(),
                port: 4000,
                command: CommandSpec {
                    program: program.into(),
                    args: args.into_iter().map(str::to_owned).collect(),
                    extra_env: vec![],
                    rw_config_dirs: vec![],
                },
                extra_env: vec![],
                verify_cmd: None,
                rows: 26,
                cols: 68,
            },
            None,
        )?;
        manager.register_existing_worktree(WorktreeMetadata {
            id: "idle".into(),
            branch: branch_name("idle"),
            base_commit: None,
            agent: None,
            path: repo.0.clone(),
            port: 4001,
            hydrated_copies: Vec::new(),
        });
        let parser = manager.tasks()[0].parser().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !parser
            .lock()
            .unwrap()
            .screen()
            .contents()
            .contains("hello PTY")
        {
            rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))?;
        }
        Ok(manager)
    }
}
