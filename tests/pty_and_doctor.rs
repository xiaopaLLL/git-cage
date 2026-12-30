#[path = "common/shell.rs"]
mod shell;

use anyhow::{ensure, Context, Result};
use git_cage::git::{
    discover, run_git,
    worktree::{list_metadata, list_worktrees},
};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct TempRepo(PathBuf);

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl TempRepo {
    fn new_empty() -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "cage pty {} {}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root)?;
        let repo = Self(root);
        run_git(&repo.0, &["init", "-q"])?;
        run_git(&repo.0, &["config", "core.autocrlf", "false"])?;
        Ok(repo)
    }

    fn new() -> Result<Self> {
        let repo = Self::new_empty()?;
        run_git(
            &repo.0,
            &[
                "-c",
                "user.name=Cage Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--no-gpg-sign",
                "--allow-empty",
                "-m",
                "initial",
            ],
        )?;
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

#[test]
fn doctor_inside_and_outside_repo() -> Result<()> {
    let repo = TempRepo::new()?;
    let smoke = "cage run -c smoke --wait -- git status --short --branch";
    let unsafe_hint = "sandbox.allow_unsafe_auto_approve = true";
    let needs_unsafe =
        git_cage::sandbox::detect_host_tier() != git_cage::sandbox::SandboxTier::OsFilesystem;

    let without_config = repo.cage(&["doctor"])?;
    assert!(without_config.contains("Next Steps"), "{without_config}");
    assert!(
        without_config.contains("cage init --write-config"),
        "{without_config}"
    );
    assert!(
        !without_config.contains("cd <git-repo>"),
        "{without_config}"
    );
    assert!(without_config.contains(smoke), "{without_config}");
    assert_eq!(without_config.contains(unsafe_hint), needs_unsafe);

    fs::write(
        repo.0.join(".cage.toml"),
        "[adapters.local]\nprogram='echo'\n",
    )?;
    let output = repo.cage(&["doctor"])?;
    for label in [
        "Sandbox",
        "local",
        "cursor",
        "code",
        "zed",
        "Next Steps",
        smoke,
    ] {
        assert!(output.contains(label), "{output}");
    }
    assert!(!output.contains("cage init --write-config"), "{output}");
    assert_eq!(output.contains(unsafe_hint), needs_unsafe);

    fs::rename(repo.0.join(".git"), repo.0.join("git-backup"))?;
    let outside = repo.cage(&["doctor"])?;
    for report in [&output, &outside] {
        for id in ["codex", "claude", "aider", "dsh", "gemini", "opencode"] {
            assert!(
                report
                    .lines()
                    .any(|line| line.split_whitespace().next() == Some(id)),
                "{report}"
            );
        }
    }
    assert!(outside.contains("Sandbox"));
    assert!(outside.contains("Next Steps"), "{outside}");
    assert!(outside.contains("cd <git-repo>"), "{outside}");
    assert!(outside.contains("cage init --write-config"), "{outside}");
    assert!(outside.contains(smoke), "{outside}");
    assert_eq!(outside.contains(unsafe_hint), needs_unsafe);
    assert!(!outside
        .lines()
        .any(|line| line.trim_start().starts_with("local ")));
    Ok(())
}

#[test]
fn doctor_explains_missing_initial_commit_before_smoke_test() -> Result<()> {
    let repo = TempRepo::new_empty()?;
    let smoke = "cage run -c smoke --wait -- git status --short --branch";
    let first_commit_hint = "Create an initial commit first";

    let before = repo.cage(&["doctor"])?;
    for label in [
        "OS/Arch",
        "Host Sandbox Tier",
        "Agent CLIs",
        "Desktop Editors",
        "Next Steps",
        first_commit_hint,
        smoke,
    ] {
        assert!(before.contains(label), "{before}");
    }
    assert!(
        before.find(first_commit_hint) < before.find(smoke),
        "expected first-commit guidance before smoke test:\n{before}"
    );
    assert!(!repo.0.join(".cage").exists());
    assert!(run_git(&repo.0, &["rev-parse", "--verify", "HEAD^{commit}"]).is_err());

    // Tracing enabled and non-ASCII env var names on the child process must not hide
    // the unborn-repo hint or panic on UTF-8 slicing.
    let traced_out = Command::new(env!("CARGO_BIN_EXE_cage"))
        .current_dir(&repo.0)
        .env("GIT_TRACE", "1")
        .env("ABCDEFGHé", "1")
        .arg("doctor")
        .output()?;
    assert!(
        traced_out.status.success(),
        "cage doctor with GIT_TRACE=1 failed: {}",
        String::from_utf8_lossy(&traced_out.stderr)
    );
    let traced = String::from_utf8_lossy(&traced_out.stdout);
    assert!(traced.contains(first_commit_hint), "{traced}");
    assert!(
        traced.find(first_commit_hint) < traced.find(smoke),
        "expected first-commit guidance before smoke test with GIT_TRACE=1:\n{traced}"
    );

    run_git(
        &repo.0,
        &[
            "-c",
            "user.name=Cage Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--no-gpg-sign",
            "--allow-empty",
            "-m",
            "initial",
        ],
    )?;
    let after = repo.cage(&["doctor"])?;
    assert!(!after.contains(first_commit_hint), "{after}");
    assert!(after.contains(smoke), "{after}");

    run_git(&repo.0, &["checkout", "-q", "--detach", "HEAD"])?;
    let detached = repo.cage(&["doctor"])?;
    assert!(!detached.contains(first_commit_hint), "{detached}");
    assert!(detached.contains(smoke), "{detached}");

    // Unrelated Git error (broken detached HEAD) must not be reported as an unborn repo.
    fs::write(
        repo.0.join(".git/HEAD"),
        "0000000000000000000000000000000000000000\n",
    )?;
    let broken = repo.cage(&["doctor"])?;
    assert!(!broken.contains(first_commit_hint), "{broken}");
    assert!(broken.contains(smoke), "{broken}");
    Ok(())
}

#[test]
fn headless_port_and_cleanup() -> Result<()> {
    let repo = TempRepo::new()?;
    let (program, shell_args) = shell::shell_cmd(
        r#"printf "CAGE_PORT=%s\n" "$CAGE_PORT""#,
        "echo CAGE_PORT=%CAGE_PORT%",
    );
    let mut args = vec!["run", "--wait", "-c", "smoke", "--", program];
    args.extend(shell_args);
    let output = repo.cage(&args)?;
    let (_, rest) = output.split_once("CAGE_PORT=").context("Missing port")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let port = digits.parse::<u16>()?;
    assert!(port > 0);
    let ctx = discover(&repo.0)?;
    let tasks = list_metadata(&ctx)?;
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(task.id, "smoke");
    assert_eq!(task.port, port);
    assert_eq!(task.agent.as_deref(), Some("generic"));
    assert!(run_git(&task.path, &["status", "--porcelain"])?.is_empty());
    repo.cage(&["clean", "--all", "--force"])?;
    assert!(!task.path.exists());
    assert!(list_metadata(&ctx)?.is_empty());
    assert_eq!(list_worktrees(&ctx)?.len(), 1);
    Ok(())
}

#[test]
fn headless_streams_every_line_once() -> Result<()> {
    let repo = TempRepo::new()?;
    fs::write(repo.0.join(".cage.toml"), "scrollback = 0\n")?;
    let (program, shell_args) = shell::shell_cmd(
        r#"i=1; while [ "$i" -le 120 ]; do printf 'LINE-%03d\n' "$i"; i=$((i+1)); done"#,
        "for /L %i in (1,1,120) do @(set n=00%i& echo LINE-!n:~-3!)",
    );
    let mut args = vec!["run", "--wait", "-c", "lines", "--", program];
    args.extend(shell_args);
    let output = repo.cage(&args)?;
    for i in 1..=120 {
        let line = format!("LINE-{i:03}");
        assert_eq!(output.matches(&line).count(), 1, "{line}");
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn headless_preserves_escape_sequences_and_finishes_partial_lines() -> Result<()> {
    let repo = TempRepo::new()?;
    let output = repo.cage(&[
        "run",
        "-c",
        "--wait",
        "--",
        "sh",
        "-c",
        r"printf '\033[31mred\033[0m'",
    ])?;
    assert_eq!(output, "\x1b[31mred\x1b[0m\n");
    Ok(())
}
