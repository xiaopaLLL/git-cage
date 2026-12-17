use super::{git_output, run_git};
use anyhow::{ensure, Context, Result};
use std::{
    collections::BTreeSet,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusEntry {
    pub code: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiffSummary {
    pub files_changed: usize,
    pub insertions: usize,
    pub deletions: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskDiffView {
    pub summary: DiffSummary,
    pub stat_text: String,
    pub diff_text: String,
    pub untracked: Vec<PathBuf>,
}

pub fn task_diff(worktree_dir: &Path, base_commit: Option<&str>) -> Result<TaskDiffView> {
    let base = base_commit.unwrap_or("HEAD");
    let summary = diff_summary_since(worktree_dir, Some(base))?;
    let stat_text = run_git(
        worktree_dir,
        &[
            "diff",
            "--stat",
            "--no-color",
            "--end-of-options",
            base,
            "--",
        ],
    )?;
    let diff_text = bounded_diff(worktree_dir, base)?;
    let untracked = status_porcelain(worktree_dir)?
        .into_iter()
        .filter(|entry| entry.code == "??")
        .map(|entry| entry.path)
        .collect();
    Ok(TaskDiffView {
        summary,
        stat_text,
        diff_text,
        untracked,
    })
}

fn bounded_diff(dir: &Path, base: &str) -> Result<String> {
    const LIMIT: usize = 256 * 1024;
    const NOTICE: &str = "\n[Diff truncated at 256 KiB]\n";
    let mut child = Command::new("git")
        .current_dir(dir)
        .env("LC_ALL", "C")
        .args([
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--end-of-options",
            base,
            "--",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("Starting git diff in {}", dir.display()))?;
    // Drop the pipe at the limit so a large patch is never buffered in full.
    let mut data = Vec::new();
    let read = child
        .stdout
        .take()
        .context("Missing git diff output")?
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut data);
    let status = child.wait().context("Waiting for git diff")?;
    read.context("Reading git diff")?;
    ensure!(
        status.success() || data.len() > LIMIT,
        "git diff in {} failed ({status})",
        dir.display()
    );
    let mut text = String::from_utf8_lossy(&data).into_owned();
    if text.len() > LIMIT {
        let mut end = LIMIT - NOTICE.len();
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str(NOTICE);
    }
    Ok(text)
}

pub fn status_porcelain(worktree_dir: &Path) -> Result<Vec<StatusEntry>> {
    // -z emits literal paths, with the rename destination before the source.
    let data = git_output(worktree_dir, &["status", "--porcelain=v1", "-z", "-uall"])?;
    let mut fields = data.split(|&b| b == 0);
    let mut entries = Vec::new();
    while let Some(field) = fields.next() {
        if field.is_empty() {
            break;
        }
        ensure!(
            field.len() > 3 && field[2] == b' ',
            "Invalid Git status record"
        );
        let code = std::str::from_utf8(&field[..2]).context("Invalid status code")?;
        if code.contains(['R', 'C']) {
            fields.next().context("Missing rename source")?;
        }
        entries.push(StatusEntry {
            code: code.into(),
            path: literal_path(&field[3..])?,
        });
    }
    Ok(entries)
}

fn literal_path(bytes: &[u8]) -> Result<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
    }
    #[cfg(not(unix))]
    Ok(PathBuf::from(
        std::str::from_utf8(bytes).context("Invalid Git path")?,
    ))
}

pub fn changed_files_since(worktree_dir: &Path, base_ref: Option<&str>) -> Result<Vec<PathBuf>> {
    let mut paths: BTreeSet<_> = status_porcelain(worktree_dir)?
        .into_iter()
        .map(|entry| entry.path)
        .collect();
    if let Some(base) = base_ref {
        let range = format!("{base}...HEAD");
        let data = git_output(
            worktree_dir,
            &[
                "diff",
                "--name-only",
                "-z",
                "--end-of-options",
                &range,
                "--",
            ],
        )?;
        for field in data.split(|&b| b == 0).filter(|path| !path.is_empty()) {
            paths.insert(literal_path(field)?);
        }
    }
    Ok(paths.into_iter().collect())
}

pub fn changed_files(worktree_dir: &Path) -> Result<Vec<PathBuf>> {
    changed_files_since(worktree_dir, None)
}

pub fn diff_summary(worktree_dir: &Path) -> Result<DiffSummary> {
    diff_summary_since(worktree_dir, None)
}

fn diff_summary_since(worktree_dir: &Path, base: Option<&str>) -> Result<DiffSummary> {
    let mut args = vec!["diff", "--shortstat", "--end-of-options"];
    args.extend(base);
    args.push("--");
    parse_shortstat(&run_git(worktree_dir, &args)?)
}

fn parse_shortstat(output: &str) -> Result<DiffSummary> {
    let mut summary = DiffSummary::default();
    for part in output.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (count, label) = part.split_once(' ').context("Invalid Git shortstat")?;
        let count = count.parse().context("Invalid Git shortstat count")?;
        if label.starts_with("file") {
            summary.files_changed = count;
        } else if label.starts_with("insertion") {
            summary.insertions = count;
        } else if label.starts_with("deletion") {
            summary.deletions = count;
        } else {
            anyhow::bail!("Unknown Git shortstat field {label}");
        }
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::TempRepo;
    use std::fs;

    #[test]
    fn task_diff_combines_commits_index_worktree_and_untracked() -> Result<()> {
        let repo = TempRepo::new()?;
        let dir = &repo.0;
        run_git(dir, &["config", "user.name", "Test"])?;
        run_git(dir, &["config", "user.email", "test@example.invalid"])?;
        fs::write(dir.join("tracked"), "old\n")?;
        run_git(dir, &["add", "."])?;
        run_git(dir, &["commit", "--no-gpg-sign", "-m", "base"])?;
        let base = run_git(dir, &["rev-parse", "HEAD"])?;
        fs::write(dir.join("committed"), "committed change\n")?;
        run_git(dir, &["add", "."])?;
        run_git(dir, &["commit", "--no-gpg-sign", "-m", "change"])?;
        fs::write(dir.join("staged"), "index change\n")?;
        run_git(dir, &["add", "."])?;
        fs::write(dir.join("tracked"), "new\n")?;
        fs::write(dir.join("new file"), "untracked\n")?;

        let view = task_diff(dir, Some(&base))?;
        assert_eq!(
            view.summary,
            DiffSummary {
                files_changed: 3,
                insertions: 3,
                deletions: 1
            }
        );
        for file in ["committed", "staged", "tracked"] {
            assert!(view.stat_text.contains(file));
        }
        for line in ["+committed change", "+index change", "-old", "+new"] {
            assert!(view.diff_text.lines().any(|l| l == line));
        }
        assert_eq!(view.untracked, [PathBuf::from("new file")]);
        // Without a revision, git diff compares against the index.
        assert_eq!(diff_summary(dir)?.files_changed, 1);
        let head = task_diff(dir, None)?;
        assert_eq!(head.summary.files_changed, 2);
        assert!(!head.diff_text.contains("committed change"));

        fs::write(dir.join("tracked"), "界".repeat(100_000))?;
        let large = task_diff(dir, None)?;
        assert!(large.diff_text.len() <= 256 * 1024);
        assert!(large.diff_text.contains("truncated"));
        Ok(())
    }

    #[test]
    fn shortstat_handles_missing_counts() -> Result<()> {
        let repo = TempRepo::new()?;
        assert_eq!(diff_summary(&repo.0)?, DiffSummary::default());
        assert_eq!(
            parse_shortstat(" 1 file changed, 2 deletions(-)")?,
            DiffSummary {
                files_changed: 1,
                insertions: 0,
                deletions: 2
            }
        );
        assert_eq!(
            parse_shortstat("2 files changed, 1 insertion(+), 4 deletions(-)")?.insertions,
            1
        );
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn committed_paths_keep_literal_bytes_and_legacy_scans_ignore_commits() -> Result<()> {
        use std::os::unix::ffi::OsStrExt;
        let repo = TempRepo::new()?;
        run_git(&repo.0, &["config", "user.name", "Test"])?;
        run_git(&repo.0, &["config", "user.email", "test@example.invalid"])?;
        run_git(
            &repo.0,
            &["commit", "--no-gpg-sign", "--allow-empty", "-m", "base"],
        )?;
        let base = run_git(&repo.0, &["rev-parse", "HEAD"])?;
        let name = PathBuf::from(std::ffi::OsStr::from_bytes(b"z\n\xff"));
        fs::write(repo.0.join(&name), "data")?;
        run_git(&repo.0, &["add", "."])?;
        run_git(
            &repo.0,
            &["commit", "--no-gpg-sign", "-m", "add literal path"],
        )?;
        fs::write(repo.0.join("a"), "new")?;
        assert_eq!(changed_files_since(&repo.0, None)?, [PathBuf::from("a")]);
        assert_eq!(
            changed_files_since(&repo.0, Some(&base))?,
            [PathBuf::from("a"), name]
        );
        Ok(())
    }

    #[test]
    fn rename_uses_literal_destination() -> Result<()> {
        let repo = TempRepo::new()?;
        fs::write(repo.0.join("old"), "content")?;
        run_git(&repo.0, &["add", "old"])?;
        run_git(
            &repo.0,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--no-gpg-sign",
                "-m",
                "initial",
            ],
        )?;
        #[cfg(unix)]
        let dest = "new -> \"name\"";
        #[cfg(not(unix))]
        let dest = "new name";
        run_git(&repo.0, &["mv", "old", dest])?;
        assert_eq!(changed_files(&repo.0)?, [PathBuf::from(dest)]);
        Ok(())
    }
}
