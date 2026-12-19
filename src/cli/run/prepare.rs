use super::VerifyOptions;
use crate::{
    adapter::CommandSpec,
    config::CageConfig,
    git::{
        self,
        worktree::{self, TaskLease, WorktreeMetadata, WorktreeRecord},
        RepoContext,
    },
    sandbox::{
        self,
        hydrate::{hydrate_worktree, HydrationReport},
        SandboxPolicy,
    },
};
use anyhow::{bail, Context, Result};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) fn allocate_task_ids(
    existing: &mut BTreeSet<String>,
    name: Option<&str>,
    agents: &[String],
) -> Result<Vec<String>> {
    if agents.len() <= 1 {
        if let Some(raw) = name {
            let id = worktree::sanitize_id(raw);
            if existing.contains(&id) {
                bail!("Task '{id}' already exists. Use cage run -r {id} ... to resume it.");
            }
            existing.insert(id.clone());
            return Ok(vec![id]);
        }
        let stamp = timestamp_ms()?;
        let id = allocate_unique(&format!("run-{stamp}"), existing);
        existing.insert(id.clone());
        return Ok(vec![id]);
    }
    let stamp = timestamp_ms()?;
    let prefix = match name {
        Some(raw) => worktree::sanitize_id(raw),
        None => format!("run-{stamp}"),
    };
    let mut totals = BTreeMap::<&str, usize>::new();
    for agent in agents {
        *totals.entry(agent.as_str()).or_default() += 1;
    }
    let mut seen = BTreeMap::<&str, usize>::new();
    let mut ids = Vec::with_capacity(agents.len());
    for agent in agents {
        let occurrence = seen.entry(agent).or_default();
        *occurrence += 1;
        let base = if totals[agent.as_str()] > 1 {
            format!("{prefix}-{agent}-{occurrence}")
        } else {
            format!("{prefix}-{agent}")
        };
        let id = allocate_unique(&worktree::sanitize_id(&base), existing);
        existing.insert(id.clone());
        ids.push(id);
    }
    Ok(ids)
}

fn allocate_unique(base: &str, existing: &BTreeSet<String>) -> String {
    if !existing.contains(base) {
        return base.to_owned();
    }
    let mut suffix = 2u64;
    loop {
        let candidate = format!("{base}-{suffix}");
        if !existing.contains(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

fn timestamp_ms() -> Result<u128> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("Generating task timestamp")?
        .as_millis())
}

pub(super) fn rollback_created(
    ctx: &RepoContext,
    created: &[String],
    error: anyhow::Error,
) -> anyhow::Error {
    let mut error = error;
    for id in created.iter().rev() {
        if let Err(cleanup) = worktree::remove_worktree(ctx, id, true) {
            error = error.context(format!("Could not roll back {id}: {cleanup:#}"));
        }
    }
    error
}

pub(super) fn create_task_record(
    ctx: &RepoContext,
    config: &CageConfig,
    id: &str,
    base_commit: &str,
    agent: Option<String>,
    verify: &VerifyOptions,
) -> Result<(WorktreeRecord, HydrationReport, TaskLease)> {
    let lease = if agent.is_some() {
        worktree::acquire_launch_lease(ctx, id)?
    } else {
        worktree::acquire_task_lease(ctx, id)?
    };
    let path = worktree::create_worktree(ctx, id, Some(base_commit))?;
    let result = (|| -> Result<(WorktreeRecord, HydrationReport)> {
        let _lock = worktree::lock_port_allocation(ctx)?;
        let excluded = worktree::list_metadata(ctx)?
            .into_iter()
            .map(|task| task.port)
            .collect();
        let report = hydrate_worktree(&ctx.repo_root, &path, config, &excluded)?;
        let task = WorktreeMetadata {
            id: id.to_owned(),
            branch: worktree::branch_name(id),
            path,
            port: report.port,
            agent,
            base_commit: Some(base_commit.to_owned()),
            hydrated_copies: report.copied.clone(),
        };
        let record = WorktreeRecord {
            task,
            hydrated_symlinks: report.symlinked.clone(),
            last_exit_code: None,
            race: false,
            verify_fingerprint: None,
            last_verify: None,
            killed: false,
            has_run: false,
            verify_cmd: verify.command.clone(),
            verify_timeout_secs: verify.timeout_secs,
            last_error: None,
            started_at_ms: None,
            finished_at_ms: None,
            sandbox_tier: None,
        };
        worktree::save_metadata(ctx, &record)?;
        Ok((record, report))
    })();
    match result {
        Ok((record, report)) => Ok((record, report, lease)),
        Err(error) => {
            drop(lease);
            let error = match worktree::remove_worktree(ctx, id, true) {
                Ok(()) => error,
                Err(cleanup) => error.context(format!("Could not roll back {id}: {cleanup:#}")),
            };
            Err(error)
        }
    }
}

pub(in crate::cli) fn spawn(
    ctx: &RepoContext,
    config: &CageConfig,
    id: &str,
    base: Option<&str>,
) -> Result<(WorktreeMetadata, HydrationReport, TaskLease)> {
    let base_commit = git::run_git(&ctx.repo_root, &["rev-parse", base.unwrap_or("HEAD")])?;

    let verify = VerifyOptions::default();
    let (record, report, lease) = create_task_record(ctx, config, id, &base_commit, None, &verify)?;
    Ok((record.task, report, lease))
}

pub(in crate::cli) fn resolve_verify_extra_rw_paths(
    ctx: &RepoContext,
    config: &CageConfig,
) -> Result<Vec<PathBuf>> {
    let Some(verify) = &config.verify else {
        return Ok(Vec::new());
    };
    verify
        .extra_rw_paths()
        .iter()
        .map(|path| {
            if path.starts_with("~") {
                sandbox::resolve_config_rw_dir(path)
            } else {
                Ok(ctx.repo_root.join(path))
            }
        })
        .collect()
}

pub(super) fn sandbox_policy(
    ctx: &RepoContext,
    task: &WorktreeMetadata,
    config: &CageConfig,
    command: &CommandSpec,
    disabled: bool,
) -> Result<SandboxPolicy> {
    let mut extra_rw_paths: Vec<_> = config
        .sandbox
        .extra_rw_paths
        .iter()
        .map(|path| ctx.repo_root.join(path))
        .collect();
    for dir in &command.rw_config_dirs {
        extra_rw_paths.push(sandbox::resolve_config_rw_dir(dir)?);
    }
    let policy = worktree_policy(ctx, task, disabled, extra_rw_paths)?;
    sandbox::prepare_sandbox_paths(&policy, &command.rw_config_dirs)?;
    Ok(policy)
}

pub(in crate::cli) fn worktree_policy(
    ctx: &RepoContext,
    task: &WorktreeMetadata,
    disabled: bool,
    extra_rw_paths: Vec<PathBuf>,
) -> Result<SandboxPolicy> {
    let git_dir = git::run_git(&task.path, &["rev-parse", "--absolute-git-dir"])?;
    let worktree_id = Path::new(&git_dir)
        .file_name()
        .and_then(|id| id.to_str())
        .context("Resolving Git worktree id")?;
    let tmp_dir = Some(worktree::ensure_task_tmp_dir(ctx, &task.id)?);
    Ok(SandboxPolicy {
        worktree_path: task.path.clone(),
        repo_root: ctx.repo_root.clone(),
        git_common_dir: ctx.git_common_dir.clone(),
        worktree_id: worktree_id.to_owned(),
        task_id: task.id.clone(),
        tmp_dir,
        extra_rw_paths,
        disabled,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::TempRepo;

    #[test]
    fn task_ids_deduplicate_and_multi_agent_occurrences() -> Result<()> {
        let _repo = TempRepo::new()?;
        let mut existing = BTreeSet::from([
            "foo".to_owned(),
            "foo-local".to_owned(),
            "foo-local-1".to_owned(),
        ]);
        let ids = allocate_task_ids(
            &mut existing,
            Some("foo"),
            &["local".into(), "local".into()],
        )?;
        assert_eq!(ids, ["foo-local-1-2", "foo-local-2"]);
        let ids = allocate_task_ids(
            &mut existing,
            Some("foo"),
            &["local".into(), "other".into()],
        )?;
        assert_eq!(ids.len(), 2);
        assert!(ids[0].starts_with("foo-local") && ids[0] != "foo-local");
        assert_eq!(ids[1], "foo-other");
        let error = allocate_task_ids(&mut existing, Some("foo"), &[]).unwrap_err();
        assert!(error.to_string().contains("cage run -r foo"));
        Ok(())
    }
}
