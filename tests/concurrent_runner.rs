use anyhow::{ensure, Context, Result};
use git_cage::{
    adapter::CommandSpec,
    git::{self, run_git, worktree},
    runner::pty_worker::{PtySpawnConfig, PtyWorker},
};
use std::{
    collections::BTreeSet,
    fs,
    path::PathBuf,
    process::Command,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

const CAGE: &str = env!("CARGO_BIN_EXE_cage");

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
        for (key, value) in [
            ("core.autocrlf", "false"),
            ("user.name", "Cage Test"),
            ("user.email", "test@example.invalid"),
            ("commit.gpgsign", "false"),
        ] {
            run_git(&repo.0, &["config", key, value])?;
        }
        run_git(&repo.0, &["commit", "--allow-empty", "-m", "initial"])?;
        Ok(repo)
    }

    fn pty_config(&self, unix: &str, windows: &str) -> PtySpawnConfig {
        let (program, args) = shell_cmd(unix, windows);
        PtySpawnConfig {
            command: CommandSpec {
                program: program.into(),
                args: args.into_iter().map(str::to_owned).collect(),
                extra_env: vec![],
                rw_config_dirs: vec![],
            },
            cwd: self.0.clone(),
            env: vec![("PREFIX".into(), "received".into())],
            rows: 24,
            cols: 80,
            scrollback: git_cage::config::DEFAULT_SCROLLBACK,
        }
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn shell_cmd<'a>(unix: &'a str, windows: &'a str) -> (&'a str, Vec<&'a str>) {
    if cfg!(windows) {
        ("cmd", vec!["/d", "/v:on", "/c", windows])
    } else {
        ("sh", vec!["-c", unix])
    }
}

#[test]
fn concurrent_pty_workers_output_resize_exit_and_kill() -> Result<()> {
    let repo = TempRepo::new()?;
    let (dirty_tx, dirty_rx) = mpsc::channel();
    let (exit_tx, exit_rx) = mpsc::channel();
    let spawn = |id: &'static str, unix: &str, windows: &str| {
        let dtx = dirty_tx.clone();
        let etx = exit_tx.clone();
        PtyWorker::spawn(
            repo.pty_config(unix, windows),
            move || {
                let _ = dtx.send(id);
            },
            move |code| {
                let _ = etx.send((id, code));
            },
        )
    };
    let mut a = spawn("a", r#"printf '\033[32mready\033[0m\n'"#, "echo ready")?;
    let mut b = spawn(
        "b",
        r"printf 'one\ntwo\nthree\n'; exit 7",
        "echo one& echo two& echo three& exit /b 7",
    )?;
    let mut slow = spawn("slow", "exec sleep 30", "set /p line=")?;
    a.resize(31, 91)?;
    b.resize(31, 91)?;
    let parser_a = a.parser();
    let parser_b = b.parser();
    for parser in [&parser_a, &parser_b] {
        assert_eq!(parser.lock().unwrap().screen().size(), (31, 91));
    }

    assert_eq!(a.wait()?, 0);
    assert_eq!(b.wait()?, 7);
    let mut exits = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while exits.len() < 2 {
        exits.push(exit_rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))?);
    }
    exits.sort();
    assert_eq!(exits, vec![("a", 0), ("b", 7)]);

    let mut dirty = BTreeSet::new();
    while !dirty.contains("a") || !dirty.contains("b") {
        dirty.insert(dirty_rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))?);
    }
    {
        let guard_a = parser_a.lock().unwrap();
        assert!(guard_a.screen().contents().contains("ready"));
        #[cfg(unix)]
        assert_eq!(
            guard_a.screen().cell(0, 0).unwrap().fgcolor(),
            vt100::Color::Idx(2)
        );
    }
    let output_b = parser_b.lock().unwrap().screen().contents();
    assert!(output_b.contains("one") && output_b.contains("two") && output_b.contains("three"));
    assert!(!output_b.contains("received"));

    let start = Instant::now();
    slow.kill()?;
    assert!(slow.wait_timeout(Duration::from_secs(2))?.is_some());
    assert!(start.elapsed() < Duration::from_secs(2));
    Ok(())
}

#[test]
fn concurrent_detached_workers_complete_and_stop_independently() -> Result<()> {
    let repo = TempRepo::new()?;
    let ctx = git::discover(&repo.0)?;
    let start_task = |id: &str, unix: &str, windows: &str| -> Result<()> {
        let (program, args) = shell_cmd(unix, windows);
        let output = Command::new(CAGE)
            .current_dir(&repo.0)
            .args(["run", "--name", id, "--", program])
            .args(args)
            .output()?;
        ensure!(output.status.success(), "starting {id}: {output:?}");
        Ok(())
    };
    start_task("a", r"printf 'alpha-out\n'; exit 0", "echo alpha-out")?;
    start_task(
        "b",
        r"printf 'beta-out\n'; exit 9",
        "echo beta-out& exit /b 9",
    )?;
    start_task(
        "slow",
        "echo slow-started; exec sleep 30",
        "echo slow-started& set /p line=",
    )?;

    let wait_done = |id: &str| -> Result<worktree::WorktreeRecord> {
        let deadline = Instant::now() + Duration::from_secs(10);
        while worktree::is_task_active(&ctx, id)? {
            ensure!(Instant::now() < deadline, "task {id} still active");
            thread::sleep(Duration::from_millis(30));
        }
        worktree::load_metadata(&ctx, id)?.with_context(|| format!("missing metadata for {id}"))
    };
    let rec_a = wait_done("a")?;
    let rec_b = wait_done("b")?;
    assert_eq!(rec_a.last_exit_code, Some(0));
    assert!(!rec_a.killed);
    assert_eq!(rec_b.last_exit_code, Some(9));
    assert!(!rec_b.killed);

    let log_a = String::from_utf8_lossy(&worktree::read_log(&ctx, "a")?.context("missing log a")?)
        .into_owned();
    let log_b = String::from_utf8_lossy(&worktree::read_log(&ctx, "b")?.context("missing log b")?)
        .into_owned();
    assert!(log_a.contains("alpha-out") && !log_a.contains("beta-out"));
    assert!(log_b.contains("beta-out") && !log_b.contains("alpha-out"));

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let bytes = worktree::read_log(&ctx, "slow")?.unwrap_or_default();
        if String::from_utf8_lossy(&bytes).contains("slow-started") {
            break;
        }
        ensure!(Instant::now() < deadline, "slow task did not emit output");
        thread::sleep(Duration::from_millis(30));
    }
    assert!(worktree::is_task_active(&ctx, "slow")?);
    let stopped = Command::new(CAGE)
        .current_dir(&repo.0)
        .args(["stop", "slow"])
        .output()?;
    ensure!(stopped.status.success(), "stopping slow: {stopped:?}");
    assert!(!worktree::is_task_active(&ctx, "slow")?);
    let rec_slow = worktree::load_metadata(&ctx, "slow")?.context("missing metadata for slow")?;
    assert!(rec_slow.killed);
    assert_eq!(worktree::load_metadata(&ctx, "a")?, Some(rec_a));
    assert_eq!(worktree::load_metadata(&ctx, "b")?, Some(rec_b));
    Ok(())
}
