//! TUI layout and rendering.

use super::app::{AppState, InputMode, ModalState};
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
            format!("{}s", task.elapsed().as_secs()).into(),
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
    if let Some(outcome) = &task.verify {
        block = block.title_bottom(match outcome {
            VerifyOutcome::Failed { exit_code, .. } => {
                format!(" Verify FAILED (exit {exit_code}) · press v for log ").red()
            }
            VerifyOutcome::Passed { summary } => format!(" Verify PASSED: {summary} ").green(),
            VerifyOutcome::Running | VerifyOutcome::Pending => " Verifying... ".yellow(),
        });
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if let Some(parser) = task.parser() {
        let parser = parser.lock().unwrap_or_else(|err| err.into_inner());
        frame.render_widget(PseudoTerminal::new(parser.screen()), inner);
    } else {
        let summary = format!(
            "Worktree: {}\nBranch: {}\n\nNo active PTY for this worktree.",
            task.worktree_path.display(),
            task.branch
        );
        frame.render_widget(Paragraph::new(summary).wrap(Wrap { trim: false }), inner);
    }
}

fn verify_log(frame: &mut Frame, state: &AppState, tasks: &[ManagedTask]) {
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
    frame.render_widget(
        Paragraph::new(body)
            .wrap(Wrap { trim: false })
            .scroll((state.verify_scroll, 0))
            .block(
                Block::bordered()
                    .title(title)
                    .title_bottom(" Esc / v to close ")
                    .title_bottom(" ↑/↓ scroll "),
            ),
        popup,
    );
}

pub fn render(frame: &mut Frame, state: &AppState, tasks: &[ManagedTask]) {
    let [top, left, right, bottom] = panes(frame.area());
    frame.render_widget(header(state, tasks.len()), top);
    let list = List::new(tasks.iter().map(task_item))
        .block(Block::bordered().title(" Tasks "))
        .highlight_style(Style::new().bg(Color::DarkGray).bold())
        .highlight_symbol("› ");
    let mut selection = ListState::default().with_selected(Some(state.selected));
    frame.render_stateful_widget(list, left, &mut selection);
    terminal(frame, right, state, tasks);

    let hint = match state.mode {
        InputMode::Normal => " j/k select  i attach  v verify  o open  m accept  q quit",
        InputMode::Attach => " Esc or Ctrl+] detach  ·  keys go to the task",
    };
    let mut footer = Line::default();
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
    footer.push_span(hint);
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
            " Stops all tasks and removes all cage worktrees "
        } else {
            " Stops all tasks and removes only the accepted worktree "
        };
        let popup = frame
            .area()
            .centered(Constraint::Length(64), Constraint::Length(9));
        frame.render_widget(Clear, popup);
        frame.render_widget(
            Paragraph::new(format!(
                "Accept task {task_id} into main branch?\n\n[p] Prune other tasks: {prune}\n\nm / Enter  Merge     s  Squash merge     n / Esc  Cancel"
            ))
            .centered()
            .wrap(Wrap { trim: true })
            .block(Block::bordered().title(" Accept ").title_bottom(warning).border_style(Color::Yellow)),
            popup,
        );
    } else if state.modal == ModalState::ConfirmQuit {
        let popup = frame
            .area()
            .centered(Constraint::Length(42), Constraint::Length(5));
        frame.render_widget(Clear, popup);
        frame.render_widget(
            Paragraph::new("Stop running tasks and quit?\n\ny / Enter / q  Yes     n / Esc  No")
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
        terminal.draw(|frame| render(frame, &state, manager.tasks()))?;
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
            "idle",
            "hello PTY",
            "Δ3",
            "[PASS]",
            "Verify PASSED: done",
            "Conflict: shared",
            "!",
        ] {
            assert!(screen.contains(text), "missing {text} in {screen}");
        }
        state.selected = 1;
        state.modal = ModalState::ConfirmQuit;
        terminal.draw(|frame| render(frame, &state, manager.tasks()))?;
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
            terminal.draw(|frame| render(frame, &state, manager.tasks()))?;
            let screen: String = terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect();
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
        let mut screen = |state: &AppState| -> Result<String> {
            terminal.draw(|frame| render(frame, state, manager.tasks()))?;
            Ok(terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect())
        };
        let dashboard = screen(&state)?;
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
            let log = screen(&state)?;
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
