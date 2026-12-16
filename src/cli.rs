use anyhow::Result;
use clap::Parser;

#[derive(Debug, Parser)]
#[command(
    name = "cage",
    version,
    about = "Zero-config Git worktree sandbox and TUI orchestrator for concurrent coding agents"
)]
pub struct Cli {}

pub fn run_cli() -> Result<()> {
    let _cli = Cli::parse();
    Ok(())
}
