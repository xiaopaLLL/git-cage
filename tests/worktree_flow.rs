use anyhow::{ensure, Context, Result};
use git_cage::{
    config::CageConfig,
    event::VerifyOutcome,
    git::{current_branch, diff::*, discover, init_cage_dir, run_git, worktree::*, RepoContext},
    sandbox::hydrate::hydrate_worktree,
};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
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
            "cage flow {} {}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path)?;
        let repo = Self(path);
        let root = &repo.0;
        run_git(root, &["init", "-q"])?;
        run_git(root, &["config", "core.autocrlf", "false"])?;
        run_git(root, &["config", "user.name", "Cage Test"])?;
        run_git(root, &["config", "user.email", "test@example.invalid"])?;
        fs::write(root.join("tracked"), "original\n")?;
        run_git(root, &["add", "tracked"])?;
        run_git(root, &["commit", "--no-gpg-sign", "-m", "initial"])?;
        Ok(repo)
    }

    fn cage(&self, args: &[&str]) -> Result<String> {
        let output = Command::new(env!("CARGO_BIN_EXE_cage"))
            .current_dir(&self.0)
            .args(args)
            .output()?;
        ensure!(
            output.status.success(),
            "cage {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8(output.stdout)?)
    }
}

fn create_task(ctx: &RepoContext, id: &str) -> Result<PathBuf> {
    let tree = create_worktree(ctx, id, None)?;
    save_metadata(
        ctx,
        &WorktreeMetadata {
            id: id.into(),
            branch: branch_name(id),
            path: tree.clone(),
            port: 4000,
            agent: None,
            base_commit: None,
            hydrated_copies: Vec::new(),
        },
    )?;
    Ok(tree)
}

fn assert_clean(ctx: &RepoContext) -> Result<()> {
    assert_eq!(list_worktrees(ctx)?.len(), 1);
    assert!(run_git(&ctx.repo_root, &["branch", "--list", "cage/*"])?.is_empty());
    assert!(list_metadata(ctx)?.is_empty());
    if ctx.worktrees_dir.try_exists()? {
        assert!(fs::read_dir(&ctx.worktrees_dir)?.next().is_none());
    }
    Ok(())
}

#[test]
fn idempotent_init() -> Result<()> {
    let repo = TempRepo::new()?;
    let subdir = repo.0.join("subdir");
    fs::create_dir(&subdir)?;
    let ctx = discover(&subdir)?;
    let root = &ctx.repo_root;
    let exclude = root.join(".git").join("info").join("exclude");
    fs::write(&exclude, "existing")?;
    init_cage_dir(&ctx)?;
    assert!(!root.join(".gitignore").exists());
    init_cage_dir(&ctx)?;
    assert_eq!(fs::read_to_string(exclude)?, "existing\n.cage/\n");
    assert!(!root.join(".gitignore").exists());
    Ok(())
}

#[test]
fn hydration() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let root = &ctx.repo_root;
    fs::write(root.join(".env"), "fixture")?;
    fs::create_dir(root.join("node_modules"))?;
    let tree = create_worktree(&ctx, "alpha", Some("HEAD"))?;
    assert_eq!(current_branch(&tree)?, "cage/alpha/work");
    let mut config = CageConfig::default();
    let empty = hydrate_worktree(root, &tree, &config, &Default::default())?;
    assert!(empty.copied.is_empty() && empty.symlinked.is_empty());
    assert!(!tree.join(".env").exists() && !tree.join("node_modules").exists());
    config.hydrate.copy.push(".env".into());
    config.hydrate.symlink.push("node_modules".into());
    let report = hydrate_worktree(root, &tree, &config, &Default::default())?;
    assert!(report.port >= config.base_port);
    assert_eq!(report.copied, [Path::new(".env")]);
    assert_eq!(report.symlinked, [Path::new("node_modules")]);
    assert_eq!(
        fs::read_link(tree.join("node_modules"))?,
        root.join("node_modules")
    );
    assert_eq!(fs::read(tree.join(".env"))?, b"fixture");
    fs::write(tree.join(".env"), "changed")?;
    assert_eq!(fs::read(root.join(".env"))?, b"fixture");
    clean_all(&ctx, true)?;
    assert!(root.join("node_modules").is_dir());
    assert_clean(&ctx)
}

#[test]
fn changes_metadata_and_cleanup() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let root = &ctx.repo_root;
    let tree = create_task(&ctx, "alpha")?;
    assert_eq!(list_metadata(&ctx)?.len(), 1);
    assert_eq!(load_metadata(&ctx, "alpha")?.unwrap().path, tree);
    fs::write(tree.join("tracked"), "updated\n")?;
    fs::write(tree.join("untracked file"), "new")?;
    let entries = status_porcelain(&tree)?;
    assert!(entries.contains(&StatusEntry {
        code: " M".into(),
        path: "tracked".into()
    }));
    assert!(entries.contains(&StatusEntry {
        code: "??".into(),
        path: "untracked file".into()
    }));
    assert_eq!(
        diff_summary(&tree)?,
        DiffSummary {
            files_changed: 1,
            insertions: 1,
            deletions: 1
        }
    );
    assert!(remove_worktree(&ctx, "alpha", false)
        .unwrap_err()
        .to_string()
        .contains("--force"));
    assert!(tree.exists());
    create_worktree(&ctx, "beta", None)?;
    run_git(root, &["branch", "cage/orphan/work"])?;
    assert_eq!(clean_all(&ctx, true)?, ["alpha", "beta", "orphan"]);
    assert_clean(&ctx)
}

#[test]
fn cli_lifecycle() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let ignore = repo.0.join(".gitignore");
    fs::write(&ignore, "fixture\n")?;
    assert!(repo
        .cage(&["init", "--write-config"])?
        .contains("Initialized"));
    assert!(repo.0.join(".cage.toml").is_file());
    assert_eq!(fs::read(ignore)?, b"fixture\n");
    let output = repo.cage(&["spawn", "Alpha", "--base", "HEAD"])?;
    let meta = load_metadata(&ctx, "alpha")?.unwrap();
    assert_eq!(meta.path, ctx.worktrees_dir.join("alpha"));
    assert_eq!(meta.branch, "cage/alpha/work");
    assert_eq!(
        meta.base_commit,
        Some(run_git(&repo.0, &["rev-parse", "HEAD"])?)
    );
    for field in [
        "cage/alpha/work",
        "copied=0",
        "symlinked=0",
        &format!("port={}", meta.port),
        &meta.path.display().to_string(),
    ] {
        assert!(output.contains(field), "{output}");
    }
    repo.cage(&["spawn", "beta"])?;
    assert_eq!(list_metadata(&ctx)?.len(), 2);
    assert!(repo
        .cage(&["clean", "--id", "alpha"])?
        .contains("Cleaned alpha"));
    assert!(load_metadata(&ctx, "alpha")?.is_none());
    assert!(ctx.worktrees_dir.join("beta").is_dir());
    assert!(repo.cage(&["clean", "--force"])?.contains("beta"));
    assert_clean(&ctx)
}

#[test]
fn failed_spawn_rolls_back() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    fs::write(
        repo.0.join(".cage.toml"),
        r#"[hydrate]
copy = [".."]
"#,
    )?;
    assert!(repo.cage(&["spawn", "invalid"]).is_err());
    assert_clean(&ctx)?;
    create_worktree(&ctx, "valid", None)?;
    assert!(repo.cage(&["clean", "--id", "valid"])?.contains("valid"));
    assert_clean(&ctx)
}

#[test]
fn discovery_uses_main_root_and_rejects_nested_cage() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let linked = repo.0.join("linked checkout");
    run_git(
        &repo.0,
        &["worktree", "add", "-b", "user", linked.to_str().unwrap()],
    )?;
    let from_linked = discover(&linked)?;
    assert_eq!(from_linked.repo_root, ctx.repo_root);
    assert_eq!(from_linked.git_common_dir, ctx.git_common_dir);
    assert_eq!(from_linked.worktrees_dir, ctx.worktrees_dir);
    let task = create_worktree(&ctx, "inside", None)?;
    let sub = task.join("nested");
    fs::create_dir(&sub)?;
    for dir in [&task, &sub, &ctx.worktrees_dir] {
        let message = discover(dir).unwrap_err().to_string();
        assert!(
            message.contains("main repository")
                && message.contains(&ctx.repo_root.display().to_string()),
            "{message}"
        );
    }
    Ok(())
}

#[test]
fn clean_refuses_unmerged_tasks_before_removing_checkout() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let tree = create_task(&ctx, "unmerged")?;
    fs::write(tree.join("tracked"), "valuable")?;
    run_git(&tree, &["commit", "--no-gpg-sign", "-am", "task work"])?;
    for args in [vec!["clean", "--id", "unmerged"], vec!["clean"]] {
        let error = repo.cage(&args).unwrap_err().to_string();
        assert!(error.contains("--force"), "{error}");
        assert_eq!(current_branch(&tree)?, "cage/unmerged/work");
        assert_eq!(fs::read(tree.join("tracked"))?, b"valuable");
        assert!(load_metadata(&ctx, "unmerged")?.is_some());
    }
    repo.cage(&["clean", "--force"])?;
    assert_clean(&ctx)
}

#[test]
fn absolute_missing_binary_leaves_no_tasks() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let output = Command::new(env!("CARGO_BIN_EXE_cage"))
        .current_dir(&repo.0)
        .args([
            "run",
            "--wait",
            "--name",
            "missing-bin",
            "--",
            "/nonexistent/cage-binary-xyz",
        ])
        .output()?;
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr)?;
    assert!(stderr.contains("cage-binary-xyz"), "{stderr}");
    assert_clean(&ctx)
}

#[test]
fn missing_relative_program_rolls_back_after_hydration() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let program = Path::new(".").join("cage-missing-program");
    let output = Command::new(env!("CARGO_BIN_EXE_cage"))
        .current_dir(&repo.0)
        .args(["run", "--wait", "--name", "relative", "--"])
        .arg(program)
        .output()?;
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr)?;
    assert!(stderr.contains("cage-missing-program"), "{stderr}");
    assert_clean(&ctx)
}

#[test]
fn inspect_headless_run_and_clean_saved_output() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let stdout = repo.cage(&[
        "run",
        "--wait",
        "--no-sandbox",
        "--name",
        "demo",
        "--verify",
        "echo checked",
        "--",
        "git",
        "--version",
    ])?;
    let task = load_metadata(&ctx, "demo")?.unwrap();
    assert_eq!(task.last_exit_code, Some(0));
    assert_eq!(
        task.last_verify,
        Some(VerifyOutcome::Passed {
            summary: "checked".into()
        })
    );
    let logs = repo.cage(&["logs", "Demo"])?;
    let mut parser = vt100::Parser::new(24, 120, 0);
    parser.process(logs.as_bytes());
    assert!(
        parser.screen().contents().contains("git version") && stdout.starts_with(&logs),
        "logs={logs:?}, stdout={stdout:?}"
    );
    assert_eq!(logs.as_bytes(), fs::read(log_path(&ctx, "demo")?)?);
    assert!(stdout.contains("checked") && !logs.contains("checked"));
    assert_eq!(repo.cage(&["logs", "demo", "--tail", "100"])?, logs);
    assert!(repo.cage(&["list"])?.contains("PASS"));
    repo.cage(&["clean", "--id", "demo"])?;
    assert!(!log_path(&ctx, "demo")?.exists());
    Ok(())
}

#[test]
fn inspect_saved_task_reports_changes_and_preserves_log_line_endings() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let tree = create_task(&ctx, "demo")?;
    assert_eq!(
        repo.cage(&["logs", "demo"])?.trim(),
        "No logs recorded for task 'demo'."
    );
    let mut task = load_metadata(&ctx, "demo")?.unwrap();
    task.agent = Some("generic".into());
    task.base_commit = Some(run_git(&tree, &["rev-parse", "HEAD"])?);
    save_metadata(&ctx, &task)?;
    record_task_running_exit(&ctx, "demo", 0, false)?;
    record_task_verify(
        &ctx,
        "demo",
        VerifyOutcome::Passed {
            summary: "checked".into(),
        },
    )?;
    open_log_writer(&ctx, "demo", 4096, false)?.write_all(b"\x1b[6nfirst\r\nsecond\r\n")?;
    assert_eq!(repo.cage(&["logs", "demo", "--tail", "1"])?, "second\r\n");
    assert_eq!(repo.cage(&["logs", "demo", "--tail", "0"])?, "");
    open_log_writer(&ctx, "demo", 4096, true)?.write_all(b"third")?;
    assert_eq!(
        repo.cage(&["logs", "demo", "--tail", "2"])?,
        "second\r\nthird"
    );
    open_log_writer(&ctx, "demo", 4096, true)?.write_all(b"\n\xff\x1b[0m")?;
    let bytes = Command::new(env!("CARGO_BIN_EXE_cage"))
        .current_dir(&repo.0)
        .args(["logs", "demo", "--tail", "1"])
        .output()?;
    assert!(bytes.status.success());
    assert_eq!(bytes.stdout, b"\xff\x1b[0m");

    assert_eq!(repo.cage(&["diff", "demo"])?.trim(), "No changes");
    fs::write(task.path.join("tracked"), "updated\n")?;
    run_git(
        &task.path,
        &["commit", "--no-gpg-sign", "-am", "change tracked"],
    )?;
    fs::write(task.path.join("extra"), "new\n")?;
    let diff = repo.cage(&["diff", "Demo"])?;
    let stat = repo.cage(&["diff", "demo", "--stat"])?;
    assert!(stat.contains("tracked") && stat.contains("?? extra"));
    assert!(!stat.contains("diff --git") && !stat.contains("+updated"));
    assert!(diff.starts_with(&stat) && diff.contains("diff --git") && diff.contains("+updated"));
    let table = repo.cage(&["list"])?;
    assert!(table.contains("DURATION"), "{table}");
    let row: Vec<_> = table.lines().nth(1).unwrap().split_whitespace().collect();
    assert_eq!(
        row,
        [
            "demo",
            "generic",
            "EXITED(0)",
            "cage/demo/work",
            &task.port.to_string(),
            "STALE",
            "-",
            "2"
        ]
    );
    let rows: serde_json::Value = serde_json::from_str(&repo.cage(&["list", "--json"])?)?;
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["id"], "demo");
    assert_eq!(rows[0]["agent"], "generic");
    assert_eq!(rows[0]["state"], "EXITED(0)");
    assert_eq!(rows[0]["last_exit_code"], 0);
    assert_eq!(rows[0]["branch"], "cage/demo/work");
    assert_eq!(rows[0]["port"], task.port);
    assert_eq!(rows[0]["path"], serde_json::json!(task.path));
    assert_eq!(rows[0]["verify"], "STALE");
    assert_eq!(rows[0]["changes"], 2);
    assert!(rows[0]["last_error"].is_null());
    assert!(rows[0]["started_at_ms"].is_null());
    assert!(rows[0]["finished_at_ms"].is_u64());
    assert!(rows[0]["duration_ms"].is_null());
    let lease = acquire_task_lease(&ctx, "demo")?;
    assert!(repo.cage(&["list"])?.contains("ACTIVE"));
    drop(lease);
    record_task_error(&ctx, "demo", "post-run\nfailure")?;
    let rows: serde_json::Value = serde_json::from_str(&repo.cage(&["list", "--json"])?)?;
    assert_eq!(rows[0]["last_error"], "post-run failure");
    assert_eq!(rows[0]["state"], "ERROR");
    assert_eq!(rows[0]["last_exit_code"], 0);
    let table = repo.cage(&["list"])?;
    assert!(table.contains("error: post-run failure"), "{table}");
    let mut err_task = load_metadata(&ctx, "demo")?.unwrap();
    err_task.last_exit_code = None;
    save_metadata(&ctx, &err_task)?;
    let table = repo.cage(&["list"])?;
    assert!(table.contains("ERROR"), "{table}");
    assert!(table.contains("error: post-run failure"), "{table}");
    repo.cage(&["clean", "--id", "demo", "--force"])?;
    assert!(!log_path(&ctx, "demo")?.exists());
    assert!(repo
        .cage(&["logs", "demo"])
        .unwrap_err()
        .to_string()
        .contains("Unknown task 'demo'"));
    Ok(())
}

#[test]
fn disabling_logs_keeps_exit_status_without_log_output() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    fs::write(repo.0.join(".cage.toml"), "persist_logs = false")?;
    let stdout = repo.cage(&[
        "run",
        "--wait",
        "--no-sandbox",
        "--name",
        "quiet",
        "--",
        "git",
        "--version",
    ])?;
    assert!(stdout.is_empty());
    assert_eq!(
        load_metadata(&ctx, "quiet")?.unwrap().last_exit_code,
        Some(0)
    );
    assert!(!log_path(&ctx, "quiet")?.exists());
    assert_eq!(
        repo.cage(&["logs", "quiet"])?.trim(),
        "No logs recorded for task 'quiet'."
    );
    Ok(())
}

#[test]
fn list_excludes_hydration_and_handles_missing_worktrees() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let tree = create_task(&ctx, "alpha")?;
    let mut task = load_metadata(&ctx, "alpha")?.unwrap();
    task.hydrated_copies.push(Path::new(".").join("copied"));
    task.hydrated_symlinks.push("linked".into());
    save_metadata(&ctx, &task)?;
    fs::create_dir(tree.join("copied"))?;
    fs::write(tree.join("copied").join("example"), "copy")?;
    fs::write(tree.join("linked"), "link placeholder")?;
    fs::write(tree.join("visible"), "change")?;
    let row = || -> Result<serde_json::Value> {
        let rows: serde_json::Value = serde_json::from_str(&repo.cage(&["list", "--json"])?)?;
        Ok(rows[0].clone())
    };
    assert_eq!(row()?["changes"], 1);
    assert_eq!(row()?["state"], "IDLE");
    fs::remove_dir_all(tree)?;
    assert_eq!(row()?["changes"], 0);
    assert!(repo.cage(&["diff", "alpha"]).is_err());
    Ok(())
}

#[cfg(unix)]
#[test]
fn run_keeps_tasks_after_nonzero_exit_or_failed_verification() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    for (name, command) in [("nonzero", "exit 7"), ("verify", "exit 0")] {
        let failed = repo.cage(&[
            "run", "--wait", "--name", name, "--verify", "exit 5", "--", "sh", "-c", command,
        ]);
        let message = failed.unwrap_err().to_string();
        let expected = if name == "verify" {
            "Verify failed with exit code 5"
        } else {
            "exited with code 7"
        };
        assert!(message.contains(expected), "{message}");
        let task = load_metadata(&ctx, name)?.unwrap();
        if name == "verify" {
            assert_eq!(task.last_exit_code, Some(0));
            assert!(matches!(
                task.last_verify,
                Some(VerifyOutcome::Failed { exit_code: 5, .. })
            ));
            assert!(repo.cage(&["list"])?.contains("FAIL(5)"));
        } else {
            assert_eq!(task.last_exit_code, Some(7));
            assert!(task.last_verify.is_none());
        }
        assert_eq!(current_branch(&task.path)?, branch_name(name));
    }
    Ok(())
}

#[test]
fn run_base_starts_at_requested_revision() -> Result<()> {
    let repo = TempRepo::new()?;
    let base = run_git(&repo.0, &["rev-parse", "HEAD"])?;
    fs::write(repo.0.join("tracked"), "newer\n")?;
    run_git(&repo.0, &["commit", "--no-gpg-sign", "-am", "newer"])?;
    repo.cage(&[
        "run",
        "--name",
        "older",
        "--base",
        "HEAD~1",
        "--wait",
        "--no-sandbox",
        "--",
        "git",
        "rev-parse",
        "HEAD",
    ])?;
    let ctx = discover(&repo.0)?;
    let tree = ctx.worktrees_dir.join("older");
    assert_eq!(run_git(&tree, &["rev-parse", "HEAD"])?, base);
    assert_eq!(fs::read(tree.join("tracked"))?, b"original\n");
    assert_ne!(run_git(&repo.0, &["rev-parse", "HEAD"])?, base);
    Ok(())
}

#[test]
fn prune_rejects_another_active_task_before_snapshot_or_merge() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let first = create_task(&ctx, "alpha")?;
    create_task(&ctx, "beta")?;
    fs::write(first.join("tracked"), "task change\n")?;
    let head = run_git(&repo.0, &["rev-parse", "HEAD"])?;
    let _lease = acquire_task_lease(&ctx, "beta")?;
    for squash in [false, true] {
        let error = accept_worktree(&ctx, "alpha", squash, false, true).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Task 'beta' is currently active"),
            "{error}"
        );
        assert_eq!(run_git(&repo.0, &["rev-parse", "HEAD"])?, head);
        assert!(status_porcelain(&repo.0)?.is_empty());
        assert_eq!(fs::read(repo.0.join("tracked"))?, b"original\n");
        assert_eq!(run_git(&first, &["rev-parse", "HEAD"])?, head);
        assert_eq!(fs::read(first.join("tracked"))?, b"task change\n");
    }
    Ok(())
}

#[test]
fn active_lease_prevents_single_and_bulk_cleanup_even_with_force() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let first = create_task(&ctx, "alpha")?;
    let second = create_task(&ctx, "beta")?;
    let refs = run_git(&repo.0, &["show-ref"])?;
    let locks = ctx.cage_dir.join("locks");
    ensure_task_idle(&ctx, "beta")?;
    assert!(!locks.exists());
    let lease = acquire_task_lease(&ctx, "beta")?;
    assert!(acquire_task_lease(&ctx, "beta")
        .unwrap_err()
        .to_string()
        .contains("currently active"));
    for force in [false, true] {
        for error in [
            remove_worktree(&ctx, "beta", force).unwrap_err(),
            clean_all(&ctx, force).unwrap_err(),
        ] {
            assert!(
                error
                    .to_string()
                    .contains("Task 'beta' is currently active"),
                "{error}"
            );
        }
        assert_eq!(run_git(&repo.0, &["show-ref"])?, refs);
        assert_eq!(current_branch(&first)?, "cage/alpha/work");
        assert_eq!(current_branch(&second)?, "cage/beta/work");
        assert_eq!(list_metadata(&ctx)?.len(), 2);
        assert!(locks.join("beta.lock").is_file());
    }
    drop(lease);
    ensure_task_idle(&ctx, "beta")?;
    fs::write(locks.join("unrelated.lock"), "")?;
    assert_eq!(clean_all(&ctx, true)?, ["alpha", "beta"]);
    assert!(!locks.join("beta.lock").exists());
    assert!(locks.join("unrelated.lock").exists());
    assert_clean(&ctx)
}

#[cfg(unix)]
#[test]
fn task_locks_refuse_symlink_paths_and_invalid_ids() -> Result<()> {
    use std::os::unix::fs::symlink;
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let locks = ctx.cage_dir.join("locks");
    let refused = || {
        assert!(acquire_task_lease(&ctx, "alpha").is_err());
        assert!(ensure_task_idle(&ctx, "alpha").is_err());
    };
    assert!(acquire_task_lease(&ctx, "../alpha").is_err());
    assert!(ensure_task_idle(&ctx, "../alpha").is_err());
    symlink(&repo.0, &ctx.cage_dir)?;
    refused();
    fs::remove_file(&ctx.cage_dir)?;
    fs::create_dir(&ctx.cage_dir)?;
    symlink(&repo.0, &locks)?;
    refused();
    fs::remove_file(&locks)?;
    fs::create_dir(&locks)?;
    symlink(repo.0.join("absent"), locks.join("alpha.lock"))?;
    refused();
    assert!(!repo.0.join("absent").exists());
    Ok(())
}

#[test]
fn clean_all_preflights_orphan_branches_and_metadata_before_any_removal() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let tree = create_task(&ctx, "alpha")?;
    run_git(&repo.0, &["branch", "cage/orphan/work"])?;
    let metadata = ctx.cage_dir.join("meta").join("stale.json");
    fs::write(&metadata, "stale")?;
    let refs = run_git(&repo.0, &["show-ref"])?;
    for id in ["orphan", "stale"] {
        let _lease = acquire_task_lease(&ctx, id)?;
        let error = repo.cage(&["clean", "--force"]).unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&format!("Task '{id}' is currently active")),
            "{error}"
        );
        assert!(tree.is_dir());
        assert_eq!(run_git(&repo.0, &["show-ref"])?, refs);
        assert_eq!(fs::read(&metadata)?, b"stale");
        assert!(load_metadata(&ctx, "alpha")?.is_some());
    }
    assert_eq!(clean_all(&ctx, true)?, ["alpha", "orphan", "stale"]);
    assert!(fs::read_dir(ctx.cage_dir.join("locks"))?.next().is_none());
    assert_clean(&ctx)
}

#[test]
fn clean_all_checks_for_dirty_tasks_before_removing_any() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let first = create_task(&ctx, "alpha")?;
    let second = create_task(&ctx, "beta")?;
    fs::write(second.join("draft"), "keep")?;
    let error = repo.cage(&["clean"]).unwrap_err().to_string();
    assert!(error.contains("--force"), "{error}");
    assert_eq!(current_branch(&first)?, "cage/alpha/work");
    assert_eq!(fs::read(second.join("draft"))?, b"keep");
    repo.cage(&["clean", "--id", "beta", "--force"])?;
    repo.cage(&["clean"])?;
    assert_clean(&ctx)
}

#[test]
fn clean_keeps_checkout_when_upstream_would_reject_branch_deletion() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    run_git(&repo.0, &["branch", "behind"])?;
    run_git(
        &repo.0,
        &["commit", "--no-gpg-sign", "--allow-empty", "-m", "advance"],
    )?;
    let tree = create_task(&ctx, "alpha")?;
    run_git(&tree, &["branch", "--set-upstream-to=behind"])?;
    let error = repo
        .cage(&["clean", "--id", "alpha"])
        .unwrap_err()
        .to_string();
    assert!(error.contains("--force"), "{error}");
    assert_eq!(current_branch(&tree)?, "cage/alpha/work");
    Ok(())
}

#[test]
fn spawn_skips_ports_still_assigned_after_middle_task_removed() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    for id in ["a", "b", "c"] {
        repo.cage(&["spawn", id])?;
    }
    repo.cage(&["clean", "--id", "b"])?;
    repo.cage(&["spawn", "d"])?;
    let ports: std::collections::BTreeSet<_> =
        list_metadata(&ctx)?.into_iter().map(|m| m.port).collect();
    assert_eq!(ports.len(), 3);
    Ok(())
}

#[test]
fn saving_metadata_replaces_the_file_and_preserves_legacy_reads() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    create_task(&ctx, "alpha")?;
    let dir = ctx.cage_dir.join("meta");
    let path = dir.join("alpha.json");
    let mut legacy: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    legacy.as_object_mut().unwrap().remove("base_commit");
    legacy.as_object_mut().unwrap().remove("hydrated_symlinks");
    let original = serde_json::to_vec(&legacy)?;
    fs::write(&path, &original)?;
    let old = ctx.cage_dir.join("previous");
    fs::hard_link(&path, &old)?;
    let mut meta = load_metadata(&ctx, "alpha")?.unwrap();
    assert!(meta.base_commit.is_none());
    assert!(meta.hydrated_symlinks.is_empty());
    meta.hydrated_symlinks.push("shared-cache".into());
    meta.port = 4500;
    save_metadata(&ctx, &meta)?;
    assert_eq!(fs::read(old)?, original);
    assert_eq!(load_metadata(&ctx, "alpha")?.unwrap().port, 4500);
    assert_eq!(
        load_metadata(&ctx, "alpha")?.unwrap().hydrated_symlinks,
        [Path::new("shared-cache")]
    );
    assert_eq!(fs::read_dir(&dir)?.count(), 1);

    // Force rename to fail after the temporary file has been written.
    fs::remove_file(&path)?;
    fs::create_dir(&path)?;
    assert!(save_metadata(&ctx, &meta).is_err());
    assert!(path.is_dir());
    assert_eq!(fs::read_dir(dir)?.count(), 1);
    Ok(())
}

#[test]
fn resume_reuses_checkout_appends_logs_and_replaces_results() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let tree = create_task(&ctx, "again")?;
    let mut before = load_metadata(&ctx, "again")?.unwrap();
    before.base_commit = Some(run_git(&tree, &["rev-parse", "HEAD"])?);
    before.agent = Some("generic".into());
    before.hydrated_copies.push("local".into());
    before.hydrated_symlinks.push("assets".into());
    before.last_exit_code = Some(7);
    save_metadata(&ctx, &before)?;
    fs::write(tree.join("local"), "unsaved")?;
    open_log_writer(&ctx, "again", 4096, false)?.write_all(b"first run")?;
    let verify = if cfg!(windows) {
        "echo %CAGE_TASK_ID%-%CAGE_PORT%"
    } else {
        "echo $CAGE_TASK_ID-$CAGE_PORT"
    };
    let stdout = repo.cage(&[
        "run",
        "--wait",
        "-r",
        "again",
        "--no-sandbox",
        "--verify",
        verify,
        "--verify-timeout",
        "10",
        "--",
        "git",
        "branch",
        "--show-current",
    ])?;
    assert!(stdout.contains("cage/again/work") && stdout.contains("again-4000"));
    assert!(!stdout.contains("first run"));
    let after = load_metadata(&ctx, "again")?.unwrap();
    assert_eq!(after.path, tree);
    assert_eq!(after.branch, before.branch);
    assert_eq!(after.port, before.port);
    assert_eq!(after.base_commit, before.base_commit);
    assert_eq!(after.hydrated_copies, before.hydrated_copies);
    assert_eq!(after.hydrated_symlinks, before.hydrated_symlinks);
    assert_eq!(fs::read(tree.join("local"))?, b"unsaved");
    assert_eq!(after.last_exit_code, Some(0));
    assert_eq!(
        after.last_verify,
        Some(VerifyOutcome::Passed {
            summary: "again-4000".into()
        })
    );
    let log = fs::read_to_string(log_path(&ctx, "again")?)?;
    assert!(log.contains("first run") && log.contains("cage/again/work"));
    assert!(!log.contains("--- cage resume ---"));

    let local_cfg = if cfg!(windows) {
        r#"[sandbox]
allow_unsafe_auto_approve = true
[adapters.local]
program = "cmd"
args = ["/d", "/c", "echo build-run"]
resume_args = ["/d", "/c", "echo resume-run"]
"#
    } else {
        r#"[sandbox]
allow_unsafe_auto_approve = true
[adapters.local]
program = "sh"
args = ["-c", "echo build-run"]
resume_args = ["-c", "echo resume-run"]
"#
    };
    fs::write(repo.0.join(".cage.toml"), local_cfg)?;
    for (args, expected) in [
        (&["-a", "local", "-p", "more"][..], "build-run"),
        (&["-p", "more"][..], "resume-run"),
    ] {
        let mut cmd = vec!["run", "--wait", "-r", "again", "--no-sandbox"];
        cmd.extend_from_slice(args);
        assert!(repo.cage(&cmd)?.contains(expected));
        let record = load_metadata(&ctx, "again")?.unwrap();
        assert_eq!(record.agent.as_deref(), Some("local"));
        assert_eq!(record.hydrated_symlinks, before.hydrated_symlinks);
        assert_eq!(record.verify_cmd.as_deref(), Some(verify));
        assert_eq!(record.verify_timeout_secs, Some(10));
        assert!(matches!(
            record.last_verify,
            Some(VerifyOutcome::Passed { .. })
        ));
    }
    Ok(())
}

#[test]
fn resume_failure_and_active_lease_leave_worktree_intact() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let error = repo
        .cage(&[
            "run",
            "--wait",
            "-r",
            "missing",
            "--no-sandbox",
            "--",
            "git",
            "--version",
        ])
        .unwrap_err();
    assert!(error.to_string().contains("Unknown task"));
    assert!(!ctx.cage_dir.exists());
    let tree = create_task(&ctx, "busy")?;
    fs::write(tree.join("tracked"), "keep me")?;
    let resume = |args: &[&str]| {
        let mut cmd = vec!["run", "--wait", "-r", "busy", "--no-sandbox"];
        cmd.extend_from_slice(args);
        repo.cage(&cmd).unwrap_err().to_string()
    };
    assert!(resume(&[]).contains("--agent"));
    assert!(resume(&["--", "cage-missing-program"]).contains("Cannot find executable"));
    let lease = acquire_task_lease(&ctx, "busy")?;
    assert!(resume(&["--", "git", "--version"]).contains("currently active"));
    drop(lease);
    let before = load_metadata(&ctx, "busy")?;
    // Force a startup failure after executable validation and lease acquisition.
    fs::create_dir_all(log_path(&ctx, "busy")?)?;
    assert!(resume(&["--", "git", "--version"]).contains("regular log file"));
    ensure_task_idle(&ctx, "busy")?;
    assert_eq!(load_metadata(&ctx, "busy")?, before);
    assert!(!worker_job_path(&ctx, "busy")?.exists());
    assert_eq!(fs::read(tree.join("tracked"))?, b"keep me");
    assert_eq!(current_branch(&tree)?, "cage/busy/work");
    assert_eq!(load_metadata(&ctx, "busy")?.unwrap().path, tree);
    Ok(())
}

#[test]
fn resume_without_logs_persists_failed_check_and_nonzero_exit() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let tree = create_task(&ctx, "quiet")?;
    fs::write(repo.0.join(".cage.toml"), "persist_logs = false")?;
    for (args, check_failed) in [
        (vec!["git", "--version"], true),
        (
            vec!["git", "rev-parse", "--verify", "refs/heads/no-such-branch"],
            false,
        ),
    ] {
        let mut cmd = vec![
            "run",
            "--wait",
            "-r",
            "quiet",
            "--no-sandbox",
            "--verify",
            "exit 5",
            "--",
        ];
        cmd.extend(args);
        assert!(repo.cage(&cmd).is_err());
        let record = load_metadata(&ctx, "quiet")?.unwrap();
        if check_failed {
            assert_eq!(record.last_exit_code, Some(0));
            assert!(matches!(
                record.last_verify,
                Some(VerifyOutcome::Failed { exit_code: 5, .. })
            ));
        } else {
            assert_ne!(record.last_exit_code.unwrap(), 0);
            assert!(record.last_verify.is_none());
        }
        assert!(!log_path(&ctx, "quiet")?.exists());
        assert!(tree.is_dir());
        ensure_task_idle(&ctx, "quiet")?;
    }
    Ok(())
}

#[derive(Default)]
struct DsrScanner {
    matched: usize,
}

impl DsrScanner {
    const QUERY: &'static [u8] = b"\x1b[6n";

    fn advance(&mut self, byte: u8) -> bool {
        if byte == Self::QUERY[self.matched] {
            self.matched += 1;
            if self.matched == Self::QUERY.len() {
                self.matched = 0;
                return true;
            }
        } else {
            self.matched = usize::from(byte == Self::QUERY[0]);
        }
        false
    }
}

struct Dashboard {
    master: Option<Box<dyn MasterPty + Send>>,
    writer: mpsc::Sender<Option<Vec<u8>>>,
    child: Box<dyn Child + Send + Sync>,
    parser: Arc<Mutex<vt100::Parser>>,
    rx: mpsc::Receiver<()>,
    reader_done: mpsc::Receiver<()>,
    reader: Option<thread::JoinHandle<()>>,
}

impl Dashboard {
    fn spawn(repo: &TempRepo, args: Vec<String>) -> Result<Self> {
        let pair = native_pty_system().openpty(PtySize {
            rows: 30,
            cols: 120,
            ..Default::default()
        })?;
        let mut reader = pair.master.try_clone_reader()?;
        let mut input = pair.master.take_writer()?;
        let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_cage"));
        cmd.args(&args);
        cmd.cwd(&repo.0);
        let child = pair.slave.spawn_command(cmd)?;
        drop(pair.slave);
        // A blocked ConPTY write must not prevent the reader from draining output.
        let (writer, writes) = mpsc::channel::<Option<Vec<u8>>>();
        thread::spawn(move || {
            while let Ok(Some(bytes)) = writes.recv() {
                if input.write_all(&bytes).and_then(|_| input.flush()).is_err() {
                    break;
                }
            }
        });
        let parser = Arc::new(Mutex::new(vt100::Parser::new(30, 120, 100)));
        let output = Arc::clone(&parser);
        let dsr_writer = writer.clone();
        let (tx, rx) = mpsc::channel();
        let (done_tx, reader_done) = mpsc::channel();
        let handle = thread::spawn(move || {
            let mut scanner = DsrScanner::default();
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let chunk = &buf[..n];
                        let mut start = 0;
                        for (idx, &byte) in chunk.iter().enumerate() {
                            if scanner.advance(byte) {
                                let end = idx + 1;
                                let pos = output.lock().ok().map(|mut parser| {
                                    parser.process(&chunk[start..end]);
                                    parser.screen().cursor_position()
                                });
                                if let Some((row, col)) = pos {
                                    let reply = format!("\x1b[{};{}R", row + 1, col + 1);
                                    let _ = dsr_writer.send(Some(reply.into_bytes()));
                                }
                                start = end;
                            }
                        }
                        if start < chunk.len() {
                            if let Ok(mut parser) = output.lock() {
                                parser.process(&chunk[start..]);
                            }
                        }
                        let _ = tx.send(());
                    }
                    Err(_) => break,
                }
            }
            let _ = done_tx.send(());
        });
        Ok(Self {
            master: Some(pair.master),
            writer,
            child,
            parser,
            rx,
            reader_done,
            reader: Some(handle),
        })
    }

    fn write_input(&self, bytes: &[u8]) -> Result<()> {
        self.writer
            .send(Some(bytes.to_vec()))
            .context("Dashboard PTY writer closed")
    }

    fn wait_for(&self, markers: &[&str]) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let text = self.parser.lock().unwrap().screen().contents();
            if markers.iter().all(|marker| text.contains(marker)) {
                return Ok(());
            }
            ensure!(
                self.rx
                    .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .is_ok(),
                "Missing {markers:?} in {text}"
            );
        }
    }

    fn wait_timeout(&mut self, timeout: Duration) -> Result<Option<i32>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(Some(status.exit_code() as i32));
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Dashboard {
    fn drop(&mut self) {
        let _ = self.writer.send(None);
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.wait_timeout(Duration::from_secs(2));
        }
        self.master.take();
        if let Some(handle) = self.reader.take() {
            if self
                .reader_done
                .recv_timeout(Duration::from_secs(2))
                .is_ok()
            {
                let _ = handle.join();
            }
        }
    }
}

fn wait_for_idle(ctx: &RepoContext, id: &str) -> Result<WorktreeRecord> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if !is_task_active(ctx, id)? {
            return load_metadata(ctx, id)?.ok_or_else(|| anyhow::anyhow!("Missing task {id}"));
        }
        ensure!(Instant::now() < deadline, "Task {id} stayed active");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn dashboard_clean_retries_dirty_task_with_force_and_stays_open() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let tree = create_task(&ctx, "quick")?;
    fs::write(tree.join("tracked"), "dirty")?;
    let log = log_path(&ctx, "quick")?;
    open_log_writer(&ctx, "quick", 4096, false)?.write_all(b"saved output")?;

    let mut dashboard = Dashboard::spawn(&repo, vec!["ui".into()])?;
    dashboard.wait_for(&["Tasks: 1", "saved output"])?;
    dashboard.write_input(b"c")?;
    dashboard.wait_for(&["Clean task quick?", "unmerged/dirty: no"])?;
    dashboard.write_input(b"c")?;
    dashboard.wait_for(&["Cannot remove", "Tasks: 1", "IDLE quick"])?;
    assert_eq!(fs::read_to_string(tree.join("tracked"))?, "dirty");
    assert!(load_metadata(&ctx, "quick")?.is_some() && log.is_file());
    assert_eq!(current_branch(&tree)?, "cage/quick/work");

    dashboard.write_input(b"cf")?;
    dashboard.wait_for(&["Clean task quick?", "unmerged/dirty: yes"])?;
    dashboard.write_input(b"c")?;
    dashboard.wait_for(&["Cleaned quick", "Tasks: 0", "No tasks."])?;
    assert!(!tree.exists() && !log.exists());
    assert_clean(&ctx)?;
    dashboard.write_input(b"q")?;
    assert_eq!(dashboard.wait_timeout(Duration::from_secs(10))?, Some(0));
    Ok(())
}

#[test]
fn dashboard_radar_rescans_after_rejected_and_successful_clean() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let alpha = create_task(&ctx, "alpha")?;
    let beta = create_task(&ctx, "beta")?;
    let gamma = create_task(&ctx, "gamma")?;
    fs::write(alpha.join("tracked"), "alpha")?;
    let mut dashboard = Dashboard::spawn(&repo, vec!["ui".into()])?;
    dashboard.wait_for(&["Tasks: 3", "Conflicts: 0", "IDLE alpha"])?;

    dashboard.write_input(b"c")?;
    dashboard.wait_for(&["Clean task alpha?"])?;
    dashboard.write_input(b"c")?;
    dashboard.wait_for(&["Cannot remove"])?;
    fs::write(beta.join("tracked"), "beta")?;
    dashboard.wait_for(&["Conflicts: 1"])?;

    dashboard.write_input(b"cfc")?;
    dashboard.wait_for(&["Cleaned alpha", "Tasks: 2", "Conflicts: 0"])?;
    fs::write(gamma.join("tracked"), "gamma")?;
    dashboard.wait_for(&["Conflicts: 1", "Conflict: tracked"])?;
    dashboard.write_input(b"q")?;
    assert_eq!(dashboard.wait_timeout(Duration::from_secs(10))?, Some(0));
    Ok(())
}

#[test]
fn dashboard_follow_up_prompt_replays_log_and_persists_fast_exit() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    create_task(&ctx, "quick")?;
    let mut record = load_metadata(&ctx, "quick")?.unwrap();
    record.agent = Some("local".into());
    record.verify_timeout_secs = Some(11);
    save_metadata(&ctx, &record)?;
    let adapter_cfg = if cfg!(windows) {
        r#"
        verify = "echo checked"
        [sandbox]
        disable = true
        allow_unsafe_auto_approve = true
        [adapters.local]
        program = "cmd"
        args = ["/d", "/c", "echo build-run"]
        resume_args = ["/d", "/c", "echo resume-run"]
    "#
    } else {
        r#"
        verify = "echo checked"
        [sandbox]
        disable = true
        allow_unsafe_auto_approve = true
        [adapters.local]
        program = "sh"
        args = ["-c", "echo build-run"]
        resume_args = ["-c", "echo resume-run"]
    "#
    };
    fs::write(repo.0.join(".cage.toml"), adapter_cfg)?;
    open_log_writer(&ctx, "quick", 4096, false)?.write_all(b"previous run\r\n")?;

    let mut dashboard = Dashboard::spawn(&repo, vec!["ui".into()])?;
    dashboard.wait_for(&["r resume", "previous run"])?;
    dashboard.write_input(b"r")?;
    dashboard.wait_for(&["Follow-up Prompt"])?;
    dashboard.write_input(b"do more\r")?;
    dashboard.wait_for(&["Verify PASSED", "build-run"])?;
    let finished = wait_for_idle(&ctx, "quick")?;
    assert_eq!(finished.verify_timeout_secs, Some(11));
    assert_eq!(finished.last_exit_code, Some(0));
    assert_eq!(
        finished.last_verify,
        Some(VerifyOutcome::Passed {
            summary: "checked".into()
        })
    );
    let log = fs::read_to_string(log_path(&ctx, "quick")?)?;
    assert!(log.contains("previous run") && log.contains("build-run"));
    assert!(!log.contains("--- cage resume ---"));

    dashboard.wait_for(&["OK quick"])?;
    dashboard.write_input(b"r")?;
    dashboard.wait_for(&["Follow-up Prompt"])?;
    dashboard.write_input(b"\x1b[200~again\x1b[201~")?;
    dashboard.write_input(b"\r")?;
    dashboard.wait_for(&["resume-run"])?;
    let finished = wait_for_idle(&ctx, "quick")?;
    assert_eq!(finished.verify_timeout_secs, Some(11));
    assert_eq!(finished.last_exit_code, Some(0));
    let log = fs::read_to_string(log_path(&ctx, "quick")?)?;
    assert_eq!(log.matches("previous run").count(), 1);
    assert!(log.contains("build-run") && log.contains("resume-run"));
    dashboard.write_input(b"q")?;
    assert_eq!(dashboard.wait_timeout(Duration::from_secs(10))?, Some(0));
    Ok(())
}

#[test]
fn dashboard_q_exits_without_killing_background_worker() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let args = if cfg!(windows) {
        vec![
            "run",
            "--no-sandbox",
            "--name",
            "bg",
            "--",
            "cmd",
            "/d",
            "/c",
            "echo bg-started& ping -n 31 127.0.0.1 >nul",
        ]
    } else {
        vec![
            "run",
            "--no-sandbox",
            "--name",
            "bg",
            "--",
            "sh",
            "-c",
            "echo bg-started; sleep 30",
        ]
    };
    repo.cage(&args)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while !String::from_utf8_lossy(&read_log(&ctx, "bg")?.unwrap_or_default())
        .contains("bg-started")
    {
        ensure!(Instant::now() < deadline, "worker did not start");
        thread::sleep(Duration::from_millis(20));
    }
    let mut dashboard = Dashboard::spawn(&repo, vec!["ui".into()])?;
    dashboard.wait_for(&["Tasks: 1", "RUN bg", "bg-started"])?;
    dashboard.write_input(b"q")?;
    assert_eq!(dashboard.wait_timeout(Duration::from_secs(5))?, Some(0));
    assert!(is_task_active(&ctx, "bg")?);
    assert!(!load_metadata(&ctx, "bg")?.unwrap().killed);
    let mut dashboard = Dashboard::spawn(&repo, vec!["ui".into()])?;
    dashboard.wait_for(&["Tasks: 1", "RUN bg"])?;
    dashboard.write_input(&[0x03])?;
    assert_eq!(dashboard.wait_timeout(Duration::from_secs(5))?, Some(0));
    assert!(is_task_active(&ctx, "bg")?);
    repo.cage(&["stop", "bg"])?;
    assert!(!is_task_active(&ctx, "bg")?);
    Ok(())
}

#[test]
fn dashboard_run_ui_focuses_first_task_and_confirms_stop() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    create_task(&ctx, "aaa")?;
    let mut run_args = vec![
        "run".into(),
        "--ui".into(),
        "--no-sandbox".into(),
        "--name".into(),
        "zzz".into(),
        "--".into(),
    ];
    if cfg!(windows) {
        run_args.extend(
            [
                "cmd",
                "/d",
                "/c",
                "echo zzz-output& ping -n 31 127.0.0.1 >nul",
            ]
            .into_iter()
            .map(str::to_owned),
        );
    } else {
        run_args.extend(
            ["sh", "-c", "echo zzz-output; sleep 30"]
                .into_iter()
                .map(str::to_owned),
        );
    }
    let mut dashboard = Dashboard::spawn(&repo, run_args)?;
    dashboard.wait_for(&["Tasks: 2", "zzz · generic", "zzz-output"])?;
    dashboard.write_input(b"x")?;
    dashboard.wait_for(&["Confirm Stop", "Stop task zzz?"])?;
    dashboard.write_input(b"y")?;
    let deadline = Instant::now() + Duration::from_secs(8);
    while is_task_active(&ctx, "zzz")? {
        ensure!(
            Instant::now() < deadline,
            "stop confirmation did not stop task"
        );
        thread::sleep(Duration::from_millis(20));
    }
    assert!(load_metadata(&ctx, "zzz")?.unwrap().killed);
    dashboard.wait_for(&["KILL zzz"])?;
    dashboard.write_input(b"q")?;
    assert_eq!(dashboard.wait_timeout(Duration::from_secs(5))?, Some(0));
    Ok(())
}

#[test]
fn dashboard_live_sync_updates_tasks_and_pins_selection() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    create_task(&ctx, "alpha")?;
    let mut dashboard = Dashboard::spawn(&repo, vec!["ui".into()])?;
    dashboard.wait_for(&["Tasks: 1", "IDLE alpha"])?;
    repo.cage(&["spawn", "beta"])?;
    dashboard.wait_for(&["Tasks: 2", "beta"])?;
    repo.cage(&["spawn", "aaa"])?;
    dashboard.wait_for(&["Tasks: 3", "aaa"])?;
    // Inserting a task before the selection must not change which task is selected.
    dashboard.write_input(b"x")?;
    dashboard.wait_for(&["Task 'alpha' is not running."])?;
    repo.cage(&["clean", "--id", "beta"])?;
    repo.cage(&["clean", "--id", "aaa"])?;
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let screen = dashboard.parser.lock().unwrap().screen().contents();
        if screen.contains("Tasks: 1") && !screen.contains("beta") && !screen.contains("aaa") {
            break;
        }
        ensure!(Instant::now() < deadline, "live sync did not remove tasks");
        thread::sleep(Duration::from_millis(30));
    }
    dashboard.write_input(b"q")?;
    assert_eq!(dashboard.wait_timeout(Duration::from_secs(5))?, Some(0));
    Ok(())
}

#[test]
fn dashboard_follow_up_uses_ui_safety_flags() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    create_task(&ctx, "quick")?;
    let mut record = load_metadata(&ctx, "quick")?.unwrap();
    record.agent = Some("local".into());
    save_metadata(&ctx, &record)?;
    let adapter_cfg = if cfg!(windows) {
        r#"
        [sandbox]
        disable = true
        [adapters.local]
        program = "cmd"
        args = ["/d", "/c", "echo ui-follow-up"]
    "#
    } else {
        r#"
        [sandbox]
        disable = true
        [adapters.local]
        program = "sh"
        args = ["-c", "echo ui-follow-up"]
    "#
    };
    fs::write(repo.0.join(".cage.toml"), adapter_cfg)?;
    let mut dashboard = Dashboard::spawn(
        &repo,
        vec![
            "ui".into(),
            "--no-sandbox".into(),
            "--unsafe-auto-approve".into(),
        ],
    )?;
    dashboard.wait_for(&["Tasks: 1", "IDLE quick"])?;
    dashboard.write_input(b"r")?;
    dashboard.wait_for(&["Follow-up Prompt"])?;
    dashboard.write_input(b"hello\r")?;
    dashboard.wait_for(&["ui-follow-up"])?;
    let finished = wait_for_idle(&ctx, "quick")?;
    assert_eq!(finished.last_exit_code, Some(0));
    assert_eq!(finished.agent.as_deref(), Some("local"));
    dashboard.write_input(b"q")?;
    assert_eq!(dashboard.wait_timeout(Duration::from_secs(5))?, Some(0));
    Ok(())
}

#[test]
fn legacy_cage_branch_supports_discovery_resume_accept_and_clean() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    init_cage_dir(&ctx)?;

    // Branch-only legacy task: discovered by existing_task_ids and removed by clean --id.
    run_git(&repo.0, &["branch", "cage/legacy-only"])?;
    assert!(existing_task_ids(&ctx)?.contains("legacy-only"));
    repo.cage(&["clean", "--id", "legacy-only"])?;
    assert!(run_git(&repo.0, &["branch", "--list", "cage/legacy-only"])?.is_empty());

    // Branch-only legacy task cleaned by clean_all.
    run_git(&repo.0, &["branch", "cage/legacy-all"])?;
    assert!(existing_task_ids(&ctx)?.contains("legacy-all"));
    assert_eq!(clean_all(&ctx, true)?, ["legacy-all"]);
    assert!(run_git(&repo.0, &["branch", "--list", "cage/legacy-all"])?.is_empty());

    // Full legacy task with metadata on cage/legacy: discover, resume, and accept.
    let tree = ctx.worktrees_dir.join("legacy");
    run_git(
        &repo.0,
        &[
            "worktree",
            "add",
            "-b",
            "cage/legacy",
            "--",
            tree.to_str().context("Non-UTF-8 test path")?,
        ],
    )?;
    let base = run_git(&tree, &["rev-parse", "HEAD"])?;
    save_metadata(
        &ctx,
        &WorktreeMetadata {
            id: "legacy".into(),
            branch: "cage/legacy".into(),
            path: tree.clone(),
            port: 4000,
            agent: Some("generic".into()),
            base_commit: Some(base),
            hydrated_copies: Vec::new(),
        },
    )?;
    assert!(existing_task_ids(&ctx)?.contains("legacy"));
    let stdout = repo.cage(&[
        "run",
        "-r",
        "legacy",
        "--wait",
        "--",
        "git",
        "branch",
        "--show-current",
    ])?;
    assert!(stdout.contains("cage/legacy"), "{stdout}");
    assert_eq!(current_branch(&tree)?, "cage/legacy");
    fs::write(tree.join("legacy.txt"), "kept\n")?;
    let summary = repo.cage(&["accept", "legacy"])?;
    assert!(summary.contains("cage/legacy ->"), "{summary}");
    assert_eq!(fs::read_to_string(repo.0.join("legacy.txt"))?, "kept\n");
    assert!(!tree.exists());
    assert!(run_git(&repo.0, &["branch", "--list", "cage/legacy"])?.is_empty());
    assert_clean(&ctx)
}
