use crate::adapter::CommandSpec;
use anyhow::{anyhow, ensure, Context, Result};
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use std::{
    cell::RefCell,
    io::{ErrorKind, Read, Write},
    path::PathBuf,
    sync::{mpsc, Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Debug, Clone)]
pub struct PtySpawnConfig {
    pub command: CommandSpec,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub rows: u16,
    pub cols: u16,
}

pub struct PtyWorker {
    master: Option<Box<dyn MasterPty + Send>>,
    writer: RefCell<Box<dyn Write + Send>>,
    parser: Arc<Mutex<vt100::Parser>>,
    pid: Option<u32>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    exit_code: Arc<Mutex<Option<i32>>>,
    finished: mpsc::Receiver<Result<i32>>,
    reader: Option<JoinHandle<Result<()>>>,
}

fn size(rows: u16, cols: u16) -> Result<PtySize> {
    ensure!(rows > 0 && cols > 0, "PTY dimensions must be positive");
    Ok(PtySize {
        rows,
        cols,
        ..Default::default()
    })
}

fn read_output(
    mut reader: impl Read,
    parser: Arc<Mutex<vt100::Parser>>,
    on_dirty: impl Fn(),
) -> Result<()> {
    let mut buf = [0u8; 4096];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e).context("Reading PTY output"),
        };
        parser
            .lock()
            .map_err(|_| anyhow!("PTY parser lock poisoned"))?
            .process(&buf[..n]);
        on_dirty();
    }
}

impl PtyWorker {
    pub fn spawn<F, G>(cfg: PtySpawnConfig, on_dirty: F, on_exit: G) -> Result<Self>
    where
        F: Fn() + Send + 'static,
        G: Fn(i32) + Send + 'static,
    {
        let pair = native_pty_system()
            .openpty(size(cfg.rows, cfg.cols)?)
            .context("Opening PTY")?;
        let reader = pair
            .master
            .try_clone_reader()
            .context("Opening PTY reader")?;
        let writer = pair.master.take_writer().context("Opening PTY writer")?;
        let mut cmd = CommandBuilder::new(&cfg.command.program);
        cmd.args(cfg.command.args);
        cmd.cwd(cfg.cwd);
        for (key, value) in cfg.command.extra_env.into_iter().chain(cfg.env) {
            cmd.env(key, value);
        }
        let mut child = pair
            .slave
            .spawn_command(cmd)
            .with_context(|| format!("Starting {} in PTY", cfg.command.program))?;
        drop(pair.slave);
        let pid = child.process_id();
        let mut killer = child.clone_killer();
        let parser = Arc::new(Mutex::new(vt100::Parser::new(cfg.rows, cfg.cols, 0)));
        let output = Arc::clone(&parser);
        let exit_code = Arc::new(Mutex::new(None));
        let status = Arc::clone(&exit_code);
        let (tx, finished) = mpsc::channel();
        thread::Builder::new()
            .name("pty-wait".into())
            .spawn(move || {
                let result = child
                    .wait()
                    .context("Waiting for PTY child")
                    .map(|s| s.exit_code() as i32);
                if let Ok(code) = result {
                    *status.lock().unwrap_or_else(|e| e.into_inner()) = Some(code);
                    on_exit(code);
                }
                let _ = tx.send(result);
            })
            .inspect_err(|_| {
                let _ = killer.kill();
            })
            .context("Starting PTY waiter")?;
        let mut worker = Self {
            master: Some(pair.master),
            writer: RefCell::new(writer),
            parser,
            pid,
            killer,
            exit_code,
            finished,
            reader: None,
        };
        worker.reader = Some(
            thread::Builder::new()
                .name("pty-read".into())
                .spawn(move || read_output(reader, output, on_dirty))
                .context("Starting PTY reader")?,
        );
        Ok(worker)
    }

    pub fn parser(&self) -> Arc<Mutex<vt100::Parser>> {
        Arc::clone(&self.parser)
    }

    pub fn write_input(&self, bytes: &[u8]) -> Result<()> {
        let mut writer = self.writer.try_borrow_mut().context("PTY writer busy")?;
        writer.write_all(bytes).context("Writing PTY input")?;
        writer.flush().context("Flushing PTY input")
    }

    pub fn resize(&self, rows: u16, cols: u16) -> Result<()> {
        self.master
            .as_ref()
            .context("PTY closed")?
            .resize(size(rows, cols)?)
            .context("Resizing PTY")?;
        self.parser
            .lock()
            .map_err(|_| anyhow!("PTY parser lock poisoned"))?
            .screen_mut()
            .set_size(rows, cols);
        Ok(())
    }

    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    pub fn try_exit_code(&self) -> Option<i32> {
        *self.exit_code.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn wait_timeout(&mut self, timeout: Duration) -> Result<Option<i32>> {
        let start = Instant::now();
        if self.master.is_some() {
            match self.finished.recv_timeout(timeout) {
                Ok(result) => result?,
                Err(mpsc::RecvTimeoutError::Timeout) => return Ok(None),
                Err(error) => return Err(error).context("PTY waiter stopped"),
            };
            // Closing ConPTY lets the reader drain the last output and see EOF.
            self.master.take();
        }
        while self
            .reader
            .as_ref()
            .is_some_and(|reader| !reader.is_finished())
        {
            let remaining = timeout.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return Ok(None);
            }
            thread::sleep(remaining.min(Duration::from_millis(2)));
        }
        self.finish().map(Some)
    }

    pub fn wait(&mut self) -> Result<i32> {
        if self.master.is_some() {
            self.finished.recv().context("PTY waiter stopped")??;
            self.master.take();
        }
        self.finish()
    }

    fn finish(&mut self) -> Result<i32> {
        if let Some(reader) = self.reader.take() {
            reader
                .join()
                .map_err(|_| anyhow!("PTY reader panicked"))??;
        }
        self.try_exit_code().context("Missing PTY exit status")
    }

    pub fn kill(&mut self) -> Result<()> {
        if self.try_exit_code().is_none() {
            self.killer.kill().context("Killing PTY child")?;
        }
        Ok(())
    }
}

impl Drop for PtyWorker {
    fn drop(&mut self) {
        let _ = self.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::TempRepo;

    fn shell(repo: &TempRepo, unix: &str, windows: &str) -> PtySpawnConfig {
        let (program, args) = if cfg!(windows) {
            ("cmd", vec!["/d", "/v:on", "/c", windows])
        } else {
            ("sh", vec!["-c", unix])
        };
        PtySpawnConfig {
            command: CommandSpec {
                program: program.into(),
                args: args.into_iter().map(str::to_owned).collect(),
                extra_env: vec![("PREFIX".into(), "received".into())],
                rw_config_dirs: vec![],
            },
            cwd: repo.0.clone(),
            env: vec![("SUFFIX".into(), "done".into())],
            rows: 24,
            cols: 80,
        }
    }

    #[test]
    fn ansi_cell_and_color() -> Result<()> {
        let repo = TempRepo::new()?;
        let cfg = shell(&repo, r"printf '\033[31mR\033[0m'", "echo \x1b[31mR\x1b[0m");
        let (tx, rx) = mpsc::channel();
        let mut worker = PtyWorker::spawn(cfg, move || tx.send(()).unwrap(), |_| {})?;
        assert_eq!(worker.wait()?, 0);
        rx.try_recv()?;
        let parser = worker.parser();
        let parser = parser.lock().unwrap();
        let cell = parser.screen().cell(0, 0).unwrap();
        assert_eq!(cell.contents(), "R");
        assert_eq!(cell.fgcolor(), vt100::Color::Idx(1));
        Ok(())
    }

    #[test]
    fn interactive_input() -> Result<()> {
        let repo = TempRepo::new()?;
        let cfg = shell(
            &repo,
            r#"read line; echo "$PREFIX:$line:$SUFFIX""#,
            "set /p line=& echo !PREFIX!:!line!:!SUFFIX!",
        );
        let mut worker = PtyWorker::spawn(cfg, || {}, |_| {})?;
        worker.write_input(b"hello\r")?;
        assert_eq!(worker.wait()?, 0);
        assert!(worker
            .parser()
            .lock()
            .unwrap()
            .screen()
            .contents()
            .contains("received:hello:done"));
        Ok(())
    }

    #[test]
    fn nonzero_exit() -> Result<()> {
        let repo = TempRepo::new()?;
        let (tx, rx) = mpsc::channel();
        let mut worker = PtyWorker::spawn(
            shell(&repo, "exit 42", "exit /b 42"),
            || {},
            move |code| tx.send(code).unwrap(),
        )?;
        assert_eq!(worker.wait()?, 42);
        assert_eq!(rx.try_recv()?, 42);
        assert_eq!(worker.try_exit_code(), Some(42));
        assert_eq!(worker.wait()?, 42);
        Ok(())
    }

    #[test]
    fn timed_wait_includes_reader_drain() -> Result<()> {
        let repo = TempRepo::new()?;
        let (tx, rx) = mpsc::channel();
        let (release, hold) = mpsc::channel();
        let cfg = shell(&repo, "echo done", "echo done");
        let mut worker = PtyWorker::spawn(
            cfg,
            move || {
                let _ = hold.recv_timeout(Duration::from_secs(1));
            },
            move |_| {
                let _ = tx.send(());
            },
        )?;
        rx.recv_timeout(Duration::from_secs(3))?;
        assert_eq!(worker.wait_timeout(Duration::from_millis(40))?, None);
        release.send(())?;
        assert_eq!(worker.wait()?, 0);
        Ok(())
    }

    #[test]
    fn resize_screen() -> Result<()> {
        let repo = TempRepo::new()?;
        let mut worker =
            PtyWorker::spawn(shell(&repo, "read line", "set /p line="), || {}, |_| {})?;
        worker.resize(30, 100)?;
        assert_eq!(worker.parser().lock().unwrap().screen().size(), (30, 100));
        worker.write_input(b"end\r")?;
        assert_eq!(worker.wait()?, 0);
        Ok(())
    }
}
