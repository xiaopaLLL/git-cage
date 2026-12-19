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
                sandbox_tier: None,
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
    use anyhow::{ensure, Context};
    use std::{
        os::unix::{fs::PermissionsExt, process::ExitStatusExt},
        process::{Child, Output, Stdio},
        thread,
        time::Instant,
    };

    fn cage(repo: &TempRepo) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_cage"));
        cmd.current_dir(&repo.0).stderr(Stdio::piped());
        cmd
    }

    // Run the real git. Its synchronous discovery calls let us deliver a signal
    // while the launcher is waiting for git or for the worker's LEASED reply.
    fn signal_at(repo: &TempRepo, phase: &str) -> Result<Command> {
        let bin = repo.0.join("bin");
        fs::create_dir(&bin)?;
        let shim = bin.join("git");
        fs::write(
            &shim,
            r#"#!/bin/sh
set -eu
case "$CAGE_PHASE:$1:${2-}" in
    double:rev-parse:--show-toplevel) kill -TERM "$PPID" ;;
    double:worktree:list) kill -HUP "$PPID" ;;
    create:worktree:add) kill -TERM "$PPID" ;;
    *:rev-parse:--show-toplevel)
        if [ ! -f "$LAUNCHER" ]; then
            echo "$PPID" > "$LAUNCHER"
        elif [ "$CAGE_PHASE" = worker ]; then
            kill -TERM "$PPID"
        elif [ "$CAGE_PHASE" = batch ] && [ ! -f "$FIRST" ]; then
            echo "$PPID" > "$FIRST"
        else
            read -r launcher < "$LAUNCHER"
            kill -TERM "$launcher"
        fi ;;
esac
exec "$REAL_GIT" "$@"
"#,
        )?;
        fs::set_permissions(shim, fs::Permissions::from_mode(0o700))?;
        let path = std::env::var_os("PATH").context("Missing PATH")?;
        let mut cmd = cage(repo);
        cmd.env("REAL_GIT", which::which("git")?)
            .env("CAGE_PHASE", phase)
            .env("LAUNCHER", repo.0.join("launcher"))
            .env("FIRST", repo.0.join("first"))
            .env(
                "PATH",
                std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path)))?,
            );
        Ok(cmd)
    }

    fn assert_idle(ctx: &git::RepoContext, id: &str) -> Result<()> {
        assert!(!worktree::is_task_active(ctx, id)?, "{id} still leased");
        assert!(!worktree::stop_path(ctx, id)?.try_exists()?);
        assert!(!worktree::worker_job_path(ctx, id)?.try_exists()?);
        assert!(!ctx.cage_dir.join("tmp").join(id).try_exists()?);
        Ok(())
    }

    fn assert_killed(ctx: &git::RepoContext, id: &str) -> Result<()> {
        assert_idle(ctx, id)?;
        let task = worktree::load_metadata(ctx, id)?.context("Missing killed task")?;
        assert!(task.path.is_dir() && task.has_run && task.killed);
        assert!(task.started_at_ms.is_some() && task.finished_at_ms.is_some());
        assert!(
            task.last_verify.is_none() && task.last_error.is_none(),
            "{task:?}"
        );
        Ok(())
    }

    fn assert_interrupted(output: &Output) {
        assert!(
            !output.status.success() && output.status.signal().is_none(),
            "{output:?}"
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("Interrupted by signal"),
            "{output:?}"
        );
    }

    fn wait_for<T>(what: &Path, mut probe: impl FnMut() -> Result<Option<T>>) -> Result<T> {
        let start = Instant::now();
        loop {
            if let Some(value) = probe()? {
                return Ok(value);
            }
            ensure!(
                start.elapsed() < Duration::from_secs(5),
                "Timed out waiting for {}",
                what.display()
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_for_pid(file: &Path) -> Result<u32> {
        wait_for(file, || {
            if let Ok(text) = fs::read_to_string(file) {
                if let Some((_, pid)) = text.trim().split_once('=') {
                    return Ok(Some(pid.parse()?));
                }
            }
            Ok(None)
        })
    }

    fn assert_reaped(pid: u32) -> Result<()> {
        let start = Instant::now();
        while Command::new("kill")
            .args(["-0", &pid.to_string()])
            .output()?
            .status
            .success()
        {
            if start.elapsed() >= Duration::from_secs(1) {
                let ps = Command::new("ps")
                    .args(["-o", "pid,ppid,pgid,stat", "-p", &pid.to_string()])
                    .output()?;
                anyhow::bail!(
                    "Child {pid} still alive: {}",
                    String::from_utf8_lossy(&ps.stdout)
                );
            }
            thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    fn terminate(mut cage: Child) -> Result<Output> {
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
        Ok(cage.wait_with_output()?)
    }

    #[test]
    fn sigterm_while_reading_prompt_does_not_wait_for_eof() -> Result<()> {
        let repo = TempRepo::new()?;
        let fifo = repo.0.join("prompt");
        ensure!(Command::new("mkfifo").arg(&fifo).status()?.success());
        let child = cage(&repo)
            .args(["run", "--wait", "--prompt-file"])
            .arg(&fifo)
            .args(["--", "true"])
            .spawn()?;
        // Opening the writer synchronizes with the reader. Keep it open across SIGTERM.
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = tx.send(fs::OpenOptions::new().write(true).open(&fifo));
        });
        let _writer = rx.recv_timeout(Duration::from_secs(5))??;
        assert_interrupted(&terminate(child)?);
        assert!(!repo.0.join(".cage").exists());
        Ok(())
    }

    #[test]
    fn sigterm_during_creation_rolls_back_before_launch() -> Result<()> {
        let repo = TempRepo::new()?;
        let output = signal_at(&repo, "create")?
            .args(["run", "--wait", "--name", "early", "--", "true"])
            .output()?;
        assert_interrupted(&output);
        let ctx = git::discover(&repo.0)?;
        assert_idle(&ctx, "early")?;
        assert!(worktree::existing_task_ids(&ctx)?.is_empty());
        assert_eq!(worktree::list_worktrees(&ctx)?.len(), 1);
        Ok(())
    }

    #[test]
    fn second_signal_during_discovery_takes_default_action() -> Result<()> {
        let repo = TempRepo::new()?;
        // Use a linked checkout so discovery makes both rev-parse and worktree list calls.
        let linked = repo.0.join("linked");
        run_git(
            &repo.0,
            &[
                "worktree",
                "add",
                "--detach",
                linked.to_str().context("Invalid linked path")?,
            ],
        )?;
        let output = signal_at(&repo, "double")?
            .current_dir(&linked)
            .args(["run", "--wait", "--", "true"])
            .output()?;
        assert_eq!(output.status.signal(), Some(signal_hook::consts::SIGHUP));
        assert!(!repo.0.join(".cage").exists());
        Ok(())
    }

    #[test]
    fn sigterm_during_second_handoff_stops_batch_and_rolls_back_pending() -> Result<()> {
        let repo = TempRepo::new()?;
        fs::write(
            repo.0.join(".cage.toml"),
            r#"
[adapters.local]
program = "sh"
args = ["-c", "exec sleep 30", "{prompt}"]
"#,
        )?;
        let output = signal_at(&repo, "batch")?
            .args([
                "run",
                "--wait",
                "--name",
                "batch",
                "-a",
                "local,local,local",
                "-p",
                "test",
                "--unsafe-auto-approve",
            ])
            .output()?;
        assert_interrupted(&output);
        let ctx = git::discover(&repo.0)?;
        assert_killed(&ctx, "batch-local-1")?;
        assert_killed(&ctx, "batch-local-2")?;
        assert_idle(&ctx, "batch-local-3")?;
        assert!(!worktree::existing_task_ids(&ctx)?.contains("batch-local-3"));
        Ok(())
    }

    #[test]
    fn worker_sigterm_before_leased_acknowledges_killed_attempt_without_spawning() -> Result<()> {
        let repo = TempRepo::new()?;
        let output = signal_at(&repo, "worker")?
            .args([
                "run",
                "--wait",
                "--name",
                "early",
                "--",
                "touch",
                "unexpected",
            ])
            .output()?;
        assert!(!output.status.success());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("was stopped (killed)"),
            "{output:?}"
        );
        let ctx = git::discover(&repo.0)?;
        assert_killed(&ctx, "early")?;
        assert!(!ctx.worktrees_dir.join("early").join("unexpected").exists());
        Ok(())
    }

    #[test]
    fn sigterm_during_resume_handoff_preserves_checkout() -> Result<()> {
        let repo = TempRepo::new()?;
        let ctx = git::discover(&repo.0)?;
        let seed = cage(&repo)
            .args(["run", "--wait", "--name", "keep", "--", "touch", "keep.txt"])
            .output()?;
        ensure!(seed.status.success(), "{seed:?}");
        let output = signal_at(&repo, "resume")?
            .args(["run", "--wait", "-r", "keep", "--", "sleep", "30"])
            .output()?;
        assert_interrupted(&output);
        assert_killed(&ctx, "keep")?;
        assert!(ctx.worktrees_dir.join("keep").join("keep.txt").is_file());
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
        let output = terminate(cage)?;
        assert_reaped(pid)?;
        assert_interrupted(&output);
        assert_killed(&ctx, "sigterm-test")
    }

    #[test]
    fn sigterm_during_auto_verify_reaps_child() -> Result<()> {
        let repo = TempRepo::new()?;
        let ctx = git::discover(&repo.0)?;
        let child = cage(&repo)
            .args([
                "run",
                "--wait",
                "--name",
                "verify-term",
                "--verify",
                r#"sleep 30 & echo "VPID=$!" > vpid.txt; wait"#,
                "--",
                "true",
            ])
            .spawn()?;
        let pid = wait_for_pid(&ctx.worktrees_dir.join("verify-term").join("vpid.txt"))?;
        let output = terminate(child)?;
        assert_interrupted(&output);
        assert_reaped(pid)?;
        assert_killed(&ctx, "verify-term")
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn detached_task_survives_launcher_exit_and_sigterm_to_logs() -> Result<()> {
        let repo = TempRepo::new()?;
        let ctx = git::discover(&repo.0)?;
        let started = cage(&repo)
            .args([
                "run",
                "--name",
                "detached",
                "--",
                "sh",
                "-c",
                r#"sleep 30 & echo "PID=$!" > pid.txt; echo READY; wait"#,
            ])
            .output()?;
        ensure!(started.status.success(), "{started:?}");
        let pid = wait_for_pid(&ctx.worktrees_dir.join("detached").join("pid.txt"))?;
        assert!(worktree::is_task_active(&ctx, "detached")?);

        let logs = cage(&repo)
            .args(["logs", "-f", "detached"])
            .stdout(Stdio::piped())
            .spawn()?;
        // The initial log flush precedes signal registration in logs -f.
        let status = Path::new("/proc")
            .join(logs.id().to_string())
            .join("status");
        wait_for(&status, || {
            let contents = fs::read_to_string(&status)?;
            let mask = contents
                .lines()
                .find_map(|line| line.strip_prefix("SigCgt:"))
                .context("Missing caught signal mask")?;
            // SIGINT is installed after both SIGTERM callbacks.
            let ready = (1u64 << (signal_hook::consts::SIGTERM - 1))
                | (1u64 << (signal_hook::consts::SIGINT - 1));
            Ok((u64::from_str_radix(mask.trim(), 16)? & ready == ready).then_some(()))
        })?;
        let output = terminate(logs)?;
        ensure!(output.status.success(), "{output:?}");
        assert!(worktree::is_task_active(&ctx, "detached")?);
        assert!(!worktree::stop_sentinel_exists(&ctx, "detached"));
        assert!(Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()?
            .success());
        let stopped = cage(&repo).args(["stop", "detached"]).output()?;
        ensure!(stopped.status.success(), "{stopped:?}");
        assert_reaped(pid)?;
        assert_killed(&ctx, "detached")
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
