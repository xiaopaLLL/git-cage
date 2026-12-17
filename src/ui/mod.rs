pub mod app;
pub mod layout;

use crate::{
    event::{AppEvent, TaskId},
    git::diff::TaskDiffView,
    runner::{ResumedTask, TaskManager},
    sandbox::SandboxTier,
};
use anyhow::{anyhow, bail, Context, Result};
use app::{AppState, InputMode, RightPaneMode, UiEffect};
use crossterm::{
    cursor::Show,
    event::{self, DisableBracketedPaste, EnableBracketedPaste, Event},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{backend::CrosstermBackend, layout::Rect, Terminal};
use std::{
    io, panic,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Once,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DashboardAction {
    LoadDiff(TaskId),
    OpenTask(TaskId),
    CleanTask {
        task_id: TaskId,
        force: bool,
    },
    ResumeTask {
        task_id: TaskId,
        rows: u16,
        cols: u16,
    },
    AcceptTask {
        task_id: TaskId,
        squash: bool,
        prune_others: bool,
    },
}

pub enum ActionOutcome {
    TaskResumed(Box<ResumedTask>),
    TaskCleaned { task_id: TaskId, message: String },
    DiffLoaded { task_id: TaskId, diff: TaskDiffView },
    Message(String),
    Exit(String),
}

#[derive(Debug)]
pub(crate) struct DashboardStartup;

impl std::fmt::Display for DashboardStartup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Starting dashboard")
    }
}

static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);

pub struct TerminalGuard(());

impl TerminalGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode().context("Enabling raw mode")?;
        TERMINAL_ACTIVE.store(true, Ordering::Release);
        let guard = Self(());
        execute!(io::stdout(), EnterAlternateScreen, EnableBracketedPaste)
            .context("Entering alternate screen")?;
        Ok(guard)
    }

    fn restore() {
        if TERMINAL_ACTIVE.swap(false, Ordering::AcqRel) {
            let _ = execute!(io::stdout(), DisableBracketedPaste);
            let _ = execute!(io::stdout(), LeaveAlternateScreen);
            let _ = disable_raw_mode();
            let _ = execute!(io::stdout(), Show);
        }
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        Self::restore();
    }
}

fn install_panic_hook() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let previous = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            TerminalGuard::restore();
            previous(info);
        }));
    });
}

struct DashboardSession<'a> {
    manager: &'a mut TaskManager,
    stop_flag: Arc<AtomicBool>,
    input: Option<JoinHandle<Result<()>>>,
    terminal_guard: Option<TerminalGuard>,
}

impl DashboardSession<'_> {
    fn start(
        &mut self,
        state: &mut AppState,
        event_tx: mpsc::Sender<AppEvent>,
    ) -> Result<Terminal<CrosstermBackend<io::Stdout>>> {
        self.terminal_guard = Some(TerminalGuard::enter()?);
        let terminal = Terminal::new(CrosstermBackend::new(io::stdout()))
            .context("Creating dashboard terminal")?;
        let size = terminal.size().context("Getting terminal dimensions")?;
        resize(
            state,
            self.manager,
            Rect::new(0, 0, size.width, size.height),
        );
        self.start_input(event_tx)?;
        Ok(terminal)
    }

    fn start_input(&mut self, tx: mpsc::Sender<AppEvent>) -> Result<()> {
        let stop = Arc::clone(&self.stop_flag);
        let input = thread::Builder::new()
            .name("dashboard-input".into())
            .spawn(move || {
                let mut last_tick = Instant::now();
                while !stop.load(Ordering::Acquire) {
                    if event::poll(Duration::from_millis(40)).context("Polling terminal input")? {
                        let ev = event::read().context("Reading terminal input")?;
                        if tx.send(AppEvent::Input(ev)).is_err() {
                            break;
                        }
                    }
                    if last_tick.elapsed() >= Duration::from_millis(250) {
                        if tx.send(AppEvent::Tick).is_err() {
                            break;
                        }
                        last_tick = Instant::now();
                    }
                }
                Ok(())
            })
            .context("Starting dashboard input thread")?;
        self.input = Some(input);
        Ok(())
    }

    fn stop_input(&mut self) -> Result<()> {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(input) = self.input.take() {
            input
                .join()
                .map_err(|_| anyhow!("Dashboard input thread panicked"))??;
        }
        Ok(())
    }
}

impl Drop for DashboardSession<'_> {
    fn drop(&mut self) {
        let _ = self.stop_input();
        self.manager.terminate_all();
    }
}

fn resize(state: &mut AppState, manager: &TaskManager, area: Rect) {
    let (rows, cols) = layout::terminal_pane_inner_size(area);
    if state.last_pty_size != (rows, cols) {
        manager.resize_all(rows, cols);
        state.last_pty_size = (rows, cols);
    }
    state.dirty = true;
}

fn scroll_terminal(manager: &TaskManager, task_id: &str, delta: isize) {
    let Some(parser) = manager.get(task_id).and_then(|task| task.parser()) else {
        return;
    };
    let mut parser = parser.lock().unwrap_or_else(|e| e.into_inner());
    let screen = parser.screen_mut();
    let offset = if delta == 0 {
        0
    } else {
        screen.scrollback().saturating_add_signed(delta)
    };
    screen.set_scrollback(offset);
}

fn handle_event(state: &mut AppState, manager: &mut TaskManager, event: AppEvent) -> UiEffect {
    match event {
        AppEvent::TerminalDirty(_) | AppEvent::Tick => state.dirty = true,
        AppEvent::ProcessExited { task_id, exit_code } => {
            manager.apply_process_exited(&task_id, exit_code);
            if state
                .selected_task(manager.tasks())
                .is_some_and(|task| task.id == task_id)
            {
                state.mode = InputMode::Normal;
            }
            state.dirty = true;
        }
        AppEvent::VerifyFinished { task_id, outcome } => {
            manager.apply_verify_finished(&task_id, outcome);
            state.dirty = true;
        }
        AppEvent::ConflictSnapshot(snapshot) => {
            // A final scan can be queued before stop() but arrive after the clean reply.
            if snapshot
                .changed_counts
                .keys()
                .any(|id| manager.get(id).is_none())
            {
                return UiEffect::None;
            }
            manager.apply_conflict_snapshot(&snapshot);
            state.apply_conflict_snapshot(&snapshot);
        }
        AppEvent::Input(Event::Resize(width, height)) => {
            resize(state, manager, Rect::new(0, 0, width, height));
        }
        AppEvent::Input(Event::Key(key)) => return state.handle_key(key, manager.tasks()),
        AppEvent::Input(Event::Paste(text)) => return state.handle_paste(&text, manager.tasks()),
        AppEvent::Input(_) => {}
    }
    UiEffect::None
}

pub fn run_dashboard(
    manager: &mut TaskManager,
    event_rx: mpsc::Receiver<AppEvent>,
    event_tx: mpsc::Sender<AppEvent>,
    sandbox_tier: SandboxTier,
) -> Result<()> {
    run_dashboard_with_actions(manager, event_rx, event_tx, sandbox_tier, &mut |_| {
        bail!("No dashboard action handler configured")
    })?;
    Ok(())
}

struct ActionRequest {
    id: u64,
    action: DashboardAction,
}

struct ActionReply {
    id: u64,
    outcome: Result<ActionOutcome>,
}

struct Actions {
    requests: mpsc::Sender<ActionRequest>,
    replies: mpsc::Receiver<ActionReply>,
    next_id: u64,
    latest_diff_id: Option<u64>,
    pending_blocking_id: Option<u64>,
    pending_resume: Option<(TaskId, Option<i32>)>,
}

impl Actions {
    fn new(requests: mpsc::Sender<ActionRequest>, replies: mpsc::Receiver<ActionReply>) -> Self {
        Self {
            requests,
            replies,
            next_id: 0,
            latest_diff_id: None,
            pending_blocking_id: None,
            pending_resume: None,
        }
    }

    fn executing(&self) -> bool {
        self.pending_blocking_id.is_some()
    }

    fn start(
        &mut self,
        action: DashboardAction,
        manager: &TaskManager,
        state: &mut AppState,
    ) -> Result<()> {
        state.dirty = true;
        let message = match &action {
            DashboardAction::LoadDiff(_) => None,
            DashboardAction::OpenTask(_) => Some("Opening editor..."),
            DashboardAction::ResumeTask { task_id, .. } => {
                if manager
                    .get(task_id)
                    .is_some_and(|task| task.is_running() || task.is_verifying())
                {
                    state.status_message =
                        Some(format!("Task '{task_id}' is still running or verifying."));
                    return Ok(());
                }
                self.pending_resume = Some((task_id.clone(), None));
                Some("Resuming task...")
            }
            DashboardAction::CleanTask { task_id, .. } => {
                if manager
                    .get(task_id)
                    .is_some_and(|task| task.is_running() || task.is_verifying())
                {
                    state.status_message = Some(format!(
                        "Task '{task_id}' is still running or verifying. Wait for it to finish before cleaning."
                    ));
                    return Ok(());
                }
                Some("Cleaning task...")
            }
            DashboardAction::AcceptTask {
                task_id,
                prune_others,
                ..
            } => {
                if let Some(task) = manager.tasks().iter().find(|task| {
                    (*prune_others || task.id == *task_id)
                        && (task.is_running() || task.is_verifying())
                }) {
                    state.status_message = Some(format!(
                        "Task '{}' is still running or verifying. Wait for it to finish before accepting.", task.id
                    ));
                    return Ok(());
                }
                Some("Accepting task...")
            }
        };
        let id = self.next_id;
        self.next_id = id
            .checked_add(1)
            .context("Dashboard request IDs exhausted")?;
        self.requests
            .send(ActionRequest { id, action })
            .map_err(|_| anyhow!("Dashboard action handler stopped"))?;
        if let Some(message) = message {
            self.pending_blocking_id = Some(id);
            state.status_message = Some(message.into());
        } else {
            self.latest_diff_id = Some(id);
        }
        Ok(())
    }

    // The PTY waiter and action replies use independent channels. A short-lived
    // process may exit before the dashboard receives its worker.
    fn defer_resume_exit(&mut self, event: &AppEvent) -> bool {
        if let (Some((id, code)), AppEvent::ProcessExited { task_id, exit_code }) =
            (&mut self.pending_resume, event)
        {
            if id == task_id {
                *code = Some(*exit_code);
                return true;
            }
        }
        false
    }

    fn poll(&mut self, state: &mut AppState, manager: &mut TaskManager) -> Result<Option<String>> {
        match self.replies.try_recv() {
            Ok(ActionReply { id, outcome }) => {
                let mut early_exit = None;
                if self.pending_blocking_id == Some(id) {
                    self.pending_blocking_id = None;
                    early_exit = self.pending_resume.take().and_then(|(_, code)| code);
                } else if self.latest_diff_id == Some(id) {
                    self.latest_diff_id = None;
                    if !state.diff_loading {
                        return Ok(None);
                    }
                    state.diff_loading = false;
                } else {
                    return Ok(None);
                }
                state.status_message = match outcome {
                    Ok(ActionOutcome::DiffLoaded { task_id, diff }) => {
                        state.diff_view = Some((task_id, diff));
                        None
                    }
                    Ok(ActionOutcome::TaskCleaned { task_id, message }) => {
                        task_cleaned(state, manager, &task_id);
                        Some(message)
                    }
                    Ok(ActionOutcome::TaskResumed(resumed)) => {
                        let id = resumed.task_id.clone();
                        manager.attach_resumed_task(*resumed)?;
                        state.right_pane = RightPaneMode::Terminal;
                        state.diff_loading = false;
                        state.diff_view = None;
                        if let Some(code) = early_exit {
                            manager.apply_process_exited(&id, code);
                            Some(format!("Task {id} exited with code {code}"))
                        } else {
                            Some(format!("Resumed {id}; press i/Enter to attach"))
                        }
                    }
                    Ok(ActionOutcome::Message(message)) => Some(message),
                    Ok(ActionOutcome::Exit(message)) => return Ok(Some(message)),
                    Err(error) => Some(format!("{error:#}")),
                };
                state.dirty = true;
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => bail!("Dashboard action handler stopped"),
        }
        Ok(None)
    }
}

fn task_cleaned(state: &mut AppState, manager: &mut TaskManager, task_id: &str) {
    manager.remove_task(task_id);
    state.clamp_selection(manager.tasks().len());
    if manager.tasks().is_empty()
        || state
            .diff_view
            .as_ref()
            .is_some_and(|(id, _)| id == task_id)
    {
        state.diff_view = None;
        state.diff_loading = false;
        state.right_pane = RightPaneMode::Terminal;
    }
    state.conflicting_files.retain_mut(|(_, owners)| {
        owners.retain(|id| id != task_id);
        owners.len() >= 2
    });
    state.conflict_count = state.conflicting_files.len();
    for task in manager.tasks_mut() {
        task.has_conflict = state
            .conflicting_files
            .iter()
            .any(|(_, owners)| owners.contains(&task.id));
    }
}

pub fn run_dashboard_with_actions(
    manager: &mut TaskManager,
    event_rx: mpsc::Receiver<AppEvent>,
    event_tx: mpsc::Sender<AppEvent>,
    sandbox_tier: SandboxTier,
    on_action: &mut dyn FnMut(DashboardAction) -> Result<ActionOutcome>,
) -> Result<Option<String>> {
    manager.watch_signals().context(DashboardStartup)?;
    // The callback need not be Send. Keep blocking operations on its caller's
    // thread while a scoped thread owns the terminal and polls for replies.
    thread::scope(|scope| {
        let (requests, incoming) = mpsc::channel();
        let (outgoing, replies) = mpsc::channel();
        let ui = thread::Builder::new()
            .name("dashboard".into())
            .spawn_scoped(scope, move || {
                dashboard_loop(
                    manager,
                    event_rx,
                    event_tx,
                    sandbox_tier,
                    Actions::new(requests, replies),
                )
            })
            .context(DashboardStartup)?;
        for ActionRequest { id, action } in incoming {
            let outcome = on_action(action);
            if outgoing.send(ActionReply { id, outcome }).is_err() {
                break;
            }
        }
        ui.join()
            .map_err(|_| anyhow!("Dashboard thread panicked"))?
    })
}

fn dashboard_loop(
    manager: &mut TaskManager,
    event_rx: mpsc::Receiver<AppEvent>,
    event_tx: mpsc::Sender<AppEvent>,
    sandbox_tier: SandboxTier,
    mut actions: Actions,
) -> Result<Option<String>> {
    install_panic_hook();
    let mut session = DashboardSession {
        manager,
        stop_flag: Arc::new(AtomicBool::new(false)),
        input: None,
        terminal_guard: None,
    };
    let mut state = AppState::new(sandbox_tier);
    let mut terminal = session
        .start(&mut state, event_tx)
        .context(DashboardStartup)?;

    let interval = Duration::from_millis(33);
    loop {
        if session.manager.interrupted() {
            return Ok(None);
        }
        if session.input.as_ref().is_some_and(JoinHandle::is_finished) {
            session.stop_input()?;
            bail!("Dashboard input thread stopped");
        }
        if !TERMINAL_ACTIVE.load(Ordering::Acquire) {
            bail!("Terminal restored after a background panic");
        }
        if let Some(message) = actions.poll(&mut state, session.manager)? {
            return Ok(Some(message));
        }
        if state.dirty {
            terminal
                .draw(|frame| {
                    // Ratatui can observe a new size before an input resize event arrives.
                    resize(&mut state, session.manager, frame.area());
                    layout::render(frame, &mut state, session.manager.tasks());
                })
                .context("Drawing dashboard")?;
            state.dirty = false;
        }
        let next_frame = Instant::now() + interval;
        // Drain queued events until the next frame, even under sustained PTY output.
        while Instant::now() < next_frame {
            match event_rx.recv_timeout(next_frame.saturating_duration_since(Instant::now())) {
                Ok(event) => {
                    if actions.defer_resume_exit(&event) {
                        continue;
                    }
                    if actions.executing() && matches!(&event, AppEvent::Input(Event::Key(_))) {
                        continue;
                    }
                    let action = match handle_event(&mut state, session.manager, event) {
                        UiEffect::None => continue,
                        UiEffect::Quit => return Ok(None),
                        UiEffect::SendInput { task_id, bytes } => {
                            if let Some(task) = session.manager.get(&task_id) {
                                if let Err(error) = task.write_input(bytes) {
                                    state.status_message = Some(format!("{error:#}"));
                                }
                            }
                            continue;
                        }
                        UiEffect::ScrollTerminal { task_id, delta } => {
                            scroll_terminal(session.manager, &task_id, delta);
                            continue;
                        }
                        UiEffect::LoadDiff(id) => DashboardAction::LoadDiff(id),
                        UiEffect::OpenTask(id) => DashboardAction::OpenTask(id),
                        UiEffect::CleanTask { task_id, force } => {
                            DashboardAction::CleanTask { task_id, force }
                        }
                        UiEffect::ResumeTask(task_id) => {
                            let (rows, cols) = match state.last_pty_size {
                                (0, _) | (_, 0) => (24, 80),
                                size => size,
                            };
                            DashboardAction::ResumeTask {
                                task_id,
                                rows,
                                cols,
                            }
                        }
                        UiEffect::AcceptTask {
                            task_id,
                            squash,
                            prune_others,
                        } => DashboardAction::AcceptTask {
                            task_id,
                            squash,
                            prune_others,
                        },
                    };
                    actions.start(action, session.manager, &mut state)?;
                    break;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    bail!("Dashboard event channel closed")
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        event::VerifyOutcome, git::tests::TempRepo, runner::test_support::dashboard_tasks,
    };

    #[test]
    fn clean_rejects_running_and_verifying_tasks_even_with_force() -> Result<()> {
        let repo = TempRepo::new()?;
        let mut manager = dashboard_tasks(&repo)?;
        manager.get_mut("idle").unwrap().verify = Some(VerifyOutcome::Running);
        let mut state = AppState::new(SandboxTier::Disabled);
        let (requests, incoming) = mpsc::channel();
        let (_outgoing, replies) = mpsc::channel();
        let mut actions = Actions::new(requests, replies);
        for id in ["live", "idle"] {
            actions.start(
                DashboardAction::CleanTask {
                    task_id: id.into(),
                    force: true,
                },
                &manager,
                &mut state,
            )?;
            assert!(!actions.executing());
            assert!(incoming.try_recv().is_err());
            let expected = format!(
                "Task '{id}' is still running or verifying. Wait for it to finish before cleaning."
            );
            assert_eq!(state.status_message.take(), Some(expected));
            assert!(!manager.remove_task(id));
        }
        assert_eq!(manager.tasks().len(), 2);
        Ok(())
    }

    #[test]
    fn clean_reply_updates_selection_diff_and_badges_without_exiting() -> Result<()> {
        use crate::event::ConflictSnapshot;
        let repo = TempRepo::new()?;
        let mut manager = dashboard_tasks(&repo)?;
        let mut state = AppState::new(SandboxTier::Disabled);
        let (requests, incoming) = mpsc::channel();
        let (outgoing, replies) = mpsc::channel();
        let mut actions = Actions::new(requests, replies);
        let snapshot = ConflictSnapshot {
            conflicts: [("shared".into(), vec!["live".into(), "idle".into()])].into(),
            changed_counts: [("live".into(), 3), ("idle".into(), 1)].into(),
        };
        handle_event(
            &mut state,
            &mut manager,
            AppEvent::ConflictSnapshot(snapshot.clone()),
        );
        assert!(manager.tasks()[0].has_conflict);
        state.selected = 1;
        for (id, remaining) in [("idle", 1), ("live", 0)] {
            state.right_pane = RightPaneMode::Diff;
            state.diff_view = Some(("idle".into(), TaskDiffView::default()));
            state.diff_loading = true;
            let action = DashboardAction::CleanTask {
                task_id: id.into(),
                force: false,
            };
            actions.start(action.clone(), &manager, &mut state)?;
            assert!(actions.executing());
            assert_eq!(state.status_message.as_deref(), Some("Cleaning task..."));
            let sent = incoming.try_recv()?;
            assert_eq!(sent.action, action);
            state.dirty = false;
            outgoing
                .send(ActionReply {
                    id: sent.id,
                    outcome: Ok(ActionOutcome::TaskCleaned {
                        task_id: id.into(),
                        message: format!("Cleaned {id}"),
                    }),
                })
                .unwrap();
            assert_eq!(actions.poll(&mut state, &mut manager)?, None);
            assert!(!actions.executing());
            assert_eq!(manager.tasks().len(), remaining);
            assert!(manager.get(id).is_none());
            assert_eq!(state.selected, 0);
            assert!(state.diff_view.is_none() && !state.diff_loading);
            assert_eq!(state.right_pane, RightPaneMode::Terminal);
            assert_eq!(state.status_message.take(), Some(format!("Cleaned {id}")));
            assert!(state.dirty);
            assert!(state.conflicting_files.is_empty());
            assert_eq!(state.conflict_count, 0);
            if remaining == 1 {
                assert!(!manager.tasks()[0].has_conflict);
                assert_eq!(manager.tasks()[0].changed_files, 3);
                // A snapshot from the stopped radar may still be queued.
                handle_event(
                    &mut state,
                    &mut manager,
                    AppEvent::ConflictSnapshot(snapshot.clone()),
                );
                assert!(!manager.tasks()[0].has_conflict);
                assert_eq!(state.conflict_count, 0);
                manager.apply_process_exited("live", 0);
            }
        }
        Ok(())
    }

    #[test]
    fn resume_rejects_running_and_verifying_tasks() -> Result<()> {
        let repo = TempRepo::new()?;
        let mut manager = dashboard_tasks(&repo)?;
        manager.get_mut("idle").unwrap().verify = Some(VerifyOutcome::Running);
        let mut state = AppState::new(SandboxTier::Disabled);
        let (requests, incoming) = mpsc::channel();
        let (_outgoing, replies) = mpsc::channel();
        let mut actions = Actions::new(requests, replies);
        for id in ["live", "idle"] {
            let action = DashboardAction::ResumeTask {
                task_id: id.into(),
                rows: 24,
                cols: 80,
            };
            actions.start(action, &manager, &mut state)?;
            assert!(!actions.executing());
            assert!(incoming.try_recv().is_err());
            assert!(state
                .status_message
                .take()
                .unwrap()
                .contains("running or verifying"));
        }
        Ok(())
    }

    #[test]
    fn resume_reply_attaches_live_pty_in_place() -> Result<()> {
        use crate::{
            adapter::CommandSpec,
            git::{discover, worktree},
            runner::pty_worker::{PtySpawnConfig, PtyWorker},
            sandbox::DisabledGuard,
        };
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let repo = TempRepo::new()?;
        let ctx = discover(&repo.0)?;
        let mut manager = dashboard_tasks(&repo)?;
        let mut state = AppState::new(SandboxTier::Disabled);
        state.selected = 1;
        let (requests, incoming) = mpsc::channel();
        let (outgoing, replies) = mpsc::channel();
        let mut actions = Actions::new(requests, replies);
        let action = DashboardAction::ResumeTask {
            task_id: "idle".into(),
            rows: 24,
            cols: 80,
        };
        actions.start(action, &manager, &mut state)?;
        assert!(actions.executing());
        let request = incoming.try_recv()?;
        let (program, args) = if cfg!(windows) {
            ("cmd", vec!["/d", "/c", "set /p line="])
        } else {
            ("sh", vec!["-c", "read line"])
        };
        let worker = PtyWorker::spawn(
            PtySpawnConfig {
                command: CommandSpec {
                    program: program.into(),
                    args: args.into_iter().map(str::to_owned).collect(),
                    extra_env: vec![],
                    rw_config_dirs: vec![],
                },
                cwd: repo.0.clone(),
                env: vec![],
                rows: 24,
                cols: 80,
                scrollback: 100,
                initial_output: b"old history\r\n".to_vec(),
            },
            || {},
            |_| {},
        )?;
        let resumed = ResumedTask {
            task_id: "idle".into(),
            agent_label: "local".into(),
            worker,
            guard: Box::new(DisabledGuard),
            lease: worktree::acquire_task_lease(&ctx, "idle")?,
            verify_cmd: Some("echo checked".into()),
            verify_timeout: Duration::from_secs(10),
            extra_env: vec![],
        };
        outgoing
            .send(ActionReply {
                id: request.id,
                outcome: Ok(ActionOutcome::TaskResumed(Box::new(resumed))),
            })
            .unwrap();
        actions.poll(&mut state, &mut manager)?;
        assert!(!actions.executing());
        assert_eq!(manager.tasks().len(), 2);
        let task = state.selected_task(manager.tasks()).unwrap();
        assert!(task.is_running() && task.has_pty());
        assert_eq!(task.agent_label, "local");
        assert_eq!(task.verify, Some(VerifyOutcome::Pending));
        assert!(worktree::is_task_active(&ctx, "idle")?);
        for code in [KeyCode::Char('i'), KeyCode::Enter] {
            state.mode = InputMode::Normal;
            state.handle_key(KeyEvent::new(code, KeyModifiers::NONE), manager.tasks());
            assert_eq!(state.mode, InputMode::Attach);
        }
        Ok(())
    }

    #[test]
    fn tick_requests_redraw_without_terminal_output() -> Result<()> {
        let repo = TempRepo::new()?;
        let mut manager = dashboard_tasks(&repo)?;
        let mut state = AppState::new(SandboxTier::Disabled);
        state.dirty = false;
        assert_eq!(
            handle_event(&mut state, &mut manager, AppEvent::Tick),
            UiEffect::None
        );
        assert!(state.dirty);
        Ok(())
    }

    #[test]
    fn terminal_scroll_and_attach_resume_live_output() -> Result<()> {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let repo = TempRepo::new()?;
        let mut manager = dashboard_tasks(&repo)?;
        let parser = manager.tasks()[0].parser().unwrap();
        parser.lock().unwrap().process(&b"line\r\n".repeat(100));
        let mut state = AppState::new(SandboxTier::Disabled);
        let press = |code| KeyEvent::new(code, KeyModifiers::NONE);
        for (key, offset) in [
            (press(KeyCode::PageUp), 10),
            (KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL), 20),
            (press(KeyCode::PageDown), 10),
            (KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL), 0),
            (press(KeyCode::PageUp), 10),
            (press(KeyCode::Char('G')), 0),
            (press(KeyCode::PageUp), 10),
            (press(KeyCode::End), 0),
            (press(KeyCode::PageUp), 10),
            (press(KeyCode::Enter), 0),
        ] {
            let effect = handle_event(&mut state, &mut manager, AppEvent::Input(Event::Key(key)));
            let UiEffect::ScrollTerminal { task_id, delta } = effect else {
                panic!("missing scroll for {key:?}")
            };
            scroll_terminal(&manager, &task_id, delta);
            assert_eq!(parser.lock().unwrap().screen().scrollback(), offset);
        }
        assert_eq!(
            handle_event(
                &mut state,
                &mut manager,
                AppEvent::Input(Event::Paste("hi".into()))
            ),
            UiEffect::SendInput {
                task_id: "live".into(),
                bytes: b"hi".to_vec()
            }
        );
        Ok(())
    }

    #[test]
    fn late_diff_replies_do_not_replace_a_new_selection() -> Result<()> {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let repo = TempRepo::new()?;
        let mut manager = dashboard_tasks(&repo)?;
        let mut state = AppState::new(SandboxTier::Disabled);
        let (requests, incoming) = mpsc::channel();
        let (outgoing, replies) = mpsc::channel();
        let mut actions = Actions::new(requests, replies);
        let d = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE);
        let mut loads = Vec::new();
        for id in ["live", "idle"] {
            assert_eq!(
                state.handle_key(d, manager.tasks()),
                UiEffect::LoadDiff(id.into())
            );
            let request = DashboardAction::LoadDiff(id.into());
            actions.start(request.clone(), &manager, &mut state)?;
            let sent = incoming.try_recv()?;
            assert_eq!(sent.action, request);
            loads.push((sent.id, id));
            assert!(!actions.executing());
            if id == "live" {
                state.handle_key(d, manager.tasks());
                state.handle_key(
                    KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
                    manager.tasks(),
                );
            }
        }
        for (request_id, id) in loads {
            outgoing
                .send(ActionReply {
                    id: request_id,
                    outcome: Ok(ActionOutcome::DiffLoaded {
                        task_id: id.into(),
                        diff: TaskDiffView::default(),
                    }),
                })
                .unwrap();
            actions.poll(&mut state, &mut manager)?;
            assert_eq!(state.diff_loading, id == "live");
            assert_eq!(state.diff_view.is_some(), id == "idle");
        }
        assert_eq!(state.diff_view.unwrap().0, "idle");
        Ok(())
    }

    #[test]
    fn cancelled_diffs_cannot_clear_or_overwrite_blocking_actions() -> Result<()> {
        let repo = TempRepo::new()?;
        let mut manager = dashboard_tasks(&repo)?;
        let mut state = AppState::new(SandboxTier::Disabled);
        let (requests, incoming) = mpsc::channel();
        let (outgoing, replies) = mpsc::channel();
        let mut actions = Actions::new(requests, replies);
        for blocking_first in [true, false] {
            state.diff_loading = true;
            actions.start(
                DashboardAction::LoadDiff("live".into()),
                &manager,
                &mut state,
            )?;
            let diff = ActionReply {
                id: incoming.try_recv()?.id,
                outcome: Err(anyhow!("cancelled diff")),
            };
            state.diff_loading = false;
            actions.start(
                DashboardAction::OpenTask("idle".into()),
                &manager,
                &mut state,
            )?;
            let open = ActionReply {
                id: incoming.try_recv()?.id,
                outcome: Ok(ActionOutcome::Message("opened".into())),
            };
            assert_ne!(diff.id, open.id);
            assert!(actions.executing());
            let (first, second) = if blocking_first {
                (open, diff)
            } else {
                (diff, open)
            };
            outgoing.send(first).unwrap();
            actions.poll(&mut state, &mut manager)?;
            assert_eq!(actions.executing(), !blocking_first);
            assert_eq!(
                state.status_message.as_deref(),
                Some(if blocking_first {
                    "opened"
                } else {
                    "Opening editor..."
                })
            );
            outgoing.send(second).unwrap();
            actions.poll(&mut state, &mut manager)?;
            assert!(!actions.executing());
            assert_eq!(state.status_message.as_deref(), Some("opened"));
        }
        Ok(())
    }

    #[test]
    fn accept_rejects_active_tasks_and_recovers_from_errors() -> Result<()> {
        let repo = TempRepo::new()?;
        let mut manager = dashboard_tasks(&repo)?;
        let mut state = AppState::new(SandboxTier::Disabled);
        let (requests, incoming) = mpsc::channel();
        let (outgoing, replies) = mpsc::channel();
        let mut actions = Actions::new(requests, replies);
        let accept = |id: &str, prune| DashboardAction::AcceptTask {
            task_id: id.into(),
            squash: true,
            prune_others: prune,
        };

        manager.get_mut("idle").unwrap().verify = Some(VerifyOutcome::Running);
        for action in [
            accept("live", false),
            accept("idle", false),
            accept("idle", true),
        ] {
            actions.start(action, &manager, &mut state)?;
            assert!(!actions.executing());
            assert!(incoming.try_recv().is_err());
            assert!(manager.any_running());
            assert!(state
                .status_message
                .as_deref()
                .unwrap()
                .contains("running or verifying"));
        }
        manager.apply_verify_finished(
            "idle",
            VerifyOutcome::Passed {
                summary: "ok".into(),
            },
        );
        actions.start(accept("idle", true), &manager, &mut state)?;
        assert!(incoming.try_recv().is_err());
        actions.start(accept("idle", false), &manager, &mut state)?;
        let sent = incoming.try_recv()?;
        assert_eq!(sent.action, accept("idle", false));
        outgoing
            .send(ActionReply {
                id: sent.id,
                outcome: Err(anyhow!("dirty checkout")),
            })
            .unwrap();
        assert_eq!(actions.poll(&mut state, &mut manager)?, None);
        assert_eq!(state.status_message.as_deref(), Some("dirty checkout"));
        actions.start(
            DashboardAction::OpenTask("idle".into()),
            &manager,
            &mut state,
        )?;
        let sent = incoming.try_recv()?;
        assert_eq!(sent.action, DashboardAction::OpenTask("idle".into()));
        outgoing
            .send(ActionReply {
                id: sent.id,
                outcome: Ok(ActionOutcome::Message("opened".into())),
            })
            .unwrap();
        assert_eq!(actions.poll(&mut state, &mut manager)?, None);
        assert_eq!(state.status_message.as_deref(), Some("opened"));
        Ok(())
    }
}
