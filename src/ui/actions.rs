use super::{task_cleaned, ActionOutcome, AppState, DashboardAction, TaskManager};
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
    latest_diff_id: Option<u64>,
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
            latest_diff_id: None,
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
            DashboardAction::LoadDiff(_) => None,
            DashboardAction::OpenTask(_) => Some("Opening editor..."),
            DashboardAction::ResumeTask { task_id, .. } => {
                if manager
                    .get(task_id)
                    .is_some_and(|task| task.is_running() || task.is_verifying())
                {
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
                if !manager
                    .get(task_id)
                    .is_some_and(|task| task.is_running() || task.is_verifying())
                {
                    state.status_message = Some(format!("Task '{task_id}' is not running."));
                    return Ok(());
                }
                Some("Stopping task...")
            }
            DashboardAction::CleanTask { task_id, .. } => {
                if manager
                    .get(task_id)
                    .is_some_and(|task| task.is_running() || task.is_verifying())
                {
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
                if let Some(task) = manager.tasks().iter().find(|task| {
                    (*prune_others || task.id == *task_id)
                        && (task.is_running() || task.is_verifying())
                }) {
                    state.status_message = Some(format!(
                        "Task '{}' is still running or verifying. Wait for it to finish before accepting.", task.id
                    ));
                    return Ok(());
                }
                Some("Accepting task...")
            }
        };
        let id = self.next_id;
        self.next_id = id
            .checked_add(1)
            .context("Dashboard request IDs exhausted")?;
        self.requests
            .send(ActionRequest { id, action })
            .map_err(|_| anyhow!("Dashboard action handler stopped"))?;
        if let Some(message) = message {
            self.pending_blocking_id = Some(id);
            state.status_message = Some(message.into());
        } else {
            self.latest_diff_id = Some(id);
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
                } else if self.latest_diff_id == Some(id) {
                    self.latest_diff_id = None;
                    if !state.diff_loading {
                        return Ok(None);
                    }
                    state.diff_loading = false;
                } else {
                    return Ok(None);
                }
                state.status_message = match outcome {
                    Ok(ActionOutcome::DiffLoaded { task_id, diff }) => {
                        state.diff_view = Some((task_id, diff));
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
