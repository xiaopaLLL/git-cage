//! TUI layout and rendering.

use super::app::{AppState, InputMode, ModalState, RightPaneMode};
use crate::{
    event::VerifyOutcome,
    runner::{ManagedTask, TaskStatus},
};
use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::{Color, Style, Stylize},
    text::{Line, Span},
    widgets::{Block, Clear, List, ListItem, ListState, Paragraph, Wrap},
    Frame,
};
use tui_term::widget::PseudoTerminal;

fn panes(area: Rect) -> [Rect; 4] {
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(area);
    let sidebar = if body.width < 80 {
        Constraint::Length(24)
    } else {
        Constraint::Percentage(30)
    };
    let [left, right] = Layout::horizontal([sidebar, Constraint::Fill(1)]).areas(body);
    [header, left, right, footer]
}

pub fn terminal_pane_inner_size(area: Rect) -> (u16, u16) {
    let [_, _, right, _] = panes(area);
    let inner = Block::bordered().inner(right);
    (inner.height.max(1), inner.width.max(1))
}

fn header(state: &AppState, count: usize) -> Line<'static> {
    let conflicts = format!("Conflicts: {}", state.conflict_count);
    let mode = match state.mode {
        InputMode::Normal => " NORMAL ".black().on_gray(),
        InputMode::Attach => " ATTACH ".black().on_cyan(),
    };
    Line::from(vec![
        " git-cage ".black().on_cyan().bold(),
        format!("  Sandbox: {}  Tasks: {count}  ", state.sandbox_tier).into(),
        if state.conflict_count > 0 {
            conflicts.red().bold()
        } else {
            conflicts.green()
        },
        "  ".into(),
        mode.bold(),
    ])
}

fn task_item(task: &ManagedTask) -> ListItem<'_> {
    let status = match task.status {
        TaskStatus::Idle => "IDLE".gray(),
        TaskStatus::Running => "RUN".cyan(),
        TaskStatus::Exited(0) => "OK".green(),
        TaskStatus::Exited(code) => format!("ERR({code})").red(),
        TaskStatus::Killed => "KILL".yellow(),
    };
    let verify = match &task.verify {
        Some(VerifyOutcome::Passed { .. }) => "[PASS] ".green(),
        Some(VerifyOutcome::Failed { .. }) => "[FAIL] ".red(),
        Some(VerifyOutcome::Running | VerifyOutcome::Pending) => "[VER] ".yellow(),
        None => Span::default(),
    };
    ListItem::new(vec![
        Line::from(vec![
            status.bold(),
            format!(" {} ", task.id).bold(),
            if task.status == TaskStatus::Idle || !task.has_run_timing() {
                "-".gray()
            } else {
                format!("{}s", task.elapsed().as_secs()).into()
            },
        ]),
        Line::from(vec![
            if task.has_conflict {
                "! ".red().bold()
            } else {
                Span::default()
            },
            format!("Δ{} ", task.changed_files).into(),
            verify,
            task.branch.as_str().gray(),
        ]),
    ])
}

fn terminal(frame: &mut Frame, area: Rect, state: &AppState, tasks: &[ManagedTask]) {
    let Some(task) = state.selected_task(tasks) else {
        frame.render_widget(
            Paragraph::new("No tasks. Use cage spawn or cage run to create one.")
                .block(Block::bordered().title(" Terminal "))
                .wrap(Wrap { trim: true }),
            area,
        );
        return;
    };
    let title = format!(
        " {} · {} · {} · port {} ",
        task.id, task.agent_label, task.branch, task.port
    );
    let border = if state.mode == InputMode::Attach {
        Color::Cyan
    } else {
        Color::DarkGray
    };
    let mut block = Block::bordered().title(title).border_style(border);
    let inner = block.inner(area);
    let offset = if let Some(parser) = task.parser() {
        let parser = parser.lock().unwrap_or_else(|err| err.into_inner());
        frame.render_widget(PseudoTerminal::new(parser.screen()), inner);
        parser.screen().scrollback()
    } else {
        let summary = format!(
            "Worktree: {}\nBranch: {}\n\nNo active PTY for this worktree.",
            task.worktree_path.display(),
            task.branch
        );
        frame.render_widget(Paragraph::new(summary).wrap(Wrap { trim: false }), inner);
        0
    };
    if offset > 0 {
        block = block.title_bottom(format!(" Scrollback +{offset} · G bottom ").cyan());
    }
    if let Some(outcome) = &task.verify {
        block = block.title_bottom(match outcome {
            VerifyOutcome::Failed { exit_code, .. } => {
                format!(" Verify FAILED (exit {exit_code}) · press v for log ").red()
            }
            VerifyOutcome::Passed { summary } => format!(" Verify PASSED: {summary} ").green(),
            VerifyOutcome::Running | VerifyOutcome::Pending => " Verifying... ".yellow(),
        });
    }
    frame.render_widget(block, area);
}

fn diff_line(text: &str) -> Line<'_> {
    if text.starts_with("diff --git ") || text.starts_with("+++ ") || text.starts_with("--- ") {
        text.yellow().bold().into()
    } else if text.starts_with("@@") {
        text.cyan().into()
    } else if text.starts_with('+') {
        text.green().into()
    } else if text.starts_with('-') {
        text.red().into()
    } else {
        text.into()
    }
}

fn clamp_scroll(scroll: &mut u16, total: usize, available: usize) {
    let max = u16::try_from(total.saturating_sub(available)).unwrap_or(u16::MAX);
    *scroll = (*scroll).min(max);
}

fn diff(frame: &mut Frame, area: Rect, state: &mut AppState, tasks: &[ManagedTask]) {
    let Some(task) = state.selected_task(tasks) else {
        return;
    };
    let block = Block::bordered()
        .title(format!(" Diff · {} ", task.id))
        .border_style(Color::Cyan);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let Some((_, view)) = state.diff_view.as_ref().filter(|(id, _)| *id == task.id) else {
        let message = if state.diff_loading {
            "Loading diff..."
        } else {
            "Diff unavailable"
        };
        frame.render_widget(Paragraph::new(message), inner);
        return;
    };
    let summary = &view.summary;
    let mut lines = vec![Line::from(vec![
        format!("Files changed: {}  ", summary.files_changed).bold(),
        format!("+{} ", summary.insertions).green(),
        format!("-{}  ", summary.deletions).red(),
        format!("Untracked: {}", view.untracked.len()).yellow(),
    ])];
    // Pin a short summary. Let longer file lists scroll with the patch.
    let mut files = view.stat_text.lines().map(Line::from).chain(
        view.untracked
            .iter()
            .map(|path| Line::from(format!("?? {}", path.display()).yellow())),
    );
    lines.extend(files.by_ref().take(usize::from(inner.height / 3)));
    let available = usize::from(inner.height).saturating_sub(lines.len());
    let total = files.clone().count() + view.diff_text.lines().count();
    clamp_scroll(&mut state.diff_scroll, total, available);
    if total == 0 && view.untracked.is_empty() {
        lines.push("No changes".gray().into());
    } else {
        lines.extend(
            files
                .chain(view.diff_text.lines().map(diff_line))
                .skip(usize::from(state.diff_scroll))
                .take(available),
        );
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

// Wrap once so the scroll limit and displayed rows use the same cell widths.
fn log_rows(body: &str, width: u16) -> Vec<Line<'_>> {
    let mut rows = Vec::new();
    let width = usize::from(width.max(1));
    for line in body.lines() {
        let mut start = 0;
        let mut end = 0;
        let mut cells = 0;
        let mut boundary = None;
        for glyph in Span::raw(line).styled_graphemes(Style::default()) {
            let size = Span::raw(glyph.symbol).width();
            if cells > 0 && cells + size > width {
                let (split, used) = boundary.take().unwrap_or((end, cells));
                rows.push(Line::from(&line[start..split]));
                start = split;
                cells -= used;
                if cells + size > width && end > start {
                    rows.push(Line::from(&line[start..end]));
                    start = end;
                    cells = 0;
                }
            }
            cells += size;
            end += glyph.symbol.len();
            if glyph.symbol.trim().is_empty() {
                boundary = Some((end, cells));
            }
        }
        rows.push(Line::from(&line[start..]));
    }
    rows
}

fn verify_log(frame: &mut Frame, state: &mut AppState, tasks: &[ManagedTask]) {
    let Some(outcome) = state
        .selected_task(tasks)
        .and_then(|task| task.verify.as_ref())
    else {
        return;
    };
    let (title, body) = match outcome {
        VerifyOutcome::Passed { summary } => (" Passed ".green(), summary.as_str()),
        VerifyOutcome::Failed { exit_code, output } => (
            format!(" Failed (exit {exit_code}) ").red(),
            output.as_str(),
        ),
        VerifyOutcome::Pending | VerifyOutcome::Running => (" Verifying... ".yellow(), ""),
    };
    let popup = frame
        .area()
        .centered(Constraint::Percentage(75), Constraint::Percentage(60));
    frame.render_widget(Clear, popup);
    let block = Block::bordered()
        .title(title)
        .title_bottom(" Esc / v to close ")
        .title_bottom(" ↑/↓ scroll ");
    let inner = block.inner(popup);
    let rows = log_rows(body, inner.width);
    clamp_scroll(
        &mut state.verify_scroll,
        rows.len(),
        usize::from(inner.height),
    );
    frame.render_widget(
        Paragraph::new(rows)
            .scroll((state.verify_scroll, 0))
            .block(block),
        popup,
    );
}

fn task_confirmation(frame: &mut Frame, title: &str, warning: &str, body: String) {
    let popup = frame
        .area()
        .centered(Constraint::Length(64), Constraint::Length(9));
    let block = Block::bordered()
        .title(title)
        .title_bottom(warning)
        .border_style(Color::Yellow);
    frame.render_widget(Clear, popup);
    frame.render_widget(
        Paragraph::new(body)
            .centered()
            .wrap(Wrap { trim: true })
            .block(block),
        popup,
    );
}

pub fn render(frame: &mut Frame, state: &mut AppState, tasks: &[ManagedTask]) {
    let [top, left, right, bottom] = panes(frame.area());
    frame.render_widget(header(state, tasks.len()), top);
    let list = List::new(tasks.iter().map(task_item))
        .block(Block::bordered().title(" Tasks "))
        .highlight_style(Style::new().bg(Color::DarkGray).bold())
        .highlight_symbol("› ");
    let mut selection = ListState::default().with_selected(Some(state.selected));
    frame.render_stateful_widget(list, left, &mut selection);
    match state.right_pane {
        RightPaneMode::Terminal => terminal(frame, right, state, tasks),
        RightPaneMode::Diff => diff(frame, right, state, tasks),
    }

    let mut footer = Line::default();
    if state.mode == InputMode::Attach {
        footer.push_span(" [ATTACH | Ctrl+] to detach]  ".black().on_cyan().bold());
    } else if state.right_pane == RightPaneMode::Diff {
        footer.push_span(" j/k/PgUp/PgDn scroll · d/Esc back to terminal  ");
    }
    if let Some(message) = &state.status_message {
        footer.push_span(message.as_str().yellow());
        footer.push_span("  ");
    }
    if let Some(task) = state.selected_task(tasks).filter(|task| task.has_conflict) {
        footer.push_span(" Conflict: ".red().bold());
        for (path, ids) in &state.conflicting_files {
            if ids.contains(&task.id) {
                footer.push_span(format!("{} ", path.display()).red());
            }
        }
    }
    if state.mode == InputMode::Normal && state.right_pane == RightPaneMode::Terminal {
        footer.push_span(
            " j/k select  i attach  r resume  v verify  d diff  c clean  PgUp/PgDn scroll  o open m accept q quit",
        );
    }
    frame.render_widget(footer, bottom);

    if state.modal == ModalState::VerifyLog {
        verify_log(frame, state, tasks);
    } else if let ModalState::ConfirmAccept {
        task_id,
        prune_others,
    } = &state.modal
    {
        let prune = if *prune_others { "yes" } else { "no" };
        let warning = if *prune_others {
            " Merges finished task and removes all cage worktrees "
        } else {
            " Merges finished task and removes only this worktree "
        };
        task_confirmation(
            frame,
            " Accept ",
            warning,
            format!(
                "Accept task {task_id} into main branch?\n\n[p] Prune other tasks: {prune}\n\nm / Enter  Merge     s  Squash merge     n / Esc  Cancel"
            ),
        );
    } else if let ModalState::ConfirmClean { task_id, force } = &state.modal {
        let (discard, warning) = if *force {
            (
                "yes",
                " Removes worktree, branch, and discards unmerged/dirty changes ",
            )
        } else {
            ("no", " Removes merged clean worktree and branch ")
        };
        task_confirmation(
            frame,
            " Clean ",
            warning,
            format!(
                "Clean task {task_id}?\n\n[f] Force discard unmerged/dirty: {discard}\n\nc / Enter  Clean     n / Esc  Cancel"
            ),
        );
    } else if state.modal == ModalState::ConfirmQuit {
        let popup = frame
            .area()
            .centered(Constraint::Length(48), Constraint::Length(5));
        frame.render_widget(Clear, popup);
        frame.render_widget(
            Paragraph::new(
                "Stop active tasks/verifications and quit?\n\ny / Enter / q  Yes     n / Esc  No",
            )
            .centered()
            .block(
                Block::bordered()
                    .title(" Quit ")
                    .border_style(Color::Yellow),
            ),
            popup,
        );
    }
}

#[cfg(test)]
mod tests {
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
    fn registered_record_replays_ansi_and_verify_without_attach() -> Result<()> {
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
        let mut manager = TaskManager::new(mpsc::channel().0).with_repo_context(ctx);
        let outcome = VerifyOutcome::Failed {
            exit_code: 3,
            output: "saved failure".into(),
        };
        manager.register_record(WorktreeRecord {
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
            last_verify: Some(outcome.clone()),
        });
        let tasks = manager.tasks();
        let task = &tasks[0];
        assert_eq!(task.status, TaskStatus::Exited(0));
        assert_eq!(task.verify, Some(outcome));
        assert!(task.has_pty() && !task.is_running());
        assert!(task.write_input(b"x").is_err());
        task.resize(26, 68)?;
        let parser = task.parser().unwrap();
        {
            let mut parser = parser.lock().unwrap();
            assert_eq!(parser.screen().size(), (26, 68));
            assert!(parser.screen().contents().contains("replayed"));
            assert_eq!(
                parser.screen().cell(23, 0).unwrap().fgcolor(),
                vt100::Color::Idx(1)
            );
            parser.screen_mut().set_scrollback(5);
            assert_eq!(parser.screen().scrollback(), 5);
            parser.screen_mut().set_scrollback(0);
        }
        let mut state = AppState::new(SandboxTier::Disabled);
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        state.handle_key(key(KeyCode::Char('i')), tasks);
        assert_eq!(state.mode, InputMode::Normal);
        assert!(matches!(
            state.handle_key(key(KeyCode::PageUp), tasks),
            UiEffect::ScrollTerminal { .. }
        ));
        let mut terminal = Terminal::new(TestBackend::new(100, 30))?;
        terminal.draw(|frame| render(frame, &mut state, tasks))?;
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        for text in ["OK saved -", "[FAIL]", "replayed"] {
            assert!(screen.contains(text), "missing {text}");
        }
        state.handle_key(key(KeyCode::Char('v')), tasks);
        assert_eq!(state.modal, ModalState::VerifyLog);
        task.resize(12, 60)?;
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
        manager.apply_verify_finished(
            "live",
            VerifyOutcome::Passed {
                summary: "done".into(),
            },
        );
        assert_eq!(terminal_pane_inner_size(Rect::new(0, 0, 100, 30)), (26, 68));
        assert_eq!(terminal_pane_inner_size(Rect::default()), (1, 1));
        assert_eq!(
            terminal_pane_inner_size(Rect::new(0, 0, 30000, 30)),
            (26, 20998)
        );
        let mut terminal = Terminal::new(TestBackend::new(100, 30))?;
        terminal.draw(|frame| render(frame, &mut state, manager.tasks()))?;
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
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
        state.selected = 1;
        state.modal = ModalState::ConfirmQuit;
        terminal.draw(|frame| render(frame, &mut state, manager.tasks()))?;
        let screen: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(screen.contains("4001") && screen.contains("Quit"));
        Ok(())
    }

    #[test]
    fn diff_and_attach_hints_render_in_the_right_mode() -> Result<()> {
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
            "d/Esc back to terminal",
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
        state.handle_key(key('i'), tasks);
        assert!(screen(&mut state)?.contains("[ATTACH | Ctrl+] to detach]"));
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
            assert!(screen.contains("Accept task idle into main branch?"));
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
        manager.apply_verify_finished(
            "live",
            VerifyOutcome::Failed {
                exit_code: 7,
                output: "first line\nboom-log".into(),
            },
        );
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
}
