use super::{dispatch_resume, stop_task, RunOptions, StopOutcome};
use crate::{
    cli::inspect::{accept_task, open_task},
    config::CageConfig,
    git::{self, worktree, RepoContext},
    runner::TaskManager,
    ui::{self, ActionOutcome, DashboardAction},
};
use anyhow::{Context, Result};
use std::sync::mpsc;

pub(in crate::cli) struct UiLaunchOptions {
    pub(in crate::cli) no_sandbox: bool,
    pub(in crate::cli) unsafe_verify: bool,
    pub(in crate::cli) unsafe_auto_approve: bool,
}

pub(in crate::cli) fn dashboard(
    ctx: &RepoContext,
    mut config: CageConfig,
    focus: Option<&str>,
    ui_options: UiLaunchOptions,
) -> Result<()> {
    let (tx, rx) = mpsc::channel();
    let mut manager = TaskManager::new();
    let initial = ui::sync::load_task_snapshots(ctx)?;
    manager.apply_snapshots(&initial);
    let mut on_action = |action| match action {
        DashboardAction::LoadDiff(task_id) => {
            let record = worktree::load_metadata(ctx, &task_id)?
                .with_context(|| format!("Unknown task {task_id}"))?;
            let diff = git::diff::task_diff(&record.path, record.base_commit.as_deref())
                .with_context(|| format!("Loading diff for {task_id}"))?;
            Ok(ActionOutcome::DiffLoaded { task_id, diff })
        }
        DashboardAction::OpenTask(id) => open_task(ctx, &id, None).map(ActionOutcome::Message),
        DashboardAction::CleanTask { task_id, force } => {
            worktree::remove_worktree(ctx, &task_id, force).map(|()| ActionOutcome::TaskCleaned {
                message: format!("Cleaned {task_id}"),
                task_id,
            })
        }
        DashboardAction::StopTask(task_id) => {
            let outcome = stop_task(ctx, &task_id)?;
            Ok(ActionOutcome::Message(match outcome {
                StopOutcome::Stopped => format!("Stopped {task_id}"),
                StopOutcome::NotRunning => format!("Task '{task_id}' is not running."),
            }))
        }
        DashboardAction::ResumeTask { task_id, prompt } => {
            let config = CageConfig::load(&ctx.repo_root)?;
            dispatch_resume(
                ctx,
                &config,
                &task_id,
                &RunOptions {
                    no_sandbox: ui_options.no_sandbox,
                    unsafe_verify: ui_options.unsafe_verify,
                    unsafe_auto_approve: ui_options.unsafe_auto_approve,
                    ..Default::default()
                },
                Some(&prompt),
            )?;
            Ok(ActionOutcome::Message(format!("Resumed {task_id}")))
        }
        DashboardAction::AcceptTask {
            task_id,
            squash,
            prune_others,
        } => {
            accept_task(ctx, &task_id, squash, false, prune_others, false).map(ActionOutcome::Exit)
        }
    };
    config.sandbox.disable |= ui_options.no_sandbox;
    if let Some(message) =
        ui::run_live_dashboard(&mut manager, ctx, &config, focus, rx, tx, &mut on_action)?
    {
        println!("{message}");
    }
    Ok(())
}
