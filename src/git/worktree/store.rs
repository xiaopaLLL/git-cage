use super::{check_directory, retry_windows_io, validate_id, RepoContext};
use crate::event::VerifyOutcome;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Borrow,
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

// Flatten the task so older metadata without execution results remains readable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeRecord {
    #[serde(flatten)]
    pub task: WorktreeMetadata,
    #[serde(default)]
    pub hydrated_symlinks: Vec<PathBuf>,
    #[serde(default)]
    pub last_exit_code: Option<i32>,
    #[serde(default)]
    pub last_verify: Option<VerifyOutcome>,
    #[serde(default)]
    pub verify_fingerprint: Option<String>,
    #[serde(default)]
    pub race: bool,
    #[serde(default)]
    pub killed: bool,
    #[serde(default)]
    pub has_run: bool,
    #[serde(default)]
    pub verify_cmd: Option<String>,
    #[serde(default)]
    pub verify_timeout_secs: Option<u64>,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub started_at_ms: Option<u64>,
    #[serde(default)]
    pub finished_at_ms: Option<u64>,
    #[serde(default)]
    pub sandbox_tier: Option<crate::sandbox::SandboxTier>,
}

pub fn now_unix_ms() -> u64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    u64::try_from(millis).unwrap_or(u64::MAX)
}

pub fn format_duration_ms(ms: u64) -> String {
    let total_secs = ms / 1000;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}h{mins:02}m")
    } else if mins > 0 {
        format!("{mins}m{secs:02}s")
    } else {
        format!("{secs}s")
    }
}

impl WorktreeRecord {
    // Check when displaying or accepting a result. Old PASS records have no evidence.
    pub fn refresh_verification(&mut self) {
        if matches!(self.last_verify, Some(VerifyOutcome::Passed { .. }))
            && !self.verify_fingerprint.as_ref().is_some_and(|saved| {
                super::verification_fingerprint(self).is_ok_and(|current| current == *saved)
            })
        {
            self.last_verify = Some(VerifyOutcome::Stale);
        }
    }

    pub fn duration_ms(&self, active: bool, now_ms: u64) -> Option<u64> {
        let start = self.started_at_ms?;
        let end = self.finished_at_ms.or_else(|| active.then_some(now_ms))?;
        Some(end.saturating_sub(start))
    }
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

pub(super) fn metadata_dir(ctx: &RepoContext) -> Result<PathBuf> {
    check_directory(&ctx.cage_dir)?;
    let dir = ctx.cage_dir.join("meta");
    check_directory(&dir)?;
    Ok(dir)
}

pub(super) fn metadata_path(ctx: &RepoContext, id: &str) -> Result<PathBuf> {
    validate_id(id)?;
    let path = metadata_dir(ctx)?.join(format!("{id}.json"));
    ensure!(
        !path.is_symlink(),
        "Refusing metadata symlink {}",
        path.display()
    );
    Ok(path)
}

pub(super) fn metadata_files(ctx: &RepoContext) -> Result<Vec<PathBuf>> {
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
        retry_windows_io(|| fs::rename(&tmp, &path))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.with_context(|| format!("Writing {}", path.display()))
}

fn read_metadata(path: &Path) -> Result<Option<WorktreeRecord>> {
    let data = match retry_windows_io(|| fs::read(path)) {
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

pub fn sanitize_error_message(message: &str) -> String {
    const MAX_ERROR_CHARS: usize = 512;
    let cleaned = message.split_whitespace().collect::<Vec<_>>().join(" ");
    let end = cleaned
        .char_indices()
        .nth(MAX_ERROR_CHARS)
        .map_or(cleaned.len(), |(idx, _)| idx);
    cleaned[..end].to_owned()
}

pub fn record_task_error(ctx: &RepoContext, id: &str, message: &str) -> Result<()> {
    let sanitized = sanitize_error_message(message);
    update_record(ctx, id, |record| {
        record.last_error = Some(sanitized);
        record.finished_at_ms = Some(now_unix_ms());
        if matches!(record.last_verify, Some(VerifyOutcome::Running)) {
            record.verify_fingerprint = None;
            record.last_verify = None;
        }
    })
}

pub fn record_task_verify(ctx: &RepoContext, id: &str, outcome: VerifyOutcome) -> Result<()> {
    record_verification_result(ctx, id, outcome, None)
}

pub(crate) fn record_verification_result(
    ctx: &RepoContext,
    id: &str,
    outcome: VerifyOutcome,
    fingerprint: Option<String>,
) -> Result<()> {
    update_record(ctx, id, |record| {
        if !matches!(outcome, VerifyOutcome::Running | VerifyOutcome::Pending) {
            record.finished_at_ms = Some(now_unix_ms());
        }
        record.verify_fingerprint = fingerprint;
        record.last_verify = Some(outcome);
    })
}

pub fn mark_task_started(
    ctx: &RepoContext,
    id: &str,
    agent: String,
    verify_cmd: Option<String>,
    verify_timeout_secs: Option<u64>,
) -> Result<()> {
    mark_run_started(ctx, id, agent, verify_cmd, verify_timeout_secs, false)
}

pub(crate) fn record_task_sandbox_tier(
    ctx: &RepoContext,
    id: &str,
    tier: crate::sandbox::SandboxTier,
) -> Result<()> {
    update_record(ctx, id, |record| {
        record.sandbox_tier = Some(tier);
    })
}

pub(crate) fn mark_run_started(
    ctx: &RepoContext,
    id: &str,
    agent: String,
    verify_cmd: Option<String>,
    verify_timeout_secs: Option<u64>,
    race: bool,
) -> Result<()> {
    update_record(ctx, id, |record| {
        record.agent = Some(agent);
        record.race = race;
        record.has_run = true;
        record.killed = false;
        record.last_exit_code = None;
        record.verify_fingerprint = None;
        record.last_verify = None;
        record.last_error = None;
        record.verify_cmd = verify_cmd;
        record.verify_timeout_secs = verify_timeout_secs;
        record.started_at_ms = Some(now_unix_ms());
        record.finished_at_ms = None;
        record.sandbox_tier = None;
    })
}

pub fn record_task_running_exit(
    ctx: &RepoContext,
    id: &str,
    exit_code: i32,
    verify_running: bool,
) -> Result<()> {
    update_record(ctx, id, |record| {
        record.killed = false;
        record.last_exit_code = Some(exit_code);
        record.verify_fingerprint = None;
        record.last_verify = verify_running.then_some(VerifyOutcome::Running);
        if !verify_running {
            record.finished_at_ms = Some(now_unix_ms());
        }
    })
}

pub fn record_task_killed(ctx: &RepoContext, id: &str) -> Result<()> {
    update_record(ctx, id, |record| {
        record.killed = true;
        record.verify_fingerprint = None;
        record.last_verify = None;
        record.last_error = None;
        record.finished_at_ms = Some(now_unix_ms());
    })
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
