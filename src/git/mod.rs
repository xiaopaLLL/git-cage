pub mod diff;
pub mod worktree;

use anyhow::{ensure, Context, Result};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Debug, Clone)]
pub struct RepoContext {
    pub repo_root: PathBuf,
    pub git_common_dir: PathBuf,
    pub cage_dir: PathBuf,
    pub worktrees_dir: PathBuf,
}

fn git_output(cwd: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("git")
        .env("LC_ALL", "C")
        .current_dir(cwd)
        .args(args)
        .output()
        .with_context(|| format!("Running git {args:?} in {}", cwd.display()))?;
    ensure!(
        output.status.success(),
        "git {args:?} in {} failed ({}): {}",
        cwd.display(),
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output.stdout)
}

pub fn run_git(cwd: &Path, args: &[&str]) -> Result<String> {
    let stdout = String::from_utf8(git_output(cwd, args)?).context("Git output is not UTF-8")?;
    Ok(stdout.trim().to_owned())
}

fn resolve_git_dir(cwd: &Path, flag: &str) -> Result<PathBuf> {
    let path = cwd.join(run_git(cwd, &["rev-parse", flag])?);
    path.canonicalize()
        .with_context(|| format!("Resolving {}", path.display()))
}

pub fn discover(start_dir: &Path) -> Result<RepoContext> {
    let current_toplevel = resolve_git_dir(start_dir, "--show-toplevel")?;
    let git_common_dir = resolve_git_dir(start_dir, "--git-common-dir")?;
    let listing = run_git(start_dir, &["worktree", "list", "--porcelain"])?;
    let repo_root = if listing.is_empty() {
        current_toplevel.clone()
    } else {
        let main = listing
            .lines()
            .find_map(|field| field.strip_prefix("worktree "))
            .context("Missing main worktree in git worktree list")?;
        Path::new(main)
            .canonicalize()
            .with_context(|| format!("Resolving main worktree {main}"))?
    };
    let cage_dir = repo_root.join(".cage");
    let worktrees_dir = cage_dir.join("worktrees");
    let start = start_dir
        .canonicalize()
        .context("Resolving cage starting directory")?;
    ensure!(
        !start.starts_with(&worktrees_dir) && !current_toplevel.starts_with(&worktrees_dir),
        "Cannot run cage inside a cage worktree. Run cage from the main repository at {}",
        repo_root.display()
    );
    Ok(RepoContext {
        repo_root,
        git_common_dir,
        cage_dir,
        worktrees_dir,
    })
}

pub fn attached_branch(repo_root: &Path) -> Result<String> {
    run_git(repo_root, &["symbolic-ref", "--short", "HEAD"])
        .context("Main repository is in detached HEAD state. Check out a branch before accepting a cage task")
}

pub fn current_branch(repo_root: &Path) -> Result<String> {
    run_git(repo_root, &["symbolic-ref", "--short", "HEAD"])
        .or_else(|_| run_git(repo_root, &["rev-parse", "--short", "HEAD"]))
}

pub fn ensure_cage_excluded(ctx: &RepoContext) -> Result<()> {
    let info = ctx.git_common_dir.join("info");
    fs::create_dir_all(&info).context("Creating Git info directory")?;
    let path = info.join("exclude");
    let existing = match fs::read(&path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Vec::new(),
        result => result.context("Reading Git info/exclude")?,
    };
    if existing
        .split(|&b| b == b'\n')
        .any(|line| matches!(line.trim_ascii(), b".cage/" | b".cage"))
    {
        return Ok(());
    }
    let entry = if existing.is_empty() || existing.ends_with(b"\n") {
        ".cage/\n"
    } else {
        "\n.cage/\n"
    };
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .context("Opening Git info/exclude")?
        .write_all(entry.as_bytes())
        .context("Appending Git info/exclude")
}

fn check_directory(path: &Path) -> Result<()> {
    ensure!(
        !path.is_symlink(),
        "Refusing symlink directory {}",
        path.display()
    );
    Ok(())
}

pub fn init_cage_dir(ctx: &RepoContext) -> Result<()> {
    check_directory(&ctx.cage_dir)?;
    check_directory(&ctx.worktrees_dir)?;
    fs::create_dir_all(&ctx.worktrees_dir).context("Creating cage worktrees directory")?;
    ensure_cage_excluded(ctx)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub struct TempRepo(pub PathBuf);
    impl TempRepo {
        pub fn new() -> Result<Self> {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "cage-unit-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path)?;
            let repo = Self(path);
            run_git(&repo.0, &["init", "-q"])?;
            Ok(repo)
        }
    }
    impl Drop for TempRepo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}
