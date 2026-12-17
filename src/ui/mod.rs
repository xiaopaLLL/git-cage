pub mod app;
pub mod layout;

use crate::{
    event::{AppEvent, TaskId},
    git::diff::TaskDiffView,
    runner::TaskManager,
    sandbox::SandboxTier,
};
use anyhow::{anyhow, bail, Context, Result};
use app::{AppState, InputMode, UiEffect};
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
    AcceptTask {
        task_id: TaskId,
        squash: bool,
        prune_others: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionOutcome {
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

struct Actions {
    requests: mpsc::Sender<DashboardAction>,
    replies: mpsc::Receiver<Result<ActionOutcome>>,
    executing: bool,
    pending_diffs: usize,
}

impl Actions {
    fn start(
        &mut self,
        action: DashboardAction,
        manager: &TaskManager,
        state: &mut AppState,
    ) -> Result<()> {
        state.dirty = true;
        let message = match &action {
            DashboardAction::LoadDiff(_) => {
                self.requests
                    .send(action)
                    .context("Dashboard action handler stopped")?;
                self.pending_diffs += 1;
                return Ok(());
            }
            DashboardAction::OpenTask(_) => "Opening editor...",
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
                "Accepting task..."
            }
        };
        self.requests
            .send(action)
            .map_err(|_| anyhow!("Dashboard action handler stopped"))?;
        self.executing = true;
        state.status_message = Some(message.into());
        Ok(())
    }

    fn poll(&mut self, state: &mut AppState) -> Result<Option<String>> {
        match self.replies.try_recv() {
            Ok(outcome) => {
                // Replies arrive in order. Ignore cancelled or superseded diff loads.
                if self.pending_diffs > 0 {
                    self.pending_diffs -= 1;
                    if self.pending_diffs > 0 || !state.diff_loading {
                        return Ok(None);
                    }
                    state.diff_loading = false;
                } else {
                    self.executing = false;
                }
                state.status_message = match outcome {
                    Ok(ActionOutcome::DiffLoaded { task_id, diff }) => {
                        state.diff_view = Some((task_id, diff));
                        None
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
                    Actions {
                        requests,
                        replies,
                        executing: false,
                        pending_diffs: 0,
                    },
                )
            })
            .context(DashboardStartup)?;
        for request in incoming {
            if outgoing.send(on_action(request)).is_err() {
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
        if let Some(message) = actions.poll(&mut state)? {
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
                    if actions.executing && matches!(&event, AppEvent::Input(Event::Key(_))) {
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
        let manager = dashboard_tasks(&repo)?;
        let mut state = AppState::new(SandboxTier::Disabled);
        let (requests, incoming) = mpsc::channel();
        let (outgoing, replies) = mpsc::channel();
        let mut actions = Actions {
            requests,
            replies,
            executing: false,
            pending_diffs: 0,
        };
        let d = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE);
        for id in ["live", "idle"] {
            assert_eq!(
                state.handle_key(d, manager.tasks()),
                UiEffect::LoadDiff(id.into())
            );
            let request = DashboardAction::LoadDiff(id.into());
            actions.start(request.clone(), &manager, &mut state)?;
            assert_eq!(incoming.try_recv()?, request);
            assert!(!actions.executing);
            if id == "live" {
                state.handle_key(d, manager.tasks());
                state.handle_key(
                    KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
                    manager.tasks(),
                );
            }
        }
        for id in ["live", "idle"] {
            outgoing
                .send(Ok(ActionOutcome::DiffLoaded {
                    task_id: id.into(),
                    diff: TaskDiffView::default(),
                }))
                .unwrap();
            actions.poll(&mut state)?;
            assert_eq!(state.diff_loading, id == "live");
            assert_eq!(state.diff_view.is_some(), id == "idle");
        }
        assert_eq!(state.diff_view.unwrap().0, "idle");
        Ok(())
    }

    #[test]
    fn accept_rejects_active_tasks_and_recovers_from_errors() -> Result<()> {
        let repo = TempRepo::new()?;
        let mut manager = dashboard_tasks(&repo)?;
        let mut state = AppState::new(SandboxTier::Disabled);
        let (requests, incoming) = mpsc::channel();
        let (outgoing, replies) = mpsc::channel();
        let mut actions = Actions {
            requests,
            replies,
            executing: false,
            pending_diffs: 0,
        };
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
            assert!(!actions.executing);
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
        assert_eq!(incoming.try_recv()?, accept("idle", false));
        outgoing.send(Err(anyhow!("dirty checkout"))).unwrap();
        assert_eq!(actions.poll(&mut state)?, None);
        assert_eq!(state.status_message.as_deref(), Some("dirty checkout"));
        actions.start(
            DashboardAction::OpenTask("idle".into()),
            &manager,
            &mut state,
        )?;
        assert_eq!(
            incoming.try_recv()?,
            DashboardAction::OpenTask("idle".into())
        );
        outgoing
            .send(Ok(ActionOutcome::Message("opened".into())))
            .unwrap();
        assert_eq!(actions.poll(&mut state)?, None);
        assert_eq!(state.status_message.as_deref(), Some("opened"));
        Ok(())
    }
}
