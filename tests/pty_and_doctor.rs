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
    fn new() -> Result<Self> {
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
    fs::write(
        repo.0.join(".cage.toml"),
        "[adapters.local]\nprogram='echo'\n",
    )?;
    let output = repo.cage(&["doctor"])?;
    for label in ["Sandbox", "local", "cursor", "code", "zed"] {
        assert!(output.contains(label), "{output}");
    }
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
    assert!(!outside
        .lines()
        .any(|line| line.trim_start().starts_with("local ")));
    Ok(())
}

#[test]
fn headless_port_and_cleanup() -> Result<()> {
    let repo = TempRepo::new()?;
    let mut args = vec!["run", "--no-tui", "--name", "smoke", "--"];
    #[cfg(unix)]
    args.extend(["sh", "-c", r#"printf "CAGE_PORT=%s\n" "$CAGE_PORT""#]);
    #[cfg(windows)]
    args.extend(["cmd", "/d", "/c", "echo CAGE_PORT=%CAGE_PORT%"]);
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
    repo.cage(&["clean", "--force"])?;
    assert!(!task.path.exists());
    assert!(list_metadata(&ctx)?.is_empty());
    assert_eq!(list_worktrees(&ctx)?.len(), 1);
    Ok(())
}

#[test]
fn headless_streams_every_line_once() -> Result<()> {
    let repo = TempRepo::new()?;
    fs::write(repo.0.join(".cage.toml"), "scrollback = 0\n")?;
    let mut args = vec!["run", "--no-tui", "--name", "lines", "--"];
    #[cfg(unix)]
    args.extend([
        "sh",
        "-c",
        r#"i=1; while [ "$i" -le 120 ]; do printf 'LINE-%03d\n' "$i"; i=$((i+1)); done"#,
    ]);
    #[cfg(windows)]
    args.extend([
        "cmd",
        "/d",
        "/v:on",
        "/c",
        "for /L %i in (1,1,120) do @(set n=00%i& echo LINE-!n:~-3!)",
    ]);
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
        "--no-tui",
        "--",
        "sh",
        "-c",
        r"printf '\033[31mred\033[0m'",
    ])?;
    assert_eq!(output, "\x1b[31mred\x1b[0m\n");
    Ok(())
}
