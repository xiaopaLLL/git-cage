use anyhow::Result;
use git_cage::{
    event::{AppEvent, ConflictSnapshot, VerifyOutcome},
    git::{
        self, run_git,
        worktree::{self, branch_name, create_worktree, WorktreeMetadata, WorktreeRecord},
    },
    observer::conflict::ConflictRadar,
    runner::TaskManager,
    sandbox::SandboxTier,
    ui::{app::AppState, layout},
};
use ratatui::{backend::TestBackend, Terminal};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

struct TempRepo(PathBuf);

impl TempRepo {
    fn new() -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "cage-observer-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path)?;
        let repo = Self(path);
        run_git(&repo.0, &["init", "-q"])?;
        run_git(&repo.0, &["config", "core.autocrlf", "false"])?;
        fs::write(repo.0.join("shared.txt"), "base")?;
        run_git(&repo.0, &["add", "shared.txt"])?;
        run_git(
            &repo.0,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--no-gpg-sign",
                "-m",
                "initial",
            ],
        )?;
        Ok(repo)
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn conflict_radar_detects_overlapping_edits_and_updates_ui_state() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = git::discover(&repo.0)?;
    let (tx, rx) = mpsc::channel();
    let mut manager = TaskManager::new();
    let mut snapshots = Vec::new();
    for id in ["task-b", "task-a"] {
        let path = create_worktree(&ctx, id, None)?;
        fs::create_dir(path.join("assets"))?;
        fs::write(path.join("assets").join("local"), "copy")?;
        #[cfg(unix)]
        std::os::unix::fs::symlink("shared.txt", path.join("linked"))?;
        #[cfg(not(unix))]
        fs::write(path.join("linked"), "link placeholder")?;
        snapshots.push(git_cage::runner::TaskSnapshot {
            active: false,
            worktree_exists: true,
            record: WorktreeRecord {
                last_exit_code: None,
                race: false,
                verify_fingerprint: None,
                last_verify: None,
                hydrated_symlinks: vec!["linked".into()],
                killed: false,
                has_run: false,
                verify_cmd: None,
                verify_timeout_secs: None,
                last_error: None,
                started_at_ms: None,
                finished_at_ms: None,
                task: WorktreeMetadata {
                    id: id.into(),
                    branch: branch_name(id),
                    agent: None,
                    base_commit: Some(run_git(&repo.0, &["rev-parse", "HEAD"])?),
                    path,
                    port: 4000,
                    hydrated_copies: vec![Path::new(".").join("assets")],
                },
            },
        });
    }
    manager.apply_snapshots(&snapshots);
    let _radar = ConflictRadar::start(manager.worktree_targets(), Duration::from_millis(100), tx)?;
    let next = || -> Result<ConflictSnapshot> {
        let AppEvent::ConflictSnapshot(snapshot) = rx.recv_timeout(Duration::from_secs(5))? else {
            panic!("unexpected event")
        };
        Ok(snapshot)
    };
    let initial = next()?;
    assert!(initial.conflicts.is_empty());
    assert_eq!(initial.changed_counts["task-a"], 0);
    assert_eq!(initial.changed_counts["task-b"], 0);
    let shared = Path::new("shared.txt");
    fs::write(
        manager.get("task-a").unwrap().worktree_path.join(shared),
        "a",
    )?;
    let single = next()?;
    assert_eq!(single.changed_counts["task-a"], 1);
    assert!(single.conflicts.is_empty());
    let b = manager.get("task-b").unwrap().worktree_path.join(shared);
    fs::write(&b, "b")?;
    let both = next()?;
    assert_eq!(both.conflicts[shared], ["task-a", "task-b"]);
    let mut state = AppState::new(SandboxTier::Disabled);
    manager.apply_conflict_snapshot(&both);
    state.apply_conflict_snapshot(&both);
    assert_eq!(state.conflict_count, 1);
    assert!(manager
        .tasks()
        .iter()
        .all(|t| t.has_conflict && t.changed_files == 1));
    let mut terminal = Terminal::new(TestBackend::new(100, 30))?;
    terminal.draw(|frame| layout::render(frame, &mut state, manager.tasks()))?;
    let screen: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(screen.contains("Conflicts: 1") && screen.contains("shared.txt"));
    fs::write(b, "base")?;
    let cleared = next()?;
    manager.apply_conflict_snapshot(&cleared);
    state.apply_conflict_snapshot(&cleared);
    assert_eq!(state.conflict_count, 0);
    assert!(manager.tasks().iter().all(|t| !t.has_conflict));
    Ok(())
}

#[test]
fn auto_verifier_runs_on_zero_exit_and_skips_nonzero() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = git::discover(&repo.0)?;
    let (shell, flag, pass, fail) = if cfg!(windows) {
        (
            "cmd",
            "/C",
            "echo first& echo %CAGE_TASK_ID%-%CAGE_PORT%",
            "echo boom-log >&2 & exit 7",
        )
    } else {
        (
            "sh",
            "-c",
            "echo first; echo $CAGE_TASK_ID-$CAGE_PORT; echo",
            "echo boom-log >&2; exit 7",
        )
    };
    let run = |id: &str, exit: &str, verify: &str| -> Result<std::process::Output> {
        Ok(Command::new(env!("CARGO_BIN_EXE_cage"))
            .current_dir(&repo.0)
            .args([
                "run", "--wait", "--name", id, "--verify", verify, "--", shell, flag, exit,
            ])
            .output()?)
    };

    let pass_out = run("pass", "exit 0", pass)?;
    assert!(pass_out.status.success(), "{pass_out:?}");
    let pass_rec = worktree::load_metadata(&ctx, "pass")?.unwrap();
    assert_eq!(pass_rec.last_exit_code, Some(0));
    assert_eq!(
        pass_rec.last_verify,
        Some(VerifyOutcome::Passed {
            summary: format!("pass-{}", pass_rec.port),
        })
    );

    let fail_out = run("fail", "exit 0", fail)?;
    assert!(!fail_out.status.success(), "{fail_out:?}");
    let fail_rec = worktree::load_metadata(&ctx, "fail")?.unwrap();
    assert_eq!(fail_rec.last_exit_code, Some(0));
    assert!(matches!(
        fail_rec.last_verify,
        Some(VerifyOutcome::Failed {
            exit_code: 7,
            ref output,
        }) if output.contains("boom-log")
    ));

    let skip_out = run("skip", "exit 2", "echo unexpected > marker")?;
    assert!(!skip_out.status.success(), "{skip_out:?}");
    let skip_rec = worktree::load_metadata(&ctx, "skip")?.unwrap();
    assert_eq!(skip_rec.last_exit_code, Some(2));
    assert!(skip_rec.last_verify.is_none());
    assert!(!skip_rec.path.join("marker").exists());
    Ok(())
}

#[test]
fn cli_headless_verify_pass_and_fail() -> Result<()> {
    let repo = TempRepo::new()?;
    let (agent, pass, fail, config) = if cfg!(windows) {
        (
            ["cmd", "/C", "echo agent-done"],
            "echo ok-verify",
            "echo bad-verify >&2 & exit 5",
            "echo %CAGE_TASK_ID%-%CAGE_PORT%",
        )
    } else {
        (
            ["sh", "-c", "echo agent-done"],
            "sh -c 'echo ok-verify'",
            "sh -c 'echo bad-verify >&2; exit 5'",
            "echo $CAGE_TASK_ID-$CAGE_PORT",
        )
    };
    fs::write(repo.0.join(".cage.toml"), format!("verify = '{config}'"))?;
    let run = |id: &str, verify: Option<&str>| -> Result<(bool, String)> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_cage"));
        cmd.current_dir(&repo.0)
            .args(["run", "--wait", "--name", id]);
        if let Some(check) = verify {
            cmd.args(["--verify", check]);
        }
        let output = cmd.arg("--").args(agent).output()?;
        Ok((
            output.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        ))
    };
    let (ok, log) = run("verify-ok", Some(pass))?;
    assert!(ok && log.contains("ok-verify"), "{log}");
    let (ok, log) = run("verify-bad", Some(fail))?;
    assert!(
        !ok && log.contains("bad-verify") && log.contains("Verify failed with exit code 5"),
        "{log}"
    );
    let (ok, log) = run("fallback", None)?;
    let ctx = git::discover(&repo.0)?;
    let fallback = git::worktree::list_metadata(&ctx)?
        .into_iter()
        .find(|task| task.id == "fallback")
        .unwrap();
    assert!(
        ok && log.contains(&format!("fallback-{}", fallback.port)),
        "{log}"
    );
    Ok(())
}

#[test]
fn radar_tracks_clean_commits_and_deduplicates_later_edits() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = git::discover(&repo.0)?;
    let mut manager = TaskManager::new();
    let shared = Path::new("shared.txt");
    for id in ["task-b", "task-a"] {
        let task = WorktreeMetadata {
            id: id.into(),
            branch: branch_name(id),
            agent: None,
            base_commit: Some(run_git(&repo.0, &["rev-parse", "HEAD"])?),
            path: create_worktree(&ctx, id, None)?,
            port: 4000,
            hydrated_copies: Vec::new(),
        };
        fs::write(task.path.join(shared), id)?;
        run_git(&task.path, &["add", "shared.txt"])?;
        run_git(
            &task.path,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--no-gpg-sign",
                "-m",
                "edit",
            ],
        )?;
        assert!(run_git(&task.path, &["status", "--porcelain"])?.is_empty());
        manager.register_existing_worktree(task);
    }
    let targets = manager.worktree_targets();
    let snapshot = git_cage::observer::conflict::scan_worktrees(&targets);
    assert_eq!(snapshot.changed_counts["task-a"], 1);
    assert_eq!(snapshot.changed_counts["task-b"], 1);
    assert_eq!(snapshot.conflicts[shared], ["task-a", "task-b"]);
    let path = &manager.get("task-a").unwrap().worktree_path;
    fs::write(path.join(shared), "edit again")?;
    fs::write(path.join("extra file"), "new")?;
    let snapshot = git_cage::observer::conflict::scan_worktrees(&targets);
    assert_eq!(snapshot.changed_counts["task-a"], 2);
    assert_eq!(snapshot.conflicts[shared], ["task-a", "task-b"]);
    Ok(())
}

#[cfg(unix)]
#[test]
fn cli_timeout_overrides_verify_table() -> Result<()> {
    let repo = TempRepo::new()?;
    fs::write(
        repo.0.join(".cage.toml"),
        "[verify]\ncommand = 'sleep 2'\ntimeout_secs = 30\n",
    )?;
    let output = Command::new(env!("CARGO_BIN_EXE_cage"))
        .current_dir(&repo.0)
        .args(["run", "--wait", "--verify-timeout", "0", "--", "true"])
        .output()?;
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Verification timed out after 0s"),
        "{output:?}"
    );
    Ok(())
}

#[cfg(unix)]
mod process_cleanup {
    use super::*;
    use anyhow::ensure;
    use std::{process::Stdio, thread, time::Instant};

    fn wait_for_pid(file: &Path) -> Result<u32> {
        let start = Instant::now();
        loop {
            if let Ok(text) = fs::read_to_string(file) {
                if let Some((_, pid)) = text.trim().split_once('=') {
                    return Ok(pid.parse()?);
                }
            }
            ensure!(
                start.elapsed() < Duration::from_secs(5),
                "No PID in {}",
                file.display()
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn assert_reaped(pid: u32) -> Result<()> {
        let start = Instant::now();
        while Command::new("kill")
            .args(["-0", &pid.to_string()])
            .output()?
            .status
            .success()
        {
            ensure!(
                start.elapsed() < Duration::from_secs(1),
                "Child {pid} still alive"
            );
            thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    #[test]
    fn sigterm_reaps_headless_pty_grandchild() -> Result<()> {
        let repo = TempRepo::new()?;
        let ctx = git::discover(&repo.0)?;
        let mut cage = Command::new(env!("CARGO_BIN_EXE_cage"))
            .current_dir(&repo.0)
            .args([
                "run",
                "--wait",
                "--name",
                "sigterm-test",
                "--",
                "sh",
                "-c",
                r#"sleep 30 & echo "GRANDCHILD=$!" > pid.txt; wait"#,
            ])
            .stderr(Stdio::piped())
            .spawn()?;
        let pid = match wait_for_pid(&ctx.worktrees_dir.join("sigterm-test").join("pid.txt")) {
            Ok(pid) => pid,
            Err(error) => {
                let _ = cage.kill();
                let output = cage.wait_with_output()?;
                return Err(error.context(format!("cage startup failed: {output:?}")));
            }
        };
        let start = Instant::now();
        assert!(Command::new("kill")
            .args(["-TERM", &cage.id().to_string()])
            .status()?
            .success());
        while cage.try_wait()?.is_none() {
            if start.elapsed() >= Duration::from_secs(3) {
                let _ = cage.kill();
                let _ = cage.wait();
                panic!("cage did not exit on SIGTERM");
            }
            thread::sleep(Duration::from_millis(10));
        }
        let output = cage.wait_with_output()?;
        assert_reaped(pid)?;
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("Interrupted by signal"),
            "{output:?}"
        );
        Ok(())
    }

    #[test]
    fn verify_timeout_reaps_background_child() -> Result<()> {
        use git_cage::observer::verifier::run_verify_with_options;
        let repo = TempRepo::new()?;
        let start = Instant::now();
        let outcome = run_verify_with_options(
            &repo.0,
            r#"sh -c 'sleep 30 & echo "VPID=$!"; wait'"#,
            &[],
            Duration::from_millis(400),
            &std::sync::atomic::AtomicBool::new(false),
        );
        assert!(start.elapsed() < Duration::from_secs(2));
        let VerifyOutcome::Failed {
            exit_code: -1,
            output,
        } = outcome
        else {
            panic!("{outcome:?}")
        };
        assert!(output.contains("timed out"), "{output}");
        let pid = output
            .lines()
            .find_map(|line| line.strip_prefix("VPID="))
            .unwrap()
            .parse()?;
        assert_reaped(pid)
    }

    #[test]
    fn stop_cancels_active_verification_and_reaps_child() -> Result<()> {
        let repo = TempRepo::new()?;
        let ctx = git::discover(&repo.0)?;
        let output = Command::new(env!("CARGO_BIN_EXE_cage"))
            .current_dir(&repo.0)
            .args([
                "run",
                "--name",
                "ver-stop",
                "--verify",
                r#"sleep 30 & echo "VPID=$!" > vpid.txt; wait"#,
                "--",
                "true",
            ])
            .output()?;
        ensure!(output.status.success(), "{output:?}");
        let pid = wait_for_pid(&ctx.worktrees_dir.join("ver-stop").join("vpid.txt"))?;
        let start = Instant::now();
        let stopped = Command::new(env!("CARGO_BIN_EXE_cage"))
            .current_dir(&repo.0)
            .args(["stop", "ver-stop"])
            .output()?;
        ensure!(stopped.status.success(), "{stopped:?}");
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(!worktree::is_task_active(&ctx, "ver-stop")?);
        assert!(worktree::load_metadata(&ctx, "ver-stop")?.unwrap().killed);
        assert_reaped(pid)
    }

    #[test]
    fn verify_cancel_joins_and_reaps_background_child() -> Result<()> {
        use git_cage::observer::verifier::run_verify_with_options;
        use std::sync::{atomic::AtomicBool, Arc};

        let repo = TempRepo::new()?;
        let pre_cancelled = AtomicBool::new(true);
        let outcome = run_verify_with_options(
            &repo.0,
            "echo unexpected > marker",
            &[],
            Duration::from_secs(30),
            &pre_cancelled,
        );
        assert!(
            matches!(outcome, VerifyOutcome::Failed { exit_code: -1, output } if output.contains("cancelled"))
        );
        assert!(!repo.0.join("marker").exists());

        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let path = repo.0.clone();
        let handle = thread::spawn(move || {
            run_verify_with_options(
                &path,
                r#"sleep 30 & echo "VPID=$!" > pid.txt; wait"#,
                &[],
                Duration::from_secs(30),
                &flag,
            )
        });
        let pid = wait_for_pid(&repo.0.join("pid.txt"))?;
        let start = Instant::now();
        cancel.store(true, Ordering::Release);
        let outcome = handle.join().unwrap();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(
            matches!(outcome, VerifyOutcome::Failed { exit_code: -1, output } if output.contains("cancelled"))
        );
        assert_reaped(pid)
    }
}
