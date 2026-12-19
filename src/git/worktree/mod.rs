mod accept;
mod fingerprint;
pub(crate) use fingerprint::inspect_worktree;
pub use fingerprint::verification_fingerprint;
mod locks;
mod logs;
mod store;

pub(crate) use accept::{accept_with_policy, is_hydrated_path, sensitive_file};
pub use accept::{accept_worktree, AcceptReport};
use locks::cleanup_control_files;
pub(crate) use locks::{
    acquire_launch_lease, acquire_worker_lease, cleanup_task_tmp_dir, ensure_private_dir,
    ensure_task_tmp_dir, lock_lifecycle, lock_path, lock_port_allocation, locks_dir,
    sweep_orphan_tmp_files,
};
pub use locks::{
    acquire_task_lease, create_stop_sentinel, ensure_task_idle, is_task_active, lock_accept,
    remove_stop_sentinel, stop_path, stop_sentinel_exists, worker_job_path, TaskLease,
};
pub use logs::{log_path, open_log_writer, read_log, TaskLogWriter};
pub use store::{
    format_duration_ms, list_metadata, load_metadata, mark_task_started, now_unix_ms,
    record_task_error, record_task_killed, record_task_running_exit, record_task_verify,
    save_metadata, WorktreeMetadata, WorktreeRecord,
};
pub(crate) use store::{mark_run_started, record_task_sandbox_tier, record_verification_result};
use store::{metadata_files, metadata_path};

use super::{
    canonicalize_path, check_directory, current_branch, diff::status_porcelain, git_output,
    init_cage_dir, resolve_git_dir, run_git, RepoContext,
};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone)]
pub struct WorktreeEntry {
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CleanPreviewItem {
    pub id: String,
    pub worktree_path: Option<PathBuf>,
    pub branch: Option<String>,
    pub log_exists: bool,
    pub metadata_exists: bool,
    pub tmp_dir_exists: bool,
    pub active: bool,
    pub dirty: bool,
    pub unmerged: bool,
    pub needs_force: bool,
    pub would_remove: bool,
    pub blockers: Vec<String>,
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

pub(crate) fn validate_id(id: &str) -> Result<()> {
    ensure!(sanitize_id(id) == id, "Invalid cage task id {id:?}");
    Ok(())
}

pub fn branch_name(id: &str) -> String {
    format!("cage/{id}/work")
}

pub(crate) fn legacy_branch_name(id: &str) -> String {
    format!("cage/{id}")
}

fn parse_cage_branch_id(branch: &str) -> Option<&str> {
    let rest = branch.strip_prefix("cage/")?;
    if let Some(id) = rest.strip_suffix("/work") {
        (!id.is_empty() && !id.contains('/')).then_some(id)
    } else {
        (!rest.is_empty() && !rest.contains('/')).then_some(rest)
    }
}

fn validate_task_branch(id: &str, record: &WorktreeRecord) -> Result<()> {
    ensure!(
        record.id == id && parse_cage_branch_id(&record.branch) == Some(id),
        "Mismatched metadata for task '{id}': unexpected branch '{}'",
        record.branch
    );
    Ok(())
}

pub(crate) fn resolve_task_branch(
    ctx: &RepoContext,
    id: &str,
    record: Option<&WorktreeRecord>,
) -> Result<String> {
    if let Some(record) = record {
        validate_task_branch(id, record)?;
        return Ok(record.branch.clone());
    }
    let branches = cage_branches(ctx)?;
    let current = branch_name(id);
    if branches.contains(&current) {
        return Ok(current);
    }
    let legacy = legacy_branch_name(id);
    if branches.contains(&legacy) {
        return Ok(legacy);
    }
    Ok(current)
}

pub(crate) fn task_path(ctx: &RepoContext, id: &str) -> Result<PathBuf> {
    Ok(load_metadata(ctx, id)?
        .map(|record| record.task.path)
        .unwrap_or_else(|| ctx.worktrees_dir.join(id)))
}

pub(crate) fn load_resume_record(ctx: &RepoContext, id: &str) -> Result<WorktreeRecord> {
    let record = load_metadata(ctx, id)?.with_context(|| format!("Unknown task '{id}'"))?;
    validate_task_branch(id, &record)?;
    let path = &record.path;
    ensure!(
        path.is_dir(),
        "Missing worktree for task '{id}' at {}",
        path.display()
    );
    // Never grant sandbox access to the main checkout or a substituted worktree.
    ensure!(
        canonicalize_path(path)? == ctx.worktrees_dir.join(id)
            && resolve_git_dir(path, "--git-common-dir")? == ctx.git_common_dir
            && current_branch(path)? == record.branch,
        "Expected {} to be checked out at {}",
        record.branch,
        path.display()
    );
    Ok(record)
}

pub fn existing_task_ids(ctx: &RepoContext) -> Result<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    for record in list_metadata(ctx)? {
        ids.insert(record.task.id);
    }
    if ctx
        .worktrees_dir
        .try_exists()
        .context("Checking worktrees directory")?
    {
        check_directory(&ctx.worktrees_dir)?;
        for entry in fs::read_dir(&ctx.worktrees_dir).context("Listing worktrees")? {
            let entry = entry.context("Reading worktree entry")?;
            if let Some(name) = entry.file_name().to_str() {
                ids.insert(name.to_owned());
            }
        }
    }
    for branch in cage_branches(ctx)? {
        if let Some(id) = parse_cage_branch_id(&branch) {
            ids.insert(id.to_owned());
        }
    }
    Ok(ids)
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
            let raw = PathBuf::from(path);
            entries.push(WorktreeEntry {
                path: canonicalize_path(&raw).unwrap_or(raw),
            });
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
    let lease = acquire_task_lease(ctx, id)?;
    check_directory(&ctx.worktrees_dir)?;
    let record = load_metadata(ctx, id)?;
    let branch = resolve_task_branch(ctx, id, record.as_ref())?;
    let exists = cage_branches(ctx)?.contains(&branch);
    if exists && !force {
        ensure_merged(ctx, &branch)?;
    }
    remove_checkout(ctx, &ctx.worktrees_dir.join(id), force)?;
    run_git(&ctx.repo_root, &["worktree", "prune"])?;
    if exists {
        delete_branch(ctx, &branch, force)?;
    }
    remove_task_files(ctx, [id])?;
    cleanup_task_tmp_dir(ctx, id)?;
    let _transition = lock_lifecycle(ctx)?;
    drop(lease);
    cleanup_control_files(ctx, id)?;
    Ok(())
}

fn remove_task_files<'a>(ctx: &RepoContext, ids: impl IntoIterator<Item = &'a str>) -> Result<()> {
    for id in ids {
        let log = match log_path(ctx, id) {
            Ok(path) => Some(path),
            Err(_) => {
                // A corrupted log entry must not prevent metadata cleanup or rollback.
                remove_corrupt_log(ctx, id);
                None
            }
        };
        let mut paths = vec![metadata_path(ctx, id)?];
        paths.extend(log);
        for path in paths {
            match retry_windows_io(|| fs::remove_file(&path)) {
                Err(e) if e.kind() == ErrorKind::NotFound => (),
                result => result.with_context(|| format!("Removing {}", path.display()))?,
            }
        }
    }
    Ok(())
}

fn remove_corrupt_log(ctx: &RepoContext, id: &str) {
    if validate_id(id).is_err() || check_directory(&ctx.cage_dir).is_err() {
        return;
    }
    let logs = ctx.cage_dir.join("logs");
    if logs.is_symlink() {
        return;
    }
    let path = logs.join(format!("{id}.log"));
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() || meta.is_file() => {
            let _ = fs::remove_file(path);
        }
        Ok(meta) if meta.is_dir() => {
            let _ = fs::remove_dir_all(path);
        }
        _ => {}
    }
}

struct CleanupScope {
    tasks: Vec<WorktreeEntry>,
    branches: Vec<String>,
    ids: BTreeSet<String>,
}

fn cleanup_scope(ctx: &RepoContext) -> Result<CleanupScope> {
    check_directory(&ctx.cage_dir)?;
    check_directory(&ctx.worktrees_dir)?;
    let mut branches = cage_branches(ctx)?;
    branches.retain(|branch| parse_cage_branch_id(branch).is_some());
    let tasks: Vec<_> = list_worktrees(ctx)?
        .into_iter()
        .filter(|entry| entry.path.parent() == Some(&ctx.worktrees_dir))
        .collect();
    // Freeze the cleanup scope before any removal, including metadata-only tasks.
    let mut ids = BTreeSet::new();
    for task in &tasks {
        let id = task
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .context("Invalid worktree id")?;
        ids.insert(id.to_owned());
    }
    for branch in &branches {
        if let Some(id) = parse_cage_branch_id(branch) {
            ids.insert(id.to_owned());
        }
    }
    for path in metadata_files(ctx)? {
        let id = path
            .file_stem()
            .and_then(|name| name.to_str())
            .context("Invalid metadata id")?;
        ids.insert(id.to_owned());
    }
    Ok(CleanupScope {
        tasks,
        branches,
        ids,
    })
}

fn acquire_scope_leases(ctx: &RepoContext, ids: &BTreeSet<String>) -> Result<Vec<TaskLease>> {
    let mut leases = Vec::with_capacity(ids.len());
    for id in ids {
        leases.push(acquire_task_lease(ctx, id)?);
    }
    Ok(leases)
}

fn validate_scope(ctx: &RepoContext, scope: &CleanupScope, force: bool) -> Result<()> {
    if !force {
        for branch in &scope.branches {
            ensure_merged(ctx, branch)?;
        }
        for task in &scope.tasks {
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
    Ok(())
}

fn remove_scope(ctx: &RepoContext, scope: &CleanupScope, force: bool) -> Result<()> {
    for entry in &scope.tasks {
        remove_checkout(ctx, &entry.path, force)?;
    }
    run_git(&ctx.repo_root, &["worktree", "prune"])?;
    for branch in &scope.branches {
        delete_branch(ctx, branch, force)?;
    }
    remove_task_files(ctx, scope.ids.iter().map(String::as_str))?;
    for id in &scope.ids {
        cleanup_task_tmp_dir(ctx, id)?;
    }
    Ok(())
}

pub fn clean_all(ctx: &RepoContext, force: bool) -> Result<Vec<String>> {
    let scope = cleanup_scope(ctx)?;
    if scope.ids.is_empty() {
        sweep_orphan_tmp_files(ctx);
        return Ok(Vec::new());
    }
    let leases = acquire_scope_leases(ctx, &scope.ids)?;
    validate_scope(ctx, &scope, force)?;
    remove_scope(ctx, &scope, force)?;
    let cleaned: Vec<String> = scope.ids.into_iter().collect();
    let transition = lock_lifecycle(ctx)?;
    drop(leases);
    for id in &cleaned {
        cleanup_control_files(ctx, id)?;
    }
    drop(transition);
    sweep_orphan_tmp_files(ctx);
    Ok(cleaned)
}

pub fn preview_clean(
    ctx: &RepoContext,
    id: Option<&str>,
    force: bool,
) -> Result<Vec<CleanPreviewItem>> {
    let branches = cage_branches(ctx)?;
    if let Some(raw) = id {
        validate_id(raw)?;
        return Ok(preview_clean_task(ctx, raw, force, &branches)?
            .into_iter()
            .collect());
    }
    let scope = cleanup_scope(ctx)?;
    let mut items = Vec::with_capacity(scope.ids.len());
    for id in &scope.ids {
        if let Some(item) = preview_clean_task(ctx, id, force, &branches)? {
            items.push(item);
        }
    }
    Ok(items)
}

fn preview_clean_task(
    ctx: &RepoContext,
    id: &str,
    force: bool,
    branches: &[String],
) -> Result<Option<CleanPreviewItem>> {
    let metadata_exists = metadata_path(ctx, id)
        .ok()
        .is_some_and(|path| path.is_file());
    let log_exists = log_path(ctx, id).ok().is_some_and(|path| path.is_file());
    let tmp_dir_exists = ctx
        .cage_dir
        .join("tmp")
        .join(id)
        .try_exists()
        .unwrap_or(false);
    // Keep preview usable even if a task's metadata JSON is corrupted.
    let record = load_metadata(ctx, id).ok().flatten();
    let resolved_branch = resolve_task_branch(ctx, id, record.as_ref())?;
    let branch = branches
        .iter()
        .any(|name| name == &resolved_branch)
        .then_some(resolved_branch);
    let worktree_dir = ctx.worktrees_dir.join(id);
    let worktree_path = worktree_dir.is_dir().then_some(worktree_dir);
    if worktree_path.is_none()
        && branch.is_none()
        && !metadata_exists
        && !log_exists
        && !tmp_dir_exists
    {
        return Ok(None);
    }
    let active = is_task_active(ctx, id)?;
    let dirty = worktree_path
        .as_ref()
        .is_some_and(|path| path.is_dir() && status_porcelain(path).is_ok_and(|s| !s.is_empty()));
    let unmerged = branch
        .as_deref()
        .is_some_and(|name| ensure_merged(ctx, name).is_err());
    let needs_force = dirty || unmerged;
    let mut blockers = Vec::new();
    if active {
        blockers.push("task is active (running or verifying)".to_owned());
    }
    if !force && dirty {
        blockers.push("worktree has uncommitted changes (use --force)".to_owned());
    }
    if !force && unmerged {
        blockers.push("branch is not merged into HEAD (use --force)".to_owned());
    }
    let would_remove = blockers.is_empty();
    Ok(Some(CleanPreviewItem {
        id: id.to_owned(),
        worktree_path,
        branch,
        log_exists,
        metadata_exists,
        tmp_dir_exists,
        active,
        dirty,
        unmerged,
        needs_force,
        would_remove,
        blockers,
    }))
}

#[cfg(any(windows, test))]
pub(super) fn is_transient_windows_io_error(raw_os_error: Option<i32>) -> bool {
    // ERROR_ACCESS_DENIED (5, delete-pending) and ERROR_SHARING_VIOLATION (32).
    matches!(raw_os_error, Some(5 | 32))
}

pub(super) fn retry_windows_io<T>(op: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let mut op = op;
    #[cfg(windows)]
    {
        const MAX_ATTEMPTS: usize = 10;
        const RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(10);
        let mut attempt = 1;
        loop {
            match op() {
                Err(err)
                    if attempt < MAX_ATTEMPTS
                        && is_transient_windows_io_error(err.raw_os_error()) =>
                {
                    attempt += 1;
                    std::thread::sleep(RETRY_DELAY);
                }
                result => return result,
            }
        }
    }
    #[cfg(not(windows))]
    {
        op()
    }
}

#[cfg(test)]
mod tests;
