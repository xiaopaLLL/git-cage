//! Background cross-terminal task metadata synchronization.

use crate::{
    event::{AppEvent, VerifyOutcome},
    git::{worktree, RepoContext},
    runner::TaskSnapshot,
};
use anyhow::{Context, Result};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub fn load_task_snapshots(ctx: &RepoContext) -> Result<Vec<TaskSnapshot>> {
    collect_snapshots(ctx, &[])
}

fn collect_snapshots(ctx: &RepoContext, recent: &[TaskSnapshot]) -> Result<Vec<TaskSnapshot>> {
    let by_id: HashMap<_, _> = recent
        .iter()
        .map(|prev| (prev.record.id.as_str(), prev))
        .collect();
    let mut snapshots = Vec::new();
    for mut record in worktree::list_metadata(ctx)? {
        let active = worktree::is_task_active(ctx, &record.id)?;
        let worktree_exists = record.path.is_dir();
        if matches!(record.last_verify, Some(VerifyOutcome::Passed { .. })) {
            // Avoid streaming every modified file on each metadata poll. A new
            // result invalidates the cached verdict, and accept always rechecks.
            let cached = by_id.get(record.id.as_str()).filter(|prev| {
                prev.record.task == record.task
                    && prev.record.hydrated_symlinks == record.hydrated_symlinks
                    && prev.record.finished_at_ms == record.finished_at_ms
                    && prev.active == active
                    && prev.worktree_exists == worktree_exists
                    && prev.record.verify_fingerprint == record.verify_fingerprint
                    && matches!(
                        prev.record.last_verify,
                        Some(VerifyOutcome::Passed { .. } | VerifyOutcome::Stale)
                    )
            });
            if let Some(prev) = cached {
                if prev.record.last_verify == Some(VerifyOutcome::Stale) {
                    record.last_verify = Some(VerifyOutcome::Stale);
                }
            } else {
                record.refresh_verification();
            }
        }
        snapshots.push(TaskSnapshot {
            record,
            active,
            worktree_exists,
        });
    }
    Ok(snapshots)
}

pub struct TaskSync {
    stop: Arc<AtomicBool>,
    snapshot: Arc<Mutex<Arc<[TaskSnapshot]>>>,
    handle: Option<JoinHandle<()>>,
}

impl TaskSync {
    pub fn start(ctx: RepoContext, tx: mpsc::Sender<AppEvent>, interval: Duration) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let snapshot = Arc::new(Mutex::new(Arc::from([])));
        let shared = Arc::clone(&snapshot);
        let handle = thread::Builder::new()
            .name("task-sync".into())
            .spawn(move || {
                let mut last: Option<Arc<[TaskSnapshot]>> = None;
                let mut refresh_at = Instant::now();
                while !stopped.load(Ordering::Acquire) {
                    let refresh = Instant::now() >= refresh_at;
                    let recent = if refresh {
                        &[][..]
                    } else {
                        last.as_deref().unwrap_or_default()
                    };
                    if let Ok(current) = collect_snapshots(&ctx, recent) {
                        if refresh {
                            refresh_at = Instant::now() + Duration::from_secs(2);
                        }
                        if last.as_deref() != Some(current.as_slice()) {
                            let current: Arc<[TaskSnapshot]> = current.into();
                            *shared.lock().unwrap_or_else(|e| e.into_inner()) =
                                Arc::clone(&current);
                            if tx.send(AppEvent::TasksSynced).is_err() {
                                break;
                            }
                            last = Some(current);
                        }
                    }
                    let start = Instant::now();
                    while !stopped.load(Ordering::Acquire) && start.elapsed() < interval {
                        thread::sleep(
                            interval
                                .saturating_sub(start.elapsed())
                                .min(Duration::from_millis(40)),
                        );
                    }
                }
            })
            .context("Starting task metadata sync")?;
        Ok(Self {
            stop,
            snapshot,
            handle: Some(handle),
        })
    }

    pub fn snapshot(&self) -> Arc<[TaskSnapshot]> {
        self.snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for TaskSync {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        git::{discover, tests::TempRepo, worktree::WorktreeMetadata},
        runner::TaskManager,
        sandbox::SandboxTier,
        ui::{
            app::{AppState, ModalState, RightPaneMode},
            apply_task_sync,
        },
    };

    #[test]
    fn sync_reuses_recent_results_and_invalidates_on_new_verification() -> Result<()> {
        use crate::git::{init_cage_dir, run_git, tests::GIT_CALLS};
        let repo = TempRepo::new()?;
        let ctx = discover(&repo.0)?;
        init_cage_dir(&ctx)?;
        run_git(
            &repo.0,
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
        let mut record: worktree::WorktreeRecord = serde_json::from_value(serde_json::json!({
            "id": "cached", "path": repo.0, "branch": "cage/cached/work", "port": 4000
        }))?;
        record.last_verify = Some(VerifyOutcome::Passed {
            summary: String::new(),
        });
        record.verify_fingerprint = Some(worktree::verification_fingerprint(&record)?);
        worktree::save_metadata(&ctx, &record)?;
        let recent = load_task_snapshots(&ctx)?;
        assert_eq!(recent[0].record.last_verify, record.last_verify);
        GIT_CALLS.set(0);
        assert_eq!(collect_snapshots(&ctx, &recent)?, recent);
        assert_eq!(GIT_CALLS.get(), 0);
        std::fs::write(repo.0.join("changed"), "edit")?;
        let refreshed = collect_snapshots(&ctx, &[])?;
        assert_eq!(refreshed[0].record.last_verify, Some(VerifyOutcome::Stale));
        assert_eq!(collect_snapshots(&ctx, &refreshed)?, refreshed);
        record.verify_fingerprint = Some(worktree::verification_fingerprint(&record)?);
        worktree::save_metadata(&ctx, &record)?;
        let new_result = collect_snapshots(&ctx, &refreshed)?;
        assert_eq!(new_result[0].record.last_verify, record.last_verify);
        Ok(())
    }

    #[test]
    fn sync_pins_pending_diff_and_clears_task_specific_state_on_removal() -> Result<()> {
        let repo = TempRepo::new()?;
        let ctx = discover(&repo.0)?;
        let add = |id: &str| {
            worktree::save_metadata(
                &ctx,
                &WorktreeMetadata {
                    id: id.into(),
                    branch: worktree::branch_name(id),
                    path: ctx.worktrees_dir.join(id),
                    port: 4000,
                    agent: None,
                    base_commit: None,
                    hydrated_copies: vec![],
                },
            )
        };
        let mut manager = TaskManager::new();
        let mut state = AppState::new(SandboxTier::Disabled);
        add("beta")?;
        add("gamma")?;
        apply_task_sync(&mut state, &mut manager, &load_task_snapshots(&ctx)?);
        state.right_pane = RightPaneMode::Diff;
        state.diff_loading = true;
        add("alpha")?;
        apply_task_sync(&mut state, &mut manager, &load_task_snapshots(&ctx)?);
        assert_eq!(state.selected, 1);
        assert!(state.diff_loading);
        state.modal = ModalState::ConfirmStop {
            task_id: "beta".into(),
        };
        state
            .conflicting_files
            .push(("file".into(), vec!["beta".into(), "gamma".into()]));
        manager.get_mut("gamma").unwrap().has_conflict = true;
        let mut next = load_task_snapshots(&ctx)?;
        next.retain(|task| task.record.id != "beta");
        apply_task_sync(&mut state, &mut manager, &next);
        assert_eq!(state.selected_task(manager.tasks()).unwrap().id, "gamma");
        assert!(!state.diff_loading);
        assert_eq!(state.modal, ModalState::None);
        assert_eq!(state.right_pane, RightPaneMode::Terminal);
        assert!(!manager.get("gamma").unwrap().has_conflict);
        assert!(state.conflicting_files.is_empty());
        Ok(())
    }
}
