use super::*;
use crate::{
    event::{ConflictSnapshot, VerifyOutcome},
    git::tests::TempRepo,
    runner::test_support::dashboard_tasks,
    sandbox::SandboxTier,
};
use anyhow::Result;
use ratatui::{backend::TestBackend, Terminal};

#[test]
fn tailer_renders_saved_ansi_and_verification() -> Result<()> {
    use crate::{
        git::{
            discover,
            worktree::{open_log_writer, WorktreeMetadata, WorktreeRecord},
        },
        runner::TaskManager,
        ui::app::UiEffect,
    };
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use std::{io::Write, sync::mpsc};

    let repo = TempRepo::new()?;
    let ctx = discover(&repo.0)?;
    let mut writer = open_log_writer(&ctx, "saved", 4096, false)?;
    for i in 0..30 {
        write!(writer, "line {i}\r\n")?;
    }
    writer.write_all(b"\x1b[31mreplayed\x1b[0m")?;
    drop(writer);
    let (tx, rx) = mpsc::channel();
    let mut manager = TaskManager::new();
    let tailer = crate::ui::tailer::LogTailer::start(ctx, 100, tx)?;
    tailer.select("saved", 26, 68);
    rx.recv_timeout(std::time::Duration::from_secs(5))?;
    let outcome = VerifyOutcome::Failed {
        exit_code: 3,
        output: "saved failure".into(),
    };
    manager.apply_snapshots(&[crate::runner::TaskSnapshot {
        active: false,
        worktree_exists: true,
        record: WorktreeRecord {
            task: WorktreeMetadata {
                id: "saved".into(),
                branch: "cage/saved".into(),
                agent: None,
                base_commit: None,
                path: repo.0.clone(),
                port: 4000,
                hydrated_copies: vec![],
            },
            hydrated_symlinks: vec![],
            last_exit_code: Some(0),
            race: false,
            verify_fingerprint: None,
            last_verify: Some(outcome.clone()),
            killed: false,
            has_run: true,
            verify_cmd: Some("check".into()),
            verify_timeout_secs: Some(30),
            last_error: None,
            started_at_ms: None,
            finished_at_ms: None,
            sandbox_tier: None,
        },
    }]);
    manager.tasks_mut()[0].set_log_parser(tailer.parser_for("saved"));
    let tasks = manager.tasks();
    let task = &tasks[0];
    assert_eq!(task.status, TaskStatus::Exited(0));
    assert_eq!(task.verify, Some(outcome));
    assert!(task.has_terminal() && !task.is_running());
    let parser = task.parser().unwrap();
    {
        let mut parser = parser.lock().unwrap();
        assert_eq!(parser.screen().size(), (26, 68));
        assert!(parser.screen().contents().contains("replayed"));
        assert_eq!(
            parser.screen().cell(25, 0).unwrap().fgcolor(),
            vt100::Color::Idx(1)
        );
        parser.screen_mut().set_scrollback(5);
        assert_eq!(parser.screen().scrollback(), 5);
        parser.screen_mut().set_scrollback(0);
    }
    let mut state = AppState::new(SandboxTier::Disabled);
    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
    assert!(matches!(
        state.handle_key(key(KeyCode::PageUp), tasks),
        UiEffect::ScrollTerminal { .. }
    ));
    let mut terminal = Terminal::new(TestBackend::new(100, 30))?;
    terminal.draw(|frame| render(frame, &mut state, tasks))?;
    let buffer = terminal.backend().buffer();
    let mut screen = String::new();
    let mut skip = false;
    for cell in buffer.content() {
        if skip {
            skip = false;
            continue;
        }
        let symbol = cell.symbol();
        screen.push_str(symbol);
        if symbol.chars().any(|ch| ch as u32 >= 0x2E80) {
            // Double-width CJK characters occupy a trailing blank cell in TestBackend.
            skip = true;
        }
    }
    for text in ["OK saved -", "[FAIL]", "replayed"] {
        assert!(screen.contains(text), "missing {text}");
    }
    state.handle_key(key(KeyCode::Char('v')), tasks);
    assert_eq!(state.modal, ModalState::VerifyLog);
    tailer.select("saved", 12, 60);
    rx.recv_timeout(std::time::Duration::from_secs(5))?;
    let parser = tailer.parser_for("saved").unwrap();
    assert!(parser
        .lock()
        .unwrap()
        .screen()
        .contents()
        .contains("replayed"));
    Ok(())
}

#[test]
fn dashboard_renders_tasks_and_parsed_output() -> Result<()> {
    let repo = TempRepo::new()?;
    let mut manager = dashboard_tasks(&repo)?;
    let mut state = AppState::new(SandboxTier::OsFilesystem);
    let snapshot = ConflictSnapshot {
        conflicts: [("shared".into(), vec!["live".into(), "idle".into()])].into(),
        changed_counts: [("live".into(), 3)].into(),
    };
    manager.apply_conflict_snapshot(&snapshot);
    state.apply_conflict_snapshot(&snapshot);
    manager.get_mut("live").unwrap().verify = Some(VerifyOutcome::Passed {
        summary: "done".into(),
    });
    assert_eq!(terminal_pane_inner_size(Rect::new(0, 0, 100, 30)), (26, 68));
    assert_eq!(terminal_pane_inner_size(Rect::default()), (1, 1));
    assert_eq!(
        terminal_pane_inner_size(Rect::new(0, 0, 30000, 30)),
        (26, 20998)
    );
    let mut terminal = Terminal::new(TestBackend::new(100, 30))?;
    terminal.draw(|frame| render(frame, &mut state, manager.tasks()))?;
    let buffer = terminal.backend().buffer();
    let mut screen = String::new();
    let mut skip = false;
    for cell in buffer.content() {
        if skip {
            skip = false;
            continue;
        }
        let symbol = cell.symbol();
        screen.push_str(symbol);
        if symbol.chars().any(|ch| ch as u32 >= 0x2E80) {
            // Double-width CJK characters occupy a trailing blank cell in TestBackend.
            skip = true;
        }
    }
    for text in [
        "git-cage",
        "Sandbox: OS Filesystem",
        "Tasks: 2",
        "Conflicts: 1",
        "live",
        "IDLE idle -",
        "hello PTY",
        "Δ3",
        "[PASS]",
        "Verify PASSED: done",
        "Conflict: shared",
        "!",
    ] {
        assert!(screen.contains(text), "missing {text} in {screen}");
    }
    assert_eq!(manager.tasks()[1].status, TaskStatus::Idle);
    assert_eq!(terminal.backend().buffer()[(3, 4)].fg, Color::Gray);
    assert!(!screen.contains("OK idle"));
    manager.get_mut("live").unwrap().verify = Some(VerifyOutcome::Stale);
    terminal.draw(|frame| render(frame, &mut state, manager.tasks()))?;
    let stale: String = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(
        stale.contains("[STALE]") && stale.contains("cage verify live"),
        "{stale}"
    );
    state.selected = 1;
    state.modal = ModalState::ConfirmStop {
        task_id: "idle".into(),
    };
    terminal.draw(|frame| render(frame, &mut state, manager.tasks()))?;
    let buffer = terminal.backend().buffer();
    let mut screen = String::new();
    let mut skip = false;
    for cell in buffer.content() {
        if skip {
            skip = false;
            continue;
        }
        let symbol = cell.symbol();
        screen.push_str(symbol);
        if symbol.chars().any(|ch| ch as u32 >= 0x2E80) {
            // Double-width CJK characters occupy a trailing blank cell in TestBackend.
            skip = true;
        }
    }
    assert!(
        screen.contains("4001")
            && screen.contains("Confirm Stop")
            && screen.contains("Stop task idle?")
    );
    Ok(())
}

#[test]
fn diff_and_scroll_hints_render_in_the_right_mode() -> Result<()> {
    use crate::git::{diff::task_diff, run_git};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let repo = TempRepo::new()?;
    std::fs::write(repo.0.join("tracked.txt"), "before\n")?;
    run_git(&repo.0, &["add", "."])?;
    run_git(
        &repo.0,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--no-gpg-sign",
            "-m",
            "base",
        ],
    )?;
    std::fs::write(repo.0.join("tracked.txt"), "after\n")?;
    std::fs::write(repo.0.join("extra.txt"), "extra")?;
    let manager = dashboard_tasks(&repo)?;
    let tasks = manager.tasks();
    let mut state = AppState::new(SandboxTier::Disabled);
    let mut terminal = Terminal::new(TestBackend::new(100, 30))?;
    let mut screen = |state: &mut AppState| -> Result<String> {
        terminal.draw(|frame| render(frame, state, tasks))?;
        Ok(terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect())
    };
    let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
    assert!(screen(&mut state)?.contains("PgUp/PgDn scroll"));
    state.handle_key(key('d'), tasks);
    assert!(screen(&mut state)?.contains("Loading"));
    state.diff_view = Some(("live".into(), task_diff(&repo.0, None)?));
    state.diff_loading = false;
    let diff = screen(&mut state)?;
    for text in [
        "tracked.txt |",
        "+1",
        "-1",
        "extra.txt",
        "diff --git",
        "-before",
        "+after",
        "D toggle new",
        "n/N next/prev file",
        "d/Esc back",
    ] {
        assert!(diff.contains(text), "missing {text} in {diff}");
    }
    state.handle_key(key('j'), tasks);
    assert!(screen(&mut state)?.contains("diff --git"));
    assert_eq!(state.diff_scroll, 0);
    state.handle_key(key('d'), tasks);
    assert!(screen(&mut state)?.contains("hello PTY"));
    {
        let parser = tasks[0].parser().unwrap();
        let mut parser = parser.lock().unwrap();
        parser.process(&b"line\r\n".repeat(50));
        parser.screen_mut().set_scrollback(10);
    }
    assert!(screen(&mut state)?.contains("Scrollback +10 · G bottom"));
    assert!(screen(&mut state)?.contains("r resume  x stop"));
    Ok(())
}

#[test]
fn diff_new_pane_renders_title_unicode_and_notices() -> Result<()> {
    let repo = TempRepo::new()?;
    let manager = dashboard_tasks(&repo)?;
    let mut state = AppState::new(SandboxTier::Disabled);
    state.right_pane = RightPaneMode::Diff;
    state.diff_include_untracked = true;
    state.diff_view = Some((
        "live".into(),
        crate::git::diff::TaskDiffView {
            summary: crate::git::diff::DiffSummary {
                files_changed: 4,
                insertions: 3,
                deletions: 1,
            },
            stat_text: " 中文.txt | 2 +-\n blob.bin | 0\n".into(),
            diff_text: concat!(
                "diff --git a/中文.txt b/中文.txt\n",
                "--- /dev/null\n",
                "+++ b/中文.txt\n",
                "@@ -0,0 +1,2 @@\n",
                "+你好，世界\n",
                "-再见\n",
                "diff --git a/.env b/.env\n",
                "[Skipped sensitive file: contents not read]\n",
                "diff --git a/blob.bin b/blob.bin\n",
                "Binary files /dev/null and b/blob.bin differ (12 bytes)\n",
                "[File truncated at 64 KiB]\n",
                "[Diff truncated at 256 KiB]\n",
            )
            .into(),
            untracked: Vec::new(),
        },
    ));
    let mut terminal = Terminal::new(TestBackend::new(120, 40))?;
    terminal.draw(|frame| render(frame, &mut state, manager.tasks()))?;
    let buffer = terminal.backend().buffer();
    let mut screen = String::new();
    let mut skip = false;
    for cell in buffer.content() {
        if skip {
            skip = false;
            continue;
        }
        let symbol = cell.symbol();
        screen.push_str(symbol);
        if symbol.chars().any(|ch| ch as u32 >= 0x2E80) {
            // Double-width CJK characters occupy a trailing blank cell in TestBackend.
            skip = true;
        }
    }
    for text in [
        "Diff+New · live",
        "中文.txt",
        "你好，世界",
        "-再见",
        "[Skipped sensitive file: contents not read]",
        "Binary files /dev/null and b/blob.bin differ (12 bytes)",
        "[File truncated at 64 KiB]",
        "[Diff truncated at 256 KiB]",
        "D toggle new",
        "d/Esc back",
    ] {
        assert!(screen.contains(text), "missing {text} in {screen}");
    }
    Ok(())
}

#[test]
fn compare_pane_renders_summaries_paths_and_no_conflict_wording() -> Result<()> {
    use crate::git::compare::{CompareReport, CompareTaskSide, SharedFileComparison};

    let repo = TempRepo::new()?;
    let manager = dashboard_tasks(&repo)?;
    let side = |id: &str, files, insertions, deletions, untracked| CompareTaskSide {
        id: id.into(),
        base_commit: None,
        head_commit: None,
        worktree_exists: true,
        files_changed: files,
        insertions,
        deletions,
        untracked_files: untracked,
    };
    let mut state = AppState::new(SandboxTier::Disabled);
    state.right_pane = RightPaneMode::Compare;
    state.compare_view = Some((
        "live".into(),
        "idle".into(),
        side("live", 2, 5, 1, 3),
        side("idle", 1, 4, 0, 2),
        CompareReport {
            same_base: true,
            identical: false,
            only_a: vec!["alpha.txt".into()],
            only_b: vec!["beta.txt".into()],
            both_modified: vec![SharedFileComparison {
                path: "shared.txt".into(),
                same_content: false,
                note: Some("sensitive file skipped".into()),
            }],
            diff_text: "diff --git a/shared.txt b/shared.txt\n-old\n+new\n".into(),
            truncated: false,
        },
    ));
    let mut terminal = Terminal::new(TestBackend::new(120, 40))?;
    terminal.draw(|frame| render(frame, &mut state, manager.tasks()))?;
    let buffer = terminal.backend().buffer();
    let mut screen = String::new();
    let mut skip = false;
    for cell in buffer.content() {
        if skip {
            skip = false;
            continue;
        }
        let symbol = cell.symbol();
        screen.push_str(symbol);
        if symbol.chars().any(|ch| ch as u32 >= 0x2E80) {
            // Double-width CJK characters occupy a trailing blank cell in TestBackend.
            skip = true;
        }
    }
    for text in [
        "Compare · live vs idle",
        "live: files changed: 2  +5 -1  untracked: 3",
        "idle: files changed: 1  +4 -0  untracked: 2",
        "Only in live: alpha.txt",
        "Only in idle: beta.txt",
        "Modified in both: shared.txt [diff]  sensitive file skipped",
        "n/N next/prev file",
        "C/Esc back",
    ] {
        assert!(screen.contains(text), "missing {text} in {screen}");
    }
    let right = panes(Rect::new(0, 0, 120, 40))[2];
    let cells = terminal.backend().buffer().content();
    let mut body = String::new();
    for y in right.top() as usize..right.bottom() as usize {
        for x in right.left() as usize..right.right() as usize {
            body.push_str(cells[y * 120 + x].symbol());
        }
    }
    assert!(
        !body.to_lowercase().contains("conflict"),
        "compare pane mentioned conflict: {body}"
    );
    Ok(())
}

#[test]
fn select_compare_target_modal_renders_targets_and_hint() -> Result<()> {
    let repo = TempRepo::new()?;
    let manager = dashboard_tasks(&repo)?;
    let mut state = AppState::new(SandboxTier::Disabled);
    state.modal = ModalState::SelectCompareTarget {
        task_a: "live".into(),
        targets: vec!["idle".into(), "third".into()],
        selected: 1,
    };
    let mut terminal = Terminal::new(TestBackend::new(100, 30))?;
    terminal.draw(|frame| render(frame, &mut state, manager.tasks()))?;
    let buffer = terminal.backend().buffer();
    let mut screen = String::new();
    let mut skip = false;
    for cell in buffer.content() {
        if skip {
            skip = false;
            continue;
        }
        let symbol = cell.symbol();
        screen.push_str(symbol);
        if symbol.chars().any(|ch| ch as u32 >= 0x2E80) {
            // Double-width CJK characters occupy a trailing blank cell in TestBackend.
            skip = true;
        }
    }
    for text in [
        "Compare with live",
        "Compare live with:",
        "idle",
        "› third",
        "j/k select · Enter compare · Esc cancel",
    ] {
        assert!(screen.contains(text), "missing {text} in {screen}");
    }
    Ok(())
}

#[test]
fn render_limits_patch_and_wrapped_log_scroll() -> Result<()> {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let repo = TempRepo::new()?;
    let mut manager = dashboard_tasks(&repo)?;
    manager.get_mut("live").unwrap().verify = Some(VerifyOutcome::Failed {
        exit_code: 1,
        output: format!("{}\n", "界".repeat(60)).repeat(20),
    });
    let tasks = manager.tasks();
    let mut state = AppState::new(SandboxTier::Disabled);
    let mut terminal = Terminal::new(TestBackend::new(100, 30))?;
    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
    state.right_pane = RightPaneMode::Diff;
    state.diff_view = Some((
        "live".into(),
        crate::git::diff::TaskDiffView {
            stat_text: "file\n".repeat(12),
            diff_text: "+line\n".repeat(40),
            ..Default::default()
        },
    ));
    for _ in 0..100 {
        state.handle_key(key(KeyCode::PageDown), tasks);
    }
    terminal.draw(|frame| render(frame, &mut state, tasks))?;
    // 52 rows plus summary, 26 inner rows.
    assert_eq!(state.diff_scroll, 27);
    state.handle_key(key(KeyCode::Char('k')), tasks);
    assert_eq!(state.diff_scroll, 26);
    state.modal = ModalState::VerifyLog;
    for _ in 0..100 {
        state.handle_key(key(KeyCode::Char('j')), tasks);
    }
    terminal.draw(|frame| render(frame, &mut state, tasks))?;
    // Each of the 20 lines wraps into two rows, with 16 visible.
    assert_eq!(state.verify_scroll, 24);
    state.handle_key(key(KeyCode::Char('k')), tasks);
    assert_eq!(state.verify_scroll, 23);
    Ok(())
}

#[test]
fn confirm_clean_shows_force_setting_and_removal_scope() -> Result<()> {
    let repo = TempRepo::new()?;
    let manager = dashboard_tasks(&repo)?;
    let mut state = AppState::new(SandboxTier::Disabled);
    let mut terminal = Terminal::new(TestBackend::new(80, 24))?;
    for (force, label, warning) in [
        (false, "no", "Removes merged clean worktree and branch"),
        (
            true,
            "yes",
            "Removes worktree, branch, and discards unmerged/dirty changes",
        ),
    ] {
        state.modal = ModalState::ConfirmClean {
            task_id: "idle".into(),
            force,
        };
        terminal.draw(|frame| render(frame, &mut state, manager.tasks()))?;
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(screen.contains("c clean"));
        assert!(screen.contains("Clean task idle?"));
        assert!(screen.contains(&format!("[f] Force discard unmerged/dirty: {label}")));
        assert!(screen.contains("c / Enter  Clean     n / Esc  Cancel"));
        assert!(screen.contains(warning));
    }
    Ok(())
}

#[test]
fn confirm_accept_shows_task_and_all_choices() -> Result<()> {
    let repo = TempRepo::new()?;
    let manager = dashboard_tasks(&repo)?;
    let mut state = AppState::new(SandboxTier::Disabled);
    let mut terminal = Terminal::new(TestBackend::new(80, 24))?;
    for (prune_others, label) in [(false, "no"), (true, "yes")] {
        state.modal = ModalState::ConfirmAccept {
            task_id: "idle".into(),
            prune_others,
        };
        terminal.draw(|frame| render(frame, &mut state, manager.tasks()))?;
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        let scope = if prune_others {
            "all cage worktrees"
        } else {
            "only this worktree"
        };
        assert!(screen.contains(&format!("Merges finished task and removes {scope}")));
        assert!(screen.contains(&format!("[p] Prune other tasks: {label}")));
        assert!(screen.contains("Accept task idle into current branch?"));
        assert!(screen.contains("m / Enter  Merge     s  Squash merge     n / Esc  Cancel"));
    }
    Ok(())
}

#[test]
fn verify_modal_shows_failure_and_preserves_selection() -> Result<()> {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let repo = TempRepo::new()?;
    let mut manager = dashboard_tasks(&repo)?;
    let mut state = AppState::new(SandboxTier::Disabled);
    let press = |code| KeyEvent::new(code, KeyModifiers::NONE);
    let v = press(KeyCode::Char('v'));
    state.handle_key(v, manager.tasks());
    assert_eq!(
        state.status_message.as_deref(),
        Some("No verify output for selected task")
    );
    manager.get_mut("live").unwrap().verify = Some(VerifyOutcome::Failed {
        exit_code: 7,
        output: "first line\nboom-log".into(),
    });
    let snapshot = ConflictSnapshot {
        conflicts: [("shared.txt".into(), vec!["live".into(), "idle".into()])].into(),
        changed_counts: [("live".into(), 1)].into(),
    };
    manager.apply_conflict_snapshot(&snapshot);
    state.apply_conflict_snapshot(&snapshot);
    let mut terminal = Terminal::new(TestBackend::new(100, 30))?;
    let mut screen = |state: &mut AppState| -> Result<String> {
        terminal.draw(|frame| render(frame, state, manager.tasks()))?;
        Ok(terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect())
    };
    let dashboard = screen(&mut state)?;
    for text in [
        "! Δ1 [FAIL]",
        "Verify FAILED (exit 7)",
        "shared.txt",
        "v verify",
    ] {
        assert!(dashboard.contains(text), "missing {text} in {dashboard}");
    }
    for close in [
        KeyCode::Esc,
        KeyCode::Char('v'),
        KeyCode::Char('q'),
        KeyCode::Enter,
    ] {
        state.handle_key(v, manager.tasks());
        assert_eq!(state.modal, ModalState::VerifyLog);
        let log = screen(&mut state)?;
        for text in ["Failed (exit 7)", "boom-log", "Esc / v to close"] {
            assert!(log.contains(text));
        }
        state.handle_key(press(close), manager.tasks());
        assert_eq!(state.modal, ModalState::None);
        assert_eq!(state.selected, 0);
    }
    Ok(())
}

#[test]
fn follow_up_prompt_and_confirm_stop_modals_render() -> Result<()> {
    let repo = TempRepo::new()?;
    let manager = dashboard_tasks(&repo)?;
    let mut state = AppState::new(SandboxTier::Disabled);
    state.modal = ModalState::FollowUpPrompt {
        task_id: "idle".into(),
        input: "hello world".into(),
        cursor: 5,
    };
    let mut terminal = Terminal::new(TestBackend::new(100, 30))?;
    terminal.draw(|frame| render(frame, &mut state, manager.tasks()))?;
    let buffer = terminal.backend().buffer();
    let mut screen = String::new();
    let mut skip = false;
    for cell in buffer.content() {
        if skip {
            skip = false;
            continue;
        }
        let symbol = cell.symbol();
        screen.push_str(symbol);
        if symbol.chars().any(|ch| ch as u32 >= 0x2E80) {
            // Double-width CJK characters occupy a trailing blank cell in TestBackend.
            skip = true;
        }
    }
    for text in [
        "Follow-up Prompt",
        "Resume task idle with a follow-up prompt:",
        "hello world",
        "Enter submit",
        "Esc cancel",
    ] {
        assert!(screen.contains(text), "missing {text} in {screen}");
    }
    state.modal = ModalState::ConfirmStop {
        task_id: "live".into(),
    };
    terminal.draw(|frame| render(frame, &mut state, manager.tasks()))?;
    let buffer = terminal.backend().buffer();
    let mut screen = String::new();
    let mut skip = false;
    for cell in buffer.content() {
        if skip {
            skip = false;
            continue;
        }
        let symbol = cell.symbol();
        screen.push_str(symbol);
        if symbol.chars().any(|ch| ch as u32 >= 0x2E80) {
            // Double-width CJK characters occupy a trailing blank cell in TestBackend.
            skip = true;
        }
    }
    for text in ["Confirm Stop", "Stop task live?", "x / y / Enter  Stop"] {
        assert!(screen.contains(text), "missing {text} in {screen}");
    }
    Ok(())
}

#[test]
fn dashboard_renders_err_badge_and_error_banner() -> Result<()> {
    let repo = TempRepo::new()?;
    let mut manager = dashboard_tasks(&repo)?;
    let task = manager.get_mut("idle").unwrap();
    task.status = TaskStatus::Exited(0);
    task.last_error = Some("worker panicked: boom".into());
    let mut state = AppState::new(SandboxTier::Disabled);
    state.selected = 1;
    let mut terminal = Terminal::new(TestBackend::new(100, 30))?;
    terminal.draw(|frame| render(frame, &mut state, manager.tasks()))?;
    let buffer = terminal.backend().buffer();
    let mut screen = String::new();
    let mut skip = false;
    for cell in buffer.content() {
        if skip {
            skip = false;
            continue;
        }
        let symbol = cell.symbol();
        screen.push_str(symbol);
        if symbol.chars().any(|ch| ch as u32 >= 0x2E80) {
            // Double-width CJK characters occupy a trailing blank cell in TestBackend.
            skip = true;
        }
    }
    assert!(screen.contains("ERR idle -"), "{screen}");
    assert!(screen.contains("Error: worker panicked: boom"), "{screen}");
    Ok(())
}

#[test]
fn dashboard_renders_active_and_finished_durations() -> Result<()> {
    let repo = TempRepo::new()?;
    let mut manager = dashboard_tasks(&repo)?;
    let now = crate::git::worktree::now_unix_ms();
    let live = manager.get_mut("live").unwrap();
    live.started_at_ms = Some(now.saturating_sub(65_000));
    live.finished_at_ms = None;
    let idle = manager.get_mut("idle").unwrap();
    idle.status = TaskStatus::Exited(0);
    idle.started_at_ms = Some(1_000);
    idle.finished_at_ms = Some(9_000);
    let mut state = AppState::new(SandboxTier::Disabled);
    let mut terminal = Terminal::new(TestBackend::new(100, 30))?;
    terminal.draw(|frame| render(frame, &mut state, manager.tasks()))?;
    let buffer = terminal.backend().buffer();
    let mut screen = String::new();
    let mut skip = false;
    for cell in buffer.content() {
        if skip {
            skip = false;
            continue;
        }
        let symbol = cell.symbol();
        screen.push_str(symbol);
        if symbol.chars().any(|ch| ch as u32 >= 0x2E80) {
            // Double-width CJK characters occupy a trailing blank cell in TestBackend.
            skip = true;
        }
    }
    assert!(screen.contains("RUN live 1m"), "{screen}");
    assert!(screen.contains("OK idle 8s"), "{screen}");
    Ok(())
}
