//! Background incremental log tailer feeding a selected task's vt100 parser.

use crate::{
    event::{AppEvent, TaskId},
    git::{worktree, RepoContext},
    runner::tailer::{LogTracker, LogUpdate},
};
use anyhow::{Context, Result};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

const TAIL_POLL: Duration = Duration::from_millis(50);

#[derive(Debug, PartialEq, Eq)]
struct TailerCommand {
    task_id: TaskId,
    rows: u16,
    cols: u16,
}

struct TailerShared {
    current: Option<(TaskId, Arc<Mutex<vt100::Parser>>)>,
}

struct Session {
    command: TailerCommand,
    tracker: LogTracker,
    parser: Arc<Mutex<vt100::Parser>>,
}

fn latest_command(
    commands: &mpsc::Receiver<TailerCommand>,
    mut command: TailerCommand,
) -> TailerCommand {
    while let Ok(next) = commands.try_recv() {
        command = next;
    }
    command
}

impl Session {
    fn new(command: TailerCommand, scrollback: usize) -> Self {
        let parser = vt100::Parser::new(command.rows.max(1), command.cols.max(1), scrollback);
        Self {
            command,
            tracker: LogTracker::new(),
            parser: Arc::new(Mutex::new(parser)),
        }
    }

    fn poll(&mut self, ctx: &RepoContext, scrollback: usize) -> Result<bool> {
        let path = worktree::log_path(ctx, &self.command.task_id)?;
        match self.tracker.poll(&path)? {
            LogUpdate::Appended(bytes) => {
                for chunk in bytes.chunks(4096) {
                    self.parser
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .process(chunk);
                }
            }
            LogUpdate::Reset(bytes) => {
                let mut parser = vt100::Parser::new(
                    self.command.rows.max(1),
                    self.command.cols.max(1),
                    scrollback,
                );
                parser.process(&bytes);
                self.parser = Arc::new(Mutex::new(parser));
            }
            LogUpdate::Missing | LogUpdate::Unchanged => return Ok(false),
        }
        Ok(true)
    }
}

pub struct LogTailer {
    control: Option<mpsc::Sender<TailerCommand>>,
    stop: Arc<AtomicBool>,
    shared: Arc<Mutex<TailerShared>>,
    handle: Option<JoinHandle<()>>,
}

impl LogTailer {
    pub fn start(ctx: RepoContext, scrollback: usize, tx: mpsc::Sender<AppEvent>) -> Result<Self> {
        let (control, commands) = mpsc::channel::<TailerCommand>();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let shared = Arc::new(Mutex::new(TailerShared { current: None }));
        let worker_shared = Arc::clone(&shared);
        let handle = thread::Builder::new()
            .name("log-tailer".into())
            .spawn(move || {
                let mut session: Option<Session> = None;
                while !stopped.load(Ordering::Acquire) {
                    let mut changed = false;
                    match commands.recv_timeout(TAIL_POLL) {
                        Ok(first) => {
                            let command = latest_command(&commands, first);
                            if session.as_ref().is_none_or(|s| s.command != command) {
                                session = Some(Session::new(command, scrollback));
                                changed = true;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                    let Some(current) = session.as_mut() else {
                        continue;
                    };
                    let updated = current.poll(&ctx, scrollback).unwrap_or(false);
                    if changed || updated {
                        let id = current.command.task_id.clone();
                        let next = (id.clone(), Arc::clone(&current.parser));
                        let old = worker_shared
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .current
                            .replace(next);
                        drop(old);
                        if tx.send(AppEvent::TerminalDirty(id)).is_err() {
                            break;
                        }
                    }
                }
            })
            .context("Starting log tailer")?;
        Ok(Self {
            control: Some(control),
            stop,
            shared,
            handle: Some(handle),
        })
    }

    pub fn select(&self, task_id: &str, rows: u16, cols: u16) {
        if let Some(control) = &self.control {
            let _ = control.send(TailerCommand {
                task_id: task_id.to_owned(),
                rows,
                cols,
            });
        }
    }

    pub fn parser_for(&self, task_id: &str) -> Option<Arc<Mutex<vt100::Parser>>> {
        let shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        shared
            .current
            .as_ref()
            .filter(|(id, _)| id == task_id)
            .map(|(_, parser)| Arc::clone(parser))
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.control.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for LogTailer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        event::AppEvent,
        git::{discover, tests::TempRepo},
    };
    use anyhow::Result;
    use std::{fs, io::Write, sync::mpsc, time::Instant};

    fn wait_dirty(rx: &mpsc::Receiver<AppEvent>, expected: &str) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let AppEvent::TerminalDirty(id) =
                rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))?
            {
                assert_eq!(id, expected);
                return Ok(());
            }
        }
    }

    #[test]
    fn coalesces_queued_selections_and_resizes() -> Result<()> {
        let _repo = TempRepo::new()?;
        let (tx, rx) = mpsc::channel();
        for (id, rows) in [("one", 10), ("two", 10), ("one", 12), ("one", 25)] {
            tx.send(TailerCommand {
                task_id: id.to_owned(),
                rows,
                cols: 90,
            })?;
        }
        let command = latest_command(&rx, rx.recv()?);
        assert_eq!((command.task_id.as_str(), command.rows), ("one", 25));
        assert!(rx.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn tails_incrementally_at_real_size_and_rebuilds_on_rollover() -> Result<()> {
        let repo = TempRepo::new()?;
        let ctx = discover(&repo.0)?;
        let log_path = worktree::log_path(&ctx, "task")?;
        fs::create_dir_all(log_path.parent().context("Missing log dir")?)?;
        fs::write(&log_path, b"initial line\r\n")?;
        let (tx, rx) = mpsc::channel();
        let tailer = LogTailer::start(ctx.clone(), 100, tx)?;
        tailer.select("task", 6, 20);
        wait_dirty(&rx, "task")?;
        let parser = tailer.parser_for("task").context("Missing parser")?;
        {
            let parser = parser.lock().unwrap();
            assert_eq!(parser.screen().size(), (6, 20));
            assert!(parser.screen().contents().contains("initial line"));
        }
        // Idle files produce no redundant TerminalDirty events.
        assert!(matches!(
            rx.recv_timeout(Duration::from_millis(180)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        fs::OpenOptions::new()
            .append(true)
            .open(&log_path)?
            .write_all(b"appended\r\n")?;
        wait_dirty(&rx, "task")?;
        {
            let parser = parser.lock().unwrap();
            assert_eq!(parser.screen().size(), (6, 20));
            assert!(parser.screen().contents().contains("appended"));
        }
        // Same-size in-place rollover must rebuild the parser at current dimensions.
        let size = fs::metadata(&log_path)?.len() as usize;
        let mut rolled = b"ROLLED-NEW\r\n".to_vec();
        rolled.resize(size, b'X');
        fs::write(&log_path, &rolled)?;
        wait_dirty(&rx, "task")?;
        {
            let parser = tailer.parser_for("task").context("Missing parser")?;
            let parser = parser.lock().unwrap();
            assert_eq!(parser.screen().size(), (6, 20));
            let text = parser.screen().contents();
            assert!(text.contains("ROLLED-NEW"), "{text}");
            assert!(!text.contains("initial line"), "{text}");
        }
        // Truncation to a smaller file also resets cleanly.
        fs::write(&log_path, b"tiny")?;
        wait_dirty(&rx, "task")?;
        {
            let parser = tailer.parser_for("task").context("Missing parser")?;
            let parser = parser.lock().unwrap();
            assert!(parser.screen().contents().contains("tiny"));
            assert!(!parser.screen().contents().contains("ROLLED-NEW"));
        }
        // Changing terminal dimensions rebuilds at the new (rows, cols).
        tailer.select("task", 8, 30);
        wait_dirty(&rx, "task")?;
        let parser = tailer.parser_for("task").context("Missing parser")?;
        {
            let parser = parser.lock().unwrap();
            assert_eq!(parser.screen().size(), (8, 30));
            assert!(parser.screen().contents().contains("tiny"));
        }
        Ok(())
    }
}
