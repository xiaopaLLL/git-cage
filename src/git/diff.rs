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
    task_diff_view(worktree_dir, base_commit, false)
}

pub(crate) fn task_diff_view(
    worktree_dir: &Path,
    base_commit: Option<&str>,
    stat_only: bool,
) -> Result<TaskDiffView> {
    let base = base_commit.unwrap_or("HEAD");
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
    let summary = parse_stat(&stat_text)?;
    let diff_text = if stat_only {
        String::new()
    } else {
        bounded_diff(worktree_dir, base)?
    };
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
    #[cfg(test)]
    super::tests::GIT_CALLS.set(super::tests::GIT_CALLS.get() + 1);
    const LIMIT: usize = 256 * 1024;
    const NOTICE: &str = "\n[Diff truncated at 256 KiB]\n";
    let mut child = Command::new("git")
        .current_dir(dir)
        .env("LC_ALL", "C")
        .args([
            "--no-optional-locks",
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

pub(crate) fn literal_path(bytes: &[u8]) -> Result<PathBuf> {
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
    let status = git_output(
        worktree_dir,
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--no-ahead-behind",
            "-uall",
        ],
    )?;
    changed_files_from_status(worktree_dir, base_ref, &status)
}

pub(super) fn changed_files_from_status(
    worktree_dir: &Path,
    base_ref: Option<&str>,
    status: &[u8],
) -> Result<Vec<PathBuf>> {
    let mut paths = BTreeSet::new();
    let mut head = None;
    let mut fields = status.split(|&b| b == 0);
    while let Some(entry) = fields.next() {
        if entry.is_empty() {
            break;
        }
        if let Some(oid) = entry.strip_prefix(b"# branch.oid ") {
            head = Some(oid);
            continue;
        }
        // Porcelain v2 -z keeps the destination in the record and the source
        // in the following field. Only split the fixed prefix of each record.
        let columns = match entry {
            [b'#', b' ', ..] => continue,
            [b'?', b' ', ..] => 2,
            [b'1', b' ', ..] => 9,
            [b'2', b' ', ..] => {
                fields
                    .next()
                    .filter(|s| !s.is_empty())
                    .context("Missing rename source")?;
                10
            }
            [b'u', b' ', ..] => 11,
            _ => anyhow::bail!("Invalid Git status record"),
        };
        let path = entry
            .splitn(columns, |&b| b == b' ')
            .nth(columns - 1)
            .filter(|s| !s.is_empty())
            .context("Missing Git status path")?;
        paths.insert(literal_path(path)?);
    }
    if let Some(base) =
        base_ref.filter(|base| head != Some(base.as_bytes()) || *base == "(initial)")
    {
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

pub fn diff_summary(worktree_dir: &Path) -> Result<DiffSummary> {
    parse_shortstat(&run_git(
        worktree_dir,
        &["diff", "--shortstat", "--end-of-options", "--"],
    )?)
}

fn parse_stat(output: &str) -> Result<DiffSummary> {
    parse_shortstat(output.trim_end().lines().next_back().unwrap_or_default())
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
    use crate::git::tests::{TempRepo, GIT_CALLS};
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

        GIT_CALLS.set(0);
        let view = task_diff(dir, Some(&base))?;
        assert_eq!(GIT_CALLS.get(), 3);
        GIT_CALLS.set(0);
        let stat = task_diff_view(dir, Some(&base), true)?;
        assert_eq!(GIT_CALLS.get(), 2);
        assert_eq!(stat.summary, view.summary);
        assert_eq!(stat.stat_text, view.stat_text);
        assert_eq!(stat.untracked, view.untracked);
        assert!(stat.diff_text.is_empty());
        GIT_CALLS.set(0);
        assert_eq!(
            changed_files_since(dir, Some(&base))?,
            ["committed", "new file", "staged", "tracked"].map(PathBuf::from)
        );
        assert_eq!(GIT_CALLS.get(), 2);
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
        assert_eq!(large.summary, task_diff_view(dir, None, true)?.summary);
        assert!(large.diff_text.len() <= 256 * 1024);
        assert!(large.diff_text.contains("truncated"));
        Ok(())
    }

    #[test]
    fn shortstat_handles_missing_counts() -> Result<()> {
        let repo = TempRepo::new()?;
        assert_eq!(diff_summary(&repo.0)?, DiffSummary::default());
        assert_eq!(parse_stat("")?, DiffSummary::default());
        for (tail, files_changed, insertions, deletions) in [
            ("1 file changed, 1 insertion(+)", 1, 1, 0),
            ("1 file changed, 1 deletion(-)", 1, 0, 1),
            (
                "3 files changed, 2 insertions(+), 17 deletions(-)",
                3,
                2,
                17,
            ),
            (
                "10000 files changed, 1234567 insertions(+)",
                10000,
                1234567,
                0,
            ),
        ] {
            assert_eq!(
                parse_stat(&format!(" file, with spaces | 1 +\n {tail}\n"))?,
                DiffSummary {
                    files_changed,
                    insertions,
                    deletions
                }
            );
        }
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
        assert_eq!(changed_files_since(&repo.0, None)?, [PathBuf::from(dest)]);
        let base = run_git(&repo.0, &["rev-parse", "HEAD"])?;
        GIT_CALLS.set(0);
        assert_eq!(
            changed_files_since(&repo.0, Some(&base))?,
            [PathBuf::from(dest)]
        );
        assert_eq!(GIT_CALLS.get(), 1);
        Ok(())
    }

    #[test]
    fn unmerged_and_copy_records_preserve_literal_names() -> Result<()> {
        let repo = TempRepo::new()?;
        let status = b"# branch.oid abc\0\
            u UU N... 1 2 3 4 a b c  conflict path\0\
            2 C. N... 1 2 3 a b C100 dest\0? source\0? extra file\0";
        assert_eq!(
            changed_files_from_status(&repo.0, None, status)?,
            [" conflict path", "dest", "extra file"].map(PathBuf::from)
        );
        Ok(())
    }
}
