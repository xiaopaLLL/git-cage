use crate::{
    config::CageConfig,
    git::{
        self,
        worktree::{self, WorktreeMetadata},
        RepoContext,
    },
    sandbox::hydrate::hydrate_worktree,
};
use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use std::path::Path;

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
            spawn(&ctx, &worktree::sanitize_id(&name), base.as_deref())?;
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
        Commands::Doctor => bail!("doctor not yet implemented"),
        Commands::Run { .. } => bail!("run not yet implemented"),
        Commands::Race { .. } => bail!("race not yet implemented"),
        Commands::Ui => bail!("ui not yet implemented"),
        Commands::Open { .. } => bail!("open not yet implemented"),
        Commands::Accept { .. } => bail!("accept not yet implemented"),
    }
    Ok(())
}

fn spawn(ctx: &RepoContext, id: &str, base: Option<&str>) -> Result<()> {
    let config = CageConfig::load(&ctx.repo_root)?;
    let existing = worktree::list_metadata(ctx)?;
    let slot = u16::try_from(existing.len()).context("Too many cage tasks")?;
    let path = worktree::create_worktree(ctx, id, base)?;
    let branch = worktree::branch_name(id);
    let result = hydrate_worktree(&ctx.repo_root, &path, &config, slot).and_then(|report| {
        worktree::save_metadata(
            ctx,
            &WorktreeMetadata {
                id: id.to_owned(),
                branch: branch.clone(),
                path: path.clone(),
                port: report.port,
                agent: None,
            },
        )?;
        Ok(report)
    });
    let report = match result {
        Ok(report) => report,
        Err(error) => {
            if let Err(cleanup) = worktree::remove_worktree(ctx, id, true) {
                return Err(error.context(format!("Spawn failed and cleanup failed ({cleanup:#})")));
            }
            return Err(error);
        }
    };
    println!(
        "Spawned {id} path={} branch={branch} port={} copied={} symlinked={}",
        path.display(),
        report.port,
        report.copied.len(),
        report.symlinked.len()
    );
    Ok(())
}
