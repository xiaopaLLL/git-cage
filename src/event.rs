//! Lightweight event bus definitions for the TUI and background workers.

use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

pub type TaskId = String;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum VerifyOutcome {
    Pending,
    Running,
    Passed { summary: String },
    Failed { exit_code: i32, output: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConflictSnapshot {
    pub conflicts: BTreeMap<PathBuf, Vec<TaskId>>,
    pub changed_counts: BTreeMap<TaskId, usize>,
}

#[derive(Debug)]
pub enum AppEvent {
    TerminalDirty(TaskId),
    ProcessExited {
        task_id: TaskId,
        exit_code: i32,
    },
    VerifyFinished {
        task_id: TaskId,
        outcome: VerifyOutcome,
    },
    ConflictSnapshot(ConflictSnapshot),
    TasksSynced,
    Input(crossterm::event::Event),
    Tick,
}
