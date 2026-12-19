//! TUI layout and rendering.

use super::app::{AppState, ModalState, RightPaneMode};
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
    Line::from(vec![
        " git-cage ".black().on_cyan().bold(),
        format!("  Sandbox: {}  Tasks: {count}  ", state.sandbox_tier).into(),
        if state.conflict_count > 0 {
            conflicts.red().bold()
        } else {
            conflicts.green()
        },
    ])
}

fn task_item(task: &ManagedTask) -> ListItem<'_> {
    let status = if task.is_running() && task.is_verifying() {
        "VER".yellow()
    } else if task.last_error.is_some()
        && matches!(task.status, TaskStatus::Idle | TaskStatus::Exited(_))
    {
        "ERR".red()
    } else {
        match task.status {
            TaskStatus::Idle => "IDLE".gray(),
            TaskStatus::Running => "RUN".cyan(),
            TaskStatus::Exited(0) => "OK".green(),
            TaskStatus::Exited(code) => format!("ERR({code})").red(),
            TaskStatus::Killed => "KILL".yellow(),
        }
    };
    let verify = match &task.verify {
        Some(VerifyOutcome::Stale) => "[STALE] ".yellow(),
        Some(VerifyOutcome::Passed { .. }) => "[PASS] ".green(),
        Some(VerifyOutcome::Failed { .. }) => "[FAIL] ".red(),
        Some(VerifyOutcome::Running | VerifyOutcome::Pending) => "[VER] ".yellow(),
        None => Span::default(),
    };
    let duration = match task.duration_ms() {
        Some(ms) => {
            let label = crate::git::worktree::format_duration_ms(ms);
            if task.is_active() {
                label.cyan()
            } else {
                label.into()
            }
        }
        None => "-".gray(),
    };
    ListItem::new(vec![
        Line::from(vec![
            status.bold(),
            format!(" {} ", task.id).bold(),
            duration,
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
        task.id,
        task.agent.as_deref().unwrap_or("worktree"),
        task.branch,
        task.port
    );
    let mut block = Block::bordered().title(title).border_style(Color::DarkGray);
    let inner = block.inner(area);
    let offset = if let Some(parser) = task.parser() {
        if let Ok(parser) = parser.try_lock() {
            frame.render_widget(PseudoTerminal::new(parser.screen()), inner);
            parser.screen().scrollback()
        } else {
            0
        }
    } else {
        let summary = format!(
            "Worktree: {}\nBranch: {}\n\nNo terminal output available.",
            task.worktree_path.display(),
            task.branch
        );
        frame.render_widget(Paragraph::new(summary).wrap(Wrap { trim: false }), inner);
        0
    };
    if offset > 0 {
        block = block.title_bottom(format!(" Scrollback +{offset} · G bottom ").cyan());
    }
    if let Some(err) = &task.last_error {
        let max_len = usize::from(area.width).saturating_sub(12).max(16);
        let end = err
            .char_indices()
            .nth(max_len)
            .map_or(err.len(), |(i, _)| i);
        let shown = if end < err.len() {
            format!(" Error: {}... ", &err[..end])
        } else {
            format!(" Error: {err} ")
        };
        block = block.title_bottom(shown.red());
    }
    if let Some(outcome) = &task.verify {
        block = block.title_bottom(match outcome {
            VerifyOutcome::Failed { exit_code, .. } => {
                format!(" Verify FAILED (exit {exit_code}) · press v for log ").red()
            }
            VerifyOutcome::Stale => format!(" STALE - run cage verify {} ", task.id).yellow(),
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
    } else if text.starts_with("[Skipped sensitive file") {
        text.yellow().bold().into()
    } else if text.starts_with("Binary files ") {
        text.magenta().bold().into()
    } else if text.starts_with("[Diff truncated")
        || text.starts_with("[File preview truncated")
        || text.starts_with("[File truncated")
        || text.starts_with("[Preview truncated")
    {
        text.yellow().bold().into()
    } else if text.starts_with("symlink target changed") {
        text.magenta().bold().into()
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
    let title = if state.diff_include_untracked {
        format!(" Diff+New · {} ", task.id)
    } else {
        format!(" Diff · {} ", task.id)
    };
    let block = Block::bordered().title(title).border_style(Color::Cyan);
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

fn compare(frame: &mut Frame, area: Rect, state: &mut AppState, _tasks: &[ManagedTask]) {
    let title = match state.compare_view.as_ref() {
        Some((task_a, task_b, ..)) => format!(" Compare · {task_a} vs {task_b} "),
        None => " Compare ".into(),
    };
    let block = Block::bordered().title(title).border_style(Color::Cyan);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if state.compare_loading {
        frame.render_widget(Paragraph::new("Loading comparison..."), inner);
        return;
    }
    let Some((task_a, task_b, side_a, side_b, report)) = state.compare_view.as_ref() else {
        frame.render_widget(Paragraph::new("Compare unavailable"), inner);
        return;
    };
    let mut lines = vec![
        Line::from(vec![
            format!("{task_a}: ").cyan().bold(),
            format!("files changed: {}  ", side_a.files_changed).bold(),
            format!("+{} ", side_a.insertions).green(),
            format!("-{}  ", side_a.deletions).red(),
            format!("untracked: {}", side_a.untracked_files).yellow(),
        ]),
        Line::from(vec![
            format!("{task_b}: ").magenta().bold(),
            format!("files changed: {}  ", side_b.files_changed).bold(),
            format!("+{} ", side_b.insertions).green(),
            format!("-{}  ", side_b.deletions).red(),
            format!("untracked: {}", side_b.untracked_files).yellow(),
        ]),
        Line::from(vec![
            "Same base: ".into(),
            if report.same_base {
                "yes".green()
            } else {
                "no".yellow()
            },
            "  Identical: ".into(),
            if report.identical {
                "yes".green()
            } else {
                "no".yellow()
            },
        ]),
        Line::default(),
    ];
    if report.only_a.is_empty() {
        lines.push(Line::from(vec![
            format!("Only in {task_a}: ").cyan().bold(),
            "(none)".gray(),
        ]));
    } else {
        for (index, path) in report.only_a.iter().enumerate() {
            let mut spans = Vec::new();
            if index == 0 {
                spans.push(format!("Only in {task_a}: ").cyan().bold());
            } else {
                spans.push(Span::raw("  "));
            }
            spans.push(path.as_str().yellow());
            lines.push(Line::from(spans));
        }
    }
    if report.only_b.is_empty() {
        lines.push(Line::from(vec![
            format!("Only in {task_b}: ").magenta().bold(),
            "(none)".gray(),
        ]));
    } else {
        for (index, path) in report.only_b.iter().enumerate() {
            let mut spans = Vec::new();
            if index == 0 {
                spans.push(format!("Only in {task_b}: ").magenta().bold());
            } else {
                spans.push(Span::raw("  "));
            }
            spans.push(path.as_str().yellow());
            lines.push(Line::from(spans));
        }
    }
    if report.both_modified.is_empty() {
        lines.push(Line::from(vec![
            "Modified in both: ".cyan().bold(),
            "(none)".gray(),
        ]));
    } else {
        for (index, shared) in report.both_modified.iter().enumerate() {
            let mut spans = Vec::new();
            if index == 0 {
                spans.push("Modified in both: ".cyan().bold());
            } else {
                spans.push(Span::raw("                  "));
            }
            spans.push(shared.path.as_str().into());
            spans.push(Span::raw(" "));
            if shared.same_content {
                spans.push("[same]".green());
            } else {
                spans.push("[diff]".red());
            }
            if let Some(note) = &shared.note {
                spans.push(format!("  {note}").yellow());
            }
            lines.push(Line::from(spans));
        }
    }
    if report.diff_text.is_empty() {
        lines.push(Line::from("No textual diff.".gray()));
    } else {
        lines.extend(report.diff_text.lines().map(diff_line));
    }
    clamp_scroll(
        &mut state.compare_scroll,
        lines.len(),
        usize::from(inner.height),
    );
    frame.render_widget(
        Paragraph::new(lines).scroll((state.compare_scroll, 0)),
        inner,
    );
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
        VerifyOutcome::Stale => (
            " Stale ".yellow(),
            "No matching worktree snapshot. Run cage verify <id> before accepting.",
        ),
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
        RightPaneMode::Compare => compare(frame, right, state, tasks),
    }

    let mut footer = Line::default();
    if state.right_pane == RightPaneMode::Diff {
        footer
            .push_span(" j/k/PgUp/PgDn scroll · n/N next/prev file · D toggle new · d/Esc back  ");
    }
    if state.right_pane == RightPaneMode::Compare {
        footer.push_span(" j/k/PgUp/PgDn scroll · n/N next/prev file · C/Esc back  ");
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
    if state.right_pane == RightPaneMode::Terminal {
        footer.push_span(
            " j/k  r resume  x stop  v verify  d diff  c clean  PgUp/PgDn scroll  o open  m accept  V re-verify  D +new  C compare  q quit",
        );
    }
    frame.render_widget(footer, bottom);
    render_modal(frame, state, tasks);
}

fn render_modal(frame: &mut Frame, state: &mut AppState, tasks: &[ManagedTask]) {
    if state.modal == ModalState::VerifyLog {
        verify_log(frame, state, tasks);
    } else if let ModalState::SelectCompareTarget {
        task_a,
        targets,
        selected,
    } = &state.modal
    {
        let height = u16::try_from(targets.len())
            .unwrap_or(u16::MAX)
            .saturating_add(5)
            .min(frame.area().height.max(1));
        let popup = frame
            .area()
            .centered(Constraint::Length(50), Constraint::Length(height));
        frame.render_widget(Clear, popup);
        let block = Block::bordered()
            .title(format!(" Compare with {task_a} "))
            .title_bottom(" j/k select · Enter compare · Esc cancel ")
            .border_style(Color::Cyan);
        let mut lines = vec![
            Line::from(vec![
                Span::raw("Compare "),
                Span::styled(task_a.clone(), Style::new().fg(Color::Cyan).bold()),
                Span::raw(" with:"),
            ]),
            Line::default(),
        ];
        for (index, target) in targets.iter().enumerate() {
            let marker = if index == *selected { "› " } else { "  " };
            let text = format!("{marker}{target}");
            if index == *selected {
                lines.push(Line::from(Span::styled(
                    text,
                    Style::new().bg(Color::DarkGray).bold(),
                )));
            } else {
                lines.push(Line::from(text));
            }
        }
        frame.render_widget(Paragraph::new(lines).block(block), popup);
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
                "Accept task {task_id} into current branch?\n\n[p] Prune other tasks: {prune}\n\nm / Enter  Merge     s  Squash merge     n / Esc  Cancel"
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
    } else if let ModalState::ConfirmStop { task_id } = &state.modal {
        task_confirmation(
            frame,
            " Confirm Stop ",
            " Terminates the detached background worker and its process tree ",
            format!("Stop task {task_id}?\n\nx / y / Enter  Stop     n / Esc  Cancel"),
        );
    } else if let ModalState::FollowUpPrompt {
        task_id,
        input,
        cursor,
    } = &state.modal
    {
        let popup = frame
            .area()
            .centered(Constraint::Percentage(80), Constraint::Length(8));
        let block = Block::bordered()
            .title(" Follow-up Prompt ")
            .title_bottom(" Enter submit    Esc cancel    paste supported ")
            .border_style(Color::Cyan);
        frame.render_widget(Clear, popup);
        let cursor = (*cursor).min(input.len());
        let mut input_line = vec![" > ".cyan(), input[..cursor].into()];
        if cursor < input.len() {
            let next = input[cursor..]
                .chars()
                .next()
                .map_or(cursor, |ch| cursor + ch.len_utf8());
            input_line.push(Span::styled(&input[cursor..next], Style::new().reversed()));
            input_line.push(input[next..].into());
        } else {
            input_line.push(Span::styled(" ", Style::new().reversed()));
        }
        let body = vec![
            Line::from(format!("Resume task {task_id} with a follow-up prompt:")),
            Line::default(),
            Line::from(input_line),
        ];
        frame.render_widget(
            Paragraph::new(body).wrap(Wrap { trim: false }).block(block),
            popup,
        );
    }
}

#[cfg(test)]
mod tests;
