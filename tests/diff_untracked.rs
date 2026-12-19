#[allow(dead_code)]
mod common;

use anyhow::{ensure, Context, Result};
use common::TempRepo;
use git_cage::git::{discover, run_git, worktree};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
};

fn fixture() -> Result<(TempRepo, PathBuf)> {
    let repo = TempRepo::new("cage-diff-untracked")?;
    run_git(&repo.0, &["commit", "--allow-empty", "-qm", "base"])?;
    let ctx = discover(&repo.0)?;
    let dir = worktree::create_worktree(&ctx, "alpha", None)?;
    Ok((repo, dir))
}

#[test]
fn mixed_changes_use_task_base_and_preserve_index_objects_and_status() -> Result<()> {
    let repo = TempRepo::new("cage-diff-mixed")?;
    // Check out the final tree once, then move only the task ref to its parent.
    let mut child = Command::new("git")
        .current_dir(&repo.0)
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().context("Missing fast-import stdin")?;
    for (name, contents) in [
        ("tracked", "old"),
        ("committed", "from commit"),
        ("staged", "from index"),
    ] {
        writeln!(input, "commit refs/heads/fixture\ncommitter Test <test@example.invalid> 1234567890 +0000\ndata 4\ntest\nM 100644 inline {name}\ndata {}\n{contents}\n", contents.len())?;
    }
    drop(input);
    ensure!(child.wait()?.success(), "Creating test history failed");
    let ctx = discover(&repo.0)?;
    let dir = worktree::create_worktree(&ctx, "alpha", Some("fixture"))?;
    run_git(&dir, &["update-ref", "HEAD", "HEAD^"])?;
    let record: worktree::WorktreeRecord = serde_json::from_value(serde_json::json!({
        "id":"alpha", "path":dir, "branch":"cage/alpha/work", "port":3000,
        "base_commit":run_git(&dir, &["rev-parse", "HEAD^"])?,
        "hydrated_copies":["./cache"], "hydrated_symlinks":["assets"]
    }))?;
    worktree::save_metadata(&ctx, &record)?;
    fs::write(dir.join("tracked"), "from worktree\n")?;
    fs::create_dir(dir.join("cache"))?;
    fs::write(dir.join("cache").join("generated"), "ignored copy")?;
    fs::write(dir.join("assets"), "ignored link")?;
    fs::write(dir.join("cache-other"), "first\nsecond\n")?;

    let index = dir.join(run_git(&dir, &["rev-parse", "--git-path", "index"])?);
    let snapshot = || -> Result<_> {
        Ok((
            run_git(&dir, &["status", "--porcelain", "-uall"])?,
            run_git(&dir, &["diff", "--cached"])?,
            fs::read(&index)?,
            run_git(&dir, &["cat-file", "--batch-all-objects", "--batch-check"])?,
        ))
    };
    let before = snapshot()?;
    assert!(before.1.contains("+from index"));
    let default = repo.cage(&["diff", "alpha"])?;
    assert!(default.contains("?? cache-other\n"));
    assert!(default.contains("?? assets\n"));
    assert!(!default.contains("+first"));
    let full = repo.cage(&["diff", "alpha", "--include-untracked"])?;
    let stat = repo.cage(&["diff", "alpha", "--stat", "--include-untracked"])?;
    assert_eq!(before, snapshot()?);
    assert!(full.starts_with(&stat));
    assert_eq!(stat.matches("files changed").count(), 1);
    assert!(
        stat.contains("4 files changed, 5 insertions(+), 1 deletion(-)"),
        "{stat}"
    );
    assert_eq!(stat.matches("cache-other").count(), 1);
    assert!(stat.contains("cache-other | +2"));
    assert!(!stat.contains("diff --git"));
    for text in [
        "+from commit",
        "+from index",
        "+from worktree",
        "-old",
        "+first\n+second",
    ] {
        assert!(full.contains(text), "{full}");
        assert!(!stat.contains(text));
    }
    for text in ["?? ", "assets", "generated", "ignored copy", "ignored link"] {
        assert!(!full.contains(text));
    }
    Ok(())
}

#[test]
fn unicode_new_files_use_git_headers_and_default_stays_path_only() -> Result<()> {
    let (repo, dir) = fixture()?;
    fs::create_dir(dir.join("中文"))?;
    fs::write(dir.join("中文").join("文 件"), "一\n二")?;
    fs::write(dir.join("-empty"), "")?;
    let default = repo.cage(&["diff", "alpha"])?;
    assert_eq!(default, "?? -empty\n?? 中文/文 件\n");
    assert_eq!(default, repo.cage(&["diff", "alpha", "--stat"])?);
    let full = repo.cage(&["diff", "alpha", "--include-untracked"])?;
    assert!(
        full.ends_with(concat!(
            "diff --git a/-empty b/-empty\nnew file mode 100644\n",
            "diff --git a/中文/文 件 b/中文/文 件\nnew file mode 100644\n",
            "--- /dev/null\n+++ b/中文/文 件\n@@ -0,0 +1,2 @@\n",
            "+一\n+二\n\\ No newline at end of file\n"
        )),
        "{full}"
    );
    Ok(())
}

#[test]
fn skips_sensitive_files_and_summarizes_binary_data() -> Result<()> {
    let (repo, dir) = fixture()?;
    for name in [".env", "test.PEM", "local.key", "credentials.json"] {
        fs::write(dir.join(name), "dummy-sensitive-marker\n")?;
    }
    #[cfg(windows)]
    let _locked = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(dir.join(".env"))?
    };
    fs::write(dir.join("blob"), b"A\0B")?;
    fs::write(dir.join(".env.example"), "example\n")?;
    let full = repo.cage(&["diff", "alpha", "--include-untracked"])?;
    assert!(!full.contains("dummy-sensitive-marker"));
    assert_eq!(
        full.matches("[Skipped sensitive file: contents not read]\n")
            .count(),
        4
    );
    assert!(full.contains("Binary files /dev/null and b/blob differ (3 bytes)\n"));
    assert!(full.contains("+example\n"));
    let stat = repo.cage(&["diff", "alpha", "--include-untracked", "--stat"])?;
    assert!(stat.contains("6 files changed, 1 insertion(+)"));
    assert!(stat.contains(".env | sensitive"));
    assert!(stat.contains("blob | binary"));
    assert!(!stat.contains("dummy-sensitive-marker"));
    Ok(())
}

#[test]
fn file_and_combined_limits_preserve_utf8_and_full_stats() -> Result<()> {
    let (repo, dir) = fixture()?;
    let sample = "界".repeat(100_000);
    fs::write(dir.join("large"), &sample)?;
    let one = repo.cage(&["diff", "alpha", "--include-untracked"])?;
    assert!(one.contains("[File truncated at 64 KiB]"));
    assert!(!one.contains(['\u{fffd}', '\0']));
    assert!(!one.contains("No newline"));
    for i in 0..5 {
        fs::write(dir.join(format!("more{i}")), &sample)?;
    }
    let full = repo.cage(&["diff", "alpha", "--include-untracked"])?;
    assert!(full.len() <= 256 * 1024);
    assert!(full.ends_with("[Diff truncated at 256 KiB]\n"));
    assert!(!full.contains('\u{fffd}'));
    assert!(full.contains("6 files changed, 6 insertions(+)"));
    Ok(())
}

#[test]
fn symlinks_never_display_contents_or_targets() -> Result<()> {
    let (repo, dir) = fixture()?;
    let outside = repo.0.join("external");
    fs::write(&outside, "outside marker")?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside, dir.join("link"))?;
    #[cfg(windows)]
    if let Err(error) = std::os::windows::fs::symlink_file(outside, dir.join("link")) {
        if error.raw_os_error() == Some(1314) {
            eprintln!("Skipping link assertions: Windows symlink privilege unavailable");
            return Ok(());
        }
        return Err(error.into());
    }
    let full = repo.cage(&["diff", "alpha", "--include-untracked"])?;
    assert!(full.contains("link | symlink"));
    assert!(full.contains("new file mode 120000"));
    assert!(!full.contains("outside marker") && !full.contains("external"));
    let stat = repo.cage(&["diff", "alpha", "--include-untracked", "--stat"])?;
    assert!(stat.contains("link | symlink") && stat.contains("0 insertions(+)"));
    assert!(!stat.contains("diff --git"));
    Ok(())
}
