pub mod compare;
pub mod diff;
pub mod worktree;

use anyhow::{ensure, Context, Result};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    process::Command,
    thread,
};

#[derive(Debug, Clone)]
pub struct RepoContext {
    pub repo_root: PathBuf,
    pub git_common_dir: PathBuf,
    pub cage_dir: PathBuf,
    pub worktrees_dir: PathBuf,
}

fn format_command_failure(stdout: &[u8], stderr: &[u8]) -> String {
    let stderr = String::from_utf8_lossy(stderr);
    let stderr = stderr.trim();
    let stdout = String::from_utf8_lossy(stdout);
    let stdout = stdout.trim();
    match (stderr.is_empty(), stdout.is_empty()) {
        (false, false) => format!("{stderr}\n{stdout}"),
        (false, true) => stderr.to_owned(),
        (true, false) => stdout.to_owned(),
        (true, true) => "no output".to_owned(),
    }
}

fn git_output(cwd: &Path, args: &[&str]) -> Result<Vec<u8>> {
    #[cfg(test)]
    tests::GIT_CALLS.set(tests::GIT_CALLS.get() + 1);
    let mut git = Command::new("git");
    if matches!(args.first(), Some(&"status" | &"diff")) {
        git.arg("--no-optional-locks");
    }
    let output = git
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
        format_command_failure(&output.stdout, &output.stderr)
    );
    Ok(output.stdout)
}

pub fn run_git(cwd: &Path, args: &[&str]) -> Result<String> {
    let stdout = String::from_utf8(git_output(cwd, args)?).context("Git output is not UTF-8")?;
    Ok(stdout.trim().to_owned())
}

#[cfg(any(windows, test))]
fn strip_verbatim_str(raw: &str) -> Option<String> {
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        return Some(format!(r"\\{unc}"));
    }
    if let Some(drive) = raw.strip_prefix(r"\\?\") {
        if drive.as_bytes().get(1) == Some(&b':') {
            return Some(drive.to_owned());
        }
    }
    None
}

/// Strips Windows' `\\?\` verbatim prefix from canonicalized drive/UNC paths so
/// Git for Windows and path comparisons against Git output stay consistent.
pub(crate) fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if let Some(stripped) = path.to_str().and_then(strip_verbatim_str) {
        return PathBuf::from(stripped);
    }
    path
}

pub(crate) fn canonicalize_path(path: &Path) -> Result<PathBuf> {
    let resolved = path
        .canonicalize()
        .with_context(|| format!("Resolving {}", path.display()))?;
    Ok(strip_verbatim_prefix(resolved))
}

fn resolve_git_dir(cwd: &Path, flag: &str) -> Result<PathBuf> {
    let path = cwd.join(run_git(cwd, &["rev-parse", flag])?);
    canonicalize_path(&path)
}

pub fn discover(start_dir: &Path) -> Result<RepoContext> {
    let paths = git_output(
        start_dir,
        &["rev-parse", "--show-toplevel", "--git-common-dir"],
    )?;
    let paths = std::str::from_utf8(&paths).context("Git paths are not UTF-8")?;
    let mut lines = paths.lines();
    let top = lines.next().context("Missing Git toplevel")?;
    let common = lines.next().context("Missing Git common directory")?;
    ensure!(
        !top.is_empty() && !common.is_empty() && lines.next().is_none(),
        "Invalid Git repository paths"
    );
    let current_toplevel = canonicalize_path(&start_dir.join(top))?;
    let git_common_dir = canonicalize_path(&start_dir.join(common))?;
    let dot_git = current_toplevel.join(".git");
    let repo_root = if dot_git.is_dir() && dot_git == git_common_dir {
        current_toplevel.clone()
    } else {
        let listing = run_git(start_dir, &["worktree", "list", "--porcelain"])?;
        let main = listing
            .lines()
            .find_map(|field| field.strip_prefix("worktree "))
            .or_else(|| listing.is_empty().then_some(top))
            .context("Missing main worktree in git worktree list")?;
        canonicalize_path(Path::new(main))
            .with_context(|| format!("Resolving main worktree {main}"))?
    };
    let cage_dir = repo_root.join(".cage");
    let worktrees_dir = cage_dir.join("worktrees");
    let start = canonicalize_path(start_dir).context("Resolving cage starting directory")?;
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

/// Bound concurrent Git processes and collect chunks in input order.
pub(crate) fn map_worktrees<'a, T: Sync, U: Send>(
    items: &'a [T],
    inspect: impl Fn(&'a T) -> U + Sync,
) -> Vec<U> {
    if items.len() < 2 {
        return items.iter().map(inspect).collect();
    }
    let workers = thread::available_parallelism()
        .map_or(2, |n| n.get())
        .clamp(2, 6)
        .min(items.len());
    thread::scope(|scope| {
        let handles: Vec<_> = items
            .chunks(items.len().div_ceil(workers))
            .map(|chunk| {
                let inspect = &inspect;
                let scan = move || chunk.iter().map(inspect).collect::<Vec<_>>();
                (chunk, thread::Builder::new().spawn_scoped(scope, scan))
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|(chunk, handle)| match handle {
                Ok(worker) => worker
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                Err(_) => chunk.iter().map(&inspect).collect(),
            })
            .collect()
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

    thread_local! {
        pub(crate) static GIT_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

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
            run_git(&repo.0, &["config", "core.autocrlf", "false"])?;
            Ok(repo)
        }
    }
    impl Drop for TempRepo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn discover_from_nested_main_and_linked_checkouts() -> Result<()> {
        let repo = TempRepo::new()?;
        let root = canonicalize_path(&repo.0)?;
        let nested = root.join("folder with spaces").join("nested");
        fs::create_dir_all(&nested)?;
        GIT_CALLS.set(0);
        let ctx = discover(&nested)?;
        assert_eq!(GIT_CALLS.get(), 1);
        assert_eq!(ctx.repo_root, root);
        assert_eq!(ctx.git_common_dir, root.join(".git"));
        run_git(
            &root,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--allow-empty",
                "--no-gpg-sign",
                "-m",
                "base",
            ],
        )?;
        let linked = root.join("linked checkout");
        for dir in [&linked, &ctx.worktrees_dir.join("task")] {
            run_git(
                &root,
                &[
                    "worktree",
                    "add",
                    "--detach",
                    dir.to_str().context("Invalid test path")?,
                ],
            )?;
        }
        let subdir = linked.join("subdir");
        fs::create_dir(&subdir)?;
        GIT_CALLS.set(0);
        let other = discover(&subdir)?;
        assert_eq!(GIT_CALLS.get(), 2);
        assert_eq!(other.repo_root, root);
        assert_eq!(other.git_common_dir, ctx.git_common_dir);
        let err = discover(&ctx.worktrees_dir.join("task")).unwrap_err();
        assert!(err.to_string().contains("inside a cage worktree"));
        assert!(discover(&ctx.worktrees_dir).is_err());
        Ok(())
    }

    #[test]
    fn parallel_scans_are_bounded_and_keep_input_order() -> Result<()> {
        let repo = TempRepo::new()?;
        let tasks: Vec<_> = (0..19).rev().collect();
        let results = map_worktrees(&tasks, |id| (id, thread::current().id(), discover(&repo.0)));
        let mut threads = std::collections::HashSet::new();
        assert_eq!(tasks.len(), results.len());
        for (expected, (id, worker, ctx)) in tasks.iter().zip(results) {
            assert_eq!(expected, id);
            threads.insert(worker);
            assert_eq!(ctx?.repo_root, canonicalize_path(&repo.0)?);
        }
        assert!(threads.len() <= 6);
        Ok(())
    }

    #[test]
    fn strip_verbatim_handles_drive_unc_and_plain_paths() {
        assert_eq!(
            strip_verbatim_str(r"\\?\C:\Users\runneradmin\repo").as_deref(),
            Some(r"C:\Users\runneradmin\repo")
        );
        assert_eq!(
            strip_verbatim_str(r"\\?\UNC\server\share\repo").as_deref(),
            Some(r"\\server\share\repo")
        );
        assert_eq!(strip_verbatim_str(r"C:\Users\runneradmin\repo"), None);
        assert_eq!(strip_verbatim_str("/tmp/repo"), None);
        assert_eq!(strip_verbatim_str(r"\\?\Volume{1234}\repo"), None);
    }

    #[test]
    fn failure_output_preserves_stdout_and_stderr() {
        assert_eq!(format_command_failure(b"out\n", b"err\n"), "err\nout");
        assert_eq!(format_command_failure(b"  ", b"err\n"), "err");
        assert_eq!(
            format_command_failure(b"CONFLICT (content)\n", b""),
            "CONFLICT (content)"
        );
        assert_eq!(format_command_failure(b" \n", b"\t"), "no output");
    }

    #[test]
    fn git_output_includes_merge_conflict_stdout() -> Result<()> {
        let repo = TempRepo::new()?;
        let root = &repo.0;
        run_git(root, &["config", "user.name", "Test"])?;
        run_git(root, &["config", "user.email", "test@example.invalid"])?;
        run_git(root, &["config", "commit.gpgsign", "false"])?;
        fs::write(root.join("README.md"), "base\n")?;
        run_git(root, &["add", "README.md"])?;
        run_git(root, &["commit", "-m", "base"])?;
        run_git(root, &["checkout", "-b", "other"])?;
        fs::write(root.join("README.md"), "other\n")?;
        run_git(root, &["commit", "-am", "other"])?;
        run_git(root, &["checkout", "-"])?;
        fs::write(root.join("README.md"), "main\n")?;
        run_git(root, &["commit", "-am", "main"])?;
        let err = git_output(root, &["merge", "other"])
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("CONFLICT") && err.contains("README.md"),
            "{err}"
        );
        Ok(())
    }
}
