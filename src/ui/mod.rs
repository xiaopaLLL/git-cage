pub mod app;
pub mod layout;

use crate::{
    event::{AppEvent, TaskId},
    runner::TaskManager,
    sandbox::SandboxTier,
};
use anyhow::{anyhow, bail, Context, Result};
use app::{AppState, InputMode, UiEffect};
use crossterm::{
    cursor::Show,
    event::{self, Event},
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
    OpenTask(TaskId),
    AcceptTask {
        task_id: TaskId,
        squash: bool,
        prune_others: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionOutcome {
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
        execute!(io::stdout(), EnterAlternateScreen).context("Entering alternate screen")?;
        Ok(guard)
    }

    fn restore() {
        if TERMINAL_ACTIVE.swap(false, Ordering::AcqRel) {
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
                while !stop.load(Ordering::Acquire) {
                    if event::poll(Duration::from_millis(40)).context("Polling terminal input")? {
                        let ev = event::read().context("Reading terminal input")?;
                        if tx.send(AppEvent::Input(ev)).is_err() {
                            break;
                        }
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
                self.executing = false;
                state.status_message = Some(match outcome {
                    Ok(ActionOutcome::Message(message)) => message,
                    Ok(ActionOutcome::Exit(message)) => return Ok(Some(message)),
                    Err(error) => format!("{error:#}"),
                });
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
    let mut next_frame = Instant::now();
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
        if Instant::now() >= next_frame {
            state.dirty = true;
        }
        if state.dirty {
            terminal
                .draw(|frame| {
                    // Ratatui can observe a new size before an input resize event arrives.
                    resize(&mut state, session.manager, frame.area());
                    layout::render(frame, &state, session.manager.tasks());
                })
                .context("Drawing dashboard")?;
            state.dirty = false;
            next_frame = Instant::now() + interval;
        }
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
                                if let Err(error) = task.write_input(&bytes) {
                                    state.status_message = Some(format!("{error:#}"));
                                }
                            }
                            continue;
                        }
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
