use super::*;
use crate::git::{tests::TempRepo, worktree::branch_name};

#[cfg(unix)]
#[test]
fn second_signal_terminates_child() -> Result<()> {
    use signal_hook::consts::{SIGHUP, SIGTERM};
    use std::{os::unix::process::ExitStatusExt, process::Command};
    const CHILD: &str = "CAGE_TEST_SIGNAL_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let old = SignalShutdown::new()?;
        let previous = Arc::clone(&old.flag);
        let ids = old.ids.clone();
        assert_eq!(ids.len(), 6);
        drop(old);
        for id in ids {
            assert!(!signal_hook::low_level::unregister(id));
        }
        let guard = SignalShutdown::new()?;
        signal_hook::low_level::raise(SIGTERM)?;
        assert!(guard.interrupted());
        assert!(!previous.load(Ordering::Acquire));
        signal_hook::low_level::raise(SIGHUP)?;
        panic!("second signal did not terminate child");
    }
    let repo = TempRepo::new()?;
    let status = Command::new(std::env::current_exe()?)
        .current_dir(&repo.0)
        .args([
            "--exact",
            "runner::test_support::second_signal_terminates_child",
        ])
        .env(CHILD, "1")
        .status()?;
    assert_eq!(status.signal(), Some(SIGHUP));
    Ok(())
}

pub fn dashboard_tasks(repo: &TempRepo) -> Result<TaskManager> {
    let (tx, rx) = mpsc::channel();
    let mut manager = TaskManager::new(tx);
    let (program, args) = if cfg!(windows) {
        (
            "cmd",
            vec!["/d", "/c", "echo \x1b[31mhello PTY\x1b[0m& set /p line="],
        )
    } else {
        (
            "sh",
            vec!["-c", r"printf '\033[31mhello PTY\033[0m\n'; read line"],
        )
    };
    manager.spawn_task(
        TaskSpec {
            id: "live".into(),
            agent_label: "local".into(),
            branch: branch_name("live"),
            base_commit: None,
            verify_timeout: DEFAULT_VERIFY_TIMEOUT,
            worktree_path: repo.0.clone(),
            port: 4000,
            command: CommandSpec {
                program: program.into(),
                args: args.into_iter().map(str::to_owned).collect(),
                extra_env: vec![],
                rw_config_dirs: vec![],
            },
            extra_env: vec![],
            verify_cmd: None,
            rows: 26,
            cols: 68,
        },
        None,
    )?;
    manager.register_existing_worktree(WorktreeMetadata {
        id: "idle".into(),
        branch: branch_name("idle"),
        base_commit: None,
        agent: None,
        path: repo.0.clone(),
        port: 4001,
        hydrated_copies: Vec::new(),
    });
    let parser = manager.tasks()[0].parser().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !parser
        .lock()
        .unwrap()
        .screen()
        .contents()
        .contains("hello PTY")
    {
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))?;
    }
    Ok(manager)
}
