use anyhow::Result;
use git_cage::{
    adapter::CommandSpec,
    event::{AppEvent, ConflictSnapshot, VerifyOutcome},
    git::{
        self, run_git,
        worktree::{branch_name, create_worktree, WorktreeMetadata},
    },
    observer::conflict::ConflictRadar,
    runner::{TaskManager, TaskSpec, TaskStatus},
    sandbox::SandboxTier,
    ui::{app::AppState, layout},
};
use ratatui::{backend::TestBackend, Terminal};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

struct TempRepo(PathBuf);

impl TempRepo {
    fn new() -> Result<Self> {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path =
            std::env::temp_dir().join(format!("cage-observer-{}-{stamp}", std::process::id()));
        fs::create_dir(&path)?;
        let repo = Self(path);
        run_git(&repo.0, &["init", "-q"])?;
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
    let mut manager = TaskManager::new(tx.clone());
    for id in ["task-b", "task-a"] {
        manager.register_existing_worktree(WorktreeMetadata {
            id: id.into(),
            branch: branch_name(id),
            agent: None,
            path: create_worktree(&ctx, id, None)?,
            port: 4000,
            hydrated_copies: Vec::new(),
        });
    }
    let _radar = ConflictRadar::start(manager.worktree_targets(), Duration::from_millis(100), tx)?;
    let next = || -> Result<ConflictSnapshot> {
        let AppEvent::ConflictSnapshot(snapshot) = rx.recv_timeout(Duration::from_secs(5))? else {
            panic!("unexpected event")
        };
        Ok(snapshot)
    };
    assert_eq!(next()?.changed_counts["task-a"], 0);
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
    terminal.draw(|frame| layout::render(frame, &state, manager.tasks()))?;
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
    let (tx, rx) = mpsc::channel();
    let mut manager = TaskManager::new(tx);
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
    for (id, exit, verify) in [
        ("pass", "exit 0", pass),
        ("fail", "exit 0", fail),
        ("skip", "exit 2", "echo unexpected > marker"),
    ] {
        manager.spawn_task(
            TaskSpec {
                id: id.into(),
                agent_label: "local".into(),
                branch: branch_name(id),
                worktree_path: repo.0.clone(),
                port: 4000,
                command: CommandSpec {
                    program: shell.into(),
                    args: vec![flag.into(), exit.into()],
                    extra_env: vec![],
                    rw_config_dirs: vec![],
                },
                extra_env: vec![
                    ("CAGE_TASK_ID".into(), id.into()),
                    ("CAGE_PORT".into(), "4000".into()),
                ],
                verify_cmd: Some(verify.into()),
                rows: 24,
                cols: 80,
            },
            None,
        )?;
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut finished = 0;
    while manager.any_running() || finished < 2 {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))? {
            AppEvent::ProcessExited { task_id, exit_code } => {
                manager.apply_process_exited(&task_id, exit_code);
                let task = manager.get(&task_id).unwrap();
                if task_id == "skip" {
                    assert_eq!(task.status, TaskStatus::Exited(2));
                    assert!(task.verify.is_none());
                } else {
                    assert_eq!(task.verify, Some(VerifyOutcome::Running));
                }
            }
            AppEvent::VerifyFinished { task_id, outcome } => {
                match (task_id.as_str(), &outcome) {
                    ("pass", VerifyOutcome::Passed { summary }) => assert_eq!(summary, "pass-4000"),
                    (
                        "fail",
                        VerifyOutcome::Failed {
                            exit_code: 7,
                            output,
                        },
                    ) => assert!(output.contains("boom-log")),
                    other => panic!("unexpected verification {other:?}"),
                }
                manager.apply_verify_finished(&task_id, outcome);
                finished += 1;
            }
            AppEvent::TerminalDirty(_) => {}
            other => panic!("unexpected event {other:?}"),
        }
    }
    assert!(!repo.0.join("marker").exists());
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
            .args(["run", "--no-tui", "--name", id]);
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
