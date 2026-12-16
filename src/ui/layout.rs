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
        format!("  Sandbox: {} (host)  Tasks: {count}  ", state.sandbox_tier).into(),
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
    let block = Block::bordered().title(title).border_style(border);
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
        InputMode::Normal => " j/k select  i attach  o open  m accept  q quit",
        InputMode::Attach => " Esc or Ctrl+] detach  ·  keys go to the task",
    };
    let mut footer = Line::default();
    if let Some(message) = &state.status_message {
        footer.push_span(message.as_str().yellow());
        footer.push_span("  ");
    }
    footer.push_span(hint);
    frame.render_widget(footer, bottom);

    if state.modal == ModalState::ConfirmQuit {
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
}
