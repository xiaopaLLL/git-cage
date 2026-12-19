mod common;
#[path = "common/polling.rs"]
mod polling;

use anyhow::{Context, Result};
use common::{TempRepo, CAGE};
use git_cage::{
    event::VerifyOutcome,
    git::{
        self,
        worktree::{self, WorktreeRecord},
        RepoContext,
    },
};
use std::{
    fs,
    process::{Command, Stdio},
    time::Duration,
};

fn fixture(config: &str) -> Result<(TempRepo, RepoContext)> {
    let repo = TempRepo::new("cage-verify")?;
    repo.commit_config(config)?;
    let ctx = git::discover(&repo.0)?;
    Ok((repo, ctx))
}

fn task(ctx: &RepoContext, id: &str) -> Result<WorktreeRecord> {
    worktree::load_metadata(ctx, id)?.context("Missing task metadata")
}

#[test]
fn verify_saves_overrides_and_rechecks_current_worktree_without_running_agent() -> Result<()> {
    let (repo, ctx) = fixture("")?;
    repo.cage(&["spawn", "task"])?;
    let missing = repo.output(&["verify", "task"])?;
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("--cmd"));
    assert!(!repo
        .output(&["verify", "task", "--cmd", " "])?
        .status
        .success());
    let cmd = if cfg!(windows) {
        "echo %CAGE_TASK_ID%-%CAGE_PORT%"
    } else {
        "echo $CAGE_TASK_ID-$CAGE_PORT"
    };
    let result = repo.cage(&["verify", "task", "--cmd", cmd, "--verify-timeout", "17"])?;
    let first = task(&ctx, "task")?;
    assert!(result.contains(&format!("task PASS task-{}", first.port)));
    assert_eq!(first.verify_cmd.as_deref(), Some(cmd));
    assert_eq!(first.verify_timeout_secs, Some(17));
    assert!(first.verify_fingerprint.is_some());
    assert!(!first.has_run && first.last_exit_code.is_none());
    fs::write(first.path.join("additional"), "new content")?;
    assert!(repo.cage(&["list", "--json"])?.contains("STALE"));
    assert_eq!(repo.cage(&["verify", "Task"])?, result);
    let updated = task(&ctx, "task")?;
    assert_ne!(first.verify_fingerprint, updated.verify_fingerprint);
    assert!(repo.cage(&["list", "--json"])?.contains("PASS"));
    assert!(!ctx.cage_dir.join("tmp").join("task").exists());
    assert!(!worktree::is_task_active(&ctx, "task")?);
    Ok(())
}

#[test]
fn verify_all_runs_every_configured_check_and_reports_partial_failure() -> Result<()> {
    let (repo, ctx) =
        fixture("[verify]\ncommand='git grep MARKER -- .cage.toml'\ntimeout_secs=20\n")?;
    assert!(!repo.output(&["verify", "--all"])?.status.success());
    for id in ["alpha", "beta"] {
        repo.cage(&["spawn", id])?;
    }
    fs::write(task(&ctx, "alpha")?.path.join(".cage.toml"), "# no match")?;
    let output = repo.output(&["verify", "--all"])?;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("alpha FAIL"));
    assert!(String::from_utf8_lossy(&output.stdout).contains("beta PASS"));
    let alpha = task(&ctx, "alpha")?;
    assert!(matches!(
        alpha.last_verify,
        Some(VerifyOutcome::Failed { .. })
    ));
    assert_eq!(alpha.verify_timeout_secs, Some(20));
    assert!(matches!(
        task(&ctx, "beta")?.last_verify,
        Some(VerifyOutcome::Passed { .. })
    ));
    assert_eq!(
        repo.cage(&["verify", "--all", "--cmd", "git status --short"])?
            .matches("PASS")
            .count(),
        2
    );
    Ok(())
}

#[test]
fn manual_pass_does_not_erase_agent_failure_or_change_execution_times() -> Result<()> {
    let (repo, ctx) = fixture("")?;
    let output = repo.output(&[
        "run",
        "--name",
        "failed",
        "--wait",
        "--verify",
        "git status --short",
        "--",
        "git",
        "rev-parse",
        "--verify",
        "absent-ref",
    ])?;
    assert!(!output.status.success());
    worktree::record_task_error(&ctx, "failed", "agent error")?;
    let before = task(&ctx, "failed")?;
    assert!(before.last_exit_code.is_some_and(|code| code != 0));
    assert!(repo.cage(&["verify", "failed"])?.contains("PASS"));
    let after = task(&ctx, "failed")?;
    assert_eq!(before.last_exit_code, after.last_exit_code);
    assert_eq!(before.last_error, after.last_error);
    assert_eq!(before.started_at_ms, after.started_at_ms);
    assert_eq!(before.finished_at_ms, after.finished_at_ms);
    assert!(!repo.output(&["accept", "failed"])?.status.success());
    Ok(())
}

#[test]
fn verify_rejects_active_and_substituted_worktrees() -> Result<()> {
    let (repo, ctx) = fixture("verify = 'echo OK'\n")?;
    repo.cage(&["spawn", "task"])?;
    let lease = worktree::acquire_task_lease(&ctx, "task")?;
    let busy = repo.output(&["verify", "task"])?;
    assert!(!busy.status.success());
    assert!(String::from_utf8_lossy(&busy.stderr).contains("currently active"));
    drop(lease);
    let mut record = task(&ctx, "task")?;
    record.path = ctx.repo_root.clone();
    worktree::save_metadata(&ctx, &record)?;
    assert!(!repo.output(&["verify", "task"])?.status.success());
    assert!(task(&ctx, "task")?.last_verify.is_none());
    Ok(())
}

#[test]
fn stop_cancels_standalone_verification_without_marking_the_agent_killed() -> Result<()> {
    let (repo, ctx) = fixture("")?;
    repo.cage(&["spawn", "task"])?;
    let slow = if cfg!(windows) {
        "powershell -NoProfile -Command Start-Sleep -Seconds 8"
    } else {
        "sleep 8"
    };
    let child = Command::new(CAGE)
        .current_dir(&repo.0)
        .args(["verify", "task", "--cmd", slow])
        .stderr(Stdio::piped())
        .spawn()?;
    polling::wait_until(Duration::from_secs(6), || {
        Ok(task(&ctx, "task")?.last_verify == Some(VerifyOutcome::Running))
    })?;
    repo.cage(&["stop", "task"])?;
    let output = child.wait_with_output()?;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Verification stopped"));
    let record = task(&ctx, "task")?;
    assert!(!record.killed);
    assert!(matches!(
        record.last_verify,
        Some(VerifyOutcome::Failed { .. })
    ));
    assert!(!worktree::stop_sentinel_exists(&ctx, "task"));
    assert!(!worktree::is_task_active(&ctx, "task")?);
    assert!(!ctx.cage_dir.join("tmp").join("task").exists());
    Ok(())
}

#[cfg(unix)]
#[test]
fn standalone_verify_honors_sandbox_and_explicit_override() -> Result<()> {
    use git_cage::sandbox::{create_driver, SandboxTier};
    let (repo, _) = fixture("")?;
    repo.cage(&["spawn", "task"])?;
    let probe = repo.0.join("probe");
    let check = |extra: &[&str]| {
        Command::new(CAGE)
            .current_dir(&repo.0)
            .env("CAGE_TEST_WRITE", &probe)
            .args(["verify", "task", "--cmd", r#"touch "$CAGE_TEST_WRITE""#])
            .args(extra)
            .output()
    };
    let outcome = check(&[])?;
    let fenced = create_driver(false).tier() == SandboxTier::OsFilesystem;
    assert_eq!(outcome.status.success(), !fenced, "{outcome:?}");
    assert_eq!(probe.exists(), !fenced);
    assert!(check(&["--unsafe-verify"])?.status.success());
    assert!(probe.exists());
    Ok(())
}
