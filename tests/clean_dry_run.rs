use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct TempRepo(std::path::PathBuf);

impl TempRepo {
    fn new() -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "cage-clean-dry-run-{}-{}",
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

fn git_in(cwd: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git").current_dir(cwd).args(args).output()?;
    ensure!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn cage_ok(repo: &TempRepo, args: &[&str]) -> Result<String> {
    let output = cage(repo).args(args).output()?;
    ensure!(
        output.status.success(),
        "cage {args:?} failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?)
}

fn cage_json(repo: &TempRepo, args: &[&str]) -> Result<Value> {
    let output = cage(repo).args(args).output()?;
    ensure!(
        output.status.success(),
        "cage {args:?} failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).context("Parsing cage JSON output")
}

#[test]
fn clean_dry_run_previews_without_deleting_and_respects_force() -> Result<()> {
    let repo = TempRepo::new()?;
    cage_ok(
        &repo,
        &[
            "run",
            "--wait",
            "--no-sandbox",
            "--name",
            "dirty",
            "--",
            "git",
            "--version",
        ],
    )?;
    let worktree = repo.0.join(".cage").join("worktrees").join("dirty");
    fs::write(worktree.join("README.md"), "dirty\n")?;
    fs::write(worktree.join("task.txt"), "task work\n")?;
    git_in(&worktree, &["add", "task.txt"])?;
    git_in(&worktree, &["commit", "-q", "-m", "task work"])?;

    let meta_path = repo.0.join(".cage").join("meta").join("dirty.json");
    let log_path = repo.0.join(".cage").join("logs").join("dirty.log");
    ensure!(meta_path.is_file(), "missing metadata");
    ensure!(log_path.is_file(), "missing log");
    let meta_before = fs::read(&meta_path)?;
    let log_before = fs::read(&log_path)?;
    let status_before = git_in(&worktree, &["status", "--porcelain"])?;
    let head_before = git_in(&worktree, &["rev-parse", "HEAD"])?;

    let assert_intact = || -> Result<()> {
        ensure!(worktree.is_dir(), "worktree deleted");
        ensure!(
            fs::read_to_string(worktree.join("README.md"))? == "dirty\n",
            "uncommitted edit changed"
        );
        ensure!(
            fs::read_to_string(worktree.join("task.txt"))? == "task work\n",
            "committed file changed"
        );
        ensure!(fs::read(&meta_path)? == meta_before, "metadata changed");
        ensure!(fs::read(&log_path)? == log_before, "log changed");
        ensure!(
            git_in(&worktree, &["status", "--porcelain"])? == status_before,
            "worktree status changed"
        );
        ensure!(
            git_in(&worktree, &["rev-parse", "HEAD"])? == head_before,
            "task HEAD changed"
        );
        ensure!(
            git_in(&repo.0, &["branch", "--list", "cage/dirty/work"])?.contains("cage/dirty/work"),
            "task branch deleted"
        );
        Ok(())
    };

    let preview = cage_json(&repo, &["clean", "--dry-run", "--json"])?;
    assert_eq!(preview["schema_version"], 1);
    assert_eq!(preview["force"], false);
    let items = preview["items"].as_array().context("preview items")?;
    assert_eq!(items.len(), 1, "{preview}");
    let item = &items[0];
    assert_eq!(item["id"], "dirty");
    assert_eq!(item["dirty"], true);
    assert_eq!(item["unmerged"], true);
    assert_eq!(item["needs_force"], true);
    assert_eq!(item["would_remove"], false);
    assert!(!item["blockers"].as_array().context("blockers")?.is_empty());
    assert_intact()?;

    let forced = cage_json(&repo, &["clean", "--force", "--dry-run", "--json"])?;
    assert_eq!(forced["schema_version"], 1);
    assert_eq!(forced["force"], true);
    let items = forced["items"].as_array().context("forced preview items")?;
    assert_eq!(items.len(), 1, "{forced}");
    let item = &items[0];
    assert_eq!(item["id"], "dirty");
    assert_eq!(item["needs_force"], true);
    assert_eq!(item["would_remove"], true);
    assert!(item["blockers"].as_array().context("blockers")?.is_empty());
    assert_intact()?;
    Ok(())
}

#[test]
fn clean_dry_run_single_id_and_human_output() -> Result<()> {
    let repo = TempRepo::new()?;
    cage_ok(&repo, &["spawn", "preview"])?;
    let worktree = repo.0.join(".cage").join("worktrees").join("preview");
    fs::write(worktree.join("README.md"), "local edit\n")?;
    let meta: Value = serde_json::from_slice(&fs::read(
        repo.0.join(".cage").join("meta").join("preview.json"),
    )?)?;
    let path = meta["path"].as_str().context("metadata path")?;

    let text = cage_ok(&repo, &["clean", "--id", "preview", "--dry-run"])?;
    assert!(text.contains("preview"), "{text}");
    assert!(text.contains("cage/preview/work"), "{text}");
    assert!(text.contains(path), "{text}");
    let lower = text.to_lowercase();
    assert!(lower.contains("blocked"), "missing blocked status: {text}");
    assert!(
        lower.contains("blocker") || lower.contains("uncommitted") || lower.contains("--force"),
        "missing blockers: {text}"
    );
    let forced = cage_ok(&repo, &["clean", "--id", "preview", "--force", "--dry-run"])?;
    assert!(forced.contains("would remove"), "{forced}");
    assert!(worktree.is_dir(), "worktree deleted");
    assert_eq!(
        fs::read_to_string(worktree.join("README.md"))?,
        "local edit\n"
    );
    assert!(repo
        .0
        .join(".cage")
        .join("meta")
        .join("preview.json")
        .is_file());
    assert!(
        git_in(&repo.0, &["branch", "--list", "cage/preview/work"])?.contains("cage/preview/work")
    );
    Ok(())
}

#[test]
fn clean_dry_run_blocks_active_task_even_with_force() -> Result<()> {
    let repo = TempRepo::new()?;
    let run_args: Vec<&str> = if cfg!(windows) {
        vec![
            "run",
            "--no-sandbox",
            "--name",
            "live",
            "--",
            "cmd",
            "/C",
            "ping -n 30 127.0.0.1 >nul",
        ]
    } else {
        vec![
            "run",
            "--no-sandbox",
            "--name",
            "live",
            "--",
            "sh",
            "-c",
            "sleep 30",
        ]
    };
    cage_ok(&repo, &run_args)?;
    let running = cage_json(&repo, &["show", "live", "--json"])?;
    assert_eq!(running["active"], true, "{running}");

    let preview = cage_json(
        &repo,
        &["clean", "--id", "live", "--force", "--dry-run", "--json"],
    )?;
    assert_eq!(preview["schema_version"], 1);
    assert_eq!(preview["force"], true);
    let items = preview["items"].as_array().context("preview items")?;
    assert_eq!(items.len(), 1, "{preview}");
    let item = &items[0];
    assert_eq!(item["id"], "live");
    assert_eq!(item["active"], true);
    assert_eq!(item["would_remove"], false);
    let blockers = item["blockers"].as_array().context("blockers")?;
    assert!(!blockers.is_empty(), "{preview}");
    let blocker_text = blockers
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    assert!(blocker_text.contains("active"), "{blocker_text}");

    let still_active = cage_json(&repo, &["show", "live", "--json"])?;
    assert_eq!(still_active["active"], true, "{still_active}");
    cage_ok(&repo, &["stop", "live"])?;
    cage_ok(&repo, &["clean", "--force"])?;
    assert!(!repo.0.join(".cage").join("worktrees").join("live").exists());
    Ok(())
}

#[test]
fn clean_dry_run_handles_legacy_cage_branch() -> Result<()> {
    let repo = TempRepo::new()?;
    git_in(&repo.0, &["branch", "cage/old"])?;

    let preview = cage_json(&repo, &["clean", "--dry-run", "--json"])?;
    assert_eq!(preview["schema_version"], 1);
    let items = preview["items"].as_array().context("preview items")?;
    assert_eq!(items.len(), 1, "{preview}");
    assert_eq!(items[0]["id"], "old");
    assert_eq!(items[0]["branch"], "cage/old");
    assert!(git_in(&repo.0, &["branch", "--list", "cage/old"])?.contains("cage/old"));
    Ok(())
}

#[test]
fn clean_json_requires_dry_run() -> Result<()> {
    let repo = TempRepo::new()?;
    let output = cage(&repo).args(["clean", "--json"]).output()?;
    assert!(!output.status.success(), "clean --json should fail");
    let stderr = String::from_utf8_lossy(&output.stderr).to_lowercase();
    assert!(stderr.contains("dry-run"), "{stderr}");
    Ok(())
}
