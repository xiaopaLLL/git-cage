pub mod app;
pub mod layout;

use crate::{
    event::{AppEvent, TaskId, VerifyOutcome},
    runner::TaskManager,
    sandbox::SandboxTier,
};
use anyhow::{anyhow, bail, Context, Result};
use app::{AppState, InputMode, UiEffect};
use crossterm::{
    cursor::Show,
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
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

enum Request {
    Stop(TaskManager),
    Action(DashboardAction),
}

enum Reply {
    Stopped(TaskManager),
    Completed(Result<ActionOutcome>),
}

impl Request {
    fn execute(self, on_action: &mut dyn FnMut(DashboardAction) -> Result<ActionOutcome>) -> Reply {
        match self {
            Self::Stop(mut manager) => {
                manager.terminate_all();
                Reply::Stopped(manager)
            }
            Self::Action(action) => Reply::Completed(on_action(action)),
        }
    }
}

enum ActionPhase {
    Idle,
    Stopping(DashboardAction),
    WaitingForVerification(DashboardAction),
    Executing,
}

struct Actions {
    requests: mpsc::Sender<Request>,
    replies: mpsc::Receiver<Reply>,
    phase: ActionPhase,
}

impl Actions {
    fn new(requests: mpsc::Sender<Request>, replies: mpsc::Receiver<Reply>) -> Self {
        Self {
            requests,
            replies,
            phase: ActionPhase::Idle,
        }
    }

    fn send(&self, request: Request) -> Result<()> {
        self.requests
            .send(request)
            .map_err(|_| anyhow!("Dashboard action handler stopped"))
    }

    fn start(
        &mut self,
        action: DashboardAction,
        manager: &mut TaskManager,
        tx: &mpsc::Sender<AppEvent>,
        state: &mut AppState,
    ) -> Result<()> {
        match action {
            DashboardAction::OpenTask(_) => {
                self.send(Request::Action(action))?;
                self.phase = ActionPhase::Executing;
                state.status_message = Some("Opening editor...".into());
            }
            DashboardAction::AcceptTask { .. } => {
                let tasks = std::mem::replace(manager, TaskManager::new(tx.clone()));
                self.send(Request::Stop(tasks))?;
                self.phase = ActionPhase::Stopping(action);
                state.status_message = Some("Stopping tasks...".into());
            }
        }
        Ok(())
    }

    fn allow_key(&mut self, key: &KeyEvent, state: &mut AppState) -> bool {
        match self.phase {
            ActionPhase::Idle => true,
            ActionPhase::WaitingForVerification(_) if key.kind == KeyEventKind::Press => {
                if key.code == KeyCode::Esc {
                    self.phase = ActionPhase::Idle;
                    state.status_message = Some("Acceptance cancelled".into());
                }
                key.code == KeyCode::Char('q')
                    || (key.code == KeyCode::Char('c')
                        && key.modifiers.contains(KeyModifiers::CONTROL))
            }
            _ => false,
        }
    }

    fn poll(&mut self, manager: &mut TaskManager, state: &mut AppState) -> Result<Option<String>> {
        match self.replies.try_recv() {
            Ok(Reply::Stopped(tasks)) => {
                *manager = tasks;
                let ActionPhase::Stopping(action) =
                    std::mem::replace(&mut self.phase, ActionPhase::Idle)
                else {
                    bail!("Unexpected task shutdown");
                };
                self.phase = ActionPhase::WaitingForVerification(action);
                state.status_message =
                    Some("Waiting for verification... Esc cancels acceptance".into());
            }
            Ok(Reply::Completed(outcome)) => {
                self.phase = ActionPhase::Idle;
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
        // Verification runs independently of PTY guards and may still hold files.
        if let ActionPhase::WaitingForVerification(action) = &self.phase {
            if !manager
                .tasks()
                .iter()
                .any(|task| matches!(task.verify, Some(VerifyOutcome::Running)))
            {
                self.send(Request::Action(action.clone()))?;
                self.phase = ActionPhase::Executing;
                state.status_message = Some("Accepting task...".into());
            }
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
    // The callback need not be Send. Keep blocking operations on its caller's
    // thread while a scoped thread owns the terminal and polls for replies.
    thread::scope(|scope| {
        let (requests, incoming) = mpsc::channel::<Request>();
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
        for request in incoming {
            if outgoing.send(request.execute(on_action)).is_err() {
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
        .start(&mut state, event_tx.clone())
        .context(DashboardStartup)?;

    let interval = Duration::from_millis(33);
    let mut next_frame = Instant::now();
    loop {
        if session.input.as_ref().is_some_and(JoinHandle::is_finished) {
            session.stop_input()?;
            bail!("Dashboard input thread stopped");
        }
        if !TERMINAL_ACTIVE.load(Ordering::Acquire) {
            bail!("Terminal restored after a background panic");
        }
        if let Some(message) = actions.poll(session.manager, &mut state)? {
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
        if matches!(actions.phase, ActionPhase::Stopping(_)) {
            // Keep queued verifier events until the manager is back.
            thread::park_timeout(next_frame.saturating_duration_since(Instant::now()));
            continue;
        }
        // Drain queued events until the next frame, even under sustained PTY output.
        while Instant::now() < next_frame {
            match event_rx.recv_timeout(next_frame.saturating_duration_since(Instant::now())) {
                Ok(event) => {
                    if matches!(&event, AppEvent::Input(Event::Key(key)) if !actions.allow_key(key, &mut state))
                    {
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
                    actions.start(action, session.manager, &event_tx, &mut state)?;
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
    use crate::{git::tests::TempRepo, runner::test_support::dashboard_tasks};

    #[test]
    fn accept_waits_for_verification_and_recovers_from_errors() -> Result<()> {
        let repo = TempRepo::new()?;
        let mut manager = dashboard_tasks(&repo)?;
        manager.apply_verify_finished("idle", VerifyOutcome::Running);
        let mut state = AppState::new(SandboxTier::Disabled);
        let (tx, _rx) = mpsc::channel();
        let (requests, incoming) = mpsc::channel();
        let (outgoing, replies) = mpsc::channel();
        let mut actions = Actions::new(requests, replies);
        let action = DashboardAction::AcceptTask {
            task_id: "idle".into(),
            squash: true,
            prune_others: true,
        };
        actions.start(action.clone(), &mut manager, &tx, &mut state)?;
        let stop = incoming.try_recv()?;
        outgoing
            .send(stop.execute(&mut |_| panic!("accepted before shutdown")))
            .unwrap();
        assert_eq!(actions.poll(&mut manager, &mut state)?, None);
        assert!(!manager.any_running());
        assert!(incoming.try_recv().is_err());
        manager.apply_verify_finished(
            "idle",
            VerifyOutcome::Passed {
                summary: "ok".into(),
            },
        );
        assert_eq!(actions.poll(&mut manager, &mut state)?, None);
        assert!(matches!(incoming.try_recv()?, Request::Action(a) if a == action));
        outgoing
            .send(Reply::Completed(Err(anyhow!("dirty checkout"))))
            .unwrap();
        assert_eq!(actions.poll(&mut manager, &mut state)?, None);
        assert_eq!(state.status_message.as_deref(), Some("dirty checkout"));
        actions.start(
            DashboardAction::OpenTask("idle".into()),
            &mut manager,
            &tx,
            &mut state,
        )?;
        assert!(
            matches!(incoming.try_recv()?, Request::Action(DashboardAction::OpenTask(id)) if id == "idle")
        );
        outgoing
            .send(Reply::Completed(Ok(ActionOutcome::Message(
                "opened".into(),
            ))))
            .unwrap();
        assert_eq!(actions.poll(&mut manager, &mut state)?, None);
        assert_eq!(state.status_message.as_deref(), Some("opened"));
        Ok(())
    }
}
