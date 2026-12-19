mod compare;
mod inspect;
mod output;
mod run;
mod show;
mod verify;
mod wait;

use crate::{
    config::CageConfig,
    git::{self, worktree},
};
use anyhow::Result;
use clap::{Parser, Subcommand};
use inspect::{accept_task, clean, doctor, open_task};
use run::{dashboard, run, spawn, stop_all, stop_task, RunOptions, StopOutcome, UiLaunchOptions};
use std::path::{Path, PathBuf};

#[derive(Debug, Parser)]
#[command(
    name = "cage",
    version,
    about = "Manage isolated Git worktrees for concurrent coding agents"
)]
pub(crate) struct Cli {
    #[command(subcommand)]
    pub(crate) command: Commands,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Commands {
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
    /// Start a background task or resume one with -r <ID>.
    ///
    /// Background workers run detached and stream output to the task log.
    Run {
        /// Built-in or configured agent adapter(s), comma-separated.
        #[arg(short, long, value_delimiter = ',')]
        agent: Vec<String>,
        /// Non-empty prompt for the agent (pass '-' to read from stdin).
        #[arg(short, long)]
        prompt: Option<String>,
        /// Read a non-empty UTF-8 prompt from a file (pass '-' to read from stdin).
        #[arg(long, value_name = "PATH", conflicts_with = "prompt")]
        prompt_file: Option<PathBuf>,
        /// Resume an existing task ID instead of creating a new worktree.
        #[arg(short, long, value_name = "ID", conflicts_with_all = ["name", "base"])]
        resume: Option<String>,
        /// Set the task ID, or ID prefix for multi-agent runs (default: run-<timestamp>).
        #[arg(long)]
        name: Option<String>,
        /// Start the task branch at this Git revision (default: HEAD).
        #[arg(long, value_name = "REF")]
        base: Option<String>,
        /// Run this shell command after success, overriding the configured check.
        #[arg(long)]
        verify: Option<String>,
        /// Override the verification timeout (default 300 seconds).
        #[arg(long, value_name = "SECONDS")]
        verify_timeout: Option<u64>,
        /// Wait for completion, streaming output for a single task or a summary table.
        #[arg(long, conflicts_with = "ui")]
        wait: bool,
        /// Require every target task to succeed when used with --wait.
        #[arg(long, requires = "wait")]
        require_all: bool,
        /// Strip ANSI/ConPTY control sequences from streamed --wait output.
        #[arg(long, requires = "wait", conflicts_with = "raw")]
        plain: bool,
        /// Stream raw terminal output bytes during --wait (default).
        #[arg(long, requires = "wait", conflicts_with = "plain")]
        raw: bool,
        /// Open the unified dashboard focused on the first launched task.
        #[arg(long, conflicts_with = "wait")]
        ui: bool,
        /// Print launched task metadata as JSON, or final results with --wait.
        #[arg(long, conflicts_with_all = ["ui", "plain", "raw"])]
        json: bool,
        /// Disable sandboxing. Agents require explicit unsafe auto-approval.
        #[arg(long)]
        no_sandbox: bool,
        /// Disable OS filesystem write sandboxing for --verify commands.
        #[arg(long)]
        unsafe_verify: bool,
        /// Enable agent auto-approval flags even without OS filesystem sandboxing.
        #[arg(long)]
        unsafe_auto_approve: bool,
        /// Command to run after --, or extra arguments for the selected agent.
        #[arg(last = true)]
        passthrough: Vec<String>,
    },
    /// Check a task again without running an agent. Defaults to the saved or configured check.
    Verify {
        /// Task ID from cage list.
        #[arg(conflicts_with = "all", required_unless_present = "all")]
        id: Option<String>,
        /// Check every task in sequence. Any unsuccessful check fails the command.
        #[arg(long)]
        all: bool,
        /// Override and save the verification shell command.
        #[arg(long)]
        cmd: Option<String>,
        /// Override and save the verification timeout.
        #[arg(long, value_name = "SECONDS")]
        verify_timeout: Option<u64>,
        /// Disable OS filesystem write sandboxing for this verification only.
        #[arg(long)]
        unsafe_verify: bool,
    },
    /// Wait for existing background tasks to finish without stopping them on Ctrl+C.
    Wait {
        /// Task IDs to wait for.
        #[arg(conflicts_with = "all", required_unless_present = "all")]
        ids: Vec<String>,
        /// Snapshot and wait for every task present when the command starts.
        #[arg(long)]
        all: bool,
        /// Stop waiting after this many seconds and exit non-zero.
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
        /// Print final task results as JSON on stdout.
        #[arg(long)]
        json: bool,
        /// Require every target task to succeed (default: at least one succeeds).
        #[arg(long)]
        require_all: bool,
    },
    /// Stop an active background task.
    Stop {
        /// Task ID to stop.
        #[arg(conflicts_with = "all", required_unless_present = "all")]
        id: Option<String>,
        /// Stop every active task in this repository.
        #[arg(long)]
        all: bool,
    },
    /// Show the unified live dashboard for all tasks.
    Ui {
        /// Disable sandboxing when resuming tasks from the dashboard.
        #[arg(long)]
        no_sandbox: bool,
        /// Disable OS filesystem write sandboxing for --verify commands.
        #[arg(long)]
        unsafe_verify: bool,
        /// Enable agent auto-approval flags even without OS filesystem sandboxing.
        #[arg(long)]
        unsafe_auto_approve: bool,
    },
    /// List task status, verification results and change counts.
    List {
        /// Print the task list as JSON.
        #[arg(long)]
        json: bool,
        /// Skip change counts and verification refresh. PASS? indicates an unchecked result.
        #[arg(long)]
        fast: bool,
    },
    /// Compare two tasks' status, verification results and final code changes.
    Compare {
        /// First task ID from cage list.
        id_a: String,
        /// Second task ID from cage list.
        id_b: String,
        /// Print comparison report as JSON.
        #[arg(long)]
        json: bool,
        /// Omit the unified diff and show only summary and file sets.
        #[arg(long)]
        stat: bool,
    },
    /// Show detailed metadata and status for a single task.
    Show {
        /// Task ID from cage list.
        id: String,
        /// Print task details as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show changes since the task's starting commit.
    Diff {
        /// Task ID from cage list.
        id: String,
        /// Omit the patch and show only statistics and untracked paths.
        #[arg(long)]
        stat: bool,
        /// Include untracked files in statistics and preview up to 64 KiB per text file.
        #[arg(long)]
        include_untracked: bool,
    },
    /// Write saved task terminal output to stdout.
    Logs {
        /// Task ID from cage list.
        id: String,
        /// Show only the last N lines.
        #[arg(long, value_name = "LINES")]
        tail: Option<usize>,
        /// Follow a running task's log until it finishes.
        #[arg(short, long)]
        follow: bool,
        /// Strip ANSI/ConPTY control sequences and emit clean UTF-8 text.
        #[arg(long, conflicts_with = "raw")]
        plain: bool,
        /// Emit raw terminal output bytes without filtering (default).
        #[arg(long, conflicts_with = "plain")]
        raw: bool,
    },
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
        /// Accept a failed or stopped task. Stale checks still require cage verify.
        #[arg(long)]
        allow_failed: bool,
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
        /// Preview what would be removed without making any changes.
        #[arg(long)]
        dry_run: bool,
        /// Print the dry-run preview as JSON (requires --dry-run).
        #[arg(long, requires = "dry_run")]
        json: bool,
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
        Commands::Clean {
            id,
            force,
            dry_run,
            json,
        } => clean(id.as_deref(), force, dry_run, json)?,
        Commands::Doctor => doctor()?,
        Commands::Run {
            agent,
            prompt,
            prompt_file,
            resume,
            name,
            base,
            verify,
            verify_timeout,
            wait,
            require_all,
            plain,
            raw,
            ui,
            json,
            no_sandbox,
            unsafe_verify,
            unsafe_auto_approve,
            passthrough,
        } => run(RunOptions {
            agent,
            prompt,
            prompt_file,
            resume,
            name,
            base,
            verify,
            verify_timeout,
            wait,
            require_all,
            plain,
            raw,
            ui,
            json,
            no_sandbox,
            unsafe_verify,
            unsafe_auto_approve,
            passthrough,
        })?,
        Commands::Verify {
            id,
            all,
            cmd,
            verify_timeout,
            unsafe_verify,
        } => verify::verify(id, all, cmd, verify_timeout, unsafe_verify)?,
        Commands::Wait {
            ids,
            all,
            timeout,
            json,
            require_all,
        } => wait::wait(ids, all, timeout, json, require_all)?,
        Commands::Stop { id, all } => {
            let ctx = git::discover(Path::new("."))?;
            if all {
                let stopped = stop_all(&ctx)?;
                if stopped.is_empty() {
                    println!("No active tasks.");
                } else {
                    println!("Stopped {} tasks: {}", stopped.len(), stopped.join(", "));
                }
            } else if let Some(id) = id {
                match stop_task(&ctx, &id)? {
                    StopOutcome::Stopped => println!("Stopped {id}"),
                    StopOutcome::NotRunning => println!("Task '{id}' is not running."),
                }
            }
        }
        Commands::List { json, fast } => inspect::list(json, fast)?,
        Commands::Compare {
            id_a,
            id_b,
            json,
            stat,
        } => compare::compare(&id_a, &id_b, json, stat)?,
        Commands::Show { id, json } => show::show(&id, json)?,
        Commands::Diff {
            id,
            stat,
            include_untracked,
        } => inspect::diff(&id, stat, include_untracked)?,
        Commands::Logs {
            id,
            tail,
            follow,
            plain,
            raw,
        } => inspect::logs(&id, tail, follow, plain && !raw)?,
        Commands::Ui {
            no_sandbox,
            unsafe_verify,
            unsafe_auto_approve,
        } => {
            let ctx = git::discover(Path::new("."))?;
            let config = CageConfig::load(&ctx.repo_root)?;
            dashboard(
                &ctx,
                config,
                None,
                UiLaunchOptions {
                    no_sandbox,
                    unsafe_verify,
                    unsafe_auto_approve,
                },
            )?;
        }
        Commands::Open { id, with } => {
            let ctx = git::discover(Path::new("."))?;
            println!("{}", open_task(&ctx, &id, with.as_deref())?);
        }
        Commands::Accept {
            id,
            allow_failed,
            squash,
            keep,
            prune_others,
        } => {
            let ctx = git::discover(Path::new("."))?;
            println!(
                "{}",
                accept_task(&ctx, &id, squash, keep, prune_others, allow_failed)?
            );
        }
    }
    Ok(())
}
