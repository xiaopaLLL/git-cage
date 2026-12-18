use anyhow::{ensure, Result};
use git_cage::git::{diff::status_porcelain, discover, run_git, worktree};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

struct TempRepo(PathBuf);

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl TempRepo {
    fn new() -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "cage race {} {}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path)?;
        let repo = Self(path);
        let root = &repo.0;
        run_git(root, &["init", "-q", "-b", "main"])?;
        run_git(root, &["config", "core.autocrlf", "false"])?;
        run_git(root, &["config", "user.name", "Cage Test"])?;
        run_git(root, &["config", "user.email", "test@example.invalid"])?;
        run_git(root, &["config", "commit.gpgsign", "false"])?;
        fs::write(root.join("README.md"), "initial\n")?;
        fs::write(
            root.join(".cage.toml"),
            r#"
[adapters.mock-win]
program = "sh"
args = ["-c", 'echo "winner-impl" > solution.txt && echo "prompt:$1"', "_"]

[adapters.mock-lose]
program = "sh"
args = ["-c", 'echo "broken-impl" > solution.txt && echo "prompt:$1"', "_"]

[adapters.mock-error]
program = "sh"
args = ["-c", "exit 7", "_"]
"#,
        )?;
        run_git(root, &["add", "README.md", ".cage.toml"])?;
        run_git(root, &["commit", "-m", "initial"])?;
        Ok(repo)
    }

    fn output(&self, args: &[&str]) -> Result<Output> {
        Ok(Command::new(env!("CARGO_BIN_EXE_cage"))
            .current_dir(&self.0)
            .args(args)
            .output()?)
    }

    fn cage(&self, args: &[&str]) -> Result<String> {
        let output = self.output(args)?;
        ensure!(
            output.status.success(),
            "cage {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8(output.stdout)?)
    }

    fn alpha(&self) -> Result<PathBuf> {
        let ctx = discover(&self.0)?;
        let tree = worktree::create_worktree(&ctx, "alpha", None)?;
        worktree::save_metadata(
            &ctx,
            &worktree::WorktreeMetadata {
                id: "alpha".into(),
                branch: worktree::branch_name("alpha"),
                path: tree.clone(),
                port: 4000,
                agent: None,
                base_commit: Some(run_git(&tree, &["rev-parse", "HEAD"])?),
                hydrated_copies: Vec::new(),
            },
        )?;
        Ok(tree)
    }

    fn assert_clean(&self) -> Result<()> {
        let ctx = discover(&self.0)?;
        assert_eq!(run_git(&self.0, &["branch", "--show-current"])?, "main");
        assert!(run_git(&self.0, &["status", "--porcelain"])?.is_empty());
        assert!(run_git(&self.0, &["branch", "--list", "cage/*"])?.is_empty());
        assert_eq!(worktree::list_worktrees(&ctx)?.len(), 1);
        assert!(worktree::list_metadata(&ctx)?.is_empty());
        Ok(())
    }
}

#[test]
fn race_checks_every_executable_before_creating_worktrees() -> Result<()> {
    let repo = TempRepo::new()?;
    fs::write(
        repo.0.join(".cage.toml"),
        r#"
[adapters.local]
program = "git"
args = ["--version"]
[adapters.missing]
program = "nonexistent-race-agent-xyz"
"#,
    )?;
    run_git(&repo.0, &["commit", "-am", "configure race"])?;
    let mut args = vec![
        "run",
        "--agent",
        "local,missing",
        "--prompt",
        "hi",
        "--wait",
        "--name",
        "missing-check",
        "--unsafe-auto-approve",
    ];
    for disabled in [false, true] {
        if disabled {
            args.push("--no-sandbox");
        }
        let output = repo.output(&args)?;
        assert!(!output.status.success());
        let error = String::from_utf8(output.stderr)?;
        assert!(
            error.contains("Cannot find executable nonexistent-race-agent-xyz"),
            "{error}"
        );
        assert!(!repo.0.join(".cage").exists());
        repo.assert_clean()?;
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn race_verify_accept_and_clean_full_flow() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let table = repo.cage(&[
        "run",
        "--agent",
        "mock-win,mock-lose",
        "--prompt",
        "build feature",
        "--verify",
        "grep -q winner-impl solution.txt",
        "--wait",
        "--name",
        "race",
        "--no-sandbox",
        "--unsafe-auto-approve",
    ])?;
    for (id, agent, verdict) in [
        ("race-mock-win", "mock-win", "PASS"),
        ("race-mock-lose", "mock-lose", "FAIL"),
    ] {
        let row = table
            .lines()
            .find(|line| line.starts_with(id))
            .unwrap_or_default();
        let fields: Vec<_> = row.split_whitespace().collect();
        assert_eq!(fields.get(1), Some(&agent), "{table}");
        assert_eq!(
            fields.get(2).copied(),
            Some(format!("cage/{id}/work").as_str())
        );
        assert_eq!(fields.get(3), Some(&"Exited(0)"), "{table}");
        assert_eq!(fields.last(), Some(&verdict), "{table}");
        let record = worktree::load_metadata(&ctx, id)?.unwrap();
        assert_eq!(record.last_exit_code, Some(0));
        assert!(record.last_verify.is_some());
        assert_eq!(
            matches!(
                record.last_verify,
                Some(git_cage::event::VerifyOutcome::Passed { .. })
            ),
            verdict == "PASS"
        );
        assert!(repo.cage(&["logs", id])?.contains("prompt:build feature"));
    }
    let summary = repo.cage(&["accept", "race-mock-win"])?;
    assert!(
        summary.contains("cage/race-mock-win/work -> main"),
        "{summary}"
    );
    assert_eq!(
        fs::read_to_string(repo.0.join("solution.txt"))?,
        "winner-impl\n"
    );
    assert_eq!(
        run_git(&repo.0, &["log", "-1", "--format=%s"])?,
        "cage: snapshot changes from race-mock-win"
    );
    assert!(worktree::read_log(&ctx, "race-mock-win")?.is_none());
    assert!(worktree::read_log(&ctx, "race-mock-lose")?.is_some());
    let remaining = worktree::list_metadata(&ctx)?;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, "race-mock-lose");
    assert_eq!(
        fs::read_to_string(remaining[0].path.join("solution.txt"))?,
        "broken-impl\n"
    );
    repo.cage(&["clean", "--force"])?;
    assert!(worktree::read_log(&ctx, "race-mock-lose")?.is_none());
    repo.assert_clean()
}

#[test]
fn accept_squash_and_dirty_main_guard() -> Result<()> {
    let repo = TempRepo::new()?;
    let tree = worktree::create_worktree(&discover(&repo.0)?, "alpha", None)?;
    fs::write(tree.join("README.md"), "first\n")?;
    run_git(&tree, &["commit", "-am", "first change"])?;
    fs::write(tree.join("solution.txt"), "second\n")?;
    let dirty = repo.0.join("untracked");
    fs::write(&dirty, "main edit")?;
    let refused = repo.output(&["accept", "alpha"])?;
    assert!(!refused.status.success());
    assert!(String::from_utf8(refused.stderr)?.contains("Main repository has uncommitted changes"));
    assert_eq!(
        run_git(&tree, &["status", "--porcelain"])?,
        "?? solution.txt"
    );
    fs::remove_file(dirty)?;
    repo.cage(&["accept", "Alpha", "--squash"])?;
    assert_eq!(run_git(&repo.0, &["rev-list", "--count", "HEAD"])?, "2");
    assert_eq!(
        run_git(&repo.0, &["log", "-1", "--format=%s"])?,
        "cage: accept alpha (squash)"
    );
    assert_eq!(fs::read_to_string(repo.0.join("README.md"))?, "first\n");
    assert_eq!(fs::read_to_string(repo.0.join("solution.txt"))?, "second\n");
    repo.assert_clean()
}

#[test]
fn empty_squash_preserves_tasks_and_keep_skips_cleanup() -> Result<()> {
    let repo = TempRepo::new()?;
    let tree = worktree::create_worktree(&discover(&repo.0)?, "alpha", None)?;
    let head = run_git(&repo.0, &["rev-parse", "HEAD"])?;
    let empty = repo.output(&["accept", "alpha", "--squash"])?;
    assert!(!empty.status.success());
    assert!(String::from_utf8(empty.stderr)?.contains("No changes"));
    assert_rollback(&repo, &head)?;
    fs::write(tree.join("solution.txt"), "kept")?;
    repo.cage(&["accept", "alpha", "--keep"])?;
    assert_eq!(fs::read_to_string(repo.0.join("solution.txt"))?, "kept");
    assert_eq!(
        run_git(&tree, &["branch", "--show-current"])?,
        "cage/alpha/work"
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn race_rolls_back_only_new_tasks_and_reports_total_failure() -> Result<()> {
    let repo = TempRepo::new()?;
    repo.cage(&["spawn", "existing"])?;
    let ctx = discover(&repo.0)?;
    let race = |agents| {
        repo.output(&[
            "run",
            "--agent",
            agents,
            "-p",
            "test",
            "--verify",
            "exit 1",
            "--wait",
            "--name",
            "race",
            "--no-sandbox",
            "--unsafe-auto-approve",
        ])
    };
    let invalid = race("mock-win,unknown")?;
    assert!(!invalid.status.success());
    assert!(String::from_utf8(invalid.stderr)?.contains("Unknown or missing adapter"));
    assert_eq!(worktree::list_worktrees(&ctx)?.len(), 2);
    assert_eq!(worktree::list_metadata(&ctx)?.len(), 1);
    assert_eq!(
        run_git(
            &repo.0,
            &["branch", "--list", "--format=%(refname:short)", "cage/*"]
        )?,
        "cage/existing/work"
    );
    let failed = race("mock-win,mock-error")?;
    assert!(!failed.status.success());
    assert!(String::from_utf8(failed.stderr)?.contains("All task contenders failed"));
    let table = String::from_utf8(failed.stdout)?;
    assert!(table
        .lines()
        .any(|row| row.starts_with("race-mock-win") && row.ends_with("FAIL")));
    assert!(table
        .lines()
        .any(|row| row.starts_with("race-mock-error") && row.ends_with('-')));
    Ok(())
}

#[cfg(unix)]
#[test]
fn open_command_launches_configured_editor_nonblocking() -> Result<()> {
    use std::{
        os::unix::fs::PermissionsExt,
        thread,
        time::{Duration, Instant},
    };
    let repo = TempRepo::new()?;
    repo.cage(&["spawn", "editor-test"])?;
    let path = discover(&repo.0)?.worktrees_dir.join("editor-test");
    let editor = repo.0.join("fake-editor.sh");
    let marker = repo.0.join("marker");
    fs::write(&editor, "#!/bin/sh\nprintf '%s' \"$1\" > marker\n")?;
    fs::set_permissions(&editor, fs::Permissions::from_mode(0o755))?;
    let output = repo.cage(&["open", "editor-test", "--with", editor.to_str().unwrap()])?;
    assert!(output.contains("Opened editor-test in") && output.contains("fake-editor.sh"));
    let deadline = Instant::now() + Duration::from_secs(5);
    while fs::read_to_string(&marker).unwrap_or_default() != path.to_string_lossy() {
        ensure!(
            Instant::now() < deadline,
            "Editor did not receive {}",
            path.display()
        );
        thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

#[test]
fn missing_agents_and_tasks_are_reported_without_side_effects() -> Result<()> {
    let repo = TempRepo::new()?;
    for (args, message) in [
        (
            vec!["run", "-p", "test", "--wait"],
            "Unknown or missing adapter",
        ),
        (vec!["open", "missing"], "does not exist"),
        (
            vec!["accept", "missing"],
            "Cannot find task branch cage/missing/work",
        ),
    ] {
        let output = repo.output(&args)?;
        assert!(!output.status.success());
        assert!(String::from_utf8(output.stderr)?.contains(message));
    }
    repo.assert_clean()
}

#[cfg(unix)]
#[test]
fn race_uses_config_verification_and_per_task_environment() -> Result<()> {
    let repo = TempRepo::new()?;
    fs::write(
        repo.0.join(".cage.toml"),
        r#"
verify = 'test "$CAGE_RACE_AGENT" = local && test -n "$CAGE_PORT" && grep -qx "build feature" "$CAGE_TASK_ID"'
[adapters.local]
program = "sh"
args = ["-c", 'printf "%s" "{prompt}" > "$CAGE_TASK_ID"']
"#,
    )?;
    let table = repo.cage(&[
        "run",
        "--agent",
        "local,local",
        "-p",
        "build feature",
        "--wait",
        "--name",
        "env",
        "--no-sandbox",
        "--unsafe-auto-approve",
    ])?;
    for id in ["env-local-1", "env-local-2"] {
        assert!(
            table
                .lines()
                .any(|line| line.starts_with(id) && line.ends_with("PASS")),
            "{table}"
        );
    }
    Ok(())
}

#[test]
fn accept_only_prunes_other_tasks_when_requested() -> Result<()> {
    for prune in [false, true] {
        let repo = TempRepo::new()?;
        let ctx = discover(&repo.0)?;
        let winner = worktree::create_worktree(&ctx, "winner", None)?;
        let other = worktree::create_worktree(&ctx, "other", None)?;
        fs::write(winner.join("solution"), "result")?;
        fs::write(other.join("draft"), "keep")?;
        let conflict = repo.output(&["accept", "winner", "--keep", "--prune-others"])?;
        assert!(!conflict.status.success());
        assert!(winner.exists() && other.exists());
        if prune {
            repo.cage(&["accept", "winner", "--prune-others"])?;
            assert!(!other.exists());
            repo.assert_clean()?;
        } else {
            repo.cage(&["accept", "winner"])?;
            assert_eq!(
                run_git(&other, &["branch", "--show-current"])?,
                "cage/other/work"
            );
            assert_eq!(fs::read(other.join("draft"))?, b"keep");
        }
        assert!(!winner.exists());
        assert!(run_git(&repo.0, &["branch", "--list", "cage/winner/work"])?.is_empty());
        assert_eq!(fs::read(repo.0.join("solution"))?, b"result");
    }
    Ok(())
}

#[test]
fn detached_head_refuses_accept_before_snapshot_or_cleanup() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let tree = worktree::create_worktree(&ctx, "alpha", None)?;
    worktree::create_worktree(&ctx, "other", None)?;
    fs::write(tree.join("draft"), "unsaved")?;
    run_git(&repo.0, &["checkout", "--detach"])?;
    let refs = run_git(&repo.0, &["show-ref"])?;
    let refused = repo.output(&["accept", "alpha"])?;
    assert!(!refused.status.success());
    assert!(String::from_utf8(refused.stderr)?.contains("detached HEAD"));
    assert_eq!(run_git(&repo.0, &["show-ref"])?, refs);
    assert_eq!(worktree::list_worktrees(&ctx)?.len(), 3);
    assert_eq!(run_git(&tree, &["status", "--porcelain"])?, "?? draft");
    Ok(())
}

fn assert_rollback(repo: &TempRepo, head: &str) -> Result<()> {
    let ctx = discover(&repo.0)?;
    assert_eq!(run_git(&repo.0, &["rev-parse", "HEAD"])?, head);
    assert!(status_porcelain(&repo.0)?.is_empty());
    assert!(run_git(&repo.0, &["ls-files", "-u"])?.is_empty());
    for name in ["MERGE_HEAD", "SQUASH_MSG"] {
        assert!(!ctx.git_common_dir.join(name).exists(), "{name}");
    }
    assert_eq!(
        run_git(
            &ctx.worktrees_dir.join("alpha"),
            &["branch", "--show-current"]
        )?,
        "cage/alpha/work"
    );
    Ok(())
}

fn conflicting_accept(squash: bool) -> Result<()> {
    let repo = TempRepo::new()?;
    let tree = worktree::create_worktree(&discover(&repo.0)?, "alpha", None)?;
    fs::write(tree.join("README.md"), "task edit")?;
    fs::write(tree.join("new file"), "task addition")?;
    fs::write(repo.0.join("README.md"), "main edit")?;
    run_git(&repo.0, &["commit", "-am", "diverge"])?;
    let head = run_git(&repo.0, &["rev-parse", "HEAD"])?;
    let mut args = vec!["accept", "alpha"];
    if squash {
        args.push("--squash");
    }
    let failed = repo.output(&args)?;
    assert!(!failed.status.success());
    assert_rollback(&repo, &head)?;
    assert_eq!(fs::read(repo.0.join("README.md"))?, b"main edit");
    assert_eq!(fs::read(tree.join("README.md"))?, b"task edit");
    let stderr = String::from_utf8(failed.stderr)?;
    assert!(stderr.contains("aborted"), "{stderr}");
    assert!(stderr.contains("CONFLICT"), "{stderr}");
    assert!(stderr.contains("README.md"), "{stderr}");
    Ok(())
}

#[test]
fn merge_conflict_restores_checkout() -> Result<()> {
    conflicting_accept(false)
}

#[test]
fn squash_conflict_restores_checkout() -> Result<()> {
    conflicting_accept(true)
}

#[test]
fn squash_commit_failure_restores_checkout() -> Result<()> {
    let repo = TempRepo::new()?;
    let tree = worktree::create_worktree(&discover(&repo.0)?, "alpha", None)?;
    fs::write(tree.join("README.md"), "task edit")?;
    run_git(&tree, &["commit", "-am", "ready"])?;
    run_git(&repo.0, &["config", "user.name", ""])?;
    let head = run_git(&repo.0, &["rev-parse", "HEAD"])?;
    let failed = repo.output(&["accept", "alpha", "--squash"])?;
    assert!(!failed.status.success());
    assert_rollback(&repo, &head)
}

#[test]
fn active_lease_blocks_cli_accept_before_snapshot() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let tree = repo.alpha()?;
    fs::write(tree.join("README.md"), "pending")?;
    let refs = run_git(&repo.0, &["show-ref"])?;
    let locks = ctx.cage_dir.join("locks");
    let lease = worktree::acquire_task_lease(&ctx, "alpha")?;
    let error = worktree::accept_worktree(&ctx, "alpha", false, false, false).unwrap_err();
    assert!(error.to_string().contains("currently active"));
    let refused = repo.output(&["accept", "alpha"])?;
    assert!(!refused.status.success());
    assert!(String::from_utf8(refused.stderr)?.contains("Task 'alpha' is currently active"));
    assert_eq!(run_git(&repo.0, &["show-ref"])?, refs);
    assert_eq!(fs::read(tree.join("README.md"))?, b"pending");
    assert!(worktree::load_metadata(&ctx, "alpha")?.is_some());
    drop(lease);
    repo.cage(&["accept", "alpha"])?;
    assert_eq!(fs::read(repo.0.join("README.md"))?, b"pending");
    assert!(!locks.join("alpha.lock").exists());
    repo.assert_clean()
}

#[test]
fn snapshot_rejects_staged_and_renamed_sensitive_files_before_adding_other_changes() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let tree = repo.alpha()?;
    fs::write(tree.join(".env"), "fixture")?;
    run_git(&tree, &["add", ".env"])?;
    run_git(&tree, &["mv", "README.md", "secret.pem"])?;
    fs::write(tree.join("draft"), "pending")?;
    let refs = run_git(&repo.0, &["show-ref"])?;
    let before = status_porcelain(&tree)?;
    let error = worktree::accept_worktree(&ctx, "alpha", false, true, false)
        .unwrap_err()
        .to_string();
    for fragment in [
        "Refusing to auto-commit sensitive files",
        ".env",
        "secret.pem",
    ] {
        assert!(error.contains(fragment), "{error}");
    }
    assert_eq!(status_porcelain(&tree)?, before);
    assert_eq!(run_git(&repo.0, &["show-ref"])?, refs);
    assert!(!repo.0.join(".env").exists());
    Ok(())
}

#[test]
fn snapshot_allows_modifying_sensitive_paths_tracked_at_spawn() -> Result<()> {
    let repo = TempRepo::new()?;
    fs::write(repo.0.join(".env.example"), "original")?;
    run_git(&repo.0, &["add", ".env.example"])?;
    run_git(&repo.0, &["commit", "-m", "add sample"])?;
    let tree = repo.alpha()?;
    fs::write(tree.join(".env.example"), "updated")?;
    repo.cage(&["accept", "alpha"])?;
    assert_eq!(fs::read(repo.0.join(".env.example"))?, b"updated");
    Ok(())
}

#[test]
fn snapshot_excludes_hydrated_symlinks_even_when_staged() -> Result<()> {
    for staged in [false, true] {
        let repo = TempRepo::new()?;
        fs::write(
            repo.0.join(".cage.toml"),
            "[hydrate]\nsymlink = ['shared-cache']\n",
        )?;
        run_git(&repo.0, &["commit", "-am", "hydrate cache"])?;
        fs::create_dir(repo.0.join("shared-cache"))?;
        repo.cage(&["spawn", "alpha"])?;
        let tree = discover(&repo.0)?.worktrees_dir.join("alpha");
        assert!(tree.join("shared-cache").is_symlink());
        if staged {
            run_git(&tree, &["add", "shared-cache"])?;
        }
        fs::write(tree.join("README.md"), "updated")?;
        repo.cage(&["accept", "alpha", "--keep"])?;
        assert_eq!(fs::read(repo.0.join("README.md"))?, b"updated");
        assert!(run_git(&repo.0, &["ls-files", "--", "shared-cache"])?.is_empty());
        assert_eq!(
            !run_git(&tree, &["ls-files", "--", "shared-cache"])?.is_empty(),
            staged
        );
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn snapshot_uses_recorded_symlinks_after_config_changes() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let tree = repo.alpha()?;
    let metadata = ctx.cage_dir.join("meta").join("alpha.json");
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&metadata)?)?;
    record["hydrated_symlinks"] = serde_json::json!(["shared-cache", "./other"]);
    fs::write(&metadata, serde_json::to_vec(&record)?)?;
    for name in ["shared-cache", "other"] {
        std::os::unix::fs::symlink(repo.0.join("cache"), tree.join(name))?;
    }
    run_git(&tree, &["add", "other"])?;
    fs::write(tree.join("README.md"), "updated")?;
    repo.cage(&["accept", "alpha", "--keep"])?;
    assert_eq!(run_git(&repo.0, &["ls-files"])?, ".cage.toml\nREADME.md");
    assert_eq!(
        run_git(&tree, &["diff", "--cached", "--name-only"])?,
        "other"
    );
    Ok(())
}

#[test]
fn sensitive_untracked_files_block_snapshot_before_staging() -> Result<()> {
    let repo = TempRepo::new()?;
    let tree = worktree::create_worktree(&discover(&repo.0)?, "alpha", None)?;
    fs::create_dir(tree.join("local"))?;
    fs::write(tree.join("draft"), "allowed")?;
    for name in [
        ".env",
        "test.key",
        ".ENV.Local",
        "id_ed25519",
        "CERT.PFX",
        "credentials.json",
    ] {
        fs::write(tree.join("local").join(name), "fixture")?;
    }
    let failed = repo.output(&["accept", "alpha"])?;
    assert!(!failed.status.success());
    let error = String::from_utf8(failed.stderr)?;
    for fragment in [
        ".env",
        "test.key",
        ".ENV.Local",
        "id_ed25519",
        "CERT.PFX",
        "credentials.json",
        ".gitignore",
    ] {
        assert!(error.contains(fragment), "{error}");
    }
    assert!(run_git(&tree, &["diff", "--cached", "--name-only"])?.is_empty());
    assert_eq!(
        run_git(&tree, &["rev-parse", "HEAD"])?,
        run_git(&repo.0, &["rev-parse", "HEAD"])?
    );
    Ok(())
}

#[test]
fn hydrated_copies_are_excluded_even_when_staged() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    fs::write(
        repo.0.join(".cage.toml"),
        "[hydrate]\ncopy = ['.env', './local']\n",
    )?;
    run_git(&repo.0, &["commit", "-am", "opt in"])?;
    fs::write(repo.0.join(".env"), "fixture")?;
    fs::create_dir(repo.0.join("local"))?;
    fs::write(repo.0.join("local").join("data"), "fixture")?;
    repo.cage(&["spawn", "alpha"])?;
    let meta = worktree::load_metadata(&ctx, "alpha")?.unwrap();
    assert_eq!(
        meta.hydrated_copies,
        [PathBuf::from(".env"), PathBuf::from(".").join("local")]
    );
    let tree = meta.task.path;
    fs::remove_file(repo.0.join(".env"))?;
    fs::remove_dir_all(repo.0.join("local"))?;
    assert!(tree.join(".env").is_file());
    run_git(&tree, &["add", "local"])?;
    fs::remove_file(tree.join("README.md"))?;
    fs::write(tree.join("allowed file"), "keep")?;
    repo.cage(&["accept", "alpha", "--keep"])?;
    assert_eq!(run_git(&repo.0, &["ls-files"])?, ".cage.toml\nallowed file");
    assert!(tree.join(".env").exists() && tree.join("local").join("data").exists());
    Ok(())
}

#[test]
fn snapshot_keeps_staged_copies_out_and_handles_literal_paths_and_deletions() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let tree = worktree::create_worktree(&ctx, "alpha", None)?;
    worktree::save_metadata(
        &ctx,
        &worktree::WorktreeMetadata {
            id: "alpha".into(),
            path: tree.clone(),
            branch: worktree::branch_name("alpha"),
            port: 4000,
            agent: None,
            base_commit: None,
            hydrated_copies: vec![PathBuf::from(".").join("local"), "b".into()],
        },
    )?;
    fs::create_dir(tree.join("local"))?;
    fs::write(tree.join("local").join(".env"), "fixture")?;
    fs::write(tree.join("local").join("data"), "staged copy")?;
    run_git(&tree, &["add", "local/data"])?;
    fs::write(tree.join("b"), "copy")?;
    fs::write(tree.join("[ab]"), "literal")?;
    fs::remove_file(tree.join("README.md"))?;
    run_git(&tree, &["rm", ".cage.toml"])?;
    let report = worktree::accept_worktree(&ctx, "alpha", false, true, false)?;
    assert!(report.auto_committed && report.cleaned.is_empty());
    assert_eq!(run_git(&repo.0, &["ls-files"])?, "[ab]");
    assert_eq!(
        run_git(&tree, &["diff", "--cached", "--name-only"])?,
        "local/data"
    );
    let repeat = worktree::accept_worktree(&ctx, "alpha", false, true, false)?;
    assert!(!repeat.auto_committed);
    Ok(())
}
