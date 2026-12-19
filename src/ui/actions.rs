use super::{
    app::RightPaneMode, task_cleaned, ActionOutcome, AppState, DashboardAction, TaskManager,
};
use crate::event::TaskId;
use crate::runner::ManagedTask;
use anyhow::{anyhow, bail, Context, Result};
use std::sync::mpsc;

pub(super) struct ActionRequest {
    pub(super) id: u64,
    pub(super) action: DashboardAction,
}

pub(super) struct ActionReply {
    pub(super) id: u64,
    pub(super) outcome: Result<ActionOutcome>,
}

pub(super) struct Actions {
    requests: mpsc::Sender<ActionRequest>,
    replies: mpsc::Receiver<ActionReply>,
    next_id: u64,
    pending_diff: Option<(u64, TaskId, bool)>,
    pending_compare: Option<(u64, TaskId, TaskId)>,
    pending_verify: Vec<u64>,
    pending_blocking_id: Option<u64>,
}

impl Actions {
    pub(super) fn new(
        requests: mpsc::Sender<ActionRequest>,
        replies: mpsc::Receiver<ActionReply>,
    ) -> Self {
        Self {
            requests,
            replies,
            next_id: 0,
            pending_diff: None,
            pending_compare: None,
            pending_verify: Vec::new(),
            pending_blocking_id: None,
        }
    }

    pub(super) fn executing(&self) -> bool {
        self.pending_blocking_id.is_some()
    }

    pub(super) fn start(
        &mut self,
        action: DashboardAction,
        manager: &TaskManager,
        state: &mut AppState,
    ) -> Result<()> {
        state.dirty = true;
        let message = match &action {
            DashboardAction::LoadDiff { .. } => None,
            DashboardAction::LoadCompare { .. } => None,
            DashboardAction::VerifyTask(task_id) => {
                if manager.get(task_id).is_some_and(ManagedTask::is_active) {
                    state.status_message =
                        Some(format!("Task '{task_id}' is still running or verifying."));
                    return Ok(());
                }
                None
            }
            DashboardAction::OpenTask(_) => Some("Opening editor..."),
            DashboardAction::ResumeTask { task_id, .. } => {
                if manager.get(task_id).is_some_and(ManagedTask::is_active) {
                    state.status_message =
                        Some(format!("Task '{task_id}' is still running or verifying."));
                    return Ok(());
                }
                if manager.get(task_id).is_some_and(|task| {
                    task.agent.as_deref().is_none_or(|agent| agent == "generic")
                }) {
                    state.status_message =
                        Some(format!("Task '{task_id}' has no resumable agent."));
                    return Ok(());
                }
                Some("Resuming task...")
            }
            DashboardAction::StopTask(task_id) => {
                if !manager.get(task_id).is_some_and(ManagedTask::is_active) {
                    state.status_message = Some(format!("Task '{task_id}' is not running."));
                    return Ok(());
                }
                Some("Stopping task...")
            }
            DashboardAction::CleanTask { task_id, .. } => {
                if manager.get(task_id).is_some_and(ManagedTask::is_active) {
                    state.status_message = Some(format!(
                        "Task '{task_id}' is still running or verifying. Wait for it to finish before cleaning."
                    ));
                    return Ok(());
                }
                Some("Cleaning task...")
            }
            DashboardAction::AcceptTask {
                task_id,
                prune_others,
                ..
            } => {
                if let Some(task) = manager
                    .tasks()
                    .iter()
                    .find(|task| (*prune_others || task.id == *task_id) && task.is_active())
                {
                    state.status_message = Some(format!(
                        "Task '{}' is still running or verifying. Wait for it to finish before accepting.", task.id
                    ));
                    return Ok(());
                }
                Some("Accepting task...")
            }
        };
        let pending_diff = if let DashboardAction::LoadDiff {
            task_id,
            include_untracked,
        } = &action
        {
            Some((task_id.clone(), *include_untracked))
        } else {
            None
        };
        let pending_compare = if let DashboardAction::LoadCompare { task_a, task_b } = &action {
            Some((task_a.clone(), task_b.clone()))
        } else {
            None
        };
        let is_verify = matches!(&action, DashboardAction::VerifyTask(_));
        let id = self.next_id;
        self.next_id = id
            .checked_add(1)
            .context("Dashboard request IDs exhausted")?;
        self.requests
            .send(ActionRequest { id, action })
            .map_err(|_| anyhow!("Dashboard action handler stopped"))?;
        if let Some((task_id, include_untracked)) = pending_diff {
            self.pending_diff = Some((id, task_id, include_untracked));
        } else if let Some((task_a, task_b)) = pending_compare {
            self.pending_compare = Some((id, task_a, task_b));
        } else if is_verify {
            self.pending_verify.push(id);
        } else if let Some(message) = message {
            self.pending_blocking_id = Some(id);
            state.status_message = Some(message.into());
        }
        Ok(())
    }

    pub(super) fn poll(
        &mut self,
        state: &mut AppState,
        manager: &mut TaskManager,
    ) -> Result<Option<String>> {
        match self.replies.try_recv() {
            Ok(ActionReply { id, outcome }) => {
                if self.pending_blocking_id == Some(id) {
                    self.pending_blocking_id = None;
                } else if self
                    .pending_diff
                    .as_ref()
                    .is_some_and(|(pending, _, _)| *pending == id)
                {
                    let Some((_, task_id, include_untracked)) = self.pending_diff.take() else {
                        return Ok(None);
                    };
                    let selected_matches = state
                        .selected_task(manager.tasks())
                        .is_some_and(|task| task.id == task_id);
                    if !state.diff_loading
                        || state.right_pane != RightPaneMode::Diff
                        || state.diff_include_untracked != include_untracked
                        || !selected_matches
                    {
                        return Ok(None);
                    }
                    state.diff_loading = false;
                } else if self
                    .pending_compare
                    .as_ref()
                    .is_some_and(|(pending, _, _)| *pending == id)
                {
                    let Some((_, task_a, task_b)) = self.pending_compare.take() else {
                        return Ok(None);
                    };
                    let missing = manager.get(&task_a).is_none() || manager.get(&task_b).is_none();
                    if !state.compare_loading || state.right_pane != RightPaneMode::Compare {
                        return Ok(None);
                    }
                    if missing {
                        state.compare_loading = false;
                        state.compare_scroll = 0;
                        state.right_pane = RightPaneMode::Terminal;
                        state.dirty = true;
                        return Ok(None);
                    }
                    state.compare_loading = false;
                } else if let Some(index) = self
                    .pending_verify
                    .iter()
                    .position(|pending| *pending == id)
                {
                    self.pending_verify.swap_remove(index);
                } else {
                    return Ok(None);
                }
                state.status_message = match outcome {
                    Ok(ActionOutcome::DiffLoaded {
                        task_id,
                        include_untracked,
                        diff,
                    }) => {
                        state.diff_include_untracked = include_untracked;
                        state.diff_view = Some((task_id, diff));
                        None
                    }
                    Ok(ActionOutcome::CompareLoaded {
                        task_a,
                        task_b,
                        data,
                    }) => {
                        let (side_a, side_b, report) = *data;
                        state.compare_view = Some((task_a, task_b, side_a, side_b, report));
                        None
                    }
                    Ok(ActionOutcome::TaskCleaned { task_id, message }) => {
                        task_cleaned(state, manager, &task_id);
                        Some(message)
                    }
                    Ok(ActionOutcome::Message(message)) => Some(message),
                    Ok(ActionOutcome::Exit(message)) => return Ok(Some(message)),
                    Err(error) => Some(format!("{error:#}")),
                };
                state.dirty = true;
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => bail!("Dashboard action handler stopped"),
        }
        Ok(None)
    }
}
