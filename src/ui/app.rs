//! TUI state machine.

use crate::{
    event::{ConflictSnapshot, TaskId},
    git::{
        compare::{CompareReport, CompareTaskSide},
        diff::TaskDiffView,
    },
    runner::ManagedTask,
    sandbox::SandboxTier,
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RightPaneMode {
    Terminal,
    Diff,
    Compare,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalState {
    None,
    ConfirmAccept {
        task_id: TaskId,
        prune_others: bool,
    },
    ConfirmClean {
        task_id: TaskId,
        force: bool,
    },
    ConfirmStop {
        task_id: TaskId,
    },
    FollowUpPrompt {
        task_id: TaskId,
        input: String,
        cursor: usize,
    },
    SelectCompareTarget {
        task_a: TaskId,
        targets: Vec<TaskId>,
        selected: usize,
    },
    VerifyLog,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiEffect {
    None,
    Quit,
    ScrollTerminal {
        task_id: TaskId,
        // Positive offsets go into history, zero resumes live output.
        delta: isize,
    },
    LoadDiff {
        task_id: TaskId,
        include_untracked: bool,
    },
    LoadCompare {
        task_a: TaskId,
        task_b: TaskId,
    },
    VerifyTask(TaskId),
    OpenTask(TaskId),
    ResumeTask {
        task_id: TaskId,
        prompt: String,
    },
    StopTask(TaskId),
    CleanTask {
        task_id: TaskId,
        force: bool,
    },
    AcceptTask {
        task_id: TaskId,
        squash: bool,
        prune_others: bool,
    },
}

pub struct AppState {
    pub selected: usize,
    pub right_pane: RightPaneMode,
    pub diff_view: Option<(TaskId, TaskDiffView)>,
    pub diff_scroll: u16,
    pub diff_loading: bool,
    pub diff_include_untracked: bool,
    pub compare_view: Option<(
        TaskId,
        TaskId,
        CompareTaskSide,
        CompareTaskSide,
        CompareReport,
    )>,
    pub compare_loading: bool,
    pub compare_scroll: u16,
    pub modal: ModalState,
    pub verify_scroll: u16,
    pub sandbox_tier: SandboxTier,
    pub conflict_count: usize,
    pub conflicting_files: Vec<(PathBuf, Vec<TaskId>)>,
    pub status_message: Option<String>,
    pub dirty: bool,
    pub last_pty_size: (u16, u16),
}

fn page_delta(code: KeyCode, ctrl: bool) -> Option<i16> {
    match code {
        KeyCode::PageUp => Some(10),
        KeyCode::PageDown => Some(-10),
        KeyCode::Char('u') if ctrl => Some(10),
        KeyCode::Char('d') if ctrl => Some(-10),
        _ => None,
    }
}

fn jump_to_section(scroll: &mut u16, offsets: &[u16], forward: bool) {
    let target = if forward {
        offsets.iter().copied().find(|offset| *offset > *scroll)
    } else {
        offsets
            .iter()
            .rev()
            .copied()
            .find(|offset| *offset < *scroll)
    };
    if let Some(target) = target {
        *scroll = target;
    }
}

// Number of summary/list rows rendered before `CompareReport::diff_text`.
pub fn compare_prefix_rows(report: &CompareReport) -> usize {
    let entries = |count: usize| count.max(1);
    4 + entries(report.only_a.len())
        + entries(report.only_b.len())
        + entries(report.both_modified.len())
}

fn prev_boundary(text: &str, cursor: usize) -> usize {
    text[..cursor]
        .char_indices()
        .next_back()
        .map_or(0, |(index, _)| index)
}

fn next_boundary(text: &str, cursor: usize) -> usize {
    text[cursor..]
        .chars()
        .next()
        .map_or(cursor, |ch| cursor + ch.len_utf8())
}

impl AppState {
    pub fn new(sandbox_tier: SandboxTier) -> Self {
        Self {
            selected: 0,
            right_pane: RightPaneMode::Terminal,
            diff_view: None,
            diff_scroll: 0,
            diff_loading: false,
            diff_include_untracked: false,
            compare_view: None,
            compare_loading: false,
            compare_scroll: 0,
            modal: ModalState::None,
            verify_scroll: 0,
            sandbox_tier,
            conflict_count: 0,
            conflicting_files: Vec::new(),
            status_message: None,
            dirty: true,
            last_pty_size: (0, 0),
        }
    }

    pub fn clamp_selection(&mut self, task_count: usize) {
        self.selected = self.selected.min(task_count.saturating_sub(1));
    }

    pub fn selected_task<'a>(&self, tasks: &'a [ManagedTask]) -> Option<&'a ManagedTask> {
        tasks.get(self.selected)
    }

    pub fn apply_conflict_snapshot(&mut self, snapshot: &ConflictSnapshot) {
        self.conflict_count = snapshot.conflicts.len();
        self.conflicting_files = snapshot
            .conflicts
            .iter()
            .map(|(path, ids)| (path.clone(), ids.clone()))
            .collect();
        self.dirty = true;
    }

    fn insert_prompt_text(&mut self, text: &str) {
        if let ModalState::FollowUpPrompt { input, cursor, .. } = &mut self.modal {
            if *cursor > input.len() {
                *cursor = input.len();
            }
            input.insert_str(*cursor, text);
            *cursor += text.len();
        }
    }

    pub fn handle_paste(&mut self, text: &str) -> UiEffect {
        if !matches!(self.modal, ModalState::FollowUpPrompt { .. }) {
            return UiEffect::None;
        }
        self.insert_prompt_text(text);
        self.dirty = true;
        UiEffect::None
    }

    fn handle_follow_up_key(&mut self, key: KeyEvent) -> UiEffect {
        let ModalState::FollowUpPrompt {
            task_id,
            input,
            cursor,
        } = &mut self.modal
        else {
            return UiEffect::None;
        };
        match key.code {
            KeyCode::Esc => {
                self.modal = ModalState::None;
                UiEffect::None
            }
            KeyCode::Enter => {
                if input.trim().is_empty() {
                    return UiEffect::None;
                }
                let task_id = std::mem::take(task_id);
                let prompt = std::mem::take(input);
                self.modal = ModalState::None;
                UiEffect::ResumeTask { task_id, prompt }
            }
            KeyCode::Backspace => {
                if *cursor > 0 {
                    let previous = prev_boundary(input, *cursor);
                    input.replace_range(previous..*cursor, "");
                    *cursor = previous;
                }
                UiEffect::None
            }
            KeyCode::Delete => {
                if *cursor < input.len() {
                    let next = next_boundary(input, *cursor);
                    input.replace_range(*cursor..next, "");
                }
                UiEffect::None
            }
            KeyCode::Left => {
                *cursor = prev_boundary(input, *cursor);
                UiEffect::None
            }
            KeyCode::Right => {
                *cursor = next_boundary(input, *cursor);
                UiEffect::None
            }
            KeyCode::Home => {
                *cursor = 0;
                UiEffect::None
            }
            KeyCode::End => {
                *cursor = input.len();
                UiEffect::None
            }
            KeyCode::Char(ch)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                input.insert(*cursor, ch);
                *cursor += ch.len_utf8();
                UiEffect::None
            }
            _ => UiEffect::None,
        }
    }

    fn diff_section_offsets(&self) -> Vec<u16> {
        let Some((_, view)) = self.diff_view.as_ref() else {
            return Vec::new();
        };
        // Mirror the diff pane's pinned prefix so jumps land on the section header.
        let pinned = usize::from(self.last_pty_size.0) / 3;
        let prefix = view
            .stat_text
            .lines()
            .count()
            .saturating_add(view.untracked.len())
            .saturating_sub(pinned);
        view.diff_text
            .lines()
            .enumerate()
            .filter(|(_, line)| line.starts_with("diff --git "))
            .map(|(index, _)| u16::try_from(prefix.saturating_add(index)).unwrap_or(u16::MAX))
            .collect()
    }

    fn compare_section_offsets(&self) -> Vec<u16> {
        let Some((_, _, _, _, report)) = self.compare_view.as_ref() else {
            return Vec::new();
        };
        let prefix = compare_prefix_rows(report);
        report
            .diff_text
            .lines()
            .enumerate()
            .filter(|(_, line)| line.starts_with("diff --git "))
            .map(|(index, _)| u16::try_from(prefix.saturating_add(index)).unwrap_or(u16::MAX))
            .collect()
    }

    fn jump_diff_section(&mut self, forward: bool) {
        let offsets = self.diff_section_offsets();
        jump_to_section(&mut self.diff_scroll, &offsets, forward);
    }

    fn jump_compare_section(&mut self, forward: bool) {
        let offsets = self.compare_section_offsets();
        jump_to_section(&mut self.compare_scroll, &offsets, forward);
    }

    fn handle_diff_key(&mut self, code: KeyCode, ctrl: bool, tasks: &[ManagedTask]) -> UiEffect {
        if let Some(delta) = page_delta(code, ctrl) {
            self.diff_scroll = self.diff_scroll.saturating_add_signed(-delta);
            return UiEffect::None;
        }
        match code {
            KeyCode::Esc | KeyCode::Char('d') => {
                self.right_pane = RightPaneMode::Terminal;
                self.diff_loading = false;
                self.diff_view = None;
                self.diff_include_untracked = false;
            }
            KeyCode::Char('D') => {
                if let Some(task) = self.selected_task(tasks) {
                    let include_untracked = !self.diff_include_untracked;
                    self.diff_include_untracked = include_untracked;
                    self.diff_scroll = 0;
                    self.diff_loading = true;
                    self.diff_view = None;
                    return UiEffect::LoadDiff {
                        task_id: task.id.clone(),
                        include_untracked,
                    };
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.diff_scroll = self.diff_scroll.saturating_add(1)
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.diff_scroll = self.diff_scroll.saturating_sub(1)
            }
            KeyCode::Home | KeyCode::Char('g') => self.diff_scroll = 0,
            KeyCode::End | KeyCode::Char('G') => self.diff_scroll = u16::MAX,
            KeyCode::Char('n') | KeyCode::Char(']') => self.jump_diff_section(true),
            KeyCode::Char('N') | KeyCode::Char('[') => self.jump_diff_section(false),
            _ => {}
        }
        UiEffect::None
    }

    fn handle_compare_key(&mut self, code: KeyCode, ctrl: bool) -> UiEffect {
        if let Some(delta) = page_delta(code, ctrl) {
            self.compare_scroll = self.compare_scroll.saturating_add_signed(-delta);
            return UiEffect::None;
        }
        match code {
            KeyCode::Esc | KeyCode::Char('C') => {
                self.right_pane = RightPaneMode::Terminal;
                self.compare_loading = false;
                self.compare_view = None;
                self.compare_scroll = 0;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.compare_scroll = self.compare_scroll.saturating_add(1)
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.compare_scroll = self.compare_scroll.saturating_sub(1)
            }
            KeyCode::Home | KeyCode::Char('g') => self.compare_scroll = 0,
            KeyCode::End | KeyCode::Char('G') => self.compare_scroll = u16::MAX,
            KeyCode::Char('n') | KeyCode::Char(']') => self.jump_compare_section(true),
            KeyCode::Char('N') | KeyCode::Char('[') => self.jump_compare_section(false),
            _ => {}
        }
        UiEffect::None
    }

    pub fn handle_key(&mut self, key: KeyEvent, tasks: &[ManagedTask]) -> UiEffect {
        if key.kind != KeyEventKind::Press {
            return UiEffect::None;
        }
        self.dirty = true;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(key.code, KeyCode::Char('c' | 'C')) {
            return UiEffect::Quit;
        }
        if self.modal != ModalState::None {
            return self.handle_modal_key(key);
        }
        self.handle_dashboard_key(key, tasks, ctrl)
    }

    fn handle_modal_key(&mut self, key: KeyEvent) -> UiEffect {
        if matches!(self.modal, ModalState::FollowUpPrompt { .. }) {
            return self.handle_follow_up_key(key);
        }
        if self.modal == ModalState::VerifyLog {
            match key.code {
                KeyCode::Esc | KeyCode::Char('v' | 'q') | KeyCode::Enter => {
                    self.modal = ModalState::None
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.verify_scroll = self.verify_scroll.saturating_add(1)
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    self.verify_scroll = self.verify_scroll.saturating_sub(1)
                }
                KeyCode::Home => self.verify_scroll = 0,
                _ => {}
            }
            return UiEffect::None;
        }
        if matches!(self.modal, ModalState::SelectCompareTarget { .. }) {
            let ModalState::SelectCompareTarget {
                task_a,
                targets,
                selected,
            } = &mut self.modal
            else {
                return UiEffect::None;
            };
            match key.code {
                KeyCode::Down | KeyCode::Char('j') => {
                    if !targets.is_empty() {
                        *selected = (*selected + 1).min(targets.len() - 1);
                    }
                    return UiEffect::None;
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    *selected = selected.saturating_sub(1);
                    return UiEffect::None;
                }
                KeyCode::Char('q') | KeyCode::Esc => {
                    self.modal = ModalState::None;
                    return UiEffect::None;
                }
                KeyCode::Enter | KeyCode::Char('C') => {
                    let task_a = task_a.clone();
                    let Some(task_b) = targets.get(*selected).cloned() else {
                        return UiEffect::None;
                    };
                    self.modal = ModalState::None;
                    self.right_pane = RightPaneMode::Compare;
                    self.compare_loading = true;
                    self.compare_view = None;
                    self.compare_scroll = 0;
                    return UiEffect::LoadCompare { task_a, task_b };
                }
                _ => return UiEffect::None,
            }
        }
        if let ModalState::ConfirmStop { task_id } = &self.modal {
            let effect = match key.code {
                KeyCode::Char('x' | 'X' | 'y' | 'Y') | KeyCode::Enter => {
                    UiEffect::StopTask(task_id.clone())
                }
                KeyCode::Char('n' | 'N') | KeyCode::Esc => UiEffect::None,
                _ => return UiEffect::None,
            };
            self.modal = ModalState::None;
            return effect;
        }
        if let ModalState::ConfirmClean { task_id, force } = &mut self.modal {
            let effect = match key.code {
                KeyCode::Char('f') => {
                    *force = !*force;
                    return UiEffect::None;
                }
                KeyCode::Char('c') | KeyCode::Enter => UiEffect::CleanTask {
                    task_id: task_id.clone(),
                    force: *force,
                },
                KeyCode::Char('n') | KeyCode::Esc => UiEffect::None,
                _ => return UiEffect::None,
            };
            self.modal = ModalState::None;
            return effect;
        }
        if let ModalState::ConfirmAccept {
            task_id,
            prune_others,
        } = &mut self.modal
        {
            let effect = match key.code {
                KeyCode::Char('m' | 's') | KeyCode::Enter => UiEffect::AcceptTask {
                    task_id: task_id.clone(),
                    squash: key.code == KeyCode::Char('s'),
                    prune_others: *prune_others,
                },
                KeyCode::Char('p') => {
                    *prune_others = !*prune_others;
                    return UiEffect::None;
                }
                KeyCode::Char('n') | KeyCode::Esc => UiEffect::None,
                _ => return UiEffect::None,
            };
            self.modal = ModalState::None;
            return effect;
        }

        UiEffect::None
    }

    fn handle_dashboard_key(
        &mut self,
        key: KeyEvent,
        tasks: &[ManagedTask],
        ctrl: bool,
    ) -> UiEffect {
        self.clamp_selection(tasks.len());
        self.status_message = None;
        let selected = self.selected_task(tasks);
        if key.code == KeyCode::Char('q') {
            return UiEffect::Quit;
        }
        if self.right_pane == RightPaneMode::Compare {
            return self.handle_compare_key(key.code, ctrl);
        }
        if self.right_pane == RightPaneMode::Diff {
            return self.handle_diff_key(key.code, ctrl, tasks);
        }

        let scroll = |delta| {
            selected
                .filter(|task| task.has_terminal())
                .map_or(UiEffect::None, |task| UiEffect::ScrollTerminal {
                    task_id: task.id.clone(),
                    delta,
                })
        };
        if let Some(delta) = page_delta(key.code, ctrl) {
            return scroll(delta.into());
        }
        match key.code {
            KeyCode::End | KeyCode::Char('G') => return scroll(0),
            KeyCode::Char('d') => {
                if let Some(task) = selected {
                    self.right_pane = RightPaneMode::Diff;
                    self.diff_scroll = 0;
                    self.diff_include_untracked = false;
                    self.diff_loading = true;
                    self.diff_view = None;
                    return UiEffect::LoadDiff {
                        task_id: task.id.clone(),
                        include_untracked: false,
                    };
                }
            }
            KeyCode::Char('D') => {
                if let Some(task) = selected {
                    self.right_pane = RightPaneMode::Diff;
                    self.diff_scroll = 0;
                    self.diff_include_untracked = true;
                    self.diff_loading = true;
                    self.diff_view = None;
                    return UiEffect::LoadDiff {
                        task_id: task.id.clone(),
                        include_untracked: true,
                    };
                }
            }
            KeyCode::Up | KeyCode::Char('k') => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                self.selected += 1;
                self.clamp_selection(tasks.len());
            }
            KeyCode::Char('v') => {
                if selected.is_some_and(|task| task.verify.is_some()) {
                    self.modal = ModalState::VerifyLog;
                    self.verify_scroll = 0;
                } else {
                    self.status_message = Some("No verify output for selected task".into());
                }
            }
            KeyCode::Char('V') => {
                if let Some(task) = selected {
                    if task.is_active() {
                        self.status_message =
                            Some(format!("Task '{}' is still running or verifying.", task.id));
                    } else {
                        return UiEffect::VerifyTask(task.id.clone());
                    }
                }
            }
            KeyCode::Char('r') => {
                if let Some(task) = selected {
                    if task.is_active() {
                        self.status_message =
                            Some(format!("Task '{}' is still running or verifying.", task.id));
                    } else if task.agent.as_deref().is_none_or(|agent| agent == "generic") {
                        self.status_message =
                            Some(format!("Task '{}' has no resumable agent.", task.id));
                    } else {
                        self.modal = ModalState::FollowUpPrompt {
                            task_id: task.id.clone(),
                            input: String::new(),
                            cursor: 0,
                        };
                    }
                }
            }
            KeyCode::Char('x') => {
                if let Some(task) = selected {
                    if task.is_active() {
                        self.modal = ModalState::ConfirmStop {
                            task_id: task.id.clone(),
                        };
                    } else {
                        self.status_message = Some(format!("Task '{}' is not running.", task.id));
                    }
                }
            }
            KeyCode::Char('o') => {
                if let Some(task) = selected {
                    return UiEffect::OpenTask(task.id.clone());
                }
            }
            KeyCode::Char('c') => {
                if let Some(task) = selected {
                    self.modal = ModalState::ConfirmClean {
                        task_id: task.id.clone(),
                        force: false,
                    };
                }
            }
            KeyCode::Char('C') => {
                if tasks.len() < 2 {
                    self.status_message = Some("Need at least two tasks to compare.".into());
                } else if let Some(task) = selected {
                    let targets = tasks
                        .iter()
                        .filter(|candidate| candidate.id != task.id)
                        .map(|candidate| candidate.id.clone())
                        .collect();
                    self.modal = ModalState::SelectCompareTarget {
                        task_a: task.id.clone(),
                        targets,
                        selected: 0,
                    };
                }
            }
            KeyCode::Char('m') => {
                if let Some(task) = selected {
                    self.modal = ModalState::ConfirmAccept {
                        task_id: task.id.clone(),
                        prune_others: false,
                    };
                }
            }
            _ => {}
        }
        UiEffect::None
    }
}

#[cfg(test)]
mod tests;
