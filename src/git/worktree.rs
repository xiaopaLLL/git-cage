use super::{
    attached_branch, canonicalize_path, check_directory, current_branch, diff::status_porcelain,
    git_output, init_cage_dir, resolve_git_dir, run_git, RepoContext,
};
use crate::event::VerifyOutcome;
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Borrow,
    collections::BTreeSet,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, ErrorKind, Read, Seek, SeekFrom, Write},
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

// Keep existing WorktreeMetadata literals valid while extending the flat JSON record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeRecord {
    #[serde(flatten)]
    pub task: WorktreeMetadata,
    #[serde(default)]
    pub hydrated_symlinks: Vec<PathBuf>,
    #[serde(default)]
    pub last_exit_code: Option<i32>,
    #[serde(default)]
    pub last_verify: Option<VerifyOutcome>,
}

impl std::ops::Deref for WorktreeRecord {
    type Target = WorktreeMetadata;

    fn deref(&self) -> &Self::Target {
        &self.task
    }
}

impl std::ops::DerefMut for WorktreeRecord {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.task
    }
}

impl Borrow<WorktreeMetadata> for WorktreeRecord {
    fn borrow(&self) -> &WorktreeMetadata {
        &self.task
    }
}

#[derive(Debug, Clone)]
pub struct WorktreeEntry {
    pub path: PathBuf,
    pub branch: Option<String>,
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

#[derive(Debug)]
pub struct TaskLease {
    _file: File,
    id: String,
}

impl TaskLease {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }
}

impl Drop for TaskLease {
    fn drop(&mut self) {
        // A concurrent fork can retain a duplicate until exec, delaying close-based unlock.
        let _ = self._file.unlock();
    }
}

fn locks_dir(ctx: &RepoContext) -> Result<PathBuf> {
    check_directory(&ctx.cage_dir)?;
    let dir = ctx.cage_dir.join("locks");
    check_directory(&dir)?;
    Ok(dir)
}

fn lock_path(ctx: &RepoContext, id: &str) -> Result<PathBuf> {
    validate_id(id)?;
    let path = locks_dir(ctx)?.join(format!("{id}.lock"));
    ensure!(
        !path.is_symlink(),
        "Refusing task lock symlink {}",
        path.display()
    );
    Ok(path)
}

fn try_lock_task(file: &File, id: &str) -> Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(err)) => Err(err).with_context(|| format!("Locking task '{id}'")),
    }
}

fn active_task_error(id: &str) -> anyhow::Error {
    anyhow::anyhow!("Task '{id}' is currently active (running or verifying) in another cage process; stop it first")
}

pub fn acquire_task_lease(ctx: &RepoContext, id: &str) -> Result<TaskLease> {
    let path = lock_path(ctx, id)?;
    fs::create_dir_all(path.parent().context("Missing task locks directory")?)
        .context("Creating task locks directory")?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .with_context(|| format!("Opening task lock {}", path.display()))?;
    ensure!(try_lock_task(&file, id)?, active_task_error(id));
    Ok(TaskLease {
        _file: file,
        id: id.to_owned(),
    })
}

pub fn ensure_task_idle(ctx: &RepoContext, id: &str) -> Result<()> {
    ensure!(!is_task_active(ctx, id)?, active_task_error(id));
    Ok(())
}

pub fn is_task_active(ctx: &RepoContext, id: &str) -> Result<bool> {
    let path = lock_path(ctx, id)?;
    let file = match OpenOptions::new().read(true).write(true).open(&path) {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
        result => result.with_context(|| format!("Opening task lock {}", path.display()))?,
    };
    if !try_lock_task(&file, id)? {
        return Ok(true);
    }
    file.unlock()
        .with_context(|| format!("Unlocking task '{id}'"))?;
    Ok(false)
}

pub fn branch_name(id: &str) -> String {
    format!("cage/{id}")
}

pub(crate) fn task_path(ctx: &RepoContext, id: &str) -> Result<PathBuf> {
    Ok(load_metadata(ctx, id)?
        .map(|record| record.task.path)
        .unwrap_or_else(|| ctx.worktrees_dir.join(id)))
}

pub(crate) fn load_resume_record(ctx: &RepoContext, id: &str) -> Result<WorktreeRecord> {
    let record = load_metadata(ctx, id)?.with_context(|| format!("Unknown task '{id}'"))?;
    ensure!(record.id == id, "Mismatched metadata for task '{id}'");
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

pub fn accept_worktree(
    ctx: &RepoContext,
    id: &str,
    squash: bool,
    keep: bool,
    prune_others: bool,
) -> Result<AcceptReport> {
    let id = sanitize_id(id);
    ensure_task_idle(ctx, &id)?;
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
    let record = load_metadata(ctx, &id)?;
    let fallback = ctx.worktrees_dir.join(&id);
    let path = record.as_ref().map_or(&fallback, |meta| &meta.path);
    ensure!(
        status_porcelain(root)?.is_empty(),
        "Main repository has uncommitted changes; commit or stash them before accepting a cage task"
    );

    if !keep && prune_others {
        idle_cleanup_scope(ctx)?;
    }

    let mut auto_committed = false;
    if path.try_exists().context("Checking task worktree")? {
        // Stale metadata or a branch switch must never snapshot another checkout.
        ensure!(
            resolve_git_dir(path, "--git-common-dir")? == ctx.git_common_dir
                && current_branch(path)? == branch,
            "Expected {branch} to be checked out at {}",
            path.display()
        );
        auto_committed = match record.as_ref() {
            Some(meta) => snapshot(
                path,
                &id,
                &meta.hydrated_copies,
                &meta.hydrated_symlinks,
                meta.base_commit.as_deref(),
            )?,
            None => snapshot(path, &id, &[], &[], None)?,
        };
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
    if matches!(
        name.as_str(),
        ".env.example" | ".env.sample" | ".env.template"
    ) {
        return false;
    }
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

fn check_sensitive_paths<'a>(
    path: &Path,
    base: &str,
    files: impl Iterator<Item = &'a Path>,
) -> Result<()> {
    let mut sensitive = Vec::new();
    for file in files.filter(|file| sensitive_file(file)) {
        let name = git_path(file)?;
        let tracked = git_output(
            path,
            &[
                "--literal-pathspecs",
                "ls-tree",
                "-r",
                "--name-only",
                "-z",
                "--end-of-options",
                base,
                "--",
                name,
            ],
        )?;
        if !tracked
            .split(|&byte| byte == 0)
            .any(|entry| entry == name.as_bytes())
        {
            sensitive.push(name);
        }
    }
    if !sensitive.is_empty() {
        bail!("Refusing to auto-commit sensitive files: {}. Remove them, commit them explicitly, or unstage them and add them to .gitignore", sensitive.join(", "));
    }
    Ok(())
}

fn snapshot(
    path: &Path,
    id: &str,
    copies: &[PathBuf],
    symlinks: &[PathBuf],
    base_commit: Option<&str>,
) -> Result<bool> {
    let base = base_commit.unwrap_or("HEAD");
    let excluded: Vec<_> = copies
        .iter()
        .chain(symlinks)
        .map(|copy| copy.strip_prefix(".").unwrap_or(copy))
        .collect();
    let hydrated = |file: &Path| excluded.iter().any(|prefix| file.starts_with(prefix));
    let mut changes = status_porcelain(path)?;
    changes.retain(|entry| !hydrated(&entry.path));
    check_sensitive_paths(path, base, changes.iter().map(|entry| entry.path.as_path()))?;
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
    let files = std::str::from_utf8(&staged)
        .context("Staged paths are not UTF-8")?
        .split_terminator('\0')
        .filter(|file| !hydrated(Path::new(file)))
        .collect::<Vec<_>>();
    if files.is_empty() {
        return Ok(false);
    }
    check_sensitive_paths(path, base, files.iter().map(Path::new))?;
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
            let raw = PathBuf::from(path);
            entries.push(WorktreeEntry {
                path: canonicalize_path(&raw).unwrap_or(raw),
                branch: None,
            });
        } else if let Some(entry) = entries.last_mut() {
            if let Some(branch) = line.strip_prefix("branch refs/heads/") {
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
    ensure_task_idle(ctx, id)?;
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
    remove_task_files(ctx, [id])
}

fn remove_task_files<'a>(ctx: &RepoContext, ids: impl IntoIterator<Item = &'a str>) -> Result<()> {
    for id in ids {
        for path in [log_path(ctx, id)?, metadata_path(ctx, id)?] {
            match fs::remove_file(&path) {
                Err(e) if e.kind() == ErrorKind::NotFound => (),
                result => result.with_context(|| format!("Removing {}", path.display()))?,
            }
        }
        // An unlocked file left behind is harmless and can be reused.
        let _ = fs::remove_file(lock_path(ctx, id)?);
    }
    Ok(())
}

struct CleanupScope {
    tasks: Vec<WorktreeEntry>,
    branches: Vec<String>,
    ids: BTreeSet<String>,
}

fn idle_cleanup_scope(ctx: &RepoContext) -> Result<CleanupScope> {
    check_directory(&ctx.cage_dir)?;
    check_directory(&ctx.worktrees_dir)?;
    let branches = cage_branches(ctx)?;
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
        if let Some(id) = branch.strip_prefix("cage/") {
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
    for id in &ids {
        ensure_task_idle(ctx, id)?;
    }
    Ok(CleanupScope {
        tasks,
        branches,
        ids,
    })
}

pub fn clean_all(ctx: &RepoContext, force: bool) -> Result<Vec<String>> {
    let CleanupScope {
        tasks,
        branches,
        ids: cleaned,
    } = idle_cleanup_scope(ctx)?;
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
    for entry in tasks {
        remove_checkout(ctx, &entry.path, force)?;
    }
    run_git(&ctx.repo_root, &["worktree", "prune"])?;
    for branch in branches {
        delete_branch(ctx, &branch, force)?;
    }
    remove_task_files(ctx, cleaned.iter().map(String::as_str))?;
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

pub fn save_metadata(
    ctx: &RepoContext,
    meta: &(impl Borrow<WorktreeMetadata> + Serialize),
) -> Result<()> {
    let id = &meta.borrow().id;
    let path = metadata_path(ctx, id)?;
    fs::create_dir_all(metadata_dir(ctx)?).context("Creating metadata directory")?;
    let data = serde_json::to_vec_pretty(meta).context("Encoding metadata")?;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let (tmp, mut file) = loop {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_file_name(format!(".{id}.{}.{seq}.tmp", std::process::id()));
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

fn read_metadata(path: &Path) -> Result<Option<WorktreeRecord>> {
    let data = match fs::read(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        result => result.with_context(|| format!("Reading {}", path.display()))?,
    };
    serde_json::from_slice(&data)
        .map(Some)
        .with_context(|| format!("Parsing {}", path.display()))
}

pub fn load_metadata(ctx: &RepoContext, id: &str) -> Result<Option<WorktreeRecord>> {
    read_metadata(&metadata_path(ctx, id)?)
}

fn update_record(
    ctx: &RepoContext,
    id: &str,
    update: impl FnOnce(&mut WorktreeRecord),
) -> Result<()> {
    if let Some(mut record) = load_metadata(ctx, id)? {
        ensure!(record.id == id, "Mismatched metadata for task '{id}'");
        update(&mut record);
        save_metadata(ctx, &record)?;
    }
    Ok(())
}

pub fn record_task_exit(ctx: &RepoContext, id: &str, exit_code: i32) -> Result<()> {
    update_record(ctx, id, |record| {
        record.last_exit_code = Some(exit_code);
        // A previous session's check never describes this exit.
        record.last_verify = None;
    })
}

pub fn record_task_verify(ctx: &RepoContext, id: &str, outcome: VerifyOutcome) -> Result<()> {
    update_record(ctx, id, |record| record.last_verify = Some(outcome))
}

pub fn log_path(ctx: &RepoContext, id: &str) -> Result<PathBuf> {
    validate_id(id)?;
    check_directory(&ctx.cage_dir)?;
    let dir = ctx.cage_dir.join("logs");
    check_directory(&dir)?;
    let path = dir.join(format!("{id}.log"));
    match fs::symlink_metadata(&path) {
        Err(err) if err.kind() == ErrorKind::NotFound => (),
        result => {
            let meta = result.with_context(|| format!("Checking log {}", path.display()))?;
            ensure!(
                !meta.is_symlink(),
                "Refusing log symlink {}",
                path.display()
            );
            ensure!(
                meta.is_file(),
                "Expected a regular log file {}",
                path.display()
            );
        }
    }
    Ok(path)
}

pub fn read_log(ctx: &RepoContext, id: &str) -> Result<Option<Vec<u8>>> {
    let path = log_path(ctx, id)?;
    match fs::read(&path) {
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        result => result
            .map(Some)
            .with_context(|| format!("Reading log {}", path.display())),
    }
}

pub const RESUME_LOG_SEPARATOR: &[u8] = b"\r\n\x1b[90m--- cage resume ---\x1b[0m\r\n";

pub(crate) fn open_resume_log(
    ctx: &RepoContext,
    id: &str,
    max_bytes: u64,
) -> Result<(TaskLogWriter, Vec<u8>)> {
    let mut history = read_log(ctx, id)?.unwrap_or_default();
    let mut log = open_log_writer(ctx, id, max_bytes, true)?;
    if !history.is_empty() {
        log.write_all(RESUME_LOG_SEPARATOR)
            .context("Writing resume separator")?;
        history.extend_from_slice(RESUME_LOG_SEPARATOR);
    }
    Ok((log, history))
}

pub struct TaskLogWriter {
    file: File,
    size: u64,
    max_bytes: u64,
}

pub fn open_log_writer(
    ctx: &RepoContext,
    id: &str,
    max_bytes: u64,
    append: bool,
) -> Result<TaskLogWriter> {
    let path = log_path(ctx, id)?;
    fs::create_dir_all(path.parent().context("Missing logs directory")?)
        .context("Creating task logs directory")?;
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create(true)
        .truncate(!append);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&path)
        .with_context(|| format!("Opening log {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // OpenOptions::mode only applies when creating a file.
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .context("Restricting task log permissions")?;
    }
    let size = file
        .seek(SeekFrom::End(0))
        .context("Seeking to end of task log")?;
    let mut writer = TaskLogWriter {
        file,
        size,
        max_bytes,
    };
    if size > max_bytes {
        writer
            .replace_tail(max_bytes, &[])
            .context("Trimming existing task log")?;
    }
    Ok(writer)
}

impl TaskLogWriter {
    fn replace_tail(&mut self, keep: u64, bytes: &[u8]) -> io::Result<()> {
        // Copy forward in bounded chunks so overlapping ranges and large caps are safe.
        let skip = self.size - keep;
        let mut copied = 0;
        let mut buf = [0; 64 * 1024];
        while copied < keep {
            let n = (keep - copied).min(buf.len() as u64) as usize;
            self.file.seek(SeekFrom::Start(skip + copied))?;
            self.file.read_exact(&mut buf[..n])?;
            self.file.seek(SeekFrom::Start(copied))?;
            self.file.write_all(&buf[..n])?;
            copied += n as u64;
        }
        self.file.seek(SeekFrom::Start(keep))?;
        self.file.write_all(bytes)?;
        self.size = keep + bytes.len() as u64;
        self.file.set_len(self.size)?;
        Ok(())
    }
}

impl Write for TaskLogWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let len = bytes.len() as u64;
        if len <= self.max_bytes - self.size {
            self.file.write_all(bytes)?;
            self.size += len;
        } else if self.max_bytes > 0 {
            let take = self.max_bytes.min(len);
            self.replace_tail(self.max_bytes - take, &bytes[bytes.len() - take as usize..])?;
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

pub fn list_metadata(ctx: &RepoContext) -> Result<Vec<WorktreeRecord>> {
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
    use crate::git::{discover, tests::TempRepo};

    #[test]
    fn legacy_metadata_records_results_and_clears_stale_checks() -> Result<()> {
        let repo = TempRepo::new()?;
        let ctx = discover(&repo.0)?;
        record_task_exit(&ctx, "task", 1)?;
        record_task_verify(&ctx, "task", VerifyOutcome::Pending)?;
        assert!(load_metadata(&ctx, "task")?.is_none());
        fs::create_dir_all(metadata_dir(&ctx)?)?;
        fs::write(
            metadata_path(&ctx, "task")?,
            br#"{
            "id":"task","branch":"cage/task","path":"task","port":4000,
            "agent":null,"base_commit":null,"hydrated_copies":[],"hydrated_symlinks":["assets"]
        }"#,
        )?;
        let record = || load_metadata(&ctx, "task")?.context("Missing record");
        assert_eq!(record()?.last_exit_code, None);
        assert_eq!(record()?.last_verify, None);
        let failed = VerifyOutcome::Failed {
            exit_code: 5,
            output: "check".into(),
        };
        record_task_exit(&ctx, "task", 0)?;
        record_task_verify(&ctx, "task", failed.clone())?;
        assert_eq!(record()?.last_exit_code, Some(0));
        assert_eq!(record()?.last_verify, Some(failed));
        record_task_exit(&ctx, "task", 7)?;
        assert_eq!(record()?.last_exit_code, Some(7));
        assert_eq!(record()?.last_verify, None);
        assert_eq!(record()?.hydrated_symlinks, [PathBuf::from("assets")]);
        Ok(())
    }

    #[test]
    fn activity_probe_neither_creates_nor_holds_a_lock() -> Result<()> {
        let repo = TempRepo::new()?;
        let ctx = discover(&repo.0)?;
        assert!(!is_task_active(&ctx, "task")?);
        assert!(!lock_path(&ctx, "task")?.exists());
        let lease = acquire_task_lease(&ctx, "task")?;
        assert!(is_task_active(&ctx, "task")?);
        drop(lease);
        assert!(!is_task_active(&ctx, "task")?);
        acquire_task_lease(&ctx, "task")?;
        Ok(())
    }

    #[test]
    fn logs_append_trim_and_truncate_in_place() -> Result<()> {
        let repo = TempRepo::new()?;
        let ctx = discover(&repo.0)?;
        assert!(read_log(&ctx, "task")?.is_none());
        assert!(open_log_writer(&ctx, "../task", 10, false).is_err());
        let open = |cap, append| open_log_writer(&ctx, "task", cap, append);
        let log = || read_log(&ctx, "task")?.context("Missing log");
        open(10, false)?.write_all(b"abc")?;
        open(10, true)?.write_all(b"def")?;
        assert_eq!(log()?, b"abcdef");
        let mut writer = open(5, true)?;
        assert_eq!(log()?, b"bcdef");
        writer.write_all(b"gh")?;
        assert_eq!(log()?, b"defgh");
        writer.write_all(b"12345\xff")?;
        assert_eq!(log()?, b"2345\xff");
        drop(writer);
        open(10, false)?.write_all(b"x")?;
        assert_eq!(log()?, b"x");
        open(0, true)?.write_all(b"discard")?;
        assert!(log()?.is_empty());
        let mut writer = open(100_000, false)?;
        let data: Vec<_> = (0..100_000).map(|i| (i % 251) as u8).collect();
        writer.write_all(&data)?;
        writer.write_all(b"!")?;
        assert_eq!(log()?, [&data[1..], b"!"].concat());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn private_logs_refuse_symlinks_at_every_level() -> Result<()> {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let repo = TempRepo::new()?;
        let ctx = discover(&repo.0)?;
        let logs = ctx.cage_dir.join("logs");
        let path = log_path(&ctx, "task")?;
        let target = repo.0.join("target");
        fs::create_dir(&target)?;
        for link in [&ctx.cage_dir, &logs, &path] {
            symlink(&target, link)?;
            assert!(open_log_writer(&ctx, "task", 10, false).is_err());
            assert!(read_log(&ctx, "task").is_err());
            fs::remove_file(link)?;
            if link != &path {
                fs::create_dir(link)?;
            }
        }
        open_log_writer(&ctx, "task", 10, false)?;
        assert_eq!(fs::metadata(path)?.permissions().mode() & 0o777, 0o600);
        Ok(())
    }

    #[test]
    fn sensitive_file_blocks_credentials_but_allows_exact_env_templates() -> Result<()> {
        let repo = TempRepo::new()?;
        for name in [
            ".env",
            ".env.local",
            ".env.production",
            ".ENV.custom",
            ".env.example.local",
            "id_rsa",
            "id_ed25519",
            "id_ecdsa",
            ".npmrc",
            ".pypirc",
            "credentials.json",
            "server.PEM",
            "private.key",
            "certificate.p12",
            "backup.pfx",
        ] {
            assert!(sensitive_file(&repo.0.join(name)), "{name}");
        }
        for name in [".env.example", ".ENV.Sample", ".env.TEMPLATE", "readme.md"] {
            assert!(!sensitive_file(&repo.0.join(name)), "{name}");
        }
        Ok(())
    }

    #[test]
    fn cleanup_preserves_metadata_and_locks_created_after_the_snapshot() -> Result<()> {
        let repo = TempRepo::new()?;
        let ctx = discover(&repo.0)?;
        let metadata = ctx.cage_dir.join("meta");
        let locks = ctx.cage_dir.join("locks");
        fs::create_dir_all(&metadata)?;
        fs::create_dir_all(&locks)?;
        fs::write(metadata.join("old.json"), "old")?;
        fs::write(locks.join("old.lock"), "")?;
        open_log_writer(&ctx, "old", 10, false)?.write_all(b"old")?;
        let cleaned = BTreeSet::from(["old".to_owned()]);
        fs::write(metadata.join("new.json"), "new")?;
        fs::write(locks.join("new.lock"), "")?;
        open_log_writer(&ctx, "new", 10, false)?.write_all(b"new")?;
        remove_task_files(&ctx, cleaned.iter().map(String::as_str))?;
        assert!(!metadata.join("old.json").exists());
        assert!(!locks.join("old.lock").exists());
        assert!(read_log(&ctx, "old")?.is_none());
        assert_eq!(read_log(&ctx, "new")?.unwrap(), b"new");
        assert_eq!(fs::read(metadata.join("new.json"))?, b"new");
        assert!(locks.join("new.lock").exists());
        Ok(())
    }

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
