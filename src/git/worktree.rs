use super::{
    attached_branch, check_directory, current_branch, diff::status_porcelain, git_output,
    init_cage_dir, resolve_git_dir, run_git, RepoContext,
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeMetadata {
    pub id: String,
    pub branch: String,
    pub path: PathBuf,
    pub port: u16,
    pub agent: Option<String>,
    #[serde(default)]
    pub base_commit: Option<String>,
    #[serde(default)]
    pub hydrated_copies: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct WorktreeEntry {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AcceptReport {
    pub id: String,
    pub branch: String,
    pub target_branch: String,
    pub squashed: bool,
    pub auto_committed: bool,
    pub cleaned: Vec<String>,
}

fn filtered_id(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn reserved_device_name(id: &str) -> bool {
    matches!(
        id.as_bytes(),
        b"con"
            | b"prn"
            | b"aux"
            | b"nul"
            | [b'c', b'o', b'm', b'1'..=b'9']
            | [b'l', b'p', b't', b'1'..=b'9']
    )
}

pub fn sanitize_id(raw: &str) -> String {
    let id = filtered_id(raw);
    if id.is_empty() {
        "task".into()
    } else if reserved_device_name(&id)
        || raw
            .split_once('.')
            .is_some_and(|(stem, _)| reserved_device_name(&filtered_id(stem)))
    {
        format!("task-{id}")
    } else {
        id
    }
}

fn validate_id(id: &str) -> Result<()> {
    ensure!(sanitize_id(id) == id, "Invalid cage task id {id:?}");
    Ok(())
}

pub fn branch_name(id: &str) -> String {
    format!("cage/{id}")
}

pub(crate) fn task_path(ctx: &RepoContext, id: &str) -> Result<PathBuf> {
    Ok(load_metadata(ctx, id)?
        .map(|meta| meta.path)
        .unwrap_or_else(|| ctx.worktrees_dir.join(id)))
}

pub fn accept_worktree(
    ctx: &RepoContext,
    id: &str,
    squash: bool,
    keep: bool,
    prune_others: bool,
) -> Result<AcceptReport> {
    let id = sanitize_id(id);
    let branch = branch_name(&id);
    let root = &ctx.repo_root;
    let target_branch = attached_branch(root)?;
    run_git(
        root,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
    .with_context(|| format!("Cannot find task branch {branch}"))?;
    let (path, copies) = match load_metadata(ctx, &id)? {
        Some(meta) => (meta.path, meta.hydrated_copies),
        None => (ctx.worktrees_dir.join(&id), Vec::new()),
    };
    ensure!(
        status_porcelain(root)?.is_empty(),
        "Main repository has uncommitted changes; commit or stash them before accepting a cage task"
    );

    let mut auto_committed = false;
    if path.try_exists().context("Checking task worktree")? {
        // Stale metadata or a branch switch must never snapshot another checkout.
        ensure!(
            resolve_git_dir(&path, "--git-common-dir")? == ctx.git_common_dir
                && current_branch(&path)? == branch,
            "Expected {branch} to be checked out at {}",
            path.display()
        );
        auto_committed = snapshot(&path, &id, &copies)?;
    }

    if squash {
        let git_dir = resolve_git_dir(root, "--git-dir")?;
        if let Err(error) = squash_merge(root, &branch, &id) {
            rollback_squash(ctx, &git_dir)
                .with_context(|| format!("Squash failed ({error:#}) and rollback failed"))?;
            return Err(error.context("Squash merge aborted. Restored the main checkout"));
        }
    } else if let Err(error) = git_output(root, &["merge", "--no-edit", &branch]) {
        rollback_merge(root)
            .with_context(|| format!("Merge failed ({error:#}) and rollback failed"))?;
        return Err(
            error.context("Merge failed or conflicted. Merge aborted and main checkout restored")
        );
    }
    let cleaned = if keep {
        Vec::new()
    } else if prune_others {
        clean_all(ctx, true)?
    } else {
        remove_worktree(ctx, &id, true)?;
        vec![id.clone()]
    };
    Ok(AcceptReport {
        id,
        branch,
        target_branch,
        squashed: squash,
        auto_committed,
        cleaned,
    })
}

fn sensitive_file(path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    let name = name.to_string_lossy().to_ascii_lowercase();
    matches!(
        name.as_str(),
        ".env" | "id_rsa" | "id_ed25519" | "id_ecdsa" | ".npmrc" | ".pypirc" | "credentials.json"
    ) || name.starts_with(".env.")
        || [".pem", ".key", ".p12", ".pfx"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

fn staged_paths(path: &Path) -> Result<Vec<u8>> {
    git_output(
        path,
        &["diff", "--cached", "--no-renames", "--name-only", "-z"],
    )
}

fn snapshot(path: &Path, id: &str, copies: &[PathBuf]) -> Result<bool> {
    let copies: Vec<_> = copies
        .iter()
        .map(|copy| copy.strip_prefix(".").unwrap_or(copy))
        .collect();
    let hydrated = |file: &Path| copies.iter().any(|copy| file.starts_with(copy));
    let mut changes = status_porcelain(path)?;
    changes.retain(|entry| !hydrated(&entry.path));
    let sensitive: Vec<_> = changes
        .iter()
        .filter(|entry| entry.code == "??" && sensitive_file(&entry.path))
        .map(|entry| entry.path.display().to_string())
        .collect();
    if !sensitive.is_empty() {
        bail!("Refusing to auto-commit sensitive files: {}. Remove them, commit them explicitly, or add them to .gitignore", sensitive.join(", "));
    }
    // Staged deletions are already absent from the index and cannot be added again.
    let to_add = changes
        .iter()
        .filter(|entry| entry.code != "D ")
        .map(|entry| git_path(&entry.path))
        .collect::<Result<Vec<_>>>()?;
    if !to_add.is_empty() {
        let mut args = vec!["--literal-pathspecs", "add", "-A", "--"];
        args.extend(to_add);
        git_output(path, &args)?;
    }

    // Limit the commit too: a hydrated file might already be staged by the task.
    let staged = staged_paths(path)?;
    let mut files = std::str::from_utf8(&staged)
        .context("Staged paths are not UTF-8")?
        .split_terminator('\0')
        .filter(|file| !hydrated(Path::new(file)))
        .peekable();
    if files.peek().is_none() {
        return Ok(false);
    }
    let message = format!("cage: snapshot changes from {id}");
    let mut commit = vec![
        "--literal-pathspecs",
        "commit",
        "--only",
        "-m",
        &message,
        "--",
    ];
    commit.extend(files);
    git_output(path, &commit)?;
    Ok(true)
}

fn squash_merge(root: &Path, branch: &str, id: &str) -> Result<()> {
    git_output(root, &["merge", "--squash", branch])?;
    ensure!(
        !staged_paths(root)?.is_empty(),
        "No changes to merge from {branch}"
    );
    git_output(
        root,
        &["commit", "-m", &format!("cage: accept {id} (squash)")],
    )?;
    Ok(())
}

fn rollback_squash(ctx: &RepoContext, git_dir: &Path) -> Result<()> {
    git_output(&ctx.repo_root, &["reset", "--hard", "HEAD"])?;
    for dir in [git_dir, &ctx.git_common_dir] {
        let msg = dir.join("SQUASH_MSG");
        match fs::remove_file(&msg) {
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            result => result.with_context(|| format!("Removing {}", msg.display()))?,
        }
    }
    ensure!(
        status_porcelain(&ctx.repo_root)?.is_empty(),
        "Main checkout still has changes after squash reset"
    );
    Ok(())
}

fn rollback_merge(root: &Path) -> Result<()> {
    if git_output(root, &["merge", "--abort"]).is_err() || !status_porcelain(root)?.is_empty() {
        git_output(root, &["reset", "--merge"])?;
    }
    ensure!(
        status_porcelain(root)?.is_empty(),
        "Main checkout still has changes after abort"
    );
    Ok(())
}

fn git_path(path: &Path) -> Result<&str> {
    path.to_str().context("Worktree path is not UTF-8")
}

pub fn create_worktree(ctx: &RepoContext, id: &str, base_ref: Option<&str>) -> Result<PathBuf> {
    validate_id(id)?;
    init_cage_dir(ctx)?;
    let path = ctx.worktrees_dir.join(id);
    check_directory(&path)?;
    let branch = branch_name(id);
    let mut args = vec!["worktree", "add", "-b", &branch, "--", git_path(&path)?];
    args.extend(base_ref);
    run_git(&ctx.repo_root, &args)?;
    Ok(path)
}

pub fn list_worktrees(ctx: &RepoContext) -> Result<Vec<WorktreeEntry>> {
    let output = run_git(&ctx.repo_root, &["worktree", "list", "--porcelain"])?;
    let mut entries = Vec::new();
    for line in output.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            entries.push(WorktreeEntry {
                path: path.into(),
                branch: None,
                head: None,
            });
        } else if let Some(entry) = entries.last_mut() {
            if let Some(head) = line.strip_prefix("HEAD ") {
                entry.head = Some(head.into());
            } else if let Some(branch) = line.strip_prefix("branch refs/heads/") {
                entry.branch = Some(branch.into());
            }
        }
    }
    Ok(entries)
}

fn remove_checkout(ctx: &RepoContext, path: &Path, force: bool) -> Result<()> {
    check_directory(path)?;
    if !path.try_exists().context("Checking worktree path")? {
        return Ok(());
    }
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.extend(["--", git_path(path)?]);
    git_output(&ctx.repo_root, &args).with_context(|| {
        if force {
            format!("Removing worktree {}", path.display())
        } else {
            format!(
                "Cannot remove {}. Commit changes or use --force to discard them",
                path.display()
            )
        }
    })?;
    if force
        && path
            .try_exists()
            .context("Checking for leftover worktree")?
    {
        fs::remove_dir_all(path).with_context(|| format!("Removing {}", path.display()))?;
    }
    Ok(())
}

fn cage_branches(ctx: &RepoContext) -> Result<Vec<String>> {
    let refs = run_git(
        &ctx.repo_root,
        &[
            "for-each-ref",
            "--format=%(refname:strip=2)",
            "refs/heads/cage/",
        ],
    )?;
    Ok(refs.lines().map(String::from).collect())
}

fn ensure_merged(ctx: &RepoContext, branch: &str) -> Result<()> {
    let root = &ctx.repo_root;
    let reference = format!("refs/heads/{branch}");
    let check = |target: &str| {
        git_output(root, &["merge-base", "--is-ancestor", &reference, target])
            .with_context(|| format!("Branch {branch} is not merged into {target}. Merge it first or use --force to discard it"))
    };
    check("HEAD")?;
    // branch -d checks a configured upstream instead of HEAD when it resolves.
    if let Ok(upstream) = run_git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--symbolic-full-name",
            &format!("{branch}@{{upstream}}"),
        ],
    ) {
        check(&upstream)?;
    }
    Ok(())
}

fn delete_branch(ctx: &RepoContext, branch: &str, force: bool) -> Result<()> {
    let flag = if force { "-D" } else { "-d" };
    git_output(&ctx.repo_root, &["branch", flag, "--", branch]).with_context(|| {
        if force {
            format!("Deleting branch {branch}")
        } else {
            format!("Cannot safely delete {branch}. Use --force to discard unmerged work")
        }
    })?;
    Ok(())
}

pub fn remove_worktree(ctx: &RepoContext, id: &str, force: bool) -> Result<()> {
    validate_id(id)?;
    check_directory(&ctx.cage_dir)?;
    check_directory(&ctx.worktrees_dir)?;
    let branch = branch_name(id);
    let exists = cage_branches(ctx)?.contains(&branch);
    if exists && !force {
        ensure_merged(ctx, &branch)?;
    }
    remove_checkout(ctx, &ctx.worktrees_dir.join(id), force)?;
    run_git(&ctx.repo_root, &["worktree", "prune"])?;
    if exists {
        delete_branch(ctx, &branch, force)?;
    }
    let path = metadata_path(ctx, id)?;
    match fs::remove_file(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        result => result.context("Removing task metadata"),
    }
}

pub fn clean_all(ctx: &RepoContext, force: bool) -> Result<Vec<String>> {
    check_directory(&ctx.cage_dir)?;
    check_directory(&ctx.worktrees_dir)?;
    let branches = cage_branches(ctx)?;
    let tasks: Vec<_> = list_worktrees(ctx)?
        .into_iter()
        .filter(|entry| entry.path.parent() == Some(&ctx.worktrees_dir))
        .collect();
    if !force {
        for branch in &branches {
            ensure_merged(ctx, branch)?;
        }
        for task in &tasks {
            check_directory(&task.path)?;
            if task.path.try_exists().context("Checking worktree path")? {
                ensure!(
                    status_porcelain(&task.path)?.is_empty(),
                    "Worktree {} has changes. Commit them or use --force to discard them",
                    task.path.display()
                );
            }
        }
    }
    let mut cleaned = BTreeSet::new();
    for entry in tasks {
        remove_checkout(ctx, &entry.path, force)?;
        cleaned.insert(
            entry
                .path
                .file_name()
                .context("Missing worktree id")?
                .to_string_lossy()
                .into_owned(),
        );
    }
    run_git(&ctx.repo_root, &["worktree", "prune"])?;
    for branch in branches {
        if let Some(id) = branch.strip_prefix("cage/") {
            delete_branch(ctx, &branch, force)?;
            cleaned.insert(id.to_owned());
        }
    }
    for path in metadata_files(ctx)? {
        fs::remove_file(&path).with_context(|| format!("Removing {}", path.display()))?;
        if let Some(id) = path.file_stem() {
            cleaned.insert(id.to_string_lossy().into_owned());
        }
    }
    Ok(cleaned.into_iter().collect())
}

fn metadata_dir(ctx: &RepoContext) -> Result<PathBuf> {
    check_directory(&ctx.cage_dir)?;
    let dir = ctx.cage_dir.join("meta");
    check_directory(&dir)?;
    Ok(dir)
}

fn metadata_path(ctx: &RepoContext, id: &str) -> Result<PathBuf> {
    validate_id(id)?;
    let path = metadata_dir(ctx)?.join(format!("{id}.json"));
    ensure!(
        !path.is_symlink(),
        "Refusing metadata symlink {}",
        path.display()
    );
    Ok(path)
}

fn metadata_files(ctx: &RepoContext) -> Result<Vec<PathBuf>> {
    let dir = metadata_dir(ctx)?;
    let mut files = Vec::new();
    if dir.try_exists().context("Checking metadata directory")? {
        for entry in fs::read_dir(dir).context("Listing metadata")? {
            let entry = entry.context("Reading metadata entry")?;
            if entry.path().extension().is_some_and(|ext| ext == "json")
                && entry
                    .file_type()
                    .context("Checking metadata file")?
                    .is_file()
            {
                files.push(entry.path());
            }
        }
    }
    files.sort();
    Ok(files)
}

// Serialize the metadata snapshot, port probe and publication across cage processes.
pub(crate) fn lock_port_allocation(ctx: &RepoContext) -> Result<fs::File> {
    let path = ctx.cage_dir.join("ports.lock");
    ensure!(!path.is_symlink(), "Refusing symlink {}", path.display());
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
        .context("Opening port allocation lock")?;
    file.lock().context("Locking port allocation")?;
    Ok(file)
}

pub fn save_metadata(ctx: &RepoContext, meta: &WorktreeMetadata) -> Result<()> {
    let path = metadata_path(ctx, &meta.id)?;
    fs::create_dir_all(metadata_dir(ctx)?).context("Creating metadata directory")?;
    let data = serde_json::to_vec_pretty(meta).context("Encoding metadata")?;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let (tmp, mut file) = loop {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_file_name(format!(".{}.{}.{seq}.tmp", meta.id, std::process::id()));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            result => break (tmp, result.context("Creating temporary metadata")?),
        }
    };
    let result = (|| {
        file.write_all(&data)?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, &path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.with_context(|| format!("Writing {}", path.display()))
}

fn read_metadata(path: &Path) -> Result<Option<WorktreeMetadata>> {
    let data = match fs::read(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        result => result.with_context(|| format!("Reading {}", path.display()))?,
    };
    serde_json::from_slice(&data)
        .map(Some)
        .with_context(|| format!("Parsing {}", path.display()))
}

pub fn load_metadata(ctx: &RepoContext, id: &str) -> Result<Option<WorktreeMetadata>> {
    read_metadata(&metadata_path(ctx, id)?)
}

pub fn list_metadata(ctx: &RepoContext) -> Result<Vec<WorktreeMetadata>> {
    let mut entries = Vec::new();
    for path in metadata_files(ctx)? {
        if let Some(meta) = read_metadata(&path)? {
            entries.push(meta);
        }
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::TempRepo;

    #[test]
    fn reserved_device_names_and_stems_are_safe_task_ids() -> Result<()> {
        let _repo = TempRepo::new()?;
        for (raw, expected) in [
            ("CON", "task-con"),
            ("nul", "task-nul"),
            ("aux", "task-aux"),
            ("prn", "task-prn"),
            ("com1", "task-com1"),
            ("COM9", "task-com9"),
            ("lpt1", "task-lpt1"),
            ("com1.txt", "task-com1txt"),
            ("NUL.env", "task-nulenv"),
            ("LPT9.backup.txt", "task-lpt9backuptxt"),
            ("co!n", "task-con"),
            ("com10", "com10"),
            ("lpt0", "lpt0"),
        ] {
            let id = sanitize_id(raw);
            assert_eq!(id, expected, "{raw}");
            validate_id(&id)?;
        }
        Ok(())
    }
}
