mod inspect;
mod run;

use crate::{
    config::CageConfig,
    git::{self, worktree},
    runner::TaskManager,
    sandbox::{self, create_driver},
};
use anyhow::Result;
use clap::{Parser, Subcommand};
use inspect::{accept_task, clean, doctor, open_task};
use run::{dashboard, race, resume, run, spawn, RunOptions};
use std::{path::Path, sync::mpsc};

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
        /// Start the task branch at this Git revision (default: HEAD).
        #[arg(long, value_name = "REF")]
        base: Option<String>,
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
    /// Continue an agent session in an existing task worktree.
    Resume {
        /// Task ID from cage list.
        id: String,
        /// Use a built-in or configured agent adapter.
        #[arg(short, long)]
        agent: Option<String>,
        /// Pass a prompt to the agent.
        #[arg(short, long)]
        prompt: Option<String>,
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
    /// List task status, verification results and change counts.
    List {
        /// Print the task list as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show changes since the task's starting commit.
    Diff {
        id: String,
        /// Omit the patch and show only statistics and untracked paths.
        #[arg(long)]
        stat: bool,
    },
    /// Write saved task terminal output to stdout.
    Logs {
        id: String,
        /// Show only the last N lines.
        #[arg(long, value_name = "LINES")]
        tail: Option<usize>,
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
        Commands::Clean { id, force } => clean(id.as_deref(), force)?,
        Commands::Doctor => doctor()?,
        Commands::Run {
            agent,
            prompt,
            name,
            base,
            verify,
            verify_timeout,
            no_tui,
            no_sandbox,
            unsafe_auto_approve,
            passthrough,
        } => run(RunOptions {
            agent,
            prompt,
            name,
            base,
            verify,
            verify_timeout,
            no_tui,
            no_sandbox,
            unsafe_auto_approve,
            passthrough,
        })?,
        Commands::Resume {
            id,
            agent,
            prompt,
            verify,
            verify_timeout,
            no_tui,
            no_sandbox,
            unsafe_auto_approve,
            passthrough,
        } => resume(
            &id,
            RunOptions {
                name: None,
                base: None,
                agent,
                prompt,
                verify,
                verify_timeout,
                no_tui,
                no_sandbox,
                unsafe_auto_approve,
                passthrough,
            },
        )?,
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
        Commands::List { json } => inspect::list(json)?,
        Commands::Diff { id, stat } => inspect::diff(&id, stat)?,
        Commands::Logs { id, tail } => inspect::logs(&id, tail)?,
        Commands::Ui => {
            let ctx = git::discover(Path::new("."))?;
            let (tx, rx) = mpsc::channel();
            let config = CageConfig::load(&ctx.repo_root)?;
            let mut manager = TaskManager::new(tx.clone())
                .with_scrollback(config.scrollback)
                .with_repo_context(ctx.clone());
            for record in worktree::list_metadata(&ctx)? {
                manager.register_record(record);
            }
            let driver = create_driver(config.sandbox.disable);
            let auto_approve = sandbox::should_auto_approve(driver.tier(), false);
            dashboard(&ctx, &mut manager, rx, tx, driver.as_ref(), auto_approve)?;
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
