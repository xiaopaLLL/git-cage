use crate::{
    adapter::{
        self,
        probe::{probe_adapters, probe_binary, probe_editors, ProbeResult},
    },
    config::CageConfig,
    event::VerifyOutcome,
    git::{
        self,
        worktree::{self, WorktreeMetadata},
        RepoContext,
    },
    observer::{conflict::ConflictRadar, verifier::run_verify},
    runner::{pty_worker::PtySpawnConfig, spawn_sandboxed_worker, TaskManager, TaskSpec},
    sandbox::{
        create_driver, detect_host_tier,
        hydrate::{hydrate_worktree, HydrationReport},
        SandboxDriver, SandboxPolicy,
    },
    ui,
};
use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use std::{
    env::consts::{ARCH, OS},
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
        #[arg(long)]
        write_config: bool,
    },
    /// Create and hydrate a task worktree.
    Spawn {
        name: String,
        #[arg(long)]
        base: Option<String>,
    },
    /// Run an agent or a command after --.
    ///
    /// Uses the host sandbox tier reported by doctor. Pass --no-sandbox
    /// to disable sandboxing and omit agent auto-approval flags.
    Run {
        #[arg(short, long)]
        agent: Option<String>,
        #[arg(short, long)]
        prompt: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        verify: Option<String>,
        #[arg(long)]
        no_tui: bool,
        #[arg(long)]
        no_sandbox: bool,
        #[arg(last = true)]
        passthrough: Vec<String>,
    },
    /// Compare agents on the same prompt.
    Race {
        #[arg(long, value_delimiter = ',')]
        agents: Vec<String>,
        #[arg(short, long)]
        prompt: String,
        #[arg(long)]
        verify: Option<String>,
        #[arg(long)]
        no_tui: bool,
        #[arg(long)]
        no_sandbox: bool,
    },
    /// Show the task dashboard.
    Ui,
    /// Open a task worktree.
    Open {
        id: String,
        #[arg(long)]
        with: Option<String>,
    },
    /// Merge a task branch.
    Accept {
        id: String,
        #[arg(long)]
        squash: bool,
        #[arg(long)]
        keep: bool,
    },
    /// Remove worktrees and branches for one task or all cage tasks.
    Clean {
        #[arg(long)]
        id: Option<String>,
        /// Discard uncommitted changes and untracked files.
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
            let (task, report) = spawn(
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
            no_tui,
            no_sandbox,
            passthrough,
        } => {
            let (spec, policy) = prepare_task(
                agent.as_deref(),
                prompt.as_deref(),
                name.as_deref(),
                no_sandbox,
                &passthrough,
                verify,
            )?;
            let driver = create_driver(policy.disabled);
            if no_tui {
                run_headless(spec, driver.as_ref(), &policy)?;
            } else {
                let (tx, rx) = mpsc::channel();
                let mut manager = TaskManager::new(tx.clone());
                manager.spawn_sandboxed_task(spec, driver.as_ref(), &policy)?;
                let _radar = ConflictRadar::start(
                    manager.worktree_targets(),
                    Duration::from_secs(2),
                    tx.clone(),
                )?;
                ui::run_dashboard(&mut manager, rx, tx, driver.tier())?;
            }
        }
        Commands::Race { .. } => bail!("race not yet implemented"),
        Commands::Ui => {
            let ctx = git::discover(Path::new("."))?;
            let (tx, rx) = mpsc::channel();
            let mut manager = TaskManager::new(tx.clone());
            for task in worktree::list_metadata(&ctx)? {
                manager.register_existing_worktree(task);
            }
            let _radar = ConflictRadar::start(
                manager.worktree_targets(),
                Duration::from_secs(2),
                tx.clone(),
            )?;
            ui::run_dashboard(&mut manager, rx, tx, detect_host_tier())?;
        }
        Commands::Open { .. } => bail!("open not yet implemented"),
        Commands::Accept { .. } => bail!("accept not yet implemented"),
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
    agent: Option<&str>,
    prompt: Option<&str>,
    name: Option<&str>,
    no_sandbox: bool,
    passthrough: &[String],
    verify: Option<String>,
) -> Result<(TaskSpec, SandboxPolicy)> {
    let ctx = git::discover(Path::new("."))?;
    let config = CageConfig::load(&ctx.repo_root)?;
    let adapter = adapter::resolve_adapter(agent, passthrough, &config)?;
    let disabled = no_sandbox || config.sandbox.disable;
    let command = adapter.build_command(prompt, !disabled, passthrough)?;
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
    let (task, _) = spawn(&ctx, &config, &id, None, Some(adapter.id()))?;
    let policy = sandbox_policy(&ctx, &task, &config, &command, disabled)?;
    let spec = TaskSpec {
        id,
        agent_label: adapter.id().to_owned(),
        branch: task.branch,
        worktree_path: task.path,
        port: task.port,
        command,
        extra_env: vec![
            ("CAGE_PORT".into(), task.port.to_string()),
            ("CAGE_TASK_ID".into(), task.id),
        ],
        verify_cmd: verify.or_else(|| config.verify.clone()),
        rows: 24,
        cols: 80,
    };
    Ok((spec, policy))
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
    let extra_rw_paths = config
        .sandbox
        .extra_rw_paths
        .iter()
        .chain(&command.rw_config_dirs)
        .map(|path| ctx.repo_root.join(path))
        .collect();
    Ok(SandboxPolicy {
        worktree_path: task.path.clone(),
        repo_root: ctx.repo_root.clone(),
        git_common_dir: ctx.git_common_dir.clone(),
        worktree_id: worktree_id.to_owned(),
        extra_rw_paths,
        disabled,
    })
}

fn run_headless(spec: TaskSpec, driver: &dyn SandboxDriver, policy: &SandboxPolicy) -> Result<()> {
    let extra_env = spec.verify_env();
    let cfg = PtySpawnConfig {
        command: spec.command,
        cwd: spec.worktree_path.clone(),
        env: spec.extra_env,
        rows: spec.rows,
        cols: spec.cols,
    };
    let (mut worker, guard) = spawn_sandboxed_worker(cfg, driver, policy, || {}, |_| {})?;
    let code = worker.wait()?;
    drop(guard);
    let output = worker
        .parser()
        .lock()
        .map_err(|_| anyhow::anyhow!("PTY parser lock poisoned"))?
        .screen()
        .contents();
    if !output.is_empty() {
        println!("{output}");
    }
    if code != 0 {
        bail!("Task {} exited with code {code}", spec.id);
    }
    if let Some(cmd) = spec.verify_cmd {
        match run_verify(&spec.worktree_path, &cmd, &extra_env) {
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
) -> Result<(WorktreeMetadata, HydrationReport)> {
    let existing = worktree::list_metadata(ctx)?;
    let slot = u16::try_from(existing.len()).context("Too many cage tasks")?;
    let path = worktree::create_worktree(ctx, id, base)?;
    let result = hydrate_worktree(&ctx.repo_root, &path, config, slot).and_then(|report| {
        let task = WorktreeMetadata {
            id: id.to_owned(),
            branch: worktree::branch_name(id),
            path,
            port: report.port,
            agent: agent.map(str::to_owned),
        };
        worktree::save_metadata(ctx, &task)?;
        Ok((task, report))
    });
    if let Err(error) = result {
        if let Err(cleanup) = worktree::remove_worktree(ctx, id, true) {
            return Err(error.context(format!("Spawn failed and cleanup failed ({cleanup:#})")));
        }
        return Err(error);
    }
    result
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{git::tests::TempRepo, sandbox::DisabledSandboxDriver};

    #[test]
    fn headless_verifies_only_successful_tasks() -> Result<()> {
        let repo = TempRepo::new()?;
        let policy = SandboxPolicy {
            worktree_path: repo.0.clone(),
            repo_root: repo.0.clone(),
            git_common_dir: repo.0.join(".git"),
            worktree_id: "local".into(),
            extra_rw_paths: vec![],
            disabled: true,
        };
        let run = |agent: &str, check: &str| {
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
                rows: 24,
                cols: 80,
            };
            run_headless(spec, &DisabledSandboxDriver, &policy)
        };
        run("exit 0", r#"test "$CAGE_TASK_ID" = local && test -d .git"#)?;
        let err = run("exit 0", "echo bad-verify >&2; exit 5").unwrap_err();
        assert_eq!(err.to_string(), "Verify failed with exit code 5");
        let err = run("exit 2", "echo unexpected > marker").unwrap_err();
        assert_eq!(err.to_string(), "Task local exited with code 2");
        assert!(!repo.0.join("marker").exists());
        Ok(())
    }
}
