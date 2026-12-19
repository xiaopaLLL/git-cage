mod common;

use anyhow::{Context, Result};
use common::TempRepo;
use git_cage::{
    event::VerifyOutcome,
    git::{discover, run_git, worktree, RepoContext},
};
use std::fs;

fn fixture() -> Result<(TempRepo, RepoContext)> {
    let repo = TempRepo::new("cage-accept-result")?;
    repo.commit_config("")?;
    let ctx = discover(&repo.0)?;
    Ok((repo, ctx))
}

#[test]
fn automatic_pass_expires_before_snapshot_and_recheck_allows_accept() -> Result<()> {
    let (repo, ctx) = fixture()?;
    repo.cage(&[
        "run",
        "--name",
        "winner",
        "--wait",
        "--verify",
        "git status --short",
        "--",
        "git",
        "--version",
    ])?;
    let tree = ctx.worktrees_dir.join("winner");
    let head = run_git(&tree, &["rev-parse", "HEAD"])?;
    assert!(repo.cage(&["list"])?.contains("PASS"));
    fs::write(tree.join("new file"), "tested")?;
    repo.cage(&["verify", "winner"])?;
    fs::write(tree.join("new file"), "edited")?;
    assert!(repo.cage(&["list", "--json"])?.contains("STALE"));
    for args in [
        &["accept", "winner"][..],
        &["accept", "winner", "--allow-failed", "--squash"],
    ] {
        let output = repo.output(args)?;
        assert!(!output.status.success());
        let error = String::from_utf8(output.stderr)?;
        assert!(
            error.contains("STALE") && error.contains("cage verify winner"),
            "{error}"
        );
        assert_eq!(run_git(&tree, &["rev-parse", "HEAD"])?, head);
        assert_eq!(run_git(&tree, &["diff", "--cached", "--name-only"])?, "");
        assert!(!repo.0.join("new file").exists());
    }
    repo.cage(&["verify", "winner"])?;
    repo.cage(&["accept", "winner", "--squash"])?;
    assert_eq!(fs::read(repo.0.join("new file"))?, b"edited");
    Ok(())
}

#[test]
fn failed_check_requires_explicit_override_and_never_bypasses_lease() -> Result<()> {
    let (repo, ctx) = fixture()?;
    let out = repo.output(&[
        "run",
        "--name",
        "bad",
        "--wait",
        "--verify",
        "git rev-parse --verify missing-ref",
        "--",
        "git",
        "--version",
    ])?;
    assert!(!out.status.success());
    let tree = ctx.worktrees_dir.join("bad");
    fs::write(tree.join("new"), "work")?;
    let out = repo.output(&["accept", "bad"])?;
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--allow-failed"));
    assert!(tree.is_dir() && !repo.0.join("new").exists());
    let lease = worktree::acquire_task_lease(&ctx, "bad")?;
    let args = ["accept", "bad", "--allow-failed"];
    assert!(!repo.output(&args)?.status.success());
    drop(lease);
    repo.cage(&args)?;
    assert_eq!(fs::read(repo.0.join("new"))?, b"work");
    Ok(())
}

#[test]
fn reject_stopped_failed_incomplete_and_legacy_pass_results() -> Result<()> {
    let (repo, ctx) = fixture()?;
    repo.cage(&["spawn", "alpha"])?;
    let mut record = worktree::load_metadata(&ctx, "alpha")?.context("Missing alpha")?;
    fs::write(record.path.join("file"), "keep")?;
    record.has_run = true;
    for (killed, code, error, expected) in [
        (true, None, None, "stopped"),
        (false, Some(7), None, "code 7"),
        (false, None, None, "exit code"),
        (false, Some(0), Some("boom"), "worker error"),
    ] {
        record.killed = killed;
        record.last_exit_code = code;
        record.last_error = error.map(String::from);
        worktree::save_metadata(&ctx, &record)?;
        let err = worktree::accept_worktree(&ctx, "alpha", false, false, false)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(expected) && err.contains("--allow-failed"),
            "{err}"
        );
    }
    record.last_error = None;
    record.verify_cmd = Some("git status --short".into());
    for outcome in [
        None,
        Some(VerifyOutcome::Running),
        Some(VerifyOutcome::Pending),
        Some(VerifyOutcome::Passed {
            summary: "old".into(),
        }),
    ] {
        record.last_verify = outcome;
        worktree::save_metadata(&ctx, &record)?;
        let out = repo.output(&["accept", "alpha", "--allow-failed"])?;
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("cage verify alpha"));
    }
    assert!(!repo.0.join("file").exists());
    assert_eq!(fs::read(record.path.join("file"))?, b"keep");
    Ok(())
}

#[test]
fn verification_command_cannot_bless_its_own_edits() -> Result<()> {
    let (repo, _) = fixture()?;
    let out = repo.output(&[
        "run",
        "--name",
        "mutate",
        "--wait",
        "--verify",
        "echo changed > output",
        "--",
        "git",
        "--version",
    ])?;
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("STALE"),
        "{out:?}"
    );
    assert!(repo.cage(&["list"])?.contains("STALE"));
    assert!(!repo.output(&["accept", "mutate"])?.status.success());
    Ok(())
}
