use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

struct TempRepo(PathBuf);

impl TempRepo {
    fn new() -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "cage-wait-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path)?;
        let repo = Self(path);
        for args in [
            vec!["init", "-q"],
            vec!["config", "core.autocrlf", "false"],
            vec!["config", "user.name", "Test"],
            vec!["config", "user.email", "test@example.invalid"],
            vec!["config", "commit.gpgsign", "false"],
        ] {
            let status = Command::new("git")
                .current_dir(&repo.0)
                .args(args)
                .status()?;
            ensure!(status.success(), "git setup failed");
        }
        fs::write(repo.0.join("README.md"), "base\n")?;
        for args in [
            vec!["add", "README.md"],
            vec!["commit", "-q", "-m", "initial"],
        ] {
            let status = Command::new("git")
                .current_dir(&repo.0)
                .args(args)
                .status()?;
            ensure!(status.success(), "git commit failed");
        }
        Ok(repo)
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn cage(repo: &TempRepo) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cage"));
    cmd.current_dir(&repo.0);
    cmd
}

fn shell<'a>(unix: &'a str, windows: &'a str) -> (&'static str, Vec<&'a str>) {
    if cfg!(windows) {
        ("cmd", vec!["/C", windows])
    } else {
        ("sh", vec!["-c", unix])
    }
}

fn run_detached(repo: &TempRepo, id: &str, program: &str, args: &[&str]) -> Result<()> {
    let output = cage(repo)
        .args(["run", "--name", id, "--", program])
        .args(args)
        .output()?;
    ensure!(output.status.success(), "run {id} failed: {output:?}");
    Ok(())
}

fn wait_json(output: &Output) -> Result<Value> {
    serde_json::from_slice(&output.stdout).with_context(|| {
        format!(
            "parse wait json: stdout={}, stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

#[test]
fn wait_single_and_already_finished_returns_immediately_and_json() -> Result<()> {
    let repo = TempRepo::new()?;
    let (program, args) = shell("exit 0", "exit 0");
    run_detached(&repo, "demo", program, &args)?;

    let first = cage(&repo).args(["wait", "demo", "--json"]).output()?;
    ensure!(first.status.success(), "{first:?}");
    let value = wait_json(&first)?;
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["success"], true);
    assert_eq!(value["timed_out"], false);
    assert_eq!(value["tasks"][0]["id"], "demo");
    assert_eq!(value["tasks"][0]["exit_code"], 0);

    let start = Instant::now();
    let second = cage(&repo).args(["wait", "demo", "--json"]).output()?;
    ensure!(second.status.success(), "{second:?}");
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "re-wait should return immediately"
    );
    let again = wait_json(&second)?;
    assert_eq!(again["success"], true);
    assert_eq!(again["tasks"][0]["exit_code"], 0);
    Ok(())
}

#[test]
fn wait_all_with_require_all_vs_default_race() -> Result<()> {
    let repo = TempRepo::new()?;
    let (program, args) = shell("exit 0", "exit 0");
    run_detached(&repo, "passing", program, &args)?;
    let (program, args) = shell("exit 3", "exit 3");
    run_detached(&repo, "failing", program, &args)?;

    let default = cage(&repo).args(["wait", "--all", "--json"]).output()?;
    ensure!(default.status.success(), "{default:?}");
    let value = wait_json(&default)?;
    assert_eq!(value["success"], true);
    assert_eq!(value["succeeded"], 1);
    assert_eq!(value["failed"], 1);
    let tasks = value["tasks"].as_array().context("tasks array")?;
    let failed_task = tasks
        .iter()
        .find(|task| task["id"].as_str() == Some("failing"))
        .context("missing failing task")?;
    assert_eq!(failed_task["exit_code"], 3);
    assert_eq!(failed_task["success"], false);

    let strict = cage(&repo)
        .args(["wait", "--all", "--require-all", "--json"])
        .output()?;
    assert!(!strict.status.success(), "{strict:?}");
    let value = wait_json(&strict)?;
    assert_eq!(value["success"], false);
    assert_eq!(value["require_all"], true);
    assert_eq!(value["succeeded"], 1);
    assert_eq!(value["failed"], 1);
    Ok(())
}

#[test]
fn wait_unrun_spawn_task_fails_without_hanging() -> Result<()> {
    let repo = TempRepo::new()?;
    let spawned = cage(&repo).args(["spawn", "idle"]).output()?;
    ensure!(spawned.status.success(), "{spawned:?}");

    let start = Instant::now();
    let output = cage(&repo)
        .args(["wait", "idle", "--timeout", "5", "--json"])
        .output()?;
    assert!(!output.status.success(), "{output:?}");
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "wait should fail without waiting for timeout"
    );
    let value = wait_json(&output)?;
    assert_eq!(value["success"], false);
    assert_eq!(value["timed_out"], false);
    assert_eq!(value["tasks"][0]["failure_reason"], "Task has not run");
    Ok(())
}

#[test]
fn wait_timeout_emits_json_and_exits_nonzero() -> Result<()> {
    let repo = TempRepo::new()?;
    let (program, args) = shell("sleep 10", "ping -n 10 127.0.0.1 >nul");
    run_detached(&repo, "slow", program, &args)?;

    let output = cage(&repo)
        .args(["wait", "slow", "--timeout", "0", "--json"])
        .output()?;
    assert!(!output.status.success(), "{output:?}");
    let value = wait_json(&output)?;
    assert_eq!(value["timed_out"], true);
    assert_eq!(value["success"], false);

    let stopped = cage(&repo).args(["stop", "slow"]).output()?;
    ensure!(stopped.status.success(), "{stopped:?}");
    Ok(())
}

#[test]
fn wait_unknown_task_errors() -> Result<()> {
    let repo = TempRepo::new()?;
    let output = cage(&repo).args(["wait", "missing"]).output()?;
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Unknown task 'missing'"), "{stderr}");
    Ok(())
}

#[cfg(unix)]
#[test]
fn wait_sigterm_does_not_stop_background_task() -> Result<()> {
    let repo = TempRepo::new()?;
    run_detached(&repo, "term", "sh", &["-c", "sleep 30"])?;

    let mut waiter = cage(&repo)
        .args(["wait", "term"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    std::thread::sleep(Duration::from_millis(300));
    ensure!(
        waiter.try_wait()?.is_none(),
        "cage wait exited before SIGTERM"
    );
    let killed = Command::new("kill")
        .args(["-TERM", &waiter.id().to_string()])
        .status()?;
    ensure!(killed.success(), "kill -TERM failed");

    let start = Instant::now();
    let status = loop {
        if let Some(status) = waiter.try_wait()? {
            break status;
        }
        if start.elapsed() >= Duration::from_secs(5) {
            let _ = waiter.kill();
            let _ = waiter.wait();
            anyhow::bail!("cage wait did not exit after SIGTERM");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(!status.success(), "{status:?}");

    let list = cage(&repo).args(["list", "--fast", "--json"]).output()?;
    ensure!(list.status.success(), "{list:?}");
    let rows: Vec<Value> = serde_json::from_slice(&list.stdout).context("parse list json")?;
    let task = rows
        .iter()
        .find(|task| task["id"].as_str() == Some("term"))
        .context("missing term task")?;
    assert_eq!(task["state"], "ACTIVE");

    let stopped = cage(&repo).args(["stop", "term"]).output()?;
    ensure!(stopped.status.success(), "{stopped:?}");
    Ok(())
}
