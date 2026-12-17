use crate::{
    adapter::{
        self,
        probe::{open_in_editor, probe_adapters, probe_binary, probe_editors, ProbeResult},
    },
    config::CageConfig,
    event::{AppEvent, VerifyOutcome},
    git::{
        self,
        worktree::{self, TaskLease, WorktreeMetadata},
        RepoContext,
    },
    observer::{
        conflict::ConflictRadar,
        verifier::{run_verify_with_options, DEFAULT_VERIFY_TIMEOUT},
    },
    runner::{
        pty_worker::PtySpawnConfig, spawn_sandboxed_worker, SignalShutdown, TaskManager, TaskSpec,
        TaskStatus,
    },
    sandbox::{
        self, create_driver, detect_host_tier,
        hydrate::{hydrate_worktree, HydrationReport},
        SandboxDriver, SandboxPolicy, SandboxTier,
    },
    ui::{self, ActionOutcome, DashboardAction},
};
use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use std::{
    env::consts::{ARCH, OS},
    io::{self, Write},
    path::Path,
    sync::mpsc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Parser)]
#[command(
    name = "cage",
    version,
    about = "Manage isolated Git worktrees for concurrent coding agents"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Check installed tools and sandbox support.
    Doctor,
    /// Prepare the repository for cage worktrees.
    Init {
        /// Create .cage.toml with defaults if it does not exist.
        #[arg(long)]
        write_config: bool,
    },
    /// Create and hydrate a task worktree.
    Spawn {
        /// Task name used for the worktree and branch.
        name: String,
        /// Start the task branch at this Git revision (default: HEAD).
        #[arg(long)]
        base: Option<String>,
    },
    /// Run an agent or a command in a new worktree.
    ///
    /// Uses the host sandbox tier reported by doctor. Agent auto-approval
    /// defaults to on only with OS filesystem sandboxing.
    Run {
        /// Use a built-in or configured agent adapter.
        #[arg(short, long)]
        agent: Option<String>,
        /// Pass a prompt to the agent.
        #[arg(short, long)]
        prompt: Option<String>,
        /// Set the task ID (default: run-<timestamp>).
        #[arg(long)]
        name: Option<String>,
        /// Run this shell command after success, overriding the configured check.
        #[arg(long)]
        verify: Option<String>,
        /// Override the verification timeout (default 300 seconds).
        #[arg(long, value_name = "SECONDS")]
        verify_timeout: Option<u64>,
        /// Stream terminal output without opening the dashboard.
        #[arg(long)]
        no_tui: bool,
        /// Disable sandboxing and omit agent auto-approval flags by default.
        #[arg(long)]
        no_sandbox: bool,
        /// Enable agent auto-approval flags even without OS filesystem sandboxing
        #[arg(long)]
        unsafe_auto_approve: bool,
        /// Command to run after --, or extra arguments for the selected agent.
        #[arg(last = true)]
        passthrough: Vec<String>,
    },
    /// Compare agents on the same prompt.
    Race {
        /// Comma-separated adapter names (at least one required).
        #[arg(long, value_delimiter = ',')]
        agents: Vec<String>,
        /// Give every contender this prompt.
        #[arg(short, long)]
        prompt: String,
        /// Run this shell command after each successful task, overriding the configured check.
        #[arg(long)]
        verify: Option<String>,
        /// Override the verification timeout (default 300 seconds).
        #[arg(long, value_name = "SECONDS")]
        verify_timeout: Option<u64>,
        /// Print a results table without opening the dashboard.
        #[arg(long)]
        no_tui: bool,
        /// Disable sandboxing and omit agent auto-approval flags by default.
        #[arg(long)]
        no_sandbox: bool,
        /// Enable agent auto-approval flags even without OS filesystem sandboxing
        #[arg(long)]
        unsafe_auto_approve: bool,
    },
    /// Show the dashboard for existing worktrees.
    Ui,
    /// Open a task worktree.
    Open {
        /// Task ID to open in an editor.
        id: String,
        /// Choose an editor executable (default order: cursor, code, zed).
        #[arg(long)]
        with: Option<String>,
    },
    /// Merge a task and remove only its worktree and branch by default.
    Accept {
        /// Task ID to merge into the current branch.
        id: String,
        /// Combine the task changes into one commit.
        #[arg(long)]
        squash: bool,
        /// Keep all task worktrees and branches after merging.
        #[arg(long)]
        keep: bool,
        /// Also discard all other tasks, including uncommitted changes.
        #[arg(long, conflicts_with = "keep")]
        prune_others: bool,
    },
    /// Remove worktrees and branches for one task or all cage tasks.
    Clean {
        /// Remove only this task (default: all tasks).
        #[arg(long)]
        id: Option<String>,
        /// Discard unmerged branches, uncommitted changes and untracked files.
        #[arg(long)]
        force: bool,
    },
}

pub fn run_cli() -> Result<()> {
    match Cli::parse().command {
        Commands::Init { write_config } => {
            let ctx = git::discover(Path::new("."))?;
            git::init_cage_dir(&ctx)?;
            if write_config {
                let path = CageConfig::write_default_template(&ctx.repo_root)?;
                println!("Config {}", path.display());
            }
            println!("Initialized {}", ctx.cage_dir.display());
        }
        Commands::Spawn { name, base } => {
            let ctx = git::discover(Path::new("."))?;
            let config = CageConfig::load(&ctx.repo_root)?;
            let (task, report, _lease) = spawn(
                &ctx,
                &config,
                &worktree::sanitize_id(&name),
                base.as_deref(),
                None,
            )?;
            println!(
                "Spawned {} path={} branch={} port={} copied={} symlinked={}",
                task.id,
                task.path.display(),
                task.branch,
                task.port,
                report.copied.len(),
                report.symlinked.len()
            );
        }
        Commands::Clean { id, force } => {
            let ctx = git::discover(Path::new("."))?;
            if let Some(id) = id {
                worktree::remove_worktree(&ctx, &id, force)?;
                println!("Cleaned {id}");
            } else {
                let ids = worktree::clean_all(&ctx, force)?;
                println!("Cleaned {} tasks {}", ids.len(), ids.join(", "));
            }
        }
        Commands::Doctor => doctor()?,
        Commands::Run {
            agent,
            prompt,
            name,
            verify,
            verify_timeout,
            no_tui,
            no_sandbox,
            unsafe_auto_approve,
            passthrough,
        } => {
            let ctx = git::discover(Path::new("."))?;
            let config = CageConfig::load(&ctx.repo_root)?;
            let adapter = adapter::resolve_adapter(agent.as_deref(), &passthrough, &config)?;
            let disabled = no_sandbox || config.sandbox.disable;
            let (driver, auto_approve) = launch_driver(disabled, unsafe_auto_approve);
            let command = adapter.build_command(prompt.as_deref(), auto_approve, &passthrough)?;
            let verify = VerifyOptions::resolve(&config, verify, verify_timeout);
            let scrollback = config.scrollback;
            let (spec, policy, lease, hydration) = prepare_task(
                &ctx,
                config,
                adapter.id(),
                command,
                name.as_deref(),
                disabled,
                verify,
            )?;
            if no_tui {
                run_headless(&ctx, spec, driver.as_ref(), &policy, scrollback, lease)?;
            } else {
                let (tx, rx) = mpsc::channel();
                let mut manager = TaskManager::new(tx.clone()).with_scrollback(scrollback);
                let id = spec.id.clone();
                let error = match manager.watch_signals().and_then(|()| {
                    manager.spawn_leased_task(spec, driver.as_ref(), &policy, lease, hydration)
                }) {
                    Err(error) => error,
                    Ok(()) => match dashboard(&ctx, &mut manager, rx, tx, driver.tier()) {
                        Err(error) if error.is::<ui::DashboardStartup>() => error,
                        result => return result,
                    },
                };
                manager.terminate_all();
                return Err(rollback_startup(&ctx, &id, error));
            }
        }
        Commands::Race {
            agents,
            prompt,
            verify,
            verify_timeout,
            no_tui,
            no_sandbox,
            unsafe_auto_approve,
        } => {
            race(
                agents,
                &prompt,
                verify,
                verify_timeout,
                no_tui,
                no_sandbox,
                unsafe_auto_approve,
            )?;
        }
        Commands::Ui => {
            let ctx = git::discover(Path::new("."))?;
            let (tx, rx) = mpsc::channel();
            let config = CageConfig::load(&ctx.repo_root)?;
            let mut manager = TaskManager::new(tx.clone()).with_scrollback(config.scrollback);
            for record in worktree::list_metadata(&ctx)? {
                manager.register_record(record);
            }
            dashboard(&ctx, &mut manager, rx, tx, detect_host_tier())?;
        }
        Commands::Open { id, with } => {
            let ctx = git::discover(Path::new("."))?;
            println!("{}", open_task(&ctx, &id, with.as_deref())?);
        }
        Commands::Accept {
            id,
            squash,
            keep,
            prune_others,
        } => {
            let ctx = git::discover(Path::new("."))?;
            println!("{}", accept_task(&ctx, &id, squash, keep, prune_others)?);
        }
    }
    Ok(())
}

fn open_task(ctx: &RepoContext, id: &str, preferred: Option<&str>) -> Result<String> {
    let id = worktree::sanitize_id(id);
    let path = worktree::task_path(ctx, &id)?;
    let editor = open_in_editor(&path, preferred)?;
    Ok(format!("Opened {id} in {editor} ({})", path.display()))
}

fn accept_task(
    ctx: &RepoContext,
    id: &str,
    squash: bool,
    keep: bool,
    prune_others: bool,
) -> Result<String> {
    let report = worktree::accept_worktree(ctx, id, squash, keep, prune_others)?;
    Ok(format!(
        "Merged {} -> {} (squashed={}, auto-committed={}, cleaned={} tasks)",
        report.branch,
        report.target_branch,
        report.squashed,
        report.auto_committed,
        report.cleaned.len()
    ))
}

fn dashboard(
    ctx: &RepoContext,
    manager: &mut TaskManager,
    rx: mpsc::Receiver<AppEvent>,
    tx: mpsc::Sender<AppEvent>,
    tier: SandboxTier,
) -> Result<()> {
    let targets = manager.worktree_targets();
    let start_radar = || ConflictRadar::start(targets.clone(), Duration::from_secs(2), tx.clone());
    let mut radar = start_radar().context(ui::DashboardStartup)?;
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
        DashboardAction::OpenTask(id) => open_task(ctx, &id, None).map(ActionOutcome::Message),
        DashboardAction::AcceptTask {
            task_id,
            squash,
            prune_others,
        } => {
            radar.stop();
            let result = accept_task(ctx, &task_id, squash, false, prune_others);
            if result.is_err() {
                radar = start_radar()?;
            }
            result.map(ActionOutcome::Exit)
        }
    };
    if let Some(message) =
        ui::run_dashboard_with_actions(manager, rx, tx.clone(), tier, &mut on_action)?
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

fn race(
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
    let mut manager = TaskManager::new(tx.clone()).with_scrollback(config.scrollback);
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
        Ok(()) => match dashboard(&ctx, &mut manager, rx, tx, driver.tier()) {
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

fn print_probe(probe: ProbeResult) {
    let path = probe
        .installed_path
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "not found".into());
    println!("  {:<20} {path}", probe.id);
}

fn doctor() -> Result<()> {
    let config = match git::discover(Path::new(".")) {
        Ok(ctx) => CageConfig::load(&ctx.repo_root)?,
        Err(_) => CageConfig::default(),
    };
    println!("  {:<20} {OS}/{ARCH}", "OS/Arch");
    print_probe(probe_binary("git", "git"));
    println!("  {:<20} {}", "Host Sandbox Tier", detect_host_tier());
    println!("Agent CLIs");
    for probe in probe_adapters(&config) {
        print_probe(probe);
    }
    println!("Desktop Editors");
    for probe in probe_editors() {
        print_probe(probe);
    }
    Ok(())
}

fn prepare_task(
    ctx: &RepoContext,
    config: CageConfig,
    agent: &str,
    command: adapter::CommandSpec,
    name: Option<&str>,
    disabled: bool,
    verify: VerifyOptions,
) -> Result<(TaskSpec, SandboxPolicy, TaskLease, HydrationReport)> {
    // Check absolute programs before creating anything. Relative paths can
    // depend on files that only exist in the hydrated task checkout.
    let absolute = Path::new(&command.program).is_absolute();
    if absolute {
        check_executable(&command, &ctx.repo_root)?;
    }
    let id = match name {
        Some(raw) => worktree::sanitize_id(raw),
        None => {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .context("Generating task timestamp")?
                .as_millis();
            format!("run-{stamp}")
        }
    };
    let (task, hydration, lease) = spawn(ctx, &config, &id, None, Some(agent))?;
    let result = (|| {
        if !absolute {
            check_executable(&command, &task.path)?;
        }
        let policy = sandbox_policy(ctx, &task, &config, &command, disabled)?;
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

fn run_headless(
    ctx: &RepoContext,
    spec: TaskSpec,
    driver: &dyn SandboxDriver,
    policy: &SandboxPolicy,
    scrollback: usize,
    lease: TaskLease,
) -> Result<()> {
    let extra_env = spec.verify_env();
    let cfg = PtySpawnConfig {
        command: spec.command,
        cwd: spec.worktree_path.clone(),
        env: spec.extra_env,
        rows: spec.rows,
        cols: spec.cols,
        scrollback,
    };
    // Keep the lease through verification, but release it before startup rollback.
    let startup = (|| {
        let shutdown = SignalShutdown::new()?;
        let (worker, guard) = spawn_sandboxed_worker(
            cfg,
            driver,
            policy,
            Some(Box::new(io::stdout())),
            || {},
            |_| {},
        )?;
        Ok((shutdown, worker, guard, lease))
    })();
    let (shutdown, mut worker, mut guard, _lease) =
        startup.map_err(|error| rollback_startup(ctx, &spec.id, error))?;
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

fn spawn(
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{git::tests::TempRepo, sandbox::DisabledSandboxDriver};

    #[test]
    fn readme_examples_load_as_config() -> Result<()> {
        let repo = TempRepo::new()?;
        for doc in [
            include_str!("../README.md"),
            include_str!("../README_ZH.md"),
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
            crate::config::DEFAULT_SCROLLBACK,
            lease,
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
        let probe = r#""$CAGE_LEASE_TEST_BIN" --exact cli::tests::headless_lease_covers_both_child_processes"#;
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
            crate::config::DEFAULT_SCROLLBACK,
            lease,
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
                "cli::tests::headless_streams_raw_output_beyond_viewport",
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
                    "cli::tests::headless_interrupts_pty_and_verification",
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
        let run = |agent: &str, check: &str| run_local(&repo, agent, check);
        run("exit 0", r#"test "$CAGE_TASK_ID" = local && test -d .git"#)?;
        let err = run("exit 0", "echo bad-verify >&2; exit 5").unwrap_err();
        assert_eq!(err.to_string(), "Verify failed with exit code 5");
        let err = run("exit 2", "echo unexpected > marker").unwrap_err();
        assert_eq!(err.to_string(), "Task local exited with code 2");
        assert!(!repo.0.join("marker").exists());
        Ok(())
    }
}
