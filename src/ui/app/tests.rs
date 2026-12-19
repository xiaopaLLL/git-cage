use super::*;
use crate::{git::tests::TempRepo, runner::test_support::dashboard_tasks};
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn press(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

#[test]
fn quit_is_immediate_and_never_asks_to_stop_workers() -> Result<()> {
    let repo = TempRepo::new()?;
    let manager = dashboard_tasks(&repo)?;
    let tasks = manager.tasks();
    let mut state = AppState::new(SandboxTier::Disabled);
    assert_eq!(
        state.handle_key(press(KeyCode::Char('q')), tasks),
        UiEffect::Quit
    );
    assert_eq!(state.handle_key(ctrl('c'), tasks), UiEffect::Quit);
    assert_eq!(state.modal, ModalState::None);
    Ok(())
}

#[test]
fn selection_scroll_and_diff_navigation() -> Result<()> {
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
    for delta in [
        press(KeyCode::PageUp),
        ctrl('u'),
        press(KeyCode::PageDown),
        ctrl('d'),
        press(KeyCode::Char('G')),
        press(KeyCode::End),
    ] {
        assert!(matches!(
            state.handle_key(delta, tasks),
            UiEffect::ScrollTerminal { .. }
        ));
    }
    let d = press(KeyCode::Char('d'));
    for close in [d, press(KeyCode::Esc)] {
        assert_eq!(
            state.handle_key(d, tasks),
            UiEffect::LoadDiff {
                task_id: "live".into(),
                include_untracked: false,
            }
        );
        assert_eq!(state.right_pane, RightPaneMode::Diff);
        for (key, offset) in [
            (press(KeyCode::Char('j')), 1),
            (press(KeyCode::PageDown), 11),
            (press(KeyCode::Char('k')), 10),
            (press(KeyCode::PageUp), 0),
            (ctrl('d'), 10),
            (press(KeyCode::Down), 11),
            (press(KeyCode::Up), 10),
            (ctrl('u'), 0),
            (press(KeyCode::Home), 0),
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
fn verify_key_requires_idle_task() -> Result<()> {
    let repo = TempRepo::new()?;
    let manager = dashboard_tasks(&repo)?;
    let tasks = manager.tasks();
    let mut state = AppState::new(SandboxTier::Disabled);
    assert_eq!(
        state.handle_key(press(KeyCode::Char('V')), tasks),
        UiEffect::None
    );
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("still running"));
    state.selected = 1;
    assert_eq!(
        state.handle_key(press(KeyCode::Char('V')), tasks),
        UiEffect::VerifyTask("idle".into())
    );
    Ok(())
}

#[test]
fn diff_untracked_toggle_and_section_jumps() -> Result<()> {
    let repo = TempRepo::new()?;
    let manager = dashboard_tasks(&repo)?;
    let tasks = manager.tasks();
    let mut state = AppState::new(SandboxTier::Disabled);
    let load = |include_untracked| UiEffect::LoadDiff {
        task_id: "live".into(),
        include_untracked,
    };
    assert_eq!(
        state.handle_key(press(KeyCode::Char('D')), tasks),
        load(true)
    );
    assert_eq!(state.right_pane, RightPaneMode::Diff);
    assert!(state.diff_include_untracked);
    for include_untracked in [false, true] {
        assert_eq!(
            state.handle_key(press(KeyCode::Char('D')), tasks),
            load(include_untracked)
        );
        assert_eq!(state.diff_include_untracked, include_untracked);
    }
    state.diff_view = Some((
        "live".into(),
        crate::git::diff::TaskDiffView {
            diff_text: "diff --git a/a b/a\n+x\ndiff --git a/b b/b\n+y\ndiff --git a/c b/c\n+z\n"
                .into(),
            ..Default::default()
        },
    ));
    state.diff_scroll = 0;
    for (code, scroll) in [
        (KeyCode::Char('n'), 2),
        (KeyCode::Char('n'), 4),
        (KeyCode::Char('N'), 2),
        (KeyCode::Char('['), 0),
        (KeyCode::Char(']'), 2),
    ] {
        assert_eq!(state.handle_key(press(code), tasks), UiEffect::None);
        assert_eq!(state.diff_scroll, scroll);
    }
    Ok(())
}

#[test]
fn compare_requires_two_tasks_and_selects_target() -> Result<()> {
    use crate::git::worktree::{branch_name, WorktreeMetadata};
    let repo = TempRepo::new()?;
    let mut manager = dashboard_tasks(&repo)?;
    manager.register_existing_worktree(WorktreeMetadata {
        id: "third".into(),
        branch: branch_name("third"),
        base_commit: None,
        agent: None,
        path: repo.0.clone(),
        port: 4002,
        hydrated_copies: Vec::new(),
    });
    let tasks = manager.tasks();
    let mut state = AppState::new(SandboxTier::Disabled);
    assert_eq!(
        state.handle_key(press(KeyCode::Char('C')), &tasks[..1]),
        UiEffect::None
    );
    assert_eq!(
        state.status_message.as_deref(),
        Some("Need at least two tasks to compare.")
    );
    assert_eq!(state.modal, ModalState::None);
    assert_eq!(
        state.handle_key(press(KeyCode::Char('C')), tasks),
        UiEffect::None
    );
    assert_eq!(
        state.modal,
        ModalState::SelectCompareTarget {
            task_a: "live".into(),
            targets: vec!["idle".into(), "third".into()],
            selected: 0,
        }
    );
    assert_eq!(
        state.handle_key(press(KeyCode::Char('j')), tasks),
        UiEffect::None
    );
    assert_eq!(
        state.modal,
        ModalState::SelectCompareTarget {
            task_a: "live".into(),
            targets: vec!["idle".into(), "third".into()],
            selected: 1,
        }
    );
    assert_eq!(
        state.handle_key(press(KeyCode::Enter), tasks),
        UiEffect::LoadCompare {
            task_a: "live".into(),
            task_b: "third".into(),
        }
    );
    assert_eq!(state.modal, ModalState::None);
    assert_eq!(state.right_pane, RightPaneMode::Compare);
    assert_eq!(state.handle_key(press(KeyCode::Esc), tasks), UiEffect::None);
    assert_eq!(state.right_pane, RightPaneMode::Terminal);
    state.handle_key(press(KeyCode::Char('C')), tasks);
    state.handle_key(press(KeyCode::Enter), tasks);
    assert_eq!(state.right_pane, RightPaneMode::Compare);
    assert_eq!(
        state.handle_key(press(KeyCode::Char('C')), tasks),
        UiEffect::None
    );
    assert_eq!(state.right_pane, RightPaneMode::Terminal);
    Ok(())
}

#[test]
fn follow_up_prompt_modal_supports_utf8_editing_paste_and_submit() -> Result<()> {
    let repo = TempRepo::new()?;
    let mut manager = dashboard_tasks(&repo)?;
    {
        let idle = manager.get_mut("idle").unwrap();
        idle.agent = Some("local".into());
        let live = manager.get_mut("live").unwrap();
        live.agent = None;
        live.status = crate::runner::TaskStatus::Idle;
    }
    let tasks = manager.tasks();
    let mut state = AppState::new(SandboxTier::Disabled);
    // Generic/live tasks have no resumable agent.
    assert_eq!(
        state.handle_key(press(KeyCode::Char('r')), tasks),
        UiEffect::None
    );
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("no resumable agent"));
    state.selected = 1;
    assert_eq!(
        state.handle_key(press(KeyCode::Char('r')), tasks),
        UiEffect::None
    );
    assert_eq!(
        state.modal,
        ModalState::FollowUpPrompt {
            task_id: "idle".into(),
            input: String::new(),
            cursor: 0,
        }
    );
    for ch in ['h', 'i', '界'] {
        state.handle_key(press(KeyCode::Char(ch)), tasks);
    }
    assert_eq!(
        state.modal,
        ModalState::FollowUpPrompt {
            task_id: "idle".into(),
            input: "hi界".into(),
            cursor: 5,
        }
    );
    state.handle_key(press(KeyCode::Left), tasks);
    state.handle_key(press(KeyCode::Backspace), tasks);
    assert_eq!(
        state.modal,
        ModalState::FollowUpPrompt {
            task_id: "idle".into(),
            input: "h界".into(),
            cursor: 1,
        }
    );
    state.handle_key(press(KeyCode::Delete), tasks);
    assert_eq!(
        state.modal,
        ModalState::FollowUpPrompt {
            task_id: "idle".into(),
            input: "h".into(),
            cursor: 1,
        }
    );
    state.handle_key(press(KeyCode::Home), tasks);
    state.handle_paste("pasted 界");
    state.handle_key(press(KeyCode::End), tasks);
    state.handle_key(press(KeyCode::Char('q')), tasks);
    let ModalState::FollowUpPrompt { input, .. } = &state.modal else {
        panic!("prompt closed unexpectedly")
    };
    assert_eq!(input, "pasted 界hq");
    assert_eq!(
        state.handle_key(press(KeyCode::Enter), tasks),
        UiEffect::ResumeTask {
            task_id: "idle".into(),
            prompt: "pasted 界hq".into(),
        }
    );
    assert_eq!(state.modal, ModalState::None);
    // Escape cancels and pastes outside the modal do nothing.
    state.handle_key(press(KeyCode::Char('r')), tasks);
    state.handle_key(press(KeyCode::Esc), tasks);
    assert_eq!(state.modal, ModalState::None);
    assert_eq!(state.handle_paste("ignored"), UiEffect::None);
    Ok(())
}

#[test]
fn follow_up_rejects_active_task_and_empty_submit() -> Result<()> {
    let repo = TempRepo::new()?;
    let mut manager = dashboard_tasks(&repo)?;
    {
        let live = manager.get_mut("live").unwrap();
        live.agent = Some("local".into());
    }
    let tasks = manager.tasks();
    let mut state = AppState::new(SandboxTier::Disabled);
    assert_eq!(
        state.handle_key(press(KeyCode::Char('r')), tasks),
        UiEffect::None
    );
    assert!(state
        .status_message
        .as_deref()
        .unwrap()
        .contains("still running"));
    manager.get_mut("live").unwrap().status = crate::runner::TaskStatus::Idle;
    let tasks = manager.tasks();
    state.handle_key(press(KeyCode::Char('r')), tasks);
    state.handle_key(press(KeyCode::Char(' ')), tasks);
    assert_eq!(
        state.handle_key(press(KeyCode::Enter), tasks),
        UiEffect::None
    );
    assert!(matches!(state.modal, ModalState::FollowUpPrompt { .. }));
    state.handle_key(ctrl('c'), tasks);
    Ok(())
}

#[test]
fn stop_modal_requires_an_active_task_and_confirmation() -> Result<()> {
    let repo = TempRepo::new()?;
    let mut manager = dashboard_tasks(&repo)?;
    manager.get_mut("live").unwrap().status = crate::runner::TaskStatus::Idle;
    let tasks = manager.tasks();
    let mut state = AppState::new(SandboxTier::Disabled);
    for _ in 0..2 {
        assert_eq!(
            state.handle_key(press(KeyCode::Char('x')), tasks),
            UiEffect::None
        );
        assert_eq!(state.modal, ModalState::None);
        assert!(state
            .status_message
            .as_deref()
            .unwrap()
            .contains("not running"));
        state.status_message = None;
    }
    manager.get_mut("live").unwrap().status = crate::runner::TaskStatus::Running;
    let tasks = manager.tasks();
    assert_eq!(
        state.handle_key(press(KeyCode::Char('x')), tasks),
        UiEffect::None
    );
    assert_eq!(
        state.modal,
        ModalState::ConfirmStop {
            task_id: "live".into()
        }
    );
    assert_eq!(
        state.handle_key(press(KeyCode::Char('n')), tasks),
        UiEffect::None
    );
    assert_eq!(state.modal, ModalState::None);
    for confirm in [KeyCode::Char('x'), KeyCode::Char('y'), KeyCode::Enter] {
        state.handle_key(press(KeyCode::Char('x')), tasks);
        assert_eq!(
            state.handle_key(press(confirm), tasks),
            UiEffect::StopTask("live".into())
        );
        assert_eq!(state.modal, ModalState::None);
    }
    Ok(())
}

#[test]
fn dormant_actions_and_modals() -> Result<()> {
    let repo = TempRepo::new()?;
    let manager = dashboard_tasks(&repo)?;
    let tasks = manager.tasks();
    let mut state = AppState::new(SandboxTier::Disabled);
    assert_eq!(
        state.handle_key(press(KeyCode::Char('o')), tasks),
        UiEffect::OpenTask("live".into())
    );
    assert_eq!(
        state.handle_key(press(KeyCode::Char('v')), tasks),
        UiEffect::None
    );
    assert_eq!(
        state.status_message.as_deref(),
        Some("No verify output for selected task")
    );
    state.handle_key(press(KeyCode::Down), tasks);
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
            state.handle_key(press(KeyCode::Char('p')), tasks);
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
    for (code, force) in [
        (KeyCode::Char('n'), None),
        (KeyCode::Esc, None),
        (KeyCode::Char('c'), Some(false)),
        (KeyCode::Enter, Some(true)),
    ] {
        state.handle_key(press(KeyCode::Char('c')), tasks);
        let modal = ModalState::ConfirmClean {
            task_id: "idle".into(),
            force: false,
        };
        assert_eq!(state.modal, modal);
        state.handle_key(press(KeyCode::Char('f')), tasks);
        assert_eq!(
            state.modal,
            ModalState::ConfirmClean {
                task_id: "idle".into(),
                force: true,
            }
        );
        if force == Some(false) {
            state.handle_key(press(KeyCode::Char('f')), tasks);
        }
        assert_eq!(
            state.handle_key(press(code), tasks),
            force.map_or(UiEffect::None, |force| UiEffect::CleanTask {
                task_id: "idle".into(),
                force,
            })
        );
        assert_eq!(state.modal, ModalState::None);
    }
    Ok(())
}
