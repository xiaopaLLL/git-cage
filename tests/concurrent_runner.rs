use anyhow::Result;
use git_cage::{
    adapter::CommandSpec,
    event::AppEvent,
    git::{run_git, worktree::branch_name},
    runner::{TaskManager, TaskSpec, TaskStatus},
};
use std::{
    collections::BTreeSet,
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

struct TempRepo(PathBuf);

impl TempRepo {
    fn new() -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "cage-runner-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path)?;
        let repo = Self(path);
        run_git(&repo.0, &["init", "-q"])?;
        run_git(&repo.0, &["config", "core.autocrlf", "false"])?;
        Ok(repo)
    }

    fn task(&self, id: &str, unix: &str, windows: &str) -> TaskSpec {
        let (program, args) = if cfg!(windows) {
            ("cmd", vec!["/d", "/v:on", "/c", windows])
        } else {
            ("sh", vec!["-c", unix])
        };
        TaskSpec {
            id: id.into(),
            agent_label: "local".into(),
            branch: branch_name(id),
            worktree_path: self.0.clone(),
            port: 4000,
            command: CommandSpec {
                program: program.into(),
                args: args.into_iter().map(str::to_owned).collect(),
                extra_env: vec![],
                rw_config_dirs: vec![],
            },
            extra_env: vec![("PREFIX".into(), "received".into())],
            base_commit: None,
            verify_cmd: None,
            verify_timeout: Duration::from_secs(300),
            rows: 24,
            cols: 80,
        }
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn concurrent_tasks_route_output_input_resize_and_exit() -> Result<()> {
    let repo = TempRepo::new()?;
    let (tx, rx) = mpsc::channel();
    let mut manager = TaskManager::new(tx);
    manager.spawn_task(
        repo.task(
            "a",
            r#"printf '\033[32mready\033[0m\n'; read line; echo "$PREFIX:$line""#,
            "echo \x1b[32mready\x1b[0m& set /p line=& echo !PREFIX!:!line!",
        ),
        None,
    )?;
    manager.spawn_task(
        repo.task(
            "b",
            r"printf 'one\ntwo\nthree\n'",
            "echo one& echo two& echo three",
        ),
        None,
    )?;
    manager.resize_all(31, 91);
    let a = manager.get("a").unwrap().parser().unwrap();
    let b = manager.get("b").unwrap().parser().unwrap();
    for parser in [&a, &b] {
        assert_eq!(parser.lock().unwrap().screen().size(), (31, 91));
    }

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut dirty = BTreeSet::new();
    let mut sent = false;
    // The reader and waiter are independent. Require both output and exit notifications.
    loop {
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))? {
            AppEvent::TerminalDirty(id) => {
                dirty.insert(id);
            }
            AppEvent::ProcessExited { task_id, exit_code } => {
                assert_eq!(exit_code, 0);
                manager.apply_process_exited(&task_id, exit_code);
            }
            other => panic!("Unexpected event {other:?}"),
        }
        if !sent
            && dirty.contains("a")
            && dirty.contains("b")
            && a.lock().unwrap().screen().contents().contains("ready")
        {
            assert!(manager.get("a").unwrap().is_running());
            manager.get("a").unwrap().write_input(b"hello\r")?;
            sent = true;
        }
        if !manager.any_running()
            && sent
            && a.lock()
                .unwrap()
                .screen()
                .contents()
                .contains("received:hello")
            && b.lock().unwrap().screen().contents().contains("three")
        {
            break;
        }
    }
    let output = b.lock().unwrap().screen().contents();
    assert!(output.contains("one") && output.contains("two"));
    assert!(!output.contains("received"));
    for task in manager.tasks() {
        assert_eq!(task.status, TaskStatus::Exited(0));
        assert!(task.finished_at.is_some());
    }
    Ok(())
}

#[test]
fn terminate_all_kills_promptly_and_late_exit_preserves_status() -> Result<()> {
    let repo = TempRepo::new()?;
    let (tx, rx) = mpsc::channel();
    let mut manager = TaskManager::new(tx);
    manager.spawn_task(repo.task("slow", "exec sleep 30", "set /p line="), None)?;
    let start = Instant::now();
    manager.terminate_all();
    assert_eq!(manager.tasks()[0].status, TaskStatus::Killed);
    let deadline = start + Duration::from_secs(2);
    loop {
        if let AppEvent::ProcessExited { task_id, exit_code } =
            rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))?
        {
            assert_eq!(task_id, "slow");
            manager.apply_process_exited(&task_id, exit_code);
            break;
        }
    }
    assert!(start.elapsed() < Duration::from_secs(2));
    assert_eq!(manager.tasks()[0].status, TaskStatus::Killed);
    Ok(())
}
