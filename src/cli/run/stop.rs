use crate::git::{worktree, RepoContext};
use anyhow::{bail, Context, Result};
use std::{fs, time::Duration};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::cli) enum StopOutcome {
    Stopped,
    NotRunning,
}

pub(in crate::cli) fn stop_task(ctx: &RepoContext, id: &str) -> Result<StopOutcome> {
    worktree::validate_id(id)?;
    let metadata_exists = worktree::load_metadata(ctx, id)?.is_some();
    let worktree_exists = ctx.worktrees_dir.join(id).is_dir();
    let lock_path = worktree::lock_path(ctx, id)?;
    let lock_exists = fs::symlink_metadata(&lock_path).is_ok();
    if !metadata_exists && !worktree_exists && !lock_exists {
        bail!("Unknown task '{id}'");
    }
    let transition = worktree::lock_lifecycle(ctx)?;
    if !worktree::is_task_active(ctx, id)? {
        worktree::remove_stop_sentinel(ctx, id)?;
        return Ok(StopOutcome::NotRunning);
    }
    worktree::create_stop_sentinel(ctx, id)?;
    drop(transition);
    wait_inactive(ctx, &[id.to_owned()], Duration::from_secs(10))?;
    Ok(StopOutcome::Stopped)
}

pub(in crate::cli) fn stop_all(ctx: &RepoContext) -> Result<Vec<String>> {
    let mut candidates = worktree::existing_task_ids(ctx)?;
    let locks = worktree::locks_dir(ctx)?;
    if locks.try_exists().context("Checking task lock directory")? {
        for entry in fs::read_dir(locks).context("Listing task locks")? {
            let name = entry.context("Reading task lock")?.file_name();
            let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".lock")) else {
                continue;
            };
            if worktree::validate_id(id).is_ok() {
                candidates.insert(id.to_owned());
            }
        }
    }
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let transition = worktree::lock_lifecycle(ctx)?;
    let mut active = Vec::new();
    for id in candidates {
        if worktree::is_task_active(ctx, &id)? {
            active.push(id);
        }
    }
    if active.is_empty() {
        return Ok(active);
    }
    for id in &active {
        let _ = worktree::stop_path(ctx, id)?;
    }
    for id in &active {
        worktree::create_stop_sentinel(ctx, id)?;
    }
    drop(transition);
    wait_inactive(ctx, &active, Duration::from_secs(10))?;
    Ok(active)
}

fn wait_inactive(ctx: &RepoContext, ids: &[String], timeout: Duration) -> Result<()> {
    let start = std::time::Instant::now();
    loop {
        let mut active = None;
        for id in ids {
            if worktree::is_task_active(ctx, id)? {
                active = Some(id);
                break;
            }
        }
        if let Some(id) = active {
            if start.elapsed() >= timeout {
                bail!("Timed out waiting for task '{id}' to stop");
            }
            std::thread::sleep(Duration::from_millis(30));
            continue;
        }
        return Ok(());
    }
}

pub(super) fn stop_and_wait(ctx: &RepoContext, ids: &[String], timeout: Duration) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let transition = worktree::lock_lifecycle(ctx)?;
    let mut requested = Vec::new();
    let mut errors = Vec::new();
    for id in ids {
        let request = worktree::is_task_active(ctx, id).and_then(|active| {
            if active {
                worktree::create_stop_sentinel(ctx, id)?;
                requested.push(id.clone());
            }
            Ok(())
        });
        if let Err(error) = request {
            errors.push(format!("{id}: {error:#}"));
        }
    }
    drop(transition);
    if let Err(error) = wait_inactive(ctx, &requested, timeout) {
        errors.push(format!("{error:#}"));
    }
    if !errors.is_empty() {
        bail!("Stopping tasks failed: {}", errors.join(", "));
    }
    Ok(())
}
