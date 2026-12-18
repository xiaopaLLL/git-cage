use super::{stop_and_wait, LaunchedTask};
use crate::{
    event::VerifyOutcome,
    git::{worktree, RepoContext},
    runner::{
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
) -> Result<()> {
    match tracker.poll(path)? {
        LogUpdate::Appended(bytes) | LogUpdate::Reset(bytes) => {
            if bytes.is_empty() {
                return Ok(());
            }
            output.write_all(&bytes).context("Streaming task output")?;
            output.flush().context("Flushing task output")?;
            *last_byte = bytes.last().copied();
        }
        LogUpdate::Unchanged | LogUpdate::Missing => {}
    }
    Ok(())
}

pub(super) fn wait_for_tasks(ctx: &RepoContext, launched: &mut [LaunchedTask]) -> Result<()> {
    let shutdown = SignalShutdown::new()?;
    let ids: Vec<String> = launched.iter().map(|task| task.id.clone()).collect();

    let mut stdout = io::stdout();
    let mut last_byte = None;
    let mut stream = match launched {
        [task] => match task.log_tracker.take() {
            Some(tracker) => Some((worktree::log_path(ctx, &task.id)?, tracker)),
            None => None,
        },
        _ => None,
    };
    loop {
        if shutdown.interrupted() {
            stop_and_wait(ctx, &ids, Duration::from_secs(3));
            bail!("Interrupted by signal");
        }
        let mut active = false;
        for id in &ids {
            if worktree::is_task_active(ctx, id)? {
                active = true;
                break;
            }
        }

        if let Some((path, tracker)) = &mut stream {
            drain_tracker(tracker, path, &mut stdout, &mut last_byte)?;
        }
        if !active {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    if shutdown.interrupted() {
        stop_and_wait(ctx, &ids, Duration::from_secs(3));
        bail!("Interrupted by signal");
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
    report_summary(ctx, launched)
}

fn report_single(ctx: &RepoContext, id: &str) -> Result<()> {
    let record = worktree::load_metadata(ctx, id)?
        .with_context(|| format!("Missing metadata for task '{id}'"))?;
    if record.killed {
        bail!("Task {id} was stopped (killed)");
    }
    match record.last_exit_code {
        Some(0) => {}
        Some(code) => bail!("Task {id} exited with code {code}"),
        None => bail!("Task {id} did not report an exit code"),
    }
    if record.verify_cmd.is_some() {
        match record.last_verify {
            Some(VerifyOutcome::Passed { summary }) => println!("{summary}"),
            Some(VerifyOutcome::Failed { exit_code, output }) => {
                eprintln!("{output}");
                bail!("Verify failed with exit code {exit_code}");
            }
            _ => bail!("Verification did not finish"),
        }
    }

    Ok(())
}

fn report_summary(ctx: &RepoContext, launched: &[LaunchedTask]) -> Result<()> {
    println!(
        "{:<24} {:<16} {:<30} {:<12} VERIFY",
        "ID", "AGENT", "BRANCH", "STATUS"
    );
    let mut succeeded = false;
    for task in launched {
        let record = worktree::load_metadata(ctx, &task.id)?
            .with_context(|| format!("Missing metadata for task '{}'", task.id))?;
        let status = if record.killed {
            "Killed".to_owned()
        } else if let Some(code) = record.last_exit_code {
            format!("Exited({code})")
        } else {
            "Idle".to_owned()
        };
        let verdict = match &record.last_verify {
            Some(VerifyOutcome::Passed { .. }) => "PASS",
            Some(VerifyOutcome::Failed { .. }) => "FAIL",
            _ => "-",
        };
        println!(
            "{:<24} {:<16} {:<30} {:<12} {verdict}",
            task.id, task.agent, task.branch, status
        );
        let passed = !record.killed
            && record.last_exit_code == Some(0)
            && (record.verify_cmd.is_none()
                || matches!(record.last_verify, Some(VerifyOutcome::Passed { .. })));
        succeeded |= passed;
    }
    if !succeeded {
        bail!("All task contenders failed");
    }
    Ok(())
}
