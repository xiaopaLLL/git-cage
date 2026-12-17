use super::inspect::{accept_task, open_task};
use crate::{
    adapter,
    config::CageConfig,
    event::{AppEvent, VerifyOutcome},
    git::{
        self,
        worktree::{self, TaskLease, WorktreeMetadata},
        RepoContext,
    },
    observer::{
        conflict::{ConflictRadar, ConflictTarget},
        verifier::{run_verify_with_options, DEFAULT_VERIFY_TIMEOUT},
    },
    runner::{
        pty_worker::PtySpawnConfig, spawn_sandboxed_worker, task_callbacks, ResumedTask,
        SignalShutdown, TaskManager, TaskSpec, TaskStatus,
    },
    sandbox::{
        self, create_driver,
        hydrate::{hydrate_worktree, HydrationReport},
        SandboxDriver, SandboxPolicy, SandboxTier,
    },
    ui::{self, ActionOutcome, DashboardAction},
};
use anyhow::{bail, Context, Result};
use std::{
    io::{self, Write},
    path::Path,
    sync::mpsc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Default)]
pub(super) struct RunOptions {
    pub(super) agent: Option<String>,
    pub(super) prompt: Option<String>,
    pub(super) name: Option<String>,
    pub(super) base: Option<String>,
    pub(super) verify: Option<String>,
    pub(super) verify_timeout: Option<u64>,
    pub(super) no_tui: bool,
    pub(super) no_sandbox: bool,
    pub(super) unsafe_auto_approve: bool,
    pub(super) passthrough: Vec<String>,
}

pub(super) fn run(mut options: RunOptions) -> Result<()> {
    let ctx = git::discover(Path::new("."))?;
    let config = CageConfig::load(&ctx.repo_root)?;
    let adapter =
        adapter::resolve_adapter(options.agent.as_deref(), &options.passthrough, &config)?;
    let disabled = options.no_sandbox || config.sandbox.disable;
    let (driver, auto_approve) = launch_driver(disabled, options.unsafe_auto_approve);
    let command = adapter.build_command(
        options.prompt.as_deref(),
        auto_approve,
        &options.passthrough,
    )?;
    let verify = VerifyOptions::resolve(&config, options.verify.take(), options.verify_timeout);
    let (spec, policy, lease, hydration) = prepare_task(
        &ctx,
        &config,
        adapter.id(),
        command,
        &options,
        disabled,
        verify,
    )?;
    if options.no_tui {
        run_headless(
            &ctx,
            spec,
            driver.as_ref(),
            &policy,
            &config,
            lease,
            TaskOrigin::New,
        )?;
    } else {
        let (tx, rx) = mpsc::channel();
        let mut manager = task_manager(tx.clone(), &ctx, &config);
        let id = spec.id.clone();
        let error = match manager.watch_signals().and_then(|()| {
            manager.spawn_leased_task(spec, driver.as_ref(), &policy, lease, hydration)
        }) {
            Err(error) => error,
            Ok(()) => match dashboard(&ctx, &mut manager, rx, tx, driver.as_ref(), auto_approve) {
                Err(error) if error.is::<ui::DashboardStartup>() => error,
                result => return result,
            },
        };
        manager.terminate_all();
        return Err(rollback_startup(&ctx, &id, error));
    }
    Ok(())
}

pub(super) fn resume(id: &str, options: RunOptions) -> Result<()> {
    let ctx = git::discover(Path::new("."))?;
    let config = CageConfig::load(&ctx.repo_root)?;
    let disabled = options.no_sandbox || config.sandbox.disable;
    let (driver, auto_approve) = launch_driver(disabled, options.unsafe_auto_approve);
    let id = worktree::sanitize_id(id);
    let no_tui = options.no_tui;
    let prepared = prepare_resume(&ctx, &id, &config, options, driver.as_ref(), auto_approve)?;
    if no_tui {
        let spec = task_spec(prepared.record.task, prepared.command, prepared.verify);
        return run_headless(
            &ctx,
            spec,
            driver.as_ref(),
            &prepared.policy,
            &config,
            prepared.lease,
            TaskOrigin::Resume,
        );
    }

    let (tx, rx) = mpsc::channel();
    let mut manager = task_manager(tx.clone(), &ctx, &config);
    manager.watch_signals()?;
    manager.register_resume_target(&prepared.record);
    let resumed = prepared.spawn(&ctx, &config, driver.as_ref(), &tx, (24, 80))?;
    manager.attach_resumed_task(resumed)?;
    dashboard(&ctx, &mut manager, rx, tx, driver.as_ref(), auto_approve)
}

struct PreparedResume {
    record: worktree::WorktreeRecord,
    command: adapter::CommandSpec,
    policy: SandboxPolicy,
    lease: TaskLease,
    verify: VerifyOptions,
}

fn prepare_resume(
    ctx: &RepoContext,
    id: &str,
    config: &CageConfig,
    options: RunOptions,
    driver: &dyn SandboxDriver,
    auto_approve: bool,
) -> Result<PreparedResume> {
    let snapshot =
        worktree::load_metadata(ctx, id)?.with_context(|| format!("Unknown task '{id}'"))?;
    if !snapshot.path.is_dir() {
        bail!(
            "Missing worktree for task '{id}' at {}",
            snapshot.path.display()
        );
    }
    let agent = options
        .agent
        .as_deref()
        .or_else(|| snapshot.agent.as_deref().filter(|name| *name != "generic"));
    if agent.is_none() && options.passthrough.is_empty() {
        bail!("Task '{id}' has no resumable agent. Use cage resume {id} --agent <name> or cage resume {id} -- <cmd...>");
    }
    let adapter = adapter::resolve_adapter(agent, &options.passthrough, config)?;
    let command = adapter.resume_command(
        options.prompt.as_deref(),
        auto_approve,
        &options.passthrough,
    )?;
    check_executable(&command, &snapshot.path)?;
    // Cleanup or another resume could have changed the task during preflight.
    let lease = worktree::acquire_task_lease(ctx, id)?;
    let mut record = worktree::load_resume_record(ctx, id)?;
    if record.path != snapshot.path || record.agent != snapshot.agent {
        bail!("Task '{id}' changed while preparing to resume. Retry the command.");
    }
    let policy = sandbox_policy(
        ctx,
        &record,
        config,
        &command,
        driver.tier() == SandboxTier::Disabled,
    )?;
    if options.agent.is_some() && record.agent != options.agent {
        record.agent = options.agent;
        worktree::save_metadata(ctx, &record)?;
    }
    if record.agent.is_none() {
        // A spawned checkout can run a one-off generic command without an agent override.
        record.agent = Some(adapter.id().to_owned());
    }
    let verify = VerifyOptions::resolve(config, options.verify, options.verify_timeout);
    Ok(PreparedResume {
        record,
        command,
        policy,
        lease,
        verify,
    })
}

impl PreparedResume {
    fn spawn(
        self,
        ctx: &RepoContext,
        config: &CageConfig,
        driver: &dyn SandboxDriver,
        tx: &mpsc::Sender<AppEvent>,
        (rows, cols): (u16, u16),
    ) -> Result<ResumedTask> {
        let spec = task_spec(self.record.task, self.command, self.verify);
        let extra_env = spec.verify_env();
        let (sink, initial_output) = if config.persist_logs {
            let (log, history) = worktree::open_resume_log(ctx, &spec.id, config.max_log_bytes)?;
            (Some(Box::new(log) as Box<dyn Write + Send>), history)
        } else {
            (None, Vec::new())
        };
        let cfg = PtySpawnConfig {
            command: spec.command,
            cwd: spec.worktree_path,
            env: spec.extra_env,
            rows,
            cols,
            scrollback: config.scrollback,
            initial_output,
        };
        let (on_dirty, on_exit) = task_callbacks(tx, &spec.id);
        let (worker, guard) =
            spawn_sandboxed_worker(cfg, driver, &self.policy, sink, on_dirty, on_exit)?;
        Ok(ResumedTask {
            task_id: spec.id,
            agent_label: spec.agent_label,
            worker,
            guard,
            lease: self.lease,
            verify_cmd: spec.verify_cmd,
            verify_timeout: spec.verify_timeout,
            extra_env,
        })
    }
}

fn task_manager(tx: mpsc::Sender<AppEvent>, ctx: &RepoContext, config: &CageConfig) -> TaskManager {
    TaskManager::new(tx)
        .with_scrollback(config.scrollback)
        .with_repo_context(ctx.clone())
        .with_log_config(config.persist_logs, config.max_log_bytes)
}

pub(super) fn dashboard(
    ctx: &RepoContext,
    manager: &mut TaskManager,
    rx: mpsc::Receiver<AppEvent>,
    tx: mpsc::Sender<AppEvent>,
    driver: &dyn SandboxDriver,
    auto_approve: bool,
) -> Result<()> {
    manager
        .start_dashboard_persistence()
        .context(ui::DashboardStartup)?;
    let mut targets = manager.worktree_targets();
    let start_radar = |targets: &[ConflictTarget]| {
        ConflictRadar::start(targets.to_vec(), Duration::from_secs(2), tx.clone())
    };
    let mut radar = start_radar(&targets).context(ui::DashboardStartup)?;
    let mut on_action = |action| match action {
        DashboardAction::LoadDiff(task_id) => {
            let target = targets
                .iter()
                .find(|target| target.id == task_id)
                .with_context(|| format!("Unknown task {task_id}"))?;
            let diff = git::diff::task_diff(&target.path, target.base_commit.as_deref())
                .with_context(|| format!("Loading diff for {task_id}"))?;
            Ok(ActionOutcome::DiffLoaded { task_id, diff })
        }
        DashboardAction::ResumeTask {
            task_id,
            rows,
            cols,
        } => {
            let config = CageConfig::load(&ctx.repo_root)?;
            let prepared = prepare_resume(
                ctx,
                &task_id,
                &config,
                RunOptions::default(),
                driver,
                auto_approve,
            )?;
            let resumed = prepared.spawn(ctx, &config, driver, &tx, (rows, cols))?;
            Ok(ActionOutcome::TaskResumed(Box::new(resumed)))
        }
        DashboardAction::OpenTask(id) => open_task(ctx, &id, None).map(ActionOutcome::Message),
        DashboardAction::CleanTask { task_id, force } => {
            radar.stop();
            let result = worktree::remove_worktree(ctx, &task_id, force);
            if result.is_ok() {
                targets.retain(|target| target.id != task_id);
            }
            radar = start_radar(&targets)?;
            result.map(|()| ActionOutcome::TaskCleaned {
                message: format!("Cleaned {task_id}"),
                task_id,
            })
        }
        DashboardAction::AcceptTask {
            task_id,
            squash,
            prune_others,
        } => {
            radar.stop();
            let result = accept_task(ctx, &task_id, squash, false, prune_others);
            if result.is_err() {
                radar = start_radar(&targets)?;
            }
            result.map(ActionOutcome::Exit)
        }
    };
    if let Some(message) =
        ui::run_dashboard_with_actions(manager, rx, tx.clone(), driver.tier(), &mut on_action)?
    {
        println!("{message}");
    }
    Ok(())
}

fn launch_driver(disabled: bool, unsafe_auto_approve: bool) -> (Box<dyn SandboxDriver>, bool) {
    let driver = create_driver(disabled);
    let tier = driver.tier();
    let auto_approve = sandbox::should_auto_approve(tier, unsafe_auto_approve);
    if unsafe_auto_approve && tier != SandboxTier::OsFilesystem {
        eprintln!("Warning: enabling agent auto-approval without OS filesystem sandboxing (sandbox tier: {tier})");
    }
    (driver, auto_approve)
}

#[derive(Clone)]
struct VerifyOptions {
    command: Option<String>,
    timeout: Duration,
}

impl VerifyOptions {
    fn resolve(config: &CageConfig, command: Option<String>, seconds: Option<u64>) -> Self {
        let configured = config.verify.as_ref();
        Self {
            command: command.or_else(|| configured.and_then(|v| v.command()).map(str::to_owned)),
            timeout: seconds
                .map(Duration::from_secs)
                .or_else(|| configured.map(|v| v.timeout()))
                .unwrap_or(DEFAULT_VERIFY_TIMEOUT),
        }
    }
}

const HEADLESS_POLL: Duration = Duration::from_millis(30);

pub(super) fn race(
    agents: Vec<String>,
    prompt: &str,
    verify: Option<String>,
    verify_timeout: Option<u64>,
    no_tui: bool,
    no_sandbox: bool,
    unsafe_auto_approve: bool,
) -> Result<()> {
    if agents.is_empty() || agents.iter().any(|name| name.trim().is_empty()) {
        bail!("Specify at least one agent via --agents a,b");
    }
    let ctx = git::discover(Path::new("."))?;
    let config = CageConfig::load(&ctx.repo_root)?;
    let verify = VerifyOptions::resolve(&config, verify, verify_timeout);
    let disabled = no_sandbox || config.sandbox.disable;
    let (driver, auto_approve) = launch_driver(disabled, unsafe_auto_approve);
    let (tx, rx) = mpsc::channel();
    let mut manager = task_manager(tx.clone(), &ctx, &config);
    manager.watch_signals()?;
    let mut commands = Vec::with_capacity(agents.len());
    for name in agents {
        if manager.interrupted() {
            bail!("Interrupted by signal");
        }
        let adapter = adapter::resolve_adapter(Some(&name), &[], &config)?;
        let command = adapter.build_command(Some(prompt), auto_approve, &[])?;
        check_executable(&command, &ctx.repo_root)?;
        commands.push((name, command));
    }
    let mut created = Vec::new();
    let setup = (|| -> Result<()> {
        let mut contenders = Vec::with_capacity(commands.len());
        for (idx, (name, command)) in commands.into_iter().enumerate() {
            if manager.interrupted() {
                bail!("Interrupted by signal");
            }
            let id = worktree::sanitize_id(&format!("race-{name}-{}", idx + 1));
            let (task, hydration, lease) = spawn(&ctx, &config, &id, None, Some(&name))?;
            created.push(id);
            let policy = sandbox_policy(&ctx, &task, &config, &command, disabled)?;
            let mut spec = task_spec(task, command, verify.clone());
            spec.extra_env.push(("CAGE_RACE_AGENT".into(), name));
            contenders.push((spec, policy, lease, hydration));
        }
        for (spec, policy, lease, hydration) in contenders {
            if manager.interrupted() {
                bail!("Interrupted by signal");
            }
            manager.spawn_leased_task(spec, driver.as_ref(), &policy, lease, hydration)?;
        }
        Ok(())
    })();
    // Keep completed contenders available for inspection even when every check fails.
    let mut error = match setup {
        Err(error) => error,
        Ok(()) if no_tui => return finish_race(&mut manager, rx),
        Ok(()) => match dashboard(&ctx, &mut manager, rx, tx, driver.as_ref(), auto_approve) {
            Err(error) if error.is::<ui::DashboardStartup>() => error,
            result => return result,
        },
    };
    manager.terminate_all();
    for id in created.iter().rev() {
        if let Err(cleanup) = worktree::remove_worktree(&ctx, id, true) {
            error = error.context(format!("Could not roll back {id}: {cleanup:#}"));
        }
    }
    Err(error)
}

fn finish_race(manager: &mut TaskManager, rx: mpsc::Receiver<AppEvent>) -> Result<()> {
    while manager
        .tasks()
        .iter()
        .any(|task| task.is_running() || task.is_verifying())
    {
        if manager.interrupted() {
            manager.terminate_all();
            bail!("Interrupted by signal");
        }
        let event = match rx.recv_timeout(HEADLESS_POLL) {
            Ok(event) => event,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(err) => return Err(err).context("Race event channel closed"),
        };
        match event {
            AppEvent::ProcessExited { task_id, exit_code } => {
                manager.apply_process_exited(&task_id, exit_code);
            }
            AppEvent::VerifyFinished { task_id, outcome } => {
                manager.apply_verify_finished(&task_id, outcome);
            }
            _ => {}
        }
    }
    println!(
        "{:<24} {:<16} {:<30} {:<12} VERIFY",
        "ID", "AGENT", "BRANCH", "STATUS"
    );
    let mut succeeded = false;
    for task in manager.tasks() {
        let verdict = match task.verify {
            Some(VerifyOutcome::Passed { .. }) => "PASS",
            Some(VerifyOutcome::Failed { .. }) => "FAIL",
            _ => "-",
        };
        let status = format!("{:?}", task.status);
        println!(
            "{:<24} {:<16} {:<30} {status:<12} {verdict}",
            task.id, task.agent_label, task.branch
        );
        succeeded |= task.status == TaskStatus::Exited(0)
            && (task.verify_cmd.is_none()
                || matches!(task.verify, Some(VerifyOutcome::Passed { .. })));
    }
    if !succeeded {
        bail!("All race contenders failed");
    }
    Ok(())
}

fn prepare_task(
    ctx: &RepoContext,
    config: &CageConfig,
    agent: &str,
    command: adapter::CommandSpec,
    options: &RunOptions,
    disabled: bool,
    verify: VerifyOptions,
) -> Result<(TaskSpec, SandboxPolicy, TaskLease, HydrationReport)> {
    // Check absolute programs before creating anything. Relative paths can
    // depend on files that only exist in the hydrated task checkout.
    let absolute = Path::new(&command.program).is_absolute();
    if absolute {
        check_executable(&command, &ctx.repo_root)?;
    }
    let id = match options.name.as_deref() {
        Some(raw) => worktree::sanitize_id(raw),
        None => {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .context("Generating task timestamp")?
                .as_millis();
            format!("run-{stamp}")
        }
    };
    let (task, hydration, lease) = spawn(ctx, config, &id, options.base.as_deref(), Some(agent))?;
    let result = (|| {
        if !absolute {
            check_executable(&command, &task.path)?;
        }
        let policy = sandbox_policy(ctx, &task, config, &command, disabled)?;
        Ok((task_spec(task, command, verify), policy, lease, hydration))
    })();
    result.map_err(|error| rollback_startup(ctx, &id, error))
}

// A sandbox wrapper can start successfully even when the target is missing.
fn check_executable(command: &adapter::CommandSpec, cwd: &Path) -> Result<()> {
    which::which_in(&command.program, std::env::var_os("PATH"), cwd)
        .with_context(|| format!("Cannot find executable {}", command.program))?;
    Ok(())
}

fn task_spec(
    task: WorktreeMetadata,
    command: adapter::CommandSpec,
    verify: VerifyOptions,
) -> TaskSpec {
    TaskSpec {
        id: task.id.clone(),
        agent_label: task.agent.unwrap_or_default(),
        branch: task.branch,
        base_commit: task.base_commit,
        worktree_path: task.path,
        port: task.port,
        command,
        extra_env: vec![
            ("CAGE_PORT".into(), task.port.to_string()),
            ("CAGE_TASK_ID".into(), task.id),
        ],
        verify_cmd: verify.command,
        verify_timeout: verify.timeout,
        rows: 24,
        cols: 80,
    }
}

fn sandbox_policy(
    ctx: &RepoContext,
    task: &WorktreeMetadata,
    config: &CageConfig,
    command: &adapter::CommandSpec,
    disabled: bool,
) -> Result<SandboxPolicy> {
    // Git may append a suffix if another checkout has the same basename.
    let git_dir = git::run_git(&task.path, &["rev-parse", "--absolute-git-dir"])?;
    let worktree_id = Path::new(&git_dir)
        .file_name()
        .and_then(|id| id.to_str())
        .context("Resolving Git worktree id")?;
    let mut extra_rw_paths: Vec<_> = config
        .sandbox
        .extra_rw_paths
        .iter()
        .map(|path| ctx.repo_root.join(path))
        .collect();
    for dir in &command.rw_config_dirs {
        extra_rw_paths.push(sandbox::resolve_config_rw_dir(dir)?);
    }
    let policy = SandboxPolicy {
        worktree_path: task.path.clone(),
        repo_root: ctx.repo_root.clone(),
        git_common_dir: ctx.git_common_dir.clone(),
        worktree_id: worktree_id.to_owned(),
        extra_rw_paths,
        disabled,
    };
    sandbox::prepare_sandbox_paths(&policy, &command.rw_config_dirs)?;
    Ok(policy)
}

struct TeeWriter {
    stdout: io::Stdout,
    log: worktree::TaskLogWriter,
}

impl Write for TeeWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.stdout.write_all(bytes)?;
        self.log.write_all(bytes)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stdout.flush()?;
        self.log.flush()
    }
}

#[derive(Clone, Copy)]
enum TaskOrigin {
    New,
    Resume,
}

fn run_headless(
    ctx: &RepoContext,
    spec: TaskSpec,
    driver: &dyn SandboxDriver,
    policy: &SandboxPolicy,
    config: &CageConfig,
    lease: TaskLease,
    origin: TaskOrigin,
) -> Result<()> {
    let extra_env = spec.verify_env();
    let cfg = PtySpawnConfig {
        command: spec.command,
        cwd: spec.worktree_path.clone(),
        env: spec.extra_env,
        rows: spec.rows,
        cols: spec.cols,
        scrollback: config.scrollback,
        initial_output: Vec::new(),
    };
    // Keep the lease through verification, but release it before startup rollback.
    let startup = (|| {
        let shutdown = SignalShutdown::new()?;
        let sink: Box<dyn Write + Send> = if config.persist_logs {
            Box::new(TeeWriter {
                stdout: io::stdout(),
                log: match origin {
                    TaskOrigin::New => {
                        worktree::open_log_writer(ctx, &spec.id, config.max_log_bytes, false)?
                    }
                    TaskOrigin::Resume => {
                        worktree::open_resume_log(ctx, &spec.id, config.max_log_bytes)?.0
                    }
                },
            })
        } else {
            Box::new(io::stdout())
        };
        let (worker, guard) =
            spawn_sandboxed_worker(cfg, driver, policy, Some(sink), || {}, |_| {})?;
        Ok((shutdown, worker, guard, lease))
    })();
    let (shutdown, mut worker, mut guard, _lease) = startup.map_err(|error| match origin {
        TaskOrigin::New => rollback_startup(ctx, &spec.id, error),
        TaskOrigin::Resume => error,
    })?;
    let code = loop {
        if shutdown.interrupted() {
            let _ = guard.terminate();
            let _ = worker.kill();
            let _ = worker.wait_timeout(Duration::from_secs(1));
            bail!("Interrupted by signal");
        }
        if let Some(code) = worker.wait_timeout(HEADLESS_POLL)? {
            break code;
        }
    };
    drop(guard);
    worktree::record_task_exit(ctx, &spec.id, code)?;
    if worker.last_output_byte().is_some_and(|byte| byte != b'\n') {
        writeln!(io::stdout()).context("Finishing PTY output line")?;
    }
    if shutdown.interrupted() {
        bail!("Interrupted by signal");
    }
    if code != 0 {
        bail!("Task {} exited with code {code}", spec.id);
    }
    if let Some(cmd) = spec.verify_cmd {
        let outcome = run_verify_with_options(
            &spec.worktree_path,
            &cmd,
            &extra_env,
            spec.verify_timeout,
            &shutdown.flag,
        );
        worktree::record_task_verify(ctx, &spec.id, outcome.clone())?;
        if shutdown.interrupted() {
            bail!("Interrupted by signal");
        }
        match outcome {
            VerifyOutcome::Passed { summary } => println!("{summary}"),
            VerifyOutcome::Failed { exit_code, output } => {
                eprintln!("{output}");
                bail!("Verify failed with exit code {exit_code}");
            }
            VerifyOutcome::Pending | VerifyOutcome::Running => bail!("Verification did not finish"),
        }
    }
    Ok(())
}

pub(super) fn spawn(
    ctx: &RepoContext,
    config: &CageConfig,
    id: &str,
    base: Option<&str>,
    agent: Option<&str>,
) -> Result<(WorktreeMetadata, HydrationReport, TaskLease)> {
    let base_commit = git::run_git(&ctx.repo_root, &["rev-parse", base.unwrap_or("HEAD")])?;
    // Protect the checkout before it becomes visible to concurrent cleanup.
    let lease = worktree::acquire_task_lease(ctx, id)?;
    let path = worktree::create_worktree(ctx, id, Some(&base_commit))?;
    let result = (|| {
        let _lock = worktree::lock_port_allocation(ctx)?;
        // Each race contender publishes its port before the next snapshot.
        let excluded = worktree::list_metadata(ctx)?
            .into_iter()
            .map(|task| task.port)
            .collect();
        let report = hydrate_worktree(&ctx.repo_root, &path, config, &excluded)?;
        let task = WorktreeMetadata {
            id: id.to_owned(),
            branch: worktree::branch_name(id),
            path,
            port: report.port,
            agent: agent.map(str::to_owned),
            base_commit: Some(base_commit),
            hydrated_copies: report.copied.clone(),
        };
        let record = worktree::WorktreeRecord {
            task,
            hydrated_symlinks: report.symlinked.clone(),
            last_exit_code: None,
            last_verify: None,
        };
        worktree::save_metadata(ctx, &record)?;
        Ok((record.task, report, lease))
    })();
    result.map_err(|error| rollback_startup(ctx, id, error))
}

fn rollback_startup(ctx: &RepoContext, id: &str, error: anyhow::Error) -> anyhow::Error {
    match worktree::remove_worktree(ctx, id, true) {
        Ok(()) => error,
        Err(cleanup) => error.context(format!("Could not roll back {id}: {cleanup:#}")),
    }
}

#[cfg(test)]
#[test]
fn local_runs_persist_results_with_and_without_logs() -> Result<()> {
    use crate::{git::tests::TempRepo, sandbox::DisabledSandboxDriver};

    let repo = TempRepo::new()?;
    let ctx = git::discover(&repo.0)?;
    for (id, persist_logs) in [("headless", true), ("dashboard", true), ("race", false)] {
        let config = CageConfig {
            persist_logs,
            ..CageConfig::default()
        };
        let task = WorktreeMetadata {
            id: id.into(),
            agent: Some("generic".into()),
            branch: worktree::branch_name(id),
            path: ctx.repo_root.clone(),
            port: 4000,
            base_commit: None,
            hydrated_copies: vec![],
        };
        let lease = worktree::acquire_task_lease(&ctx, id)?;
        worktree::save_metadata(&ctx, &task)?;
        let command = adapter::CommandSpec {
            program: "git".into(),
            args: vec!["--version".into()],
            extra_env: vec![],
            rw_config_dirs: vec![],
        };
        let policy = sandbox_policy(&ctx, &task, &config, &command, true)?;
        let verify = VerifyOptions::resolve(&config, Some("echo checked".into()), None);
        let spec = task_spec(task, command, verify);
        if id == "headless" {
            run_headless(
                &ctx,
                spec,
                &DisabledSandboxDriver,
                &policy,
                &config,
                lease,
                TaskOrigin::New,
            )?;
        } else {
            let (tx, rx) = mpsc::channel();
            let mut manager = task_manager(tx, &ctx, &config);
            manager.spawn_leased_task(
                spec,
                &DisabledSandboxDriver,
                &policy,
                lease,
                HydrationReport::default(),
            )?;
            if id == "dashboard" {
                manager.start_dashboard_persistence()?;
            }
            finish_race(&mut manager, rx)?;
        }
        assert!(!worktree::is_task_active(&ctx, id)?);
        let record = worktree::load_metadata(&ctx, id)?.unwrap();
        assert_eq!(record.last_exit_code, Some(0));
        assert_eq!(
            record.last_verify,
            Some(VerifyOutcome::Passed {
                summary: "checked".into()
            })
        );
        let log = worktree::read_log(&ctx, id)?;
        if persist_logs {
            assert!(String::from_utf8_lossy(&log.unwrap()).contains("git version"));
        } else {
            assert!(log.is_none());
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{git::tests::TempRepo, sandbox::DisabledSandboxDriver};

    #[test]
    fn readme_examples_load_as_config() -> Result<()> {
        let repo = TempRepo::new()?;
        for doc in [
            include_str!("../../README.md"),
            include_str!("../../README_ZH.md"),
        ] {
            let (_, example) = doc
                .split_once("```toml\n")
                .context("Missing TOML example")?;
            let (config, _) = example.split_once("```").context("Unclosed TOML example")?;
            std::fs::write(repo.0.join(".cage.toml"), config)?;
            CageConfig::load(&repo.0)?;
        }
        Ok(())
    }

    fn local_task(repo: &TempRepo, agent: &str, check: &str) -> (TaskSpec, SandboxPolicy) {
        let policy = SandboxPolicy {
            worktree_path: repo.0.clone(),
            repo_root: repo.0.clone(),
            git_common_dir: repo.0.join(".git"),
            worktree_id: "local".into(),
            extra_rw_paths: vec![],
            disabled: true,
        };
        let spec = TaskSpec {
            id: "local".into(),
            agent_label: "local".into(),
            branch: worktree::branch_name("local"),
            worktree_path: repo.0.clone(),
            port: 4000,
            command: adapter::CommandSpec {
                program: "sh".into(),
                args: vec!["-c".into(), agent.into()],
                extra_env: vec![],
                rw_config_dirs: vec![],
            },
            extra_env: vec![("CAGE_TASK_ID".into(), "local".into())],
            verify_cmd: Some(check.into()),
            verify_timeout: DEFAULT_VERIFY_TIMEOUT,
            base_commit: None,
            rows: 24,
            cols: 80,
        };
        (spec, policy)
    }

    fn run_local(repo: &TempRepo, agent: &str, check: &str) -> Result<()> {
        let (spec, policy) = local_task(repo, agent, check);
        let ctx = git::discover(&repo.0)?;
        let lease = worktree::acquire_task_lease(&ctx, &spec.id)?;
        run_headless(
            &ctx,
            spec,
            &DisabledSandboxDriver,
            &policy,
            &CageConfig::default(),
            lease,
            TaskOrigin::New,
        )
    }

    #[test]
    fn headless_lease_covers_both_child_processes() -> Result<()> {
        const PROBE: &str = "CAGE_LEASE_TEST_BIN";
        if std::env::var_os(PROBE).is_some() {
            let ctx = git::discover(Path::new("."))?;
            let error = worktree::ensure_task_idle(&ctx, "local").unwrap_err();
            assert!(error.to_string().contains("currently active"));
            std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(ctx.cage_dir.join("probes"))?
                .write_all(b"x")?;
            return Ok(());
        }
        let repo = TempRepo::new()?;
        let ctx = git::discover(&repo.0)?;
        let probe = r#""$CAGE_LEASE_TEST_BIN" --exact cli::run::tests::headless_lease_covers_both_child_processes"#;
        let (mut spec, policy) = local_task(&repo, probe, probe);
        spec.extra_env.push((
            PROBE.into(),
            std::env::current_exe()?.to_string_lossy().into_owned(),
        ));
        let lease = worktree::acquire_task_lease(&ctx, &spec.id)?;
        run_headless(
            &ctx,
            spec,
            &DisabledSandboxDriver,
            &policy,
            &CageConfig::default(),
            lease,
            TaskOrigin::New,
        )?;
        assert_eq!(std::fs::read(ctx.cage_dir.join("probes"))?, b"xx");
        worktree::ensure_task_idle(&ctx, "local")
    }

    #[test]
    fn manager_releases_lease_only_after_exit_verification_or_stop() -> Result<()> {
        let repo = TempRepo::new()?;
        let ctx = git::discover(&repo.0)?;
        for (command, verify, stop) in [
            ("true", true, false),
            ("true", false, false),
            ("exit 3", true, false),
            ("read line", false, true),
        ] {
            let (tx, rx) = mpsc::channel();
            let mut manager = TaskManager::new(tx);
            let (mut spec, policy) = local_task(&repo, command, "true");
            if !verify {
                spec.verify_cmd = None;
            }
            let lease = worktree::acquire_task_lease(&ctx, "local")?;
            manager.spawn_leased_task(
                spec,
                &DisabledSandboxDriver,
                &policy,
                lease,
                HydrationReport::default(),
            )?;
            assert!(worktree::ensure_task_idle(&ctx, "local").is_err());
            if stop {
                manager.terminate_all();
            } else {
                loop {
                    match rx.recv_timeout(Duration::from_secs(5))? {
                        AppEvent::ProcessExited { task_id, exit_code } => {
                            manager.apply_process_exited(&task_id, exit_code);
                            if !verify || exit_code != 0 {
                                break;
                            }
                            assert!(manager.tasks()[0].is_verifying());
                            assert!(worktree::ensure_task_idle(&ctx, "local").is_err());
                        }
                        AppEvent::VerifyFinished { task_id, outcome } => {
                            manager.apply_verify_finished(&task_id, outcome);
                            break;
                        }
                        _ => {}
                    }
                }
            }
            worktree::ensure_task_idle(&ctx, "local")?;
        }
        Ok(())
    }

    #[test]
    fn headless_streams_raw_output_beyond_viewport() -> Result<()> {
        let repo = TempRepo::new()?;
        const CHILD: &str = "CAGE_STREAM_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            return run_local(
                &repo,
                r#"i=1; while [ "$i" -le 120 ]; do printf 'LINE-%03d\n' "$i"; i=$((i+1)); done; printf '\033[31mend\033[0m'"#,
                "true",
            );
        }
        let output = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "cli::run::tests::headless_streams_raw_output_beyond_viewport",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()?;
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout)?;
        for i in 1..=120 {
            assert_eq!(stdout.matches(&format!("LINE-{i:03}")).count(), 1);
        }
        assert!(stdout.contains("LINE-120\r\n\x1b[31mend\x1b[0m\n"));
        Ok(())
    }

    #[test]
    fn headless_interrupts_pty_and_verification() -> Result<()> {
        use std::{fs, process::Command, time::Instant};
        let repo = TempRepo::new()?;
        // Keep process-wide signals isolated from the other parallel tests.
        const CHILD: &str = "CAGE_SIGNAL_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "cli::run::tests::headless_interrupts_pty_and_verification",
                ])
                .env(CHILD, "1")
                .output()?;
            assert!(output.status.success(), "{output:?}");
            return Ok(());
        }
        let interrupt = r#"sleep 5 & echo $! > pid; kill -TERM "$PPID"; wait"#;
        for (agent, verify, race) in [
            (interrupt, "true", false),
            ("true", interrupt, false),
            (interrupt, "true", true),
            ("true", interrupt, true),
        ] {
            let start = Instant::now();
            let error = if race {
                let (tx, rx) = mpsc::channel();
                let mut manager = TaskManager::new(tx);
                manager.watch_signals()?;
                let (spec, policy) = local_task(&repo, agent, verify);
                manager.spawn_sandboxed_task(spec, &DisabledSandboxDriver, &policy)?;
                finish_race(&mut manager, rx).unwrap_err()
            } else {
                run_local(&repo, agent, verify).unwrap_err()
            };
            assert_eq!(error.to_string(), "Interrupted by signal");
            assert!(start.elapsed() < Duration::from_secs(2));
            let pid = fs::read_to_string(repo.0.join("pid"))?;
            assert!(!Command::new("kill")
                .args(["-0", pid.trim()])
                .output()?
                .status
                .success());
        }
        Ok(())
    }

    #[test]
    fn headless_verifies_only_successful_tasks() -> Result<()> {
        let repo = TempRepo::new()?;
        let ctx = git::discover(&repo.0)?;
        worktree::save_metadata(
            &ctx,
            &WorktreeMetadata {
                id: "local".into(),
                agent: None,
                branch: worktree::branch_name("local"),
                path: ctx.repo_root.clone(),
                port: 4000,
                base_commit: None,
                hydrated_copies: vec![],
            },
        )?;
        let record = || worktree::load_metadata(&ctx, "local")?.context("Missing task");
        let run = |agent: &str, check: &str| run_local(&repo, agent, check);
        run("exit 0", r#"test "$CAGE_TASK_ID" = local && test -d .git"#)?;
        let err = run("exit 0", "echo bad-verify >&2; exit 5").unwrap_err();
        assert_eq!(err.to_string(), "Verify failed with exit code 5");
        assert_eq!(record()?.last_exit_code, Some(0));
        assert_eq!(
            record()?.last_verify,
            Some(VerifyOutcome::Failed {
                exit_code: 5,
                output: "bad-verify".into(),
            })
        );
        let err = run("exit 2", "echo unexpected > marker").unwrap_err();
        assert_eq!(err.to_string(), "Task local exited with code 2");
        assert_eq!(record()?.last_exit_code, Some(2));
        assert!(record()?.last_verify.is_none());
        assert!(!repo.0.join("marker").exists());
        Ok(())
    }
}
