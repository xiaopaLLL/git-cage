//! TUI state machine.

use crate::{
    event::{ConflictSnapshot, TaskId},
    git::diff::TaskDiffView,
    runner::ManagedTask,
    sandbox::SandboxTier,
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RightPaneMode {
    Terminal,
    Diff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    Normal,
    Attach,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalState {
    None,
    ConfirmQuit,
    ConfirmAccept { task_id: TaskId, prune_others: bool },
    ConfirmClean { task_id: TaskId, force: bool },
    VerifyLog,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiEffect {
    None,
    Quit,
    SendInput {
        task_id: TaskId,
        bytes: Vec<u8>,
    },
    ScrollTerminal {
        task_id: TaskId,
        // Positive offsets go into history, zero resumes live output.
        delta: isize,
    },
    LoadDiff(TaskId),
    OpenTask(TaskId),
    ResumeTask(TaskId),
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
    pub mode: InputMode,
    pub right_pane: RightPaneMode,
    pub diff_view: Option<(TaskId, TaskDiffView)>,
    pub diff_scroll: u16,
    pub diff_loading: bool,
    pub modal: ModalState,
    pub verify_scroll: u16,
    pub sandbox_tier: SandboxTier,
    pub conflict_count: usize,
    pub conflicting_files: Vec<(PathBuf, Vec<TaskId>)>,
    pub status_message: Option<String>,
    pub dirty: bool,
    pub last_pty_size: (u16, u16),
}

impl AppState {
    pub fn new(sandbox_tier: SandboxTier) -> Self {
        Self {
            selected: 0,
            mode: InputMode::Normal,
            right_pane: RightPaneMode::Terminal,
            diff_view: None,
            diff_scroll: 0,
            diff_loading: false,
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

    pub fn handle_paste(&mut self, text: &str, tasks: &[ManagedTask]) -> UiEffect {
        if self.mode != InputMode::Attach {
            return UiEffect::None;
        }
        let Some(task) = self.selected_task(tasks) else {
            return UiEffect::None;
        };
        let Some(parser) = task.parser() else {
            return UiEffect::None;
        };
        let bracketed = parser
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .screen()
            .bracketed_paste();
        UiEffect::SendInput {
            task_id: task.id.clone(),
            bytes: paste_to_bytes(text, bracketed),
        }
    }

    fn handle_diff_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc | KeyCode::Char('d') => {
                self.right_pane = RightPaneMode::Terminal;
                self.diff_loading = false;
                self.diff_view = None;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.diff_scroll = self.diff_scroll.saturating_add(1)
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.diff_scroll = self.diff_scroll.saturating_sub(1)
            }
            KeyCode::Home | KeyCode::Char('g') => self.diff_scroll = 0,
            _ => {}
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent, tasks: &[ManagedTask]) -> UiEffect {
        if key.kind != KeyEventKind::Press {
            return UiEffect::None;
        }
        self.dirty = true;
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
        if let ModalState::ConfirmClean { task_id, force } = &mut self.modal {
            let effect = match key.code {
                KeyCode::Char('c' | 'C') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    UiEffect::Quit
                }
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
        if self.modal == ModalState::ConfirmQuit {
            match key.code {
                KeyCode::Char('y' | 'q') | KeyCode::Enter => return UiEffect::Quit,
                KeyCode::Char('n') | KeyCode::Esc => self.modal = ModalState::None,
                _ => {}
            }
            return UiEffect::None;
        }

        self.clamp_selection(tasks.len());
        self.status_message = None;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let selected = self.selected_task(tasks);
        if self.mode == InputMode::Attach {
            // Crossterm decodes the legacy Ctrl+] byte (0x1d) as Ctrl+5 on Unix.
            if key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char(']' | '5'))
            {
                self.mode = InputMode::Normal;
            } else if let (Some(task), Some(bytes)) = (selected, key_event_to_bytes(key)) {
                return UiEffect::SendInput {
                    task_id: task.id.clone(),
                    bytes,
                };
            }
            return UiEffect::None;
        }

        let page: Option<i16> = match key.code {
            KeyCode::PageUp => Some(10),
            KeyCode::PageDown => Some(-10),
            KeyCode::Char('u') if ctrl => Some(10),
            KeyCode::Char('d') if ctrl => Some(-10),
            _ => None,
        };
        let scroll = |delta| {
            selected
                .filter(|task| task.has_pty())
                .map_or(UiEffect::None, |task| UiEffect::ScrollTerminal {
                    task_id: task.id.clone(),
                    delta,
                })
        };
        if let Some(delta) = page {
            if self.right_pane == RightPaneMode::Terminal {
                return scroll(delta.into());
            }
            self.diff_scroll = self.diff_scroll.saturating_add_signed(-delta);
            return UiEffect::None;
        }
        match key.code {
            KeyCode::Char('c' | 'C') if ctrl => return UiEffect::Quit,
            KeyCode::Char('q') => {
                if !tasks
                    .iter()
                    .any(|task| task.is_running() || task.is_verifying())
                {
                    return UiEffect::Quit;
                }
                self.modal = ModalState::ConfirmQuit;
            }
            code if self.right_pane == RightPaneMode::Diff => self.handle_diff_key(code),
            KeyCode::End | KeyCode::Char('G') => return scroll(0),
            KeyCode::Char('d') => {
                if let Some(task) = selected {
                    self.right_pane = RightPaneMode::Diff;
                    self.diff_scroll = 0;
                    self.diff_loading = true;
                    return UiEffect::LoadDiff(task.id.clone());
                }
            }
            KeyCode::Up | KeyCode::Char('k') => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                self.selected += 1;
                self.clamp_selection(tasks.len());
            }
            KeyCode::Char('i') | KeyCode::Enter => {
                if selected.is_some_and(ManagedTask::is_running) {
                    self.mode = InputMode::Attach;
                    return scroll(0);
                }
                self.status_message = Some(if selected.is_some() {
                    "Task is not running; press d for diff or scroll output in Normal mode.".into()
                } else {
                    "No task selected.".into()
                });
            }
            KeyCode::Char('v') => {
                if selected.is_some_and(|task| task.verify.is_some()) {
                    self.modal = ModalState::VerifyLog;
                    self.verify_scroll = 0;
                } else {
                    self.status_message = Some("No verify output for selected task".into());
                }
            }
            KeyCode::Char('r') => {
                if let Some(task) = selected {
                    return UiEffect::ResumeTask(task.id.clone());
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

pub fn paste_to_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    if bracketed {
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.as_bytes().to_vec()
    }
}

pub fn key_event_to_bytes(key: KeyEvent) -> Option<Vec<u8>> {
    let bytes: &[u8] = match key.code {
        KeyCode::Char(c) => {
            let mut bytes = Vec::with_capacity(5);
            if key.modifiers.contains(KeyModifiers::ALT) {
                bytes.push(0x1b);
            }
            if key.modifiers.contains(KeyModifiers::CONTROL) && c.is_ascii_alphabetic() {
                bytes.push(c.to_ascii_lowercase() as u8 - b'a' + 1);
            } else {
                bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            }
            return Some(bytes);
        }
        KeyCode::Esc => b"\x1b",
        KeyCode::PageUp => b"\x1b[5~",
        KeyCode::PageDown => b"\x1b[6~",
        KeyCode::BackTab => b"\x1b[Z",
        KeyCode::Insert => b"\x1b[2~",
        KeyCode::F(n @ 1..=12) => {
            const SEQUENCES: [&[u8]; 12] = [
                b"\x1bOP",
                b"\x1bOQ",
                b"\x1bOR",
                b"\x1bOS",
                b"\x1b[15~",
                b"\x1b[17~",
                b"\x1b[18~",
                b"\x1b[19~",
                b"\x1b[20~",
                b"\x1b[21~",
                b"\x1b[23~",
                b"\x1b[24~",
            ];
            SEQUENCES[usize::from(n - 1)]
        }
        KeyCode::Enter => b"\r",
        KeyCode::Backspace => b"\x7f",
        KeyCode::Tab => b"\t",
        KeyCode::Up => b"\x1b[A",
        KeyCode::Down => b"\x1b[B",
        KeyCode::Right => b"\x1b[C",
        KeyCode::Left => b"\x1b[D",
        KeyCode::Home => b"\x1b[H",
        KeyCode::End => b"\x1b[F",
        KeyCode::Delete => b"\x1b[3~",
        _ => return None,
    };
    Some(bytes.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{git::tests::TempRepo, runner::test_support::dashboard_tasks};
    use anyhow::Result;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn clean_requires_a_selected_terminal_and_explicit_confirmation() -> Result<()> {
        let repo = TempRepo::new()?;
        let manager = dashboard_tasks(&repo)?;
        let tasks = manager.tasks();
        let mut state = AppState::new(SandboxTier::Disabled);
        let clean = press(KeyCode::Char('c'));
        let quit = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(state.handle_key(quit, tasks), UiEffect::Quit);
        assert_eq!(state.handle_key(clean, &[]), UiEffect::None);
        assert_eq!(state.modal, ModalState::None);
        state.handle_key(press(KeyCode::Char('d')), tasks);
        assert_eq!(state.handle_key(clean, tasks), UiEffect::None);
        assert_eq!(state.modal, ModalState::None);
        state.handle_key(press(KeyCode::Esc), tasks);
        state.handle_key(press(KeyCode::Down), tasks);
        for (code, force) in [
            (KeyCode::Char('n'), None),
            (KeyCode::Esc, None),
            (KeyCode::Char('c'), Some(false)),
            (KeyCode::Enter, Some(true)),
        ] {
            assert_eq!(state.handle_key(clean, tasks), UiEffect::None);
            let modal = |force| ModalState::ConfirmClean {
                task_id: "idle".into(),
                force,
            };
            assert_eq!(state.modal, modal(false));
            assert_eq!(
                state.handle_key(press(KeyCode::Char('q')), tasks),
                UiEffect::None
            );
            assert_eq!(state.modal, modal(false));
            let toggle = press(KeyCode::Char('f'));
            assert_eq!(state.handle_key(toggle, tasks), UiEffect::None);
            assert_eq!(state.modal, modal(true));
            if force == Some(false) {
                assert_eq!(state.handle_key(toggle, tasks), UiEffect::None);
            }
            assert_eq!(
                state.handle_key(press(code), tasks),
                force.map_or(UiEffect::None, |force| UiEffect::CleanTask {
                    task_id: "idle".into(),
                    force
                })
            );
            assert_eq!(state.modal, ModalState::None);
        }
        state.handle_key(clean, tasks);
        assert_eq!(state.handle_key(quit, tasks), UiEffect::Quit);
        Ok(())
    }

    #[test]
    fn resume_key_only_targets_a_selected_normal_terminal() -> Result<()> {
        let repo = TempRepo::new()?;
        let manager = dashboard_tasks(&repo)?;
        let tasks = manager.tasks();
        let mut state = AppState::new(SandboxTier::Disabled);
        let r = press(KeyCode::Char('r'));
        assert_eq!(state.handle_key(r, &[]), UiEffect::None);
        state.handle_key(press(KeyCode::Down), tasks);
        assert_eq!(
            state.handle_key(r, tasks),
            UiEffect::ResumeTask("idle".into())
        );
        state.handle_key(press(KeyCode::Char('d')), tasks);
        assert_eq!(state.handle_key(r, tasks), UiEffect::None);
        state.handle_key(press(KeyCode::Esc), tasks);
        state.handle_key(press(KeyCode::Up), tasks);
        state.handle_key(press(KeyCode::Enter), tasks);
        assert_eq!(
            state.handle_key(r, tasks),
            UiEffect::SendInput {
                task_id: "live".into(),
                bytes: vec![b'r']
            }
        );
        Ok(())
    }

    #[test]
    fn selection_and_dormant_actions() -> Result<()> {
        let repo = TempRepo::new()?;
        let manager = dashboard_tasks(&repo)?;
        let tasks = manager.tasks();
        let mut state = AppState::new(SandboxTier::Disabled);
        for (code, index) in [
            (KeyCode::Char('j'), 1),
            (KeyCode::Up, 0),
            (KeyCode::Down, 1),
            (KeyCode::Char('k'), 0),
        ] {
            assert_eq!(state.handle_key(press(code), tasks), UiEffect::None);
            assert_eq!(state.selected, index);
        }
        let mut release = press(KeyCode::Down);
        release.kind = KeyEventKind::Release;
        state.handle_key(release, tasks);
        assert_eq!(state.selected, 0);
        state.handle_key(press(KeyCode::Down), tasks);
        state.handle_key(press(KeyCode::Enter), tasks);
        assert_eq!(state.mode, InputMode::Normal);
        assert_eq!(
            state.status_message.as_deref(),
            Some("Task is not running; press d for diff or scroll output in Normal mode.")
        );
        assert_eq!(
            state.handle_key(press(KeyCode::Char('o')), tasks),
            UiEffect::OpenTask("idle".into())
        );
        for (key, squash) in [
            (KeyCode::Char('m'), Some(false)),
            (KeyCode::Enter, Some(false)),
            (KeyCode::Char('s'), Some(true)),
            (KeyCode::Esc, None),
            (KeyCode::Char('n'), None),
        ] {
            assert_eq!(
                state.handle_key(press(KeyCode::Char('m')), tasks),
                UiEffect::None
            );
            assert_eq!(
                state.modal,
                ModalState::ConfirmAccept {
                    task_id: "idle".into(),
                    prune_others: false,
                }
            );
            let prune_others = key != KeyCode::Char('m');
            if prune_others {
                assert_eq!(
                    state.handle_key(press(KeyCode::Char('p')), tasks),
                    UiEffect::None
                );
            }
            assert_eq!(
                state.handle_key(press(key), tasks),
                squash.map_or(UiEffect::None, |squash| UiEffect::AcceptTask {
                    task_id: "idle".into(),
                    squash,
                    prune_others,
                })
            );
            assert_eq!(state.modal, ModalState::None);
        }
        state.clamp_selection(0);
        assert_eq!(state.selected, 0);
        assert!(state.selected_task(&[]).is_none());
        Ok(())
    }

    #[test]
    fn exited_task_keeps_scrollback_without_allowing_attach() -> Result<()> {
        use ratatui::{backend::TestBackend, Terminal};
        let repo = TempRepo::new()?;
        let mut manager = dashboard_tasks(&repo)?;
        manager.apply_process_exited("live", 0);
        let tasks = manager.tasks();
        assert_eq!(tasks[0].status, crate::runner::TaskStatus::Exited(0));
        assert!(tasks[0].has_pty());
        let mut terminal = Terminal::new(TestBackend::new(100, 30))?;
        let message = "Task is not running; press d for diff or scroll output in Normal mode.";
        for code in [KeyCode::Char('i'), KeyCode::Enter] {
            let mut state = AppState::new(SandboxTier::Disabled);
            assert_eq!(state.handle_key(press(code), tasks), UiEffect::None);
            assert_eq!(state.mode, InputMode::Normal);
            assert_eq!(state.status_message.as_deref(), Some(message));
            terminal.draw(|frame| crate::ui::layout::render(frame, &mut state, tasks))?;
            let screen: String = terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect();
            assert!(screen.contains(" NORMAL ") && screen.contains(message));
            state.handle_key(press(code), &[]);
            assert_eq!(state.mode, InputMode::Normal);
            assert_eq!(state.status_message.as_deref(), Some("No task selected."));
        }
        Ok(())
    }

    #[test]
    fn attach_routes_keys_including_ctrl_c_until_detached() -> Result<()> {
        let repo = TempRepo::new()?;
        let manager = dashboard_tasks(&repo)?;
        let tasks = manager.tasks();
        let mut state = AppState::new(SandboxTier::Disabled);
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        state.handle_key(press(KeyCode::Char('i')), tasks);
        assert_eq!(state.mode, InputMode::Attach);
        assert_eq!(
            state.handle_key(ctrl_c, tasks),
            UiEffect::SendInput {
                task_id: "live".into(),
                bytes: vec![3]
            }
        );
        assert_eq!(
            state.handle_key(press(KeyCode::Esc), tasks),
            UiEffect::SendInput {
                task_id: "live".into(),
                bytes: vec![0x1b]
            }
        );
        assert_eq!(state.mode, InputMode::Attach);
        for detach in [']', '5'] {
            state.handle_key(press(KeyCode::Enter), tasks);
            assert_eq!(state.mode, InputMode::Attach);
            state.handle_key(
                KeyEvent::new(KeyCode::Char(detach), KeyModifiers::CONTROL),
                tasks,
            );
            assert_eq!(state.mode, InputMode::Normal);
        }
        assert_eq!(state.handle_key(ctrl_c, tasks), UiEffect::Quit);
        Ok(())
    }

    #[test]
    fn paste_follows_attached_terminal_mode() -> Result<()> {
        let repo = TempRepo::new()?;
        let manager = dashboard_tasks(&repo)?;
        let tasks = manager.tasks();
        let mut state = AppState::new(SandboxTier::Disabled);
        let text = "a\n界";
        assert_eq!(state.handle_paste(text, tasks), UiEffect::None);
        state.handle_key(press(KeyCode::Enter), tasks);
        for (bracketed, expected) in [(false, text), (true, "\x1b[200~a\n界\x1b[201~")] {
            if bracketed {
                tasks[0]
                    .parser()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .process(b"\x1b[?2004h");
            }
            assert_eq!(paste_to_bytes(text, bracketed), expected.as_bytes());
            assert_eq!(
                state.handle_paste(text, tasks),
                UiEffect::SendInput {
                    task_id: "live".into(),
                    bytes: expected.as_bytes().to_vec()
                }
            );
        }
        Ok(())
    }

    #[test]
    fn diff_navigation_keeps_selection_and_distinguishes_ctrl_d() -> Result<()> {
        let repo = TempRepo::new()?;
        let manager = dashboard_tasks(&repo)?;
        let tasks = manager.tasks();
        let mut state = AppState::new(SandboxTier::Disabled);
        let d = press(KeyCode::Char('d'));
        for close in [d, press(KeyCode::Esc)] {
            assert_eq!(
                state.handle_key(d, tasks),
                UiEffect::LoadDiff("live".into())
            );
            assert_eq!(state.right_pane, RightPaneMode::Diff);
            assert!(state.diff_loading);
            assert_eq!(state.diff_scroll, 0);
            for (key, offset) in [
                (press(KeyCode::Char('j')), 1),
                (press(KeyCode::PageDown), 11),
                (press(KeyCode::Char('k')), 10),
                (press(KeyCode::PageUp), 0),
                (KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL), 10),
                (press(KeyCode::Down), 11),
                (press(KeyCode::Up), 10),
                (KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL), 0),
                (press(KeyCode::PageDown), 10),
                (press(KeyCode::Home), 0),
                (press(KeyCode::Down), 1),
                (press(KeyCode::Char('g')), 0),
            ] {
                assert_eq!(state.handle_key(key, tasks), UiEffect::None);
                assert_eq!(state.diff_scroll, offset);
                assert_eq!(state.selected, 0);
                assert_eq!(state.right_pane, RightPaneMode::Diff);
            }
            state.handle_key(close, tasks);
            assert_eq!(state.right_pane, RightPaneMode::Terminal);
            assert!(!state.diff_loading);
        }
        Ok(())
    }

    #[test]
    fn quit_requires_confirmation_while_running_or_verifying() -> Result<()> {
        let repo = TempRepo::new()?;
        let mut manager = dashboard_tasks(&repo)?;
        let mut state = AppState::new(SandboxTier::Disabled);
        let q = press(KeyCode::Char('q'));
        assert_eq!(state.handle_key(q, manager.tasks()), UiEffect::None);
        assert_eq!(state.modal, ModalState::ConfirmQuit);
        state.handle_key(press(KeyCode::Char('n')), manager.tasks());
        assert_eq!(state.modal, ModalState::None);
        state.handle_key(q, manager.tasks());
        assert_eq!(
            state.handle_key(press(KeyCode::Char('y')), manager.tasks()),
            UiEffect::Quit
        );
        manager.terminate_all();
        let mut idle = AppState::new(SandboxTier::Disabled);
        assert_eq!(idle.handle_key(q, manager.tasks()), UiEffect::Quit);
        let task = manager.get_mut("live").unwrap();
        task.verify = Some(crate::event::VerifyOutcome::Running);
        assert!(!task.is_running() && task.is_verifying());
        assert_eq!(idle.handle_key(q, manager.tasks()), UiEffect::None);
        assert_eq!(idle.modal, ModalState::ConfirmQuit);
        Ok(())
    }

    #[test]
    fn terminal_key_sequences() -> Result<()> {
        let _repo = TempRepo::new()?;
        for (key, bytes) in [
            (KeyCode::Char('界'), "界"),
            (KeyCode::Enter, "\r"),
            (KeyCode::Tab, "\t"),
            (KeyCode::Backspace, "\x7f"),
            (KeyCode::Up, "\x1b[A"),
            (KeyCode::Down, "\x1b[B"),
            (KeyCode::Right, "\x1b[C"),
            (KeyCode::Left, "\x1b[D"),
            (KeyCode::Home, "\x1b[H"),
            (KeyCode::End, "\x1b[F"),
            (KeyCode::Esc, "\x1b"),
            (KeyCode::PageUp, "\x1b[5~"),
            (KeyCode::PageDown, "\x1b[6~"),
            (KeyCode::Insert, "\x1b[2~"),
            (KeyCode::BackTab, "\x1b[Z"),
            (KeyCode::Delete, "\x1b[3~"),
        ] {
            assert_eq!(key_event_to_bytes(press(key)).unwrap(), bytes.as_bytes());
        }
        for (key, byte) in ('a'..='z').zip(1..=26) {
            let ctrl = KeyEvent::new(KeyCode::Char(key), KeyModifiers::CONTROL);
            assert_eq!(key_event_to_bytes(ctrl), Some(vec![byte]));
        }
        for (i, sequence) in [
            "OP", "OQ", "OR", "OS", "[15~", "[17~", "[18~", "[19~", "[20~", "[21~", "[23~", "[24~",
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(
                key_event_to_bytes(press(KeyCode::F(i as u8 + 1))),
                Some(format!("\x1b{sequence}").into_bytes())
            );
        }
        assert_eq!(key_event_to_bytes(press(KeyCode::F(13))), None);
        for (c, mods, bytes) in [
            ('x', KeyModifiers::ALT, "\x1bx"),
            ('界', KeyModifiers::ALT, "\x1b界"),
            ('x', KeyModifiers::ALT | KeyModifiers::CONTROL, "\x1b\x18"),
        ] {
            assert_eq!(
                key_event_to_bytes(KeyEvent::new(KeyCode::Char(c), mods)).unwrap(),
                bytes.as_bytes()
            );
        }
        Ok(())
    }
}
