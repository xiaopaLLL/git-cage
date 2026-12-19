use super::{dispatch_resume, stop_task, RunOptions, StopOutcome};
use crate::{
    cli::inspect::{accept_task, open_task},
    config::CageConfig,
    git::{self, worktree, RepoContext},
    runner::TaskManager,
    ui::{self, ActionOutcome, DashboardAction},
};
use anyhow::{Context, Result};
use std::{
    process::{Command, Stdio},
    sync::mpsc,
};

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
        DashboardAction::LoadDiff {
            task_id,
            include_untracked,
        } => {
            let record = worktree::load_metadata(ctx, &task_id)?
                .with_context(|| format!("Unknown task {task_id}"))?;
            let excluded: Vec<_> = record
                .hydrated_copies
                .iter()
                .chain(&record.hydrated_symlinks)
                .cloned()
                .collect();
            let diff = git::diff::task_diff_with_options(
                &record.path,
                record.base_commit.as_deref(),
                git::diff::DiffOptions {
                    stat_only: false,
                    include_untracked,
                    excluded_paths: &excluded,
                },
            )
            .with_context(|| format!("Loading diff for {task_id}"))?;
            Ok(ActionOutcome::DiffLoaded {
                task_id,
                include_untracked,
                diff,
            })
        }
        DashboardAction::LoadCompare { task_a, task_b } => {
            let side_a_record = worktree::load_metadata(ctx, &task_a)?
                .with_context(|| format!("Unknown task {task_a}"))?;
            let side_b_record = worktree::load_metadata(ctx, &task_b)?
                .with_context(|| format!("Unknown task {task_b}"))?;
            let (side_a, side_b, report) =
                git::compare::compare_worktrees(&side_a_record, &side_b_record, false)
                    .with_context(|| format!("Comparing {task_a} and {task_b}"))?;
            Ok(ActionOutcome::CompareLoaded {
                task_a,
                task_b,
                data: Box::new((side_a, side_b, report)),
            })
        }
        DashboardAction::VerifyTask(task_id) => {
            let record = worktree::load_metadata(ctx, &task_id)?
                .with_context(|| format!("Unknown task {task_id}"))?;
            let config = CageConfig::load(&ctx.repo_root)?;
            let has_verify_command = record.verify_cmd.is_some()
                || config
                    .verify
                    .as_ref()
                    .and_then(|verify| verify.command())
                    .is_some();
            if !has_verify_command {
                return Ok(ActionOutcome::Message(format!(
                    "No verification command configured for '{task_id}'. Run `cage verify {task_id} --cmd <cmd>` or set [verify].command."
                )));
            }
            spawn_verification(ctx, &task_id, &ui_options)?;
            Ok(ActionOutcome::Message(format!(
                "Started verification for {task_id}"
            )))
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

fn spawn_verification(
    ctx: &RepoContext,
    task_id: &str,
    ui_options: &UiLaunchOptions,
) -> Result<()> {
    let exe = std::env::current_exe().context("Locating cage binary")?;
    let mut command = Command::new(exe);
    command.arg("verify").arg(task_id);
    if ui_options.unsafe_verify || ui_options.no_sandbox {
        command.arg("--unsafe-verify");
    }
    command
        .current_dir(&ctx.repo_root)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
        command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    let child = command
        .spawn()
        .with_context(|| format!("Starting verification for task '{task_id}'"))?;
    #[cfg(unix)]
    {
        let mut child = child;
        // Reap the detached verifier while the dashboard stays open.
        let _ = std::thread::Builder::new()
            .name("verify-reaper".into())
            .spawn(move || {
                let _ = child.wait();
            });
    }
    #[cfg(not(unix))]
    {
        let _ = child;
    }
    Ok(())
}
