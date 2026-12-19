use super::run::{resolve_verify_extra_rw_paths, worktree_policy, VerifyOptions};
use crate::{
    config::{CageConfig, VerifyConfig},
    event::VerifyOutcome,
    git::{
        self,
        worktree::{self, WorktreeRecord},
        RepoContext,
    },
    runner::{worker, SignalShutdown},
};
use anyhow::{bail, ensure, Context, Result};
use std::{path::Path, time::Duration};

pub(super) fn verify(
    id: Option<String>,
    all: bool,
    cmd: Option<String>,
    verify_timeout: Option<u64>,
    unsafe_verify: bool,
) -> Result<()> {
    let ctx = git::discover(Path::new("."))?;
    let config = CageConfig::load(&ctx.repo_root)?;
    let ids = if all {
        worktree::list_metadata(&ctx)?
            .into_iter()
            .map(|record| record.task.id)
            .collect()
    } else {
        vec![worktree::sanitize_id(
            &id.context("Specify a task ID or --all")?,
        )]
    };
    ensure!(!ids.is_empty(), "No tasks to verify");
    let shutdown = SignalShutdown::new()?;
    let mut failures = 0;
    for id in ids {
        ensure!(!shutdown.interrupted(), "Interrupted by signal");
        let result = verify_one(
            &ctx,
            &config,
            &id,
            cmd.clone(),
            verify_timeout,
            unsafe_verify,
            &shutdown,
        );
        match result {
            Ok(summary) => println!("{id} PASS {summary}"),
            Err(error) => {
                eprintln!("{id} {error:#}");
                failures += 1;
            }
        }
    }
    ensure!(failures == 0, "Verification failed for {failures} task(s)");
    Ok(())
}

fn verify_one(
    ctx: &RepoContext,
    config: &CageConfig,
    id: &str,
    cmd: Option<String>,
    timeout: Option<u64>,
    unsafe_verify: bool,
    shutdown: &SignalShutdown,
) -> Result<String> {
    worktree::load_metadata(ctx, id)?.with_context(|| format!("Unknown task '{id}'"))?;
    let lease = worktree::acquire_launch_lease(ctx, id)?;
    let mut record = worktree::load_resume_record(ctx, id)?;
    let options = VerifyOptions::resolve(
        config,
        cmd.or(record.verify_cmd.take()),
        timeout.or(record.verify_timeout_secs),
    )?;
    record.verify_cmd = options.command;
    record.verify_timeout_secs = options.timeout_secs;
    let command = record
        .verify_cmd
        .as_deref()
        .context("No verification command. Pass --cmd or configure [verify].command")?;
    let seconds = options
        .timeout_secs
        .context("Missing verification timeout")?;
    let cancelled = || shutdown.interrupted() || worktree::stop_sentinel_exists(ctx, id);
    // Manual verification never replaces the agent's exit code, error or run duration.
    record.last_verify = Some(VerifyOutcome::Running);
    record.verify_fingerprint = None;
    worktree::save_metadata(ctx, &record)?;
    let result = run_check(
        ctx,
        config,
        &record,
        command,
        Duration::from_secs(seconds),
        unsafe_verify,
        &cancelled,
    );
    let cleanup = worktree::cleanup_task_tmp_dir(ctx, id);
    let transition = worktree::lock_lifecycle(ctx)?;
    let result = if cancelled() {
        Err(anyhow::anyhow!("Verification stopped"))
    } else {
        result
    };
    worktree::remove_stop_sentinel(ctx, id)?;
    let (outcome, fingerprint) = result.unwrap_or_else(worker::verification_error);
    record.verify_fingerprint = fingerprint;
    record.last_verify = Some(outcome);
    worktree::save_metadata(ctx, &record)?;
    drop(lease);
    drop(transition);
    cleanup?;
    match record.last_verify {
        Some(VerifyOutcome::Passed { summary }) => Ok(summary),
        Some(VerifyOutcome::Failed { exit_code, output }) => bail!("FAIL({exit_code}) {output}"),
        Some(VerifyOutcome::Stale) => bail!("STALE Worktree changed during verification"),
        _ => bail!("Verification did not finish"),
    }
}

fn run_check(
    ctx: &RepoContext,
    config: &CageConfig,
    record: &WorktreeRecord,
    command: &str,
    timeout: Duration,
    unsafe_verify: bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<(VerifyOutcome, Option<String>)> {
    let disabled = unsafe_verify
        || config.sandbox.disable
        || !config.verify.as_ref().is_none_or(VerifyConfig::sandbox);
    let policy = worktree_policy(
        ctx,
        record,
        disabled,
        resolve_verify_extra_rw_paths(ctx, config)?,
    )?;
    let mut env = vec![
        ("CAGE_TASK_ID".into(), record.id.clone()),
        ("CAGE_PORT".into(), record.port.to_string()),
    ];
    if let Some(agent) = record.agent.as_deref().filter(|_| record.race) {
        env.push(("CAGE_RACE_AGENT".into(), agent.to_owned()));
    }
    worker::push_tmp_env(&mut env, policy.tmp_dir.as_deref());
    worker::verify_task(record, policy, command, &env, timeout, cancelled)
}
