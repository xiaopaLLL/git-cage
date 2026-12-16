use super::{git_output, run_git};
use anyhow::{ensure, Context, Result};
use std::path::{Path, PathBuf};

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
        #[cfg(unix)]
        let path = {
            use std::os::unix::ffi::OsStrExt;
            PathBuf::from(std::ffi::OsStr::from_bytes(&field[3..]))
        };
        #[cfg(not(unix))]
        let path = PathBuf::from(std::str::from_utf8(&field[3..]).context("Invalid status path")?);
        entries.push(StatusEntry {
            code: code.into(),
            path,
        });
    }
    Ok(entries)
}

pub fn changed_files(worktree_dir: &Path) -> Result<Vec<PathBuf>> {
    Ok(status_porcelain(worktree_dir)?
        .into_iter()
        .map(|entry| entry.path)
        .collect())
}

pub fn diff_summary(worktree_dir: &Path) -> Result<DiffSummary> {
    parse_shortstat(&run_git(worktree_dir, &["diff", "--shortstat"])?)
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
