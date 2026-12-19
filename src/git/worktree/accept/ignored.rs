use super::{git_output, git_path};
use crate::git::diff::literal_path;
use anyhow::{ensure, Context, Result};
use std::{
    collections::BTreeSet,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

fn obstruction(root: &Path, incoming: &Path) -> Result<Option<PathBuf>> {
    let mut prefix = PathBuf::new();
    for component in incoming.components() {
        prefix.push(component);
        let meta = match fs::symlink_metadata(root.join(&prefix)) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            result => result.with_context(|| format!("Checking {}", prefix.display()))?,
        };
        if prefix == incoming || !meta.is_dir() {
            return Ok(Some(prefix));
        }
    }
    Ok(None)
}

fn fully_tracked(root: &Path, path: &Path) -> Result<bool> {
    // A tracked file may become a directory and vice versa. Don't apply
    // exclusions here: even one ignored descendant must prevent replacement.
    let paths = git_output(
        root,
        &[
            "--literal-pathspecs",
            "ls-files",
            "--cached",
            "--others",
            "--directory",
            "-t",
            "-z",
            "--",
            git_path(path)?,
        ],
    )?;
    // An existing path with no matches can be a case alias on Windows.
    Ok(!paths.is_empty() && !paths.split(|&b| b == 0).any(|p| p.starts_with(b"? ")))
}

pub(super) fn check(root: &Path, branch: &str) -> Result<()> {
    // Include rename destinations. Probe only incoming paths, not every ignored
    // build directory or worktree in the repository.
    let additions = git_output(
        root,
        &[
            "diff",
            "--no-renames",
            "--diff-filter=A",
            "--name-only",
            "-z",
            "HEAD",
            branch,
            "--",
        ],
    )?;
    let mut candidates = BTreeSet::new();
    for name in additions.split(|&b| b == 0).filter(|p| !p.is_empty()) {
        if let Some(path) = obstruction(root, &literal_path(name)?)? {
            candidates.insert(path);
        }
    }
    let mut blockers = Vec::new();
    for path in candidates {
        if !fully_tracked(root, &path)? {
            blockers.push(path.display().to_string());
        }
    }
    ensure!(
        blockers.is_empty(),
        "Refusing to overwrite ignored or untracked paths in the main checkout: {}. Move them aside before accepting.",
        blockers.join(", ")
    );
    Ok(())
}
