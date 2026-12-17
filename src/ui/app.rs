//! TUI state machine.

use crate::{
    event::{ConflictSnapshot, TaskId},
    runner::ManagedTask,
    sandbox::SandboxTier,
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::path::PathBuf;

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
    OpenTask(TaskId),
    AcceptTask {
        task_id: TaskId,
        squash: bool,
        prune_others: bool,
    },
}

pub struct AppState {
    pub selected: usize,
    pub mode: InputMode,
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
            if key.code == KeyCode::Esc || (ctrl && matches!(key.code, KeyCode::Char(']' | '5'))) {
                self.mode = InputMode::Normal;
            } else if let (Some(task), Some(bytes)) = (selected, key_event_to_bytes(key)) {
                return UiEffect::SendInput {
                    task_id: task.id.clone(),
                    bytes,
                };
            }
            return UiEffect::None;
        }

        match key.code {
            KeyCode::Char('c' | 'C') if ctrl => return UiEffect::Quit,
            KeyCode::Up | KeyCode::Char('k') => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                self.selected += 1;
                self.clamp_selection(tasks.len());
            }
            KeyCode::Char('i') | KeyCode::Enter => {
                if selected.is_some_and(ManagedTask::has_pty) {
                    self.mode = InputMode::Attach;
                } else {
                    self.status_message = Some("Selected task has no active PTY".into());
                }
            }
            KeyCode::Char('v') => {
                if selected.is_some_and(|task| task.verify.is_some()) {
                    self.modal = ModalState::VerifyLog;
                    self.verify_scroll = 0;
                } else {
                    self.status_message = Some("No verify output for selected task".into());
                }
            }
            KeyCode::Char('o') => {
                if let Some(task) = selected {
                    return UiEffect::OpenTask(task.id.clone());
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
            KeyCode::Char('q') => {
                if !tasks.iter().any(ManagedTask::is_running) {
                    return UiEffect::Quit;
                }
                self.modal = ModalState::ConfirmQuit;
            }
            _ => {}
        }
        UiEffect::None
    }
}

pub fn key_event_to_bytes(key: KeyEvent) -> Option<Vec<u8>> {
    let bytes: &[u8] = match key.code {
        KeyCode::Char(c)
            if key.modifiers.contains(KeyModifiers::CONTROL) && c.is_ascii_alphabetic() =>
        {
            return Some(vec![c.to_ascii_lowercase() as u8 - b'a' + 1]);
        }
        KeyCode::Char(c) => return Some(c.to_string().into_bytes()),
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
            Some("Selected task has no active PTY")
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
        state.handle_key(press(KeyCode::Esc), tasks);
        assert_eq!(state.mode, InputMode::Normal);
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
    fn quit_requires_confirmation_only_while_running() -> Result<()> {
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
            (KeyCode::Delete, "\x1b[3~"),
        ] {
            assert_eq!(key_event_to_bytes(press(key)).unwrap(), bytes.as_bytes());
        }
        for (key, byte) in ('a'..='z').zip(1..=26) {
            let ctrl = KeyEvent::new(KeyCode::Char(key), KeyModifiers::CONTROL);
            assert_eq!(key_event_to_bytes(ctrl), Some(vec![byte]));
        }
        assert_eq!(key_event_to_bytes(press(KeyCode::F(1))), None);
        Ok(())
    }
}
