use crate::adapter::CommandSpec;
use anyhow::{anyhow, ensure, Context, Result};
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use std::{
    cell::OnceCell,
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
    pub scrollback: usize,
}

pub struct PtyWorker {
    master: Option<Box<dyn MasterPty + Send>>,
    input: OnceCell<Result<mpsc::Sender<Vec<u8>>>>,
    parser: Arc<Mutex<vt100::Parser>>,
    pid: Option<u32>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    exit_code: Arc<Mutex<Option<i32>>>,
    finished: mpsc::Receiver<Result<i32>>,
    reader: Option<JoinHandle<Result<Option<u8>>>>,
    last_output_byte: Option<u8>,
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
    mut sink: Option<Box<dyn Write + Send>>,
) -> Result<Option<u8>> {
    let mut last_byte = None;
    let mut buf = [0u8; 4096];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => return Ok(last_byte),
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e).context("Reading PTY output"),
        };
        parser
            .lock()
            .map_err(|_| anyhow!("PTY parser lock poisoned"))?
            .process(&buf[..n]);
        if let Some(sink) = &mut sink {
            sink.write_all(&buf[..n]).context("Streaming PTY output")?;
            sink.flush().context("Flushing PTY output")?;
        }
        last_byte = Some(buf[n - 1]);
        on_dirty();
    }
}

impl PtyWorker {
    pub fn spawn<F, G>(cfg: PtySpawnConfig, on_dirty: F, on_exit: G) -> Result<Self>
    where
        F: Fn() + Send + 'static,
        G: Fn(i32) + Send + 'static,
    {
        Self::spawn_with_sink(cfg, on_dirty, on_exit, None)
    }

    pub fn spawn_with_sink(
        cfg: PtySpawnConfig,
        on_dirty: impl Fn() + Send + 'static,
        on_exit: impl Fn(i32) + Send + 'static,
        sink: Option<Box<dyn Write + Send>>,
    ) -> Result<Self> {
        let pair = native_pty_system()
            .openpty(size(cfg.rows, cfg.cols)?)
            .context("Opening PTY")?;
        let reader = pair
            .master
            .try_clone_reader()
            .context("Opening PTY reader")?;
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
        let parser = Arc::new(Mutex::new(vt100::Parser::new(
            cfg.rows,
            cfg.cols,
            cfg.scrollback,
        )));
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
            input: OnceCell::new(),
            parser,
            pid,
            killer,
            exit_code,
            finished,
            reader: None,
            last_output_byte: None,
        };
        worker.reader = Some(
            thread::Builder::new()
                .name("pty-read".into())
                .spawn(move || read_output(reader, output, on_dirty, sink))
                .context("Starting PTY reader")?,
        );
        Ok(worker)
    }

    pub fn parser(&self) -> Arc<Mutex<vt100::Parser>> {
        Arc::clone(&self.parser)
    }

    fn start_writer(&self) -> Result<mpsc::Sender<Vec<u8>>> {
        let mut writer = self
            .master
            .as_ref()
            .context("PTY closed")?
            .take_writer()
            .context("Opening PTY writer")?;
        // A paste can exceed the kernel input buffer. Keep writes ordered off the UI thread.
        let (input, pending) = mpsc::channel::<Vec<u8>>();
        thread::Builder::new()
            .name("pty-write".into())
            .spawn(move || {
                for bytes in pending {
                    if writer
                        .write_all(&bytes)
                        .and_then(|_| writer.flush())
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .context("Starting PTY writer")?;
        Ok(input)
    }

    pub fn write_input(&self, bytes: impl Into<Vec<u8>>) -> Result<()> {
        self.input
            .get_or_init(|| self.start_writer())
            .as_ref()
            .map_err(|error| anyhow!("{error:#}"))?
            .send(bytes.into())
            .map_err(|_| anyhow!("PTY input writer stopped"))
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
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // A failed sink can leave the child blocked on a full PTY.
                    if self
                        .reader
                        .as_ref()
                        .is_some_and(|reader| reader.is_finished())
                    {
                        self.join_reader()?;
                    }
                    return Ok(None);
                }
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
        loop {
            if let Some(code) = self.wait_timeout(Duration::from_millis(100))? {
                return Ok(code);
            }
        }
    }

    pub fn last_output_byte(&self) -> Option<u8> {
        self.last_output_byte
    }

    fn join_reader(&mut self) -> Result<()> {
        if let Some(reader) = self.reader.take() {
            self.last_output_byte = reader
                .join()
                .map_err(|_| anyhow!("PTY reader panicked"))??;
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<i32> {
        self.join_reader()?;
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
            scrollback: crate::config::DEFAULT_SCROLLBACK,
        }
    }

    #[test]
    fn scrollback_keeps_early_output() -> Result<()> {
        let repo = TempRepo::new()?;
        let cfg = shell(
            &repo,
            r#"i=1; while [ "$i" -le 120 ]; do printf 'LINE-%03d\n' "$i"; i=$((i+1)); done"#,
            "for /L %i in (1,1,120) do @(set n=00%i& echo LINE-!n:~-3!)",
        );
        let mut worker = PtyWorker::spawn(cfg, || {}, |_| {})?;
        assert_eq!(worker.wait()?, 0);
        let parser = worker.parser();
        let mut parser = parser.lock().unwrap();
        assert!(parser.screen().contents().contains("LINE-120"));
        assert!(!parser.screen().contents().contains("LINE-001"));
        parser.screen_mut().set_scrollback(4000);
        assert!(parser.screen().contents().contains("LINE-001"));
        Ok(())
    }

    #[test]
    fn streaming_flushes_each_chunk_without_parser_lock() -> Result<()> {
        struct Sink {
            parser: Arc<Mutex<vt100::Parser>>,
            data: Vec<u8>,
            flushed: mpsc::Sender<Vec<u8>>,
        }
        impl Write for Sink {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                assert!(self.parser.try_lock().is_ok());
                self.data.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                self.flushed.send(self.data.clone()).unwrap();
                Ok(())
            }
        }
        let _repo = TempRepo::new()?;
        let parser = Arc::new(Mutex::new(vt100::Parser::new(24, 80, 0)));
        let (tx, rx) = mpsc::channel();
        let sink = Sink {
            parser: Arc::clone(&parser),
            data: vec![],
            flushed: tx,
        };
        let data = b"\x1b[31mhello\x1b[0m\r\n".repeat(400);
        read_output(data.as_slice(), parser, || {}, Some(Box::new(sink)))?;
        let flushes = rx.iter().collect::<Vec<_>>();
        assert!(flushes.len() > 1);
        assert_eq!(flushes.last(), Some(&data));
        Ok(())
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

    #[cfg(unix)]
    #[test]
    fn large_paste_does_not_wait_for_child_to_read() -> Result<()> {
        let repo = TempRepo::new()?;
        let (ready, rx) = mpsc::channel();
        let mut worker = PtyWorker::spawn(
            shell(
                &repo,
                "stty raw -echo; echo ready; sleep 2; exec head -c 524288 >/dev/null",
                "",
            ),
            move || {
                let _ = ready.send(());
            },
            |_| {},
        )?;
        rx.recv_timeout(Duration::from_secs(3))?;
        let start = Instant::now();
        worker.write_input(vec![b'x'; 512 * 1024])?;
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(worker.wait_timeout(Duration::from_secs(5))?, Some(0));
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
