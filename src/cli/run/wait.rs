use super::{stop_if_interrupted, LaunchedTask};
use crate::{
    cli::output,
    event::VerifyOutcome,
    git::{
        worktree::{self, WorktreeRecord},
        RepoContext,
    },
    runner::{
        plain::PlainTextFilter,
        tailer::{LogTracker, LogUpdate},
        SignalShutdown,
    },
};
use anyhow::{bail, Context, Result};
use std::{
    io::{self, Write},
    path::Path,
    time::Duration,
};

fn drain_tracker(
    tracker: &mut LogTracker,
    path: &Path,
    output: &mut impl Write,
    last_byte: &mut Option<u8>,
    filter: Option<&mut PlainTextFilter>,
) -> Result<()> {
    let bytes = match tracker.poll(path)? {
        LogUpdate::Appended(bytes) => {
            if let Some(filter) = filter {
                filter.feed(&bytes)
            } else {
                bytes
            }
        }
        LogUpdate::Reset(bytes) => {
            if let Some(filter) = filter {
                filter.reset();
                filter.feed(&bytes)
            } else {
                bytes
            }
        }
        LogUpdate::Unchanged | LogUpdate::Missing => return Ok(()),
    };
    if bytes.is_empty() {
        return Ok(());
    }
    output.write_all(&bytes).context("Streaming task output")?;
    output.flush().context("Flushing task output")?;
    *last_byte = bytes.last().copied();
    Ok(())
}

fn worktree_change_count(record: &WorktreeRecord) -> Option<usize> {
    if !record.path.try_exists().ok()? {
        return None;
    }
    let (_, paths) = worktree::inspect_worktree(record).ok()?;
    Some(
        paths
            .iter()
            .filter(|path| {
                !worktree::is_hydrated_path(
                    path.as_path(),
                    record
                        .hydrated_copies
                        .iter()
                        .chain(&record.hydrated_symlinks),
                )
            })
            .count(),
    )
}

pub(super) fn wait_for_tasks(
    ctx: &RepoContext,
    launched: &mut [LaunchedTask],
    shutdown: Option<&SignalShutdown>,
    plain: bool,
    json: bool,
    require_all: bool,
) -> Result<()> {
    let ids: Vec<String> = launched.iter().map(|task| task.id.clone()).collect();

    let mut stdout = io::stdout();
    let mut last_byte = None;
    let mut filter = (plain && !json).then(PlainTextFilter::new);
    let mut stream = if json {
        None
    } else {
        match launched {
            [task] => match task.log_tracker.take() {
                Some(tracker) => Some((worktree::log_path(ctx, &task.id)?, tracker)),
                None => None,
            },
            _ => None,
        }
    };
    loop {
        stop_if_interrupted(ctx, &ids, shutdown)?;
        let mut active = false;
        for id in &ids {
            if worktree::is_task_active(ctx, id)? {
                active = true;
                break;
            }
        }

        if let Some((path, tracker)) = &mut stream {
            drain_tracker(tracker, path, &mut stdout, &mut last_byte, filter.as_mut())?;
        }
        if !active {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    stop_if_interrupted(ctx, &ids, shutdown)?;

    if json {
        return report_json(ctx, &ids, require_all);
    }

    if let Some(filter) = &mut filter {
        let rest = filter.finish();
        if !rest.is_empty() {
            stdout.write_all(&rest).context("Flushing task output")?;
            stdout.flush().context("Flushing task output")?;
            last_byte = rest.last().copied();
        }
    }

    if let [task] = launched {
        if last_byte.is_some_and(|byte| byte != b'\n') {
            stdout
                .write_all(b"\n")
                .context("Finishing task output line")?;
            stdout.flush().context("Flushing task output")?;
        }

        return report_single(ctx, &task.id);
    }
    report_summary(ctx, launched, require_all)
}

fn report_json(ctx: &RepoContext, ids: &[String], require_all: bool) -> Result<()> {
    let now_ms = worktree::now_unix_ms();
    let mut results = Vec::with_capacity(ids.len());
    for id in ids {
        let mut record = worktree::load_metadata(ctx, id)?
            .with_context(|| format!("Missing metadata for task '{id}'"))?;
        record.refresh_verification();
        let active = worktree::is_task_active(ctx, id)?;
        let changes = worktree_change_count(&record);
        results.push(output::build_task_result(&record, active, changes, now_ms));
    }
    let summary = output::build_wait_summary(results, require_all, false);
    println!(
        "{}",
        serde_json::to_string_pretty(&summary).context("Encoding wait summary")?
    );
    if !summary.success {
        if require_all {
            bail!("One or more tasks failed");
        }
        bail!("All task contenders failed");
    }
    Ok(())
}

fn report_single(ctx: &RepoContext, id: &str) -> Result<()> {
    let mut record = worktree::load_metadata(ctx, id)?
        .with_context(|| format!("Missing metadata for task '{id}'"))?;
    record.refresh_verification();
    let evaluation = output::evaluate_task_outcome(&record, false);
    if !evaluation.success {
        return report_task_failure(id, &record);
    }
    if let (true, Some(VerifyOutcome::Passed { summary })) =
        (record.verify_cmd.is_some(), &record.last_verify)
    {
        println!("{summary}");
    }
    Ok(())
}

fn report_task_failure(id: &str, record: &WorktreeRecord) -> Result<()> {
    if record.killed {
        bail!("Task {id} was stopped (killed)");
    }
    if let Some(err) = &record.last_error {
        bail!("Task {id} failed: {err}");
    }
    match record.last_exit_code {
        Some(0) => {}
        Some(code) => bail!("Task {id} exited with code {code}"),
        None if !record.has_run => bail!("Task {id} has not run"),
        None => bail!("Task {id} did not report an exit code"),
    }
    match &record.last_verify {
        Some(VerifyOutcome::Failed { exit_code, output }) => {
            eprintln!("{output}");
            bail!("Verify failed with exit code {exit_code}");
        }
        Some(VerifyOutcome::Stale) => {
            bail!("Verification is STALE. Check worktree changes and run cage verify {id}")
        }
        Some(VerifyOutcome::Running) => bail!("Verification was interrupted"),
        Some(VerifyOutcome::Pending) | None => bail!("Verification did not finish"),
        Some(VerifyOutcome::Passed { .. }) => bail!("Task {id} failed"),
    }
}

fn report_summary(ctx: &RepoContext, launched: &[LaunchedTask], require_all: bool) -> Result<()> {
    println!(
        "{:<24} {:<16} {:<30} {:<12} VERIFY",
        "ID", "AGENT", "BRANCH", "STATE"
    );
    let mut succeeded = 0usize;
    for task in launched {
        let mut record = worktree::load_metadata(ctx, &task.id)?
            .with_context(|| format!("Missing metadata for task '{}'", task.id))?;
        record.refresh_verification();
        let evaluation = output::evaluate_task_outcome(&record, false);
        let status = output::format_task_state(&record, false);
        let verdict = output::format_verify_state(record.last_verify.as_ref(), false);
        println!(
            "{:<24} {:<16} {:<30} {:<12} {verdict}",
            task.id, task.agent, task.branch, status
        );
        match (&record.last_error, &evaluation.reason) {
            (Some(err), _) if !record.killed => println!("  error: {err}"),
            (_, Some(reason)) => println!("  failure: {reason}"),
            _ => {}
        }
        if evaluation.success {
            succeeded += 1;
        }
    }
    let success = if require_all {
        !launched.is_empty() && succeeded == launched.len()
    } else {
        succeeded > 0
    };
    if !success {
        if require_all {
            bail!("One or more tasks failed");
        }
        bail!("All task contenders failed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{
        discover,
        tests::TempRepo,
        worktree::{self, WorktreeMetadata},
    };

    fn seed_task(ctx: &RepoContext, id: &str) -> Result<LaunchedTask> {
        worktree::save_metadata(
            ctx,
            &WorktreeRecord {
                task: WorktreeMetadata {
                    id: id.into(),
                    branch: worktree::branch_name(id),
                    path: ctx.worktrees_dir.join(id),
                    port: 4000,
                    agent: Some("generic".into()),
                    base_commit: None,
                    hydrated_copies: Vec::new(),
                },
                hydrated_symlinks: Vec::new(),
                last_exit_code: None,
                race: false,
                verify_fingerprint: None,
                last_verify: None,
                killed: false,
                has_run: true,
                verify_cmd: None,
                verify_timeout_secs: None,
                last_error: None,
                started_at_ms: None,
                finished_at_ms: None,
                sandbox_tier: None,
            },
        )?;
        Ok(LaunchedTask {
            id: id.into(),
            agent: "generic".into(),
            branch: worktree::branch_name(id),
            path: ctx.worktrees_dir.join(id),
            port: 4000,
            log_path: None,
            log_tracker: None,
        })
    }

    #[test]
    fn report_single_and_summary_surface_last_error() -> Result<()> {
        let repo = TempRepo::new()?;
        let ctx = discover(&repo.0)?;
        let task = seed_task(&ctx, "errtask")?;
        worktree::record_task_error(&ctx, "errtask", "Worker panicked: boom")?;
        let single = report_single(&ctx, "errtask").unwrap_err().to_string();
        assert!(
            single.contains("Task errtask failed: Worker panicked: boom"),
            "{single}"
        );
        let summary = report_summary(&ctx, &[task, seed_task(&ctx, "other")?], false)
            .unwrap_err()
            .to_string();
        assert!(summary.contains("All task contenders failed"), "{summary}");
        // Even if the child exited 0, a recorded last_error must fail report_single.
        worktree::record_task_running_exit(&ctx, "errtask", 0, false)?;
        let single_with_exit = report_single(&ctx, "errtask").unwrap_err().to_string();
        assert!(
            single_with_exit.contains("Task errtask failed: Worker panicked: boom"),
            "{single_with_exit}"
        );
        Ok(())
    }

    #[test]
    fn report_summary_honors_require_all() -> Result<()> {
        let repo = TempRepo::new()?;
        let ctx = discover(&repo.0)?;
        let tasks = vec![seed_task(&ctx, "winner")?, seed_task(&ctx, "loser")?];
        worktree::record_task_running_exit(&ctx, "winner", 0, false)?;
        worktree::record_task_running_exit(&ctx, "loser", 7, false)?;

        report_summary(&ctx, &tasks[..1], true)?;
        report_summary(&ctx, &tasks, false)?;
        let error = report_summary(&ctx, &tasks, true).unwrap_err().to_string();
        assert!(error.contains("One or more tasks failed"), "{error}");
        Ok(())
    }
}
