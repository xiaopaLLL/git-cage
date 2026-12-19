mod actions;
pub mod app;
pub mod layout;
pub(crate) mod sync;
pub(crate) mod tailer;

use crate::{
    config::CageConfig,
    event::{AppEvent, TaskId},
    git::{
        compare::{CompareReport, CompareTaskSide},
        diff::TaskDiffView,
        RepoContext,
    },
    observer::conflict::ConflictRadar,
    runner::TaskManager,
};
use actions::{ActionReply, ActionRequest, Actions};
use anyhow::{anyhow, bail, Context, Result};
use app::{AppState, ModalState, RightPaneMode, UiEffect};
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
        mpsc, Arc, Mutex, Once,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use sync::TaskSync;
use tailer::LogTailer;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DashboardAction {
    LoadDiff {
        task_id: TaskId,
        include_untracked: bool,
    },
    LoadCompare {
        task_a: TaskId,
        task_b: TaskId,
    },
    VerifyTask(TaskId),
    OpenTask(TaskId),
    CleanTask {
        task_id: TaskId,
        force: bool,
    },
    StopTask(TaskId),
    ResumeTask {
        task_id: TaskId,
        prompt: String,
    },
    AcceptTask {
        task_id: TaskId,
        squash: bool,
        prune_others: bool,
    },
}

pub enum ActionOutcome {
    TaskCleaned {
        task_id: TaskId,
        message: String,
    },
    DiffLoaded {
        task_id: TaskId,
        include_untracked: bool,
        diff: TaskDiffView,
    },
    CompareLoaded {
        task_a: TaskId,
        task_b: TaskId,
        data: Box<(CompareTaskSide, CompareTaskSide, CompareReport)>,
    },
    Message(String),
    Exit(String),
}

static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);

struct TerminalGuard(());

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
        resize(state, Rect::new(0, 0, size.width, size.height));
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
    }
}

fn resize(state: &mut AppState, area: Rect) {
    let size = layout::terminal_pane_inner_size(area);
    if state.last_pty_size != size {
        state.last_pty_size = size;
        state.dirty = true;
    }
}

fn scroll_parser(parser: &Arc<Mutex<vt100::Parser>>, delta: isize) {
    let mut parser = parser.lock().unwrap_or_else(|e| e.into_inner());
    let screen = parser.screen_mut();
    let offset = if delta == 0 {
        0
    } else {
        screen.scrollback().saturating_add_signed(delta)
    };
    screen.set_scrollback(offset);
}

fn refresh_terminal(
    manager: &mut TaskManager,
    state: &AppState,
    tailer: &LogTailer,
    last: &mut Option<(TaskId, (u16, u16))>,
) {
    let (rows, cols) = state.last_pty_size;
    let selected = state.selected_task(manager.tasks());
    let changed = match (selected, last.as_ref()) {
        (Some(task), Some((id, size))) => task.id != *id || state.last_pty_size != *size,
        (None, None) => false,
        _ => true,
    };
    if changed {
        *last = selected.map(|task| {
            tailer.select(&task.id, rows, cols);
            (task.id.clone(), (rows, cols))
        });
        for task in manager.tasks_mut() {
            task.set_log_parser(None);
        }
    }
    if let Some(task) = manager.tasks_mut().get_mut(state.selected) {
        task.set_log_parser(tailer.parser_for(&task.id));
    }
}

fn filtered_conflict_snapshot(
    manager: &TaskManager,
    snapshot: crate::event::ConflictSnapshot,
) -> Option<crate::event::ConflictSnapshot> {
    // A final scan can be queued before stop() but arrive after the clean reply.
    if snapshot
        .changed_counts
        .keys()
        .any(|id| manager.get(id).is_none())
    {
        return None;
    }
    Some(snapshot)
}

fn handle_event(state: &mut AppState, manager: &mut TaskManager, event: AppEvent) -> UiEffect {
    match event {
        AppEvent::TerminalDirty(_) | AppEvent::Tick => state.dirty = true,
        AppEvent::ConflictSnapshot(snapshot) => {
            if let Some(snapshot) = filtered_conflict_snapshot(manager, snapshot) {
                manager.apply_conflict_snapshot(&snapshot);
                state.apply_conflict_snapshot(&snapshot);
            }
        }
        AppEvent::TasksSynced => {}
        AppEvent::Input(Event::Resize(width, height)) => {
            resize(state, Rect::new(0, 0, width, height));
        }
        AppEvent::Input(Event::Key(key)) => return state.handle_key(key, manager.tasks()),
        AppEvent::Input(Event::Paste(text)) => return state.handle_paste(&text),
        AppEvent::Input(_) => {}
    }
    UiEffect::None
}

fn task_cleaned(state: &mut AppState, manager: &mut TaskManager, task_id: &str) {
    let selected = state
        .selected_task(manager.tasks())
        .map(|task| task.id.clone());
    manager.remove_task(task_id);
    reconcile_selection(state, manager, selected.as_deref());
}

fn apply_task_sync(
    state: &mut AppState,
    manager: &mut TaskManager,
    snapshots: &[crate::runner::TaskSnapshot],
) {
    let selected = state
        .selected_task(manager.tasks())
        .map(|task| task.id.clone());
    manager.apply_snapshots(snapshots);
    reconcile_selection(state, manager, selected.as_deref());
}

fn reconcile_selection(state: &mut AppState, manager: &mut TaskManager, selected: Option<&str>) {
    if let Some(index) =
        selected.and_then(|id| manager.tasks().iter().position(|task| task.id == id))
    {
        state.selected = index;
    } else {
        state.clamp_selection(manager.tasks().len());
        // A confirmation, prompt or pending diff belongs only to its original task.
        state.modal = ModalState::None;
        state.diff_view = None;
        state.diff_loading = false;
        state.diff_include_untracked = false;
        state.compare_view = None;
        state.compare_loading = false;
        state.compare_scroll = 0;
        state.right_pane = RightPaneMode::Terminal;
    }
    let compare_missing = state
        .compare_view
        .as_ref()
        .is_some_and(|(task_a, task_b, ..)| {
            manager.get(task_a).is_none() || manager.get(task_b).is_none()
        });
    if compare_missing {
        state.compare_view = None;
        state.compare_loading = false;
        state.compare_scroll = 0;
        if state.right_pane == RightPaneMode::Compare {
            state.right_pane = RightPaneMode::Terminal;
        }
    }
    state.conflicting_files.retain_mut(|(_, owners)| {
        owners.retain(|id| manager.get(id).is_some());
        owners.len() >= 2
    });
    state.conflict_count = state.conflicting_files.len();
    for task in manager.tasks_mut() {
        task.has_conflict = state
            .conflicting_files
            .iter()
            .any(|(_, owners)| owners.contains(&task.id));
    }
    state.dirty = true;
}

pub fn run_live_dashboard(
    manager: &mut TaskManager,
    ctx: &RepoContext,
    config: &CageConfig,
    focus_task: Option<&str>,
    event_rx: mpsc::Receiver<AppEvent>,
    event_tx: mpsc::Sender<AppEvent>,
    on_action: &mut dyn FnMut(DashboardAction) -> Result<ActionOutcome>,
) -> Result<Option<String>> {
    manager.watch_signals().context("Starting dashboard")?;
    let mut state = AppState::new(crate::sandbox::create_driver(config.sandbox.disable).tier());
    if let Some(index) =
        focus_task.and_then(|id| manager.tasks().iter().position(|task| task.id == id))
    {
        state.selected = index;
    }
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
                    ctx,
                    config,
                    state,
                    event_rx,
                    event_tx,
                    Actions::new(requests, replies),
                )
            })
            .context("Starting dashboard")?;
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
    ctx: &RepoContext,
    config: &CageConfig,
    mut state: AppState,
    event_rx: mpsc::Receiver<AppEvent>,
    event_tx: mpsc::Sender<AppEvent>,
    mut actions: Actions,
) -> Result<Option<String>> {
    install_panic_hook();
    let mut session = DashboardSession {
        manager,
        stop_flag: Arc::new(AtomicBool::new(false)),
        input: None,
        terminal_guard: None,
    };
    let mut terminal = session
        .start(&mut state, event_tx.clone())
        .context("Starting dashboard")?;
    let task_sync = TaskSync::start(ctx.clone(), event_tx.clone(), Duration::from_millis(300))
        .context("Starting dashboard")?;
    let tailer = LogTailer::start(ctx.clone(), config.scrollback, event_tx.clone())
        .context("Starting dashboard")?;
    let mut last_targets = session.manager.worktree_targets();
    let radar = ConflictRadar::start(last_targets.clone(), Duration::from_secs(2), event_tx)
        .context("Starting dashboard")?;
    let mut targets_dirty = false;
    let mut last_tail_request: Option<(TaskId, (u16, u16))> = None;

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
        let count = session.manager.tasks().len();
        if let Some(message) = actions.poll(&mut state, session.manager)? {
            return Ok(Some(message));
        }
        if targets_dirty || count != session.manager.tasks().len() {
            let targets = session.manager.worktree_targets();
            if targets != last_targets {
                radar.update_targets(targets.clone());
                last_targets = targets;
            }
            targets_dirty = false;
        }
        refresh_terminal(session.manager, &state, &tailer, &mut last_tail_request);
        if state.dirty {
            terminal
                .draw(|frame| {
                    // Ratatui can observe a new size before an input resize event arrives.
                    resize(&mut state, frame.area());
                    layout::render(frame, &mut state, session.manager.tasks());
                })
                .context("Drawing dashboard")?;
            state.dirty = false;
        }
        if !process_events(
            &event_rx,
            &mut actions,
            &mut state,
            session.manager,
            &task_sync,
            &mut targets_dirty,
        )? {
            return Ok(None);
        }
    }
}

fn process_events(
    event_rx: &mpsc::Receiver<AppEvent>,
    actions: &mut Actions,
    state: &mut AppState,
    manager: &mut TaskManager,
    task_sync: &TaskSync,
    targets_dirty: &mut bool,
) -> Result<bool> {
    let next_frame = Instant::now() + Duration::from_millis(33);
    while Instant::now() < next_frame {
        let event = match event_rx
            .recv_timeout(next_frame.saturating_duration_since(Instant::now()))
        {
            Ok(event) => event,
            Err(mpsc::RecvTimeoutError::Timeout) => break,
            Err(mpsc::RecvTimeoutError::Disconnected) => bail!("Dashboard event channel closed"),
        };
        if actions.executing() && matches!(&event, AppEvent::Input(Event::Key(_) | Event::Paste(_)))
        {
            continue;
        }
        if matches!(event, AppEvent::TasksSynced) {
            let snapshots = task_sync.snapshot();
            apply_task_sync(state, manager, &snapshots);
            *targets_dirty = true;
            continue;
        }
        let action = match handle_event(state, manager, event) {
            UiEffect::None => continue,
            UiEffect::Quit => return Ok(false),
            UiEffect::ScrollTerminal { task_id, delta } => {
                if let Some(parser) = manager.get(&task_id).and_then(|t| t.parser()) {
                    scroll_parser(&parser, delta);
                }
                continue;
            }
            UiEffect::LoadDiff {
                task_id,
                include_untracked,
            } => DashboardAction::LoadDiff {
                task_id,
                include_untracked,
            },
            UiEffect::LoadCompare { task_a, task_b } => {
                DashboardAction::LoadCompare { task_a, task_b }
            }
            UiEffect::VerifyTask(task_id) => DashboardAction::VerifyTask(task_id),
            UiEffect::OpenTask(id) => DashboardAction::OpenTask(id),
            UiEffect::CleanTask { task_id, force } => DashboardAction::CleanTask { task_id, force },
            UiEffect::ResumeTask { task_id, prompt } => {
                DashboardAction::ResumeTask { task_id, prompt }
            }
            UiEffect::StopTask(task_id) => DashboardAction::StopTask(task_id),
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
        actions.start(action, manager, state)?;
        break;
    }
    Ok(true)
}
