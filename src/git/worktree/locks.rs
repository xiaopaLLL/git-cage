use super::{check_directory, retry_windows_io, validate_id, RepoContext};
use anyhow::{ensure, Context, Result};
use std::{
    fs::{self, DirBuilder, File, OpenOptions, TryLockError},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

#[derive(Debug)]
pub struct TaskLease {
    _file: File,
}

impl Drop for TaskLease {
    fn drop(&mut self) {
        // A concurrent fork can retain a duplicate until exec, delaying close-based unlock.
        let _ = self._file.unlock();
    }
}

pub(crate) fn locks_dir(ctx: &RepoContext) -> Result<PathBuf> {
    check_directory(&ctx.cage_dir)?;
    let dir = ctx.cage_dir.join("locks");
    check_directory(&dir)?;
    Ok(dir)
}

pub(crate) fn lock_path(ctx: &RepoContext, id: &str) -> Result<PathBuf> {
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
    anyhow::anyhow!("Task '{id}' is currently active (running or verifying) in another cage process; run cage stop {id} first")
}

fn try_acquire_task_lease(ctx: &RepoContext, id: &str) -> Result<Option<TaskLease>> {
    let path = lock_path(ctx, id)?;
    fs::create_dir_all(path.parent().context("Missing task locks directory")?)
        .context("Creating task locks directory")?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    let file = retry_windows_io(|| options.open(&path))
        .with_context(|| format!("Opening task lock {}", path.display()))?;
    if try_lock_task(&file, id)? {
        Ok(Some(TaskLease { _file: file }))
    } else {
        Ok(None)
    }
}

pub(crate) fn acquire_launch_lease(ctx: &RepoContext, id: &str) -> Result<TaskLease> {
    validate_id(id)?;
    let _transition = lock_lifecycle(ctx)?;
    let lease = try_acquire_task_lease(ctx, id)?.ok_or_else(|| active_task_error(id))?;
    // Clear only a previous run's sentinel, before stop can observe this lease.
    remove_stop_sentinel(ctx, id)?;
    Ok(lease)
}

pub fn acquire_task_lease(ctx: &RepoContext, id: &str) -> Result<TaskLease> {
    validate_id(id)?;
    let _transition = lock_lifecycle(ctx)?;
    try_acquire_task_lease(ctx, id)?.ok_or_else(|| active_task_error(id))
}

// The launcher holds the lifecycle lock until the worker acknowledges its lease.
pub(crate) fn acquire_worker_lease(ctx: &RepoContext, id: &str) -> Result<TaskLease> {
    // An activity probe can briefly hold the lock while checking an idle task.
    let start = std::time::Instant::now();
    loop {
        if let Some(lease) = try_acquire_task_lease(ctx, id)? {
            return Ok(lease);
        }
        if start.elapsed() >= std::time::Duration::from_secs(2) {
            return Err(active_task_error(id));
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

pub fn ensure_task_idle(ctx: &RepoContext, id: &str) -> Result<()> {
    ensure!(!is_task_active(ctx, id)?, active_task_error(id));
    Ok(())
}

pub fn is_task_active(ctx: &RepoContext, id: &str) -> Result<bool> {
    let path = lock_path(ctx, id)?;
    let file = match retry_windows_io(|| OpenOptions::new().read(true).write(true).open(&path)) {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
        result => result.with_context(|| format!("Opening task lock {}", path.display()))?,
    };
    // Concurrent probes may coexist. Only an exclusive task lease means active.
    match file.try_lock_shared() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(true),
        Err(TryLockError::Error(err)) => {
            return Err(err).with_context(|| format!("Checking task '{id}'"))
        }
    }
    file.unlock()
        .with_context(|| format!("Unlocking task '{id}'"))?;
    Ok(false)
}

pub fn stop_path(ctx: &RepoContext, id: &str) -> Result<PathBuf> {
    validate_id(id)?;
    let path = locks_dir(ctx)?.join(format!("{id}.stop"));
    match fs::symlink_metadata(&path) {
        Err(err) if err.kind() == ErrorKind::NotFound => (),
        Ok(meta) => {
            ensure!(
                !meta.file_type().is_symlink(),
                "Refusing stop sentinel symlink {}",
                path.display()
            );
        }
        Err(err) => {
            return Err(err).with_context(|| format!("Checking stop sentinel {}", path.display()))
        }
    }
    Ok(path)
}

pub fn create_stop_sentinel(ctx: &RepoContext, id: &str) -> Result<PathBuf> {
    let path = stop_path(ctx, id)?;
    fs::create_dir_all(path.parent().context("Missing locks directory")?)
        .context("Creating locks directory")?;
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(&path)
        .with_context(|| format!("Writing stop sentinel {}", path.display()))?
        .flush()
        .with_context(|| format!("Flushing stop sentinel {}", path.display()))?;
    Ok(path)
}

pub fn stop_sentinel_exists(ctx: &RepoContext, id: &str) -> bool {
    stop_path(ctx, id).is_ok_and(|path| path.is_file())
}

pub fn remove_stop_sentinel(ctx: &RepoContext, id: &str) -> Result<()> {
    let path = stop_path(ctx, id)?;
    match fs::remove_file(&path) {
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        result => result.with_context(|| format!("Removing {}", path.display())),
    }
}

pub fn worker_job_path(ctx: &RepoContext, id: &str) -> Result<PathBuf> {
    validate_id(id)?;
    let path = locks_dir(ctx)?.join(format!("{id}.job.json"));
    ensure!(
        !path.is_symlink(),
        "Refusing job spec symlink {}",
        path.display()
    );
    Ok(path)
}

pub fn lock_accept(ctx: &RepoContext) -> Result<fs::File> {
    check_directory(&ctx.cage_dir)?;
    fs::create_dir_all(&ctx.cage_dir).context("Creating cage directory")?;
    crate::git::ensure_cage_excluded(ctx)?;
    lock_file(ctx, "accept.lock")
}

// Serialize lease handoff, stop publication and final release across cage processes.
pub(crate) fn lock_lifecycle(ctx: &RepoContext) -> Result<File> {
    check_directory(&ctx.cage_dir)?;
    fs::create_dir_all(&ctx.cage_dir).context("Creating cage directory")?;
    lock_file(ctx, "lifecycle.lock")
}

fn lock_file(ctx: &RepoContext, name: &str) -> Result<File> {
    let path = ctx.cage_dir.join(name);
    match fs::symlink_metadata(&path) {
        Err(err) if err.kind() == ErrorKind::NotFound => (),
        Ok(meta) => ensure!(
            !meta.file_type().is_symlink(),
            "Refusing symlink {}",
            path.display()
        ),
        Err(err) => return Err(err).with_context(|| format!("Checking {}", path.display())),
    }
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .with_context(|| format!("Opening {}", path.display()))?;
    file.lock()
        .with_context(|| format!("Locking {}", path.display()))?;
    Ok(file)
}

pub(super) fn cleanup_control_files(ctx: &RepoContext, id: &str) -> Result<()> {
    let dir = locks_dir(ctx)?;
    for suffix in [".stop", ".job.json", ".lock"] {
        let path = dir.join(format!("{id}{suffix}"));
        match retry_windows_io(|| fs::remove_file(&path)) {
            Err(err) if err.kind() == ErrorKind::NotFound => (),
            Ok(()) => (),
            Err(err) => return Err(err).with_context(|| format!("Removing {}", path.display())),
        }
    }
    Ok(())
}

// Serialize the metadata snapshot, port probe and publication across cage processes.
pub(crate) fn lock_port_allocation(ctx: &RepoContext) -> Result<fs::File> {
    lock_file(ctx, "ports.lock")
}

pub(crate) fn ensure_private_dir(path: &Path) -> Result<()> {
    check_directory(path)?;
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(path)
        .with_context(|| format!("Creating directory {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .with_context(|| format!("Restricting permissions on {}", path.display()))?;
    }
    Ok(())
}

pub(crate) fn tmp_root(ctx: &RepoContext) -> Result<PathBuf> {
    check_directory(&ctx.cage_dir)?;
    let dir = ctx.cage_dir.join("tmp");
    check_directory(&dir)?;
    Ok(dir)
}

pub(crate) fn task_tmp_dir(ctx: &RepoContext, id: &str) -> Result<PathBuf> {
    validate_id(id)?;
    let path = tmp_root(ctx)?.join(id);
    check_directory(&path)?;
    Ok(path)
}

pub(crate) fn ensure_task_tmp_dir(ctx: &RepoContext, id: &str) -> Result<PathBuf> {
    let root = tmp_root(ctx)?;
    let path = task_tmp_dir(ctx, id)?;
    ensure_private_dir(&root)?;
    ensure_private_dir(&path)?;
    Ok(path)
}

pub(crate) fn cleanup_task_tmp_dir(ctx: &RepoContext, id: &str) -> Result<()> {
    let path = task_tmp_dir(ctx, id)?;
    match fs::symlink_metadata(&path) {
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Ok(meta) if meta.file_type().is_symlink() => {
            anyhow::bail!("Refusing symlink directory {}", path.display())
        }
        Ok(meta) if meta.is_dir() => match retry_windows_io(|| fs::remove_dir_all(&path)) {
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
            result => result.with_context(|| format!("Removing {}", path.display())),
        },
        Ok(_) => anyhow::bail!("Expected directory at {}", path.display()),
        Err(err) => Err(err).with_context(|| format!("Checking {}", path.display())),
    }
}

fn parse_seatbelt_profile_id(filename: &str) -> Option<&str> {
    let inner = filename
        .strip_prefix("cage-seatbelt-")?
        .strip_suffix(".sb")?;
    let (rest, seq) = inner.rsplit_once('-')?;
    seq.parse::<u64>().ok()?;
    let (worktree_id, pid) = rest.rsplit_once('-')?;
    pid.parse::<u32>().ok()?;
    (!worktree_id.is_empty()).then_some(worktree_id)
}

fn is_orphan_task_id(ctx: &RepoContext, id: &str) -> bool {
    if validate_id(id).is_err() || !matches!(is_task_active(ctx, id), Ok(false)) {
        return false;
    }
    let metadata_exists = super::store::metadata_path(ctx, id)
        .and_then(|path| path.try_exists().context("Checking metadata"))
        .unwrap_or(true);
    let worktree_exists = ctx.worktrees_dir.join(id).try_exists().unwrap_or(true);
    !metadata_exists && !worktree_exists
}

pub(crate) fn sweep_orphan_tmp_files(ctx: &RepoContext) {
    let Ok(dir) = tmp_root(ctx) else {
        return;
    };
    let Ok(entries) = fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if file_type.is_dir() && is_orphan_task_id(ctx, name) {
            let _ = retry_windows_io(|| fs::remove_dir_all(entry.path()));
        } else if file_type.is_file() {
            if let Some(id) = parse_seatbelt_profile_id(name) {
                if is_orphan_task_id(ctx, id) {
                    let _ = retry_windows_io(|| fs::remove_file(entry.path()));
                }
            }
        }
    }
}
