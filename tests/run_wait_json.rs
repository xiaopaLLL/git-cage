use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

struct TempRepo(PathBuf);

impl TempRepo {
    fn new() -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "cage-run-wait-json-{}-{}",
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

fn parse_json(output: &Output) -> Result<Value> {
    serde_json::from_slice(&output.stdout).with_context(|| {
        format!(
            "parse json: stdout={}, stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

#[test]
fn run_wait_json_emits_only_valid_json_on_stdout_without_logs() -> Result<()> {
    let repo = TempRepo::new()?;
    let (program, args): (&str, Vec<&str>) = if cfg!(windows) {
        (
            "powershell",
            vec![
                "-NoProfile",
                "-Command",
                "$e=[char]27; [Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); Write-Output ($e+'[31mNOISY 你好'+$e+'[0m')",
            ],
        )
    } else {
        ("sh", vec!["-c", r#"printf '\033[31mNOISY 你好\033[0m\n'"#])
    };

    let output = cage(&repo)
        .args(["run", "--name", "j1", "--wait", "--json", "--"])
        .arg(program)
        .args(args)
        .output()?;
    ensure!(output.status.success(), "{output:?}");

    let stdout = String::from_utf8(output.stdout.clone())?;
    assert!(!stdout.contains('\x1b'), "{stdout:?}");
    assert!(!stdout.contains("\\u001b"), "{stdout:?}");
    assert!(!stdout.contains("NOISY"), "{stdout:?}");
    assert!(!stdout.contains("verify_cmd"), "{stdout}");

    let value = parse_json(&output)?;
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["success"], true);
    assert_eq!(value["tasks"][0]["id"], "j1");
    assert_eq!(value["tasks"][0]["exit_code"], 0);
    assert_eq!(value["tasks"][0]["verify"], "-");
    assert!(value["tasks"][0].get("verify_cmd").is_none(), "{value}");
    Ok(())
}

#[test]
fn run_wait_json_failure_still_prints_valid_json_and_exits_nonzero() -> Result<()> {
    let repo = TempRepo::new()?;
    let (program, args) = shell("exit 7", "exit 7");
    let output = cage(&repo)
        .args(["run", "--name", "fail7", "--wait", "--json", "--"])
        .arg(program)
        .args(args)
        .output()?;
    assert!(!output.status.success(), "{output:?}");

    let value = parse_json(&output)?;
    assert_eq!(value["success"], false);
    assert_eq!(value["tasks"][0]["exit_code"], 7);
    let reason = value["tasks"][0]["failure_reason"]
        .as_str()
        .context("missing failure_reason")?;
    assert!(reason.contains('7'), "{reason}");
    Ok(())
}

#[test]
fn run_wait_json_multi_agent_default_vs_require_all() -> Result<()> {
    let repo = TempRepo::new()?;
    let config = if cfg!(windows) {
        r#"
[adapters.ok]
program = "cmd"
args = ["/d", "/c", "exit 0"]
[adapters.bad]
program = "cmd"
args = ["/d", "/c", "exit 2"]
"#
    } else {
        r#"
[adapters.ok]
program = "sh"
args = ["-c", "exit 0"]
[adapters.bad]
program = "sh"
args = ["-c", "exit 2"]
"#
    };
    fs::write(repo.0.join(".cage.toml"), config)?;

    let default = cage(&repo)
        .args([
            "run",
            "-a",
            "ok,bad",
            "-p",
            "test",
            "--wait",
            "--json",
            "--unsafe-auto-approve",
        ])
        .output()?;
    ensure!(default.status.success(), "{default:?}");
    let value = parse_json(&default)?;
    assert_eq!(value["success"], true);
    assert_eq!(value["succeeded"], 1);
    assert_eq!(value["failed"], 1);
    assert_eq!(value["require_all"], false);

    let strict = cage(&repo)
        .args([
            "run",
            "-a",
            "ok,bad",
            "-p",
            "test",
            "--wait",
            "--json",
            "--require-all",
            "--unsafe-auto-approve",
        ])
        .output()?;
    assert!(!strict.status.success(), "{strict:?}");
    let value = parse_json(&strict)?;
    assert_eq!(value["success"], false);
    assert_eq!(value["require_all"], true);
    Ok(())
}

#[test]
fn run_json_flag_conflicts() -> Result<()> {
    let repo = TempRepo::new()?;
    for args in [
        vec!["run", "--wait", "--json", "--plain"],
        vec!["run", "--wait", "--json", "--raw"],
        vec!["run", "--ui", "--json"],
        vec!["run", "--require-all"],
    ] {
        let output = cage(&repo).args(&args).output()?;
        assert!(!output.status.success(), "{args:?}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("error:") && stderr.contains("--help"),
            "{args:?}: {stderr}"
        );
    }
    Ok(())
}

#[test]
fn run_detached_json_remains_compatible() -> Result<()> {
    let repo = TempRepo::new()?;
    let (program, args) = shell("exit 0", "exit 0");
    let output = cage(&repo)
        .args(["run", "--name", "det", "--json", "--"])
        .arg(program)
        .args(args)
        .output()?;
    ensure!(output.status.success(), "{output:?}");

    let value = parse_json(&output)?;
    let items = value.as_array().context("expected detached JSON array")?;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], "det");
    assert!(items[0]["agent"].is_string(), "{value}");
    assert!(items[0]["branch"].is_string(), "{value}");
    assert!(items[0]["path"].is_string(), "{value}");
    assert!(items[0]["port"].is_u64(), "{value}");

    let waited = cage(&repo).args(["wait", "det"]).output()?;
    ensure!(waited.status.success(), "{waited:?}");
    Ok(())
}
