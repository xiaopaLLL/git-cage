use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

const CAGE: &str = env!("CARGO_BIN_EXE_cage");

struct TempRepo(PathBuf);

impl TempRepo {
    fn new(prefix: &str) -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path)?;
        let repo = Self(path);
        git(&repo.0, &["init", "-q", "-b", "main"])?;
        for (key, value) in [
            ("core.autocrlf", "false"),
            ("user.name", "Cage Test"),
            ("user.email", "test@example.invalid"),
            ("commit.gpgsign", "false"),
        ] {
            git(&repo.0, &["config", key, value])?;
        }
        fs::write(repo.0.join("README.md"), "base\n")?;
        git(&repo.0, &["add", "README.md"])?;
        git(&repo.0, &["commit", "-q", "-m", "initial"])?;
        Ok(repo)
    }

    fn output(&self, args: &[&str]) -> Result<Output> {
        Ok(Command::new(CAGE)
            .current_dir(&self.0)
            .args(args)
            .output()?)
    }

    fn cage(&self, args: &[&str]) -> Result<String> {
        let output = self.output(args)?;
        ensure!(
            output.status.success(),
            "cage {args:?} failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8(output.stdout)?)
    }

    fn worktree(&self, id: &str) -> PathBuf {
        self.0.join(".cage").join("worktrees").join(id)
    }

    fn meta_path(&self, id: &str) -> PathBuf {
        self.0.join(".cage").join("meta").join(format!("{id}.json"))
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .current_dir(dir)
        .env("LC_ALL", "C")
        .args(args)
        .output()
        .with_context(|| format!("Running git {args:?}"))?;
    ensure!(
        output.status.success(),
        "git {args:?} failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?)
}

fn spawn_pair(repo: &TempRepo) -> Result<()> {
    repo.cage(&["spawn", "a"])?;
    repo.cage(&["spawn", "b"])?;
    Ok(())
}

fn divergent_pair(repo: &TempRepo) -> Result<()> {
    spawn_pair(repo)?;
    let a = repo.worktree("a");
    let b = repo.worktree("b");
    fs::write(a.join("only_a.txt"), "only a\n")?;
    fs::write(b.join("only_b.txt"), "only b\n")?;
    fs::write(a.join("shared.txt"), "same\n")?;
    fs::write(b.join("shared.txt"), "same\n")?;
    fs::write(a.join("README.md"), "a version\n")?;
    fs::write(b.join("README.md"), "b version\n")?;
    Ok(())
}

fn inject_verify_secret(repo: &TempRepo, id: &str, secret: &str) -> Result<()> {
    let path = repo.meta_path(id);
    let mut meta: Value = serde_json::from_slice(&fs::read(&path)?)?;
    meta["verify_cmd"] = Value::String(secret.to_owned());
    fs::write(&path, serde_json::to_vec_pretty(&meta)?)?;
    Ok(())
}

fn snapshot(dir: &Path) -> Result<(String, String, Vec<u8>)> {
    let status = git(
        dir,
        &["--no-optional-locks", "status", "--porcelain", "-uall"],
    )?;
    let staged = git(dir, &["--no-optional-locks", "diff", "--cached"])?;
    let index = dir.join(git(dir, &["rev-parse", "--git-path", "index"])?.trim());
    let index_bytes =
        fs::read(&index).with_context(|| format!("Reading index {}", index.display()))?;
    Ok((status, staged, index_bytes))
}

#[test]
fn compare_json_reports_partitions_and_hides_verify_command() -> Result<()> {
    let repo = TempRepo::new("cage-compare-json")?;
    divergent_pair(&repo)?;
    let secret = "echo SECRET_VERIFY_TOKEN_98765";
    inject_verify_secret(&repo, "a", secret)?;

    let stdout = repo.cage(&["compare", "a", "b", "--json"])?;
    assert!(!stdout.contains("SECRET_VERIFY_TOKEN_98765"), "{stdout}");
    assert!(!stdout.contains("verify_cmd"), "{stdout}");
    let value: Value = serde_json::from_str(&stdout).context("parse compare json")?;
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["same_base"], true);
    assert_eq!(value["identical"], false);
    assert_eq!(value["truncated"], false);
    assert_eq!(value["task_a"]["id"], "a");
    assert_eq!(value["task_b"]["id"], "b");
    assert_eq!(value["task_a"]["active"], false);
    assert_eq!(value["task_a"]["state"], "IDLE");
    assert_eq!(value["task_a"]["verify"], "-");
    assert_eq!(value["task_a"]["verify_stale"], false);
    assert_eq!(value["task_a"]["worktree_exists"], true);
    assert_eq!(value["task_a"]["files_changed"], 1);
    assert_eq!(value["task_a"]["insertions"], 1);
    assert_eq!(value["task_a"]["deletions"], 1);
    assert_eq!(value["task_a"]["untracked_files"], 2);
    assert!(value["task_a"]["base_commit"].is_string(), "{value}");
    assert!(value["task_a"]["head_commit"].is_string(), "{value}");
    assert_eq!(value["only_a"], serde_json::json!(["only_a.txt"]));
    assert_eq!(value["only_b"], serde_json::json!(["only_b.txt"]));
    let both = value["both_modified"]
        .as_array()
        .context("both_modified array")?;
    assert_eq!(both.len(), 2, "{value}");
    assert_eq!(both[0]["path"], "README.md");
    assert_eq!(both[0]["same_content"], false);
    assert!(both[0]["note"].is_null());
    assert_eq!(both[1]["path"], "shared.txt");
    assert_eq!(both[1]["same_content"], true);
    assert!(both[1]["note"].is_null());
    let diff = value["diff_text"].as_str().context("diff_text string")?;
    assert!(
        diff.contains("diff --git a/README.md b/README.md"),
        "{diff}"
    );
    assert!(
        diff.contains("diff --git a/only_a.txt b/only_a.txt"),
        "{diff}"
    );
    assert!(!diff.contains("shared.txt"), "{diff}");
    assert!(!diff.contains("SECRET_VERIFY_TOKEN_98765"), "{diff}");
    assert!(value.get("verify_cmd").is_none());
    assert!(value["task_a"].get("verify_cmd").is_none());
    Ok(())
}

#[test]
fn compare_stat_omits_diff_text() -> Result<()> {
    let repo = TempRepo::new("cage-compare-stat")?;
    divergent_pair(&repo)?;

    let stdout = repo.cage(&["compare", "a", "b", "--stat", "--json"])?;
    let value: Value = serde_json::from_str(&stdout).context("parse compare stat json")?;
    assert_eq!(value["diff_text"], "");
    assert_eq!(value["identical"], false);
    assert_eq!(value["only_a"], serde_json::json!(["only_a.txt"]));
    assert!(!stdout.contains("diff --git"), "{stdout}");

    let human = repo.cage(&["compare", "a", "b", "--stat"])?;
    assert!(!human.contains("diff --git"), "{human}");
    assert!(human.contains("Modified in both:"), "{human}");
    Ok(())
}

#[test]
fn compare_human_output_summarizes_changes_without_conflict_wording() -> Result<()> {
    let repo = TempRepo::new("cage-compare-human")?;
    divergent_pair(&repo)?;

    let text = repo.cage(&["compare", "a", "b"])?;
    for label in [
        "Agent",
        "State",
        "Verify",
        "Duration",
        "Base",
        "HEAD",
        "Changes",
        "Untracked",
    ] {
        assert!(text.contains(label), "missing {label}: {text}");
    }
    assert!(text.contains("Same base: yes"), "{text}");
    assert!(text.contains("Identical: no"), "{text}");
    assert!(text.contains("Only in a:"), "{text}");
    assert!(text.contains("only_a.txt"), "{text}");
    assert!(text.contains("Only in b:"), "{text}");
    assert!(text.contains("only_b.txt"), "{text}");
    assert!(text.contains("Modified in both:"), "{text}");
    assert!(text.contains("shared.txt [same content]"), "{text}");
    assert!(text.contains("README.md [different]"), "{text}");
    assert!(
        text.contains("diff --git a/README.md b/README.md"),
        "{text}"
    );
    assert!(!text.to_lowercase().contains("conflict"), "{text}");
    Ok(())
}

#[test]
fn compare_identical_tasks_marks_identical() -> Result<()> {
    let repo = TempRepo::new("cage-compare-identical")?;
    spawn_pair(&repo)?;

    let stdout = repo.cage(&["compare", "a", "b", "--json"])?;
    let value: Value = serde_json::from_str(&stdout).context("parse identical json")?;
    assert_eq!(value["same_base"], true);
    assert_eq!(value["identical"], true);
    assert_eq!(value["only_a"], serde_json::json!([]));
    assert_eq!(value["only_b"], serde_json::json!([]));
    assert_eq!(value["both_modified"], serde_json::json!([]));
    assert_eq!(value["diff_text"], "");
    assert_eq!(value["truncated"], false);

    let human = repo.cage(&["compare", "a", "b"])?;
    assert!(human.contains("Identical: yes"), "{human}");
    Ok(())
}

#[test]
fn compare_unknown_task_exits_nonzero() -> Result<()> {
    let repo = TempRepo::new("cage-compare-unknown")?;
    repo.cage(&["spawn", "a"])?;

    for args in [["compare", "a", "missing"], ["compare", "missing", "a"]] {
        let output = repo.output(&args)?;
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("Unknown task 'missing'"), "{stderr}");
    }
    Ok(())
}

#[test]
fn compare_preserves_worktree_status_and_index() -> Result<()> {
    let repo = TempRepo::new("cage-compare-index")?;
    spawn_pair(&repo)?;
    let a = repo.worktree("a");
    let b = repo.worktree("b");
    fs::write(a.join("README.md"), "staged a\n")?;
    git(&a, &["add", "README.md"])?;
    fs::write(a.join("unstaged_a.txt"), "unstaged\n")?;
    fs::write(a.join("only_a.txt"), "only a\n")?;
    fs::write(b.join("README.md"), "unstaged b\n")?;
    fs::write(b.join("staged_b.txt"), "staged b\n")?;
    git(&b, &["add", "staged_b.txt"])?;
    fs::write(b.join("only_b.txt"), "only b\n")?;
    let before_a = snapshot(&a)?;
    let before_b = snapshot(&b)?;

    repo.cage(&["compare", "a", "b", "--json"])?;
    repo.cage(&["compare", "a", "b", "--stat"])?;
    repo.cage(&["compare", "a", "b"])?;

    assert_eq!(before_a, snapshot(&a)?);
    assert_eq!(before_b, snapshot(&b)?);
    Ok(())
}
