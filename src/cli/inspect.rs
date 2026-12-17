use crate::{
    adapter::probe::{open_in_editor, probe_adapters, probe_binary, probe_editors, ProbeResult},
    config::CageConfig,
    git::{self, worktree, RepoContext},
    sandbox::detect_host_tier,
};
use anyhow::Result;
use std::{
    env::consts::{ARCH, OS},
    path::Path,
};

pub(super) fn clean(id: Option<&str>, force: bool) -> Result<()> {
    let ctx = git::discover(Path::new("."))?;
    if let Some(id) = id {
        worktree::remove_worktree(&ctx, id, force)?;
        println!("Cleaned {id}");
    } else {
        let ids = worktree::clean_all(&ctx, force)?;
        println!("Cleaned {} tasks {}", ids.len(), ids.join(", "));
    }
    Ok(())
}

pub(super) fn open_task(ctx: &RepoContext, id: &str, preferred: Option<&str>) -> Result<String> {
    let id = worktree::sanitize_id(id);
    let path = worktree::task_path(ctx, &id)?;
    let editor = open_in_editor(&path, preferred)?;
    Ok(format!("Opened {id} in {editor} ({})", path.display()))
}

pub(super) fn accept_task(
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

fn print_probe(probe: ProbeResult) {
    let path = probe
        .installed_path
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "not found".into());
    println!("  {:<20} {path}", probe.id);
}

pub(super) fn doctor() -> Result<()> {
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
