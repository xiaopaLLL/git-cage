use anyhow::{ensure, Result};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct TempRepo(PathBuf);

impl TempRepo {
    fn new() -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "cage-plain-{}-{}",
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

#[test]
fn logs_plain_and_raw_flags_are_mutually_exclusive() -> Result<()> {
    let repo = TempRepo::new()?;
    let logs_conflict = cage(&repo)
        .args(["logs", "demo", "--plain", "--raw"])
        .output()?;
    assert!(!logs_conflict.status.success());
    let run_conflict = cage(&repo)
        .args([
            "run",
            "--wait",
            "--plain",
            "--raw",
            "--",
            "git",
            "--version",
        ])
        .output()?;
    assert!(!run_conflict.status.success());
    let run_requires_wait = cage(&repo)
        .args(["run", "--plain", "--", "git", "--version"])
        .output()?;
    assert!(!run_requires_wait.status.success());
    Ok(())
}

#[test]
fn logs_plain_strips_ansi_conpty_and_tail_counts_visible_lines() -> Result<()> {
    let repo = TempRepo::new()?;
    let out = cage(&repo).args(["spawn", "plain-log"]).output()?;
    ensure!(out.status.success(), "{out:?}");
    let log_dir = repo.0.join(".cage").join("logs");
    fs::create_dir_all(&log_dir)?;
    let raw = concat!(
        "\x1b[?9001h\x1b[?25l\x1b]0;Window Title\x07",
        "\x1b[31m你好\x1b[0m \x1b]8;;https://example.com\x07链接\x1b]8;;\x07\r\n",
        "10%\r50%\r100%\x1b[K\r\n",
        "\x1b[32mfinal\x1b[0m\r\n",
        "\x1b[0m\r\n",
    );
    fs::write(log_dir.join("plain-log.log"), raw.as_bytes())?;

    let plain = cage(&repo)
        .args(["logs", "plain-log", "--plain"])
        .output()?;
    ensure!(plain.status.success(), "{plain:?}");
    let plain_text = String::from_utf8(plain.stdout)?;
    assert_eq!(plain_text, "你好 链接\n100%\nfinal\n\n");
    assert!(!plain_text.contains('\x1b'));
    assert!(!plain_text.contains("Window Title"));

    let tail = cage(&repo)
        .args(["logs", "plain-log", "--plain", "--tail", "2"])
        .output()?;
    ensure!(tail.status.success(), "{tail:?}");
    assert_eq!(String::from_utf8(tail.stdout)?, "100%\nfinal\n");

    let follow = cage(&repo)
        .args(["logs", "plain-log", "--plain", "--follow", "--tail", "1"])
        .output()?;
    ensure!(follow.status.success(), "{follow:?}");
    assert_eq!(String::from_utf8(follow.stdout)?, "final\n");

    let raw_out = cage(&repo).args(["logs", "plain-log", "--raw"]).output()?;
    ensure!(raw_out.status.success(), "{raw_out:?}");
    assert!(raw_out.stdout.windows(4).any(|w| w == b"\x1b[31"));
    Ok(())
}

#[test]
fn run_wait_plain_and_raw_stream_expected_output() -> Result<()> {
    let repo = TempRepo::new()?;
    let (shell, flag, script) = if cfg!(windows) {
        ("cmd", "/C", "echo \x1b[32mPLAIN_OK\x1b[0m")
    } else {
        ("sh", "-c", r#"printf '\033[32mPLAIN_OK\033[0m\n'"#)
    };
    let plain = cage(&repo)
        .args([
            "run", "--wait", "--plain", "--name", "wp", "--", shell, flag, script,
        ])
        .output()?;
    ensure!(plain.status.success(), "{plain:?}");
    let text = String::from_utf8(plain.stdout)?;
    assert!(text.contains("PLAIN_OK"), "{text:?}");
    assert!(!text.contains('\x1b'), "{text:?}");

    let raw = cage(&repo)
        .args([
            "run", "--wait", "--raw", "--name", "wr", "--", shell, flag, script,
        ])
        .output()?;
    ensure!(raw.status.success(), "{raw:?}");
    let raw_text = String::from_utf8_lossy(&raw.stdout);
    assert!(raw_text.contains("PLAIN_OK"), "{raw_text:?}");
    Ok(())
}
