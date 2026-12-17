use crate::adapter::CommandSpec;
use anyhow::{anyhow, ensure, Context, Result};
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use std::{
    collections::VecDeque,
    io::{ErrorKind, Read, Write},
    path::PathBuf,
    sync::{mpsc, Arc, Condvar, Mutex},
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
    pub initial_output: Vec<u8>,
}

struct WriteQueue {
    dsr: VecDeque<Vec<u8>>,
    user: VecDeque<Vec<u8>>,
    dsr_answered: bool,
    closed: bool,
}

#[derive(Clone)]
struct InputChannel {
    state: Arc<(Mutex<WriteQueue>, Condvar)>,
}

impl InputChannel {
    fn new() -> Self {
        Self {
            state: Arc::new((
                Mutex::new(WriteQueue {
                    dsr: VecDeque::new(),
                    user: VecDeque::new(),
                    dsr_answered: false,
                    closed: false,
                }),
                Condvar::new(),
            )),
        }
    }

    fn send_dsr(&self, bytes: Vec<u8>) {
        let (lock, cvar) = &*self.state;
        let mut queue = lock.lock().unwrap_or_else(|e| e.into_inner());
        if !queue.closed {
            queue.dsr.push_back(bytes);
            queue.dsr_answered = true;
            cvar.notify_all();
        }
    }

    fn send_user(&self, bytes: Vec<u8>) -> Result<()> {
        let (lock, cvar) = &*self.state;
        let mut queue = lock.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(!queue.closed, "PTY input writer stopped");
        queue.user.push_back(bytes);
        cvar.notify_all();
        Ok(())
    }

    fn close(&self) {
        let (lock, cvar) = &*self.state;
        let mut queue = lock.lock().unwrap_or_else(|e| e.into_inner());
        queue.closed = true;
        cvar.notify_all();
    }
}

fn run_writer(mut writer: impl Write, input: InputChannel, dsr_grace: Duration) {
    let dsr_deadline = Instant::now() + dsr_grace;
    let (lock, cvar) = &*input.state;
    loop {
        let bytes = {
            let mut queue = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(reply) = queue.dsr.pop_front() {
                    break Some(reply);
                }
                if queue.closed {
                    break None;
                }
                if !queue.user.is_empty() {
                    // On Windows, portable-pty 0.9 enables PSEUDOCONSOLE_INHERIT_CURSOR;
                    // let the initial ESC[6n reply reach ConPTY before early user input.
                    if !queue.dsr_answered {
                        let remaining = dsr_deadline.saturating_duration_since(Instant::now());
                        if !remaining.is_zero() {
                            let (next, _) = cvar
                                .wait_timeout(queue, remaining)
                                .unwrap_or_else(|e| e.into_inner());
                            queue = next;
                            continue;
                        }
                    }
                    break queue.user.pop_front();
                }
                queue = cvar.wait(queue).unwrap_or_else(|e| e.into_inner());
            }
        };
        let Some(bytes) = bytes else {
            break;
        };
        if writer
            .write_all(&bytes)
            .and_then(|_| writer.flush())
            .is_err()
        {
            input.close();
            break;
        }
    }
}

/// Tracks `ESC [ 6 n` (DSR cursor-position query) across read chunk boundaries.
#[derive(Default)]
struct DsrScanner {
    matched: usize,
}

impl DsrScanner {
    const QUERY: &'static [u8] = b"\x1b[6n";

    fn advance(&mut self, byte: u8) -> bool {
        if byte == Self::QUERY[self.matched] {
            self.matched += 1;
            if self.matched == Self::QUERY.len() {
                self.matched = 0;
                return true;
            }
        } else {
            self.matched = usize::from(byte == Self::QUERY[0]);
        }
        false
    }
}

fn process_chunk(
    chunk: &[u8],
    parser: &Arc<Mutex<vt100::Parser>>,
    scanner: &mut DsrScanner,
    on_dsr: &impl Fn(Vec<u8>),
) -> Result<()> {
    let mut start = 0;
    for (idx, &byte) in chunk.iter().enumerate() {
        if scanner.advance(byte) {
            let end = idx + 1;
            let (row, col) = {
                let mut guard = parser
                    .lock()
                    .map_err(|_| anyhow!("PTY parser lock poisoned"))?;
                guard.process(&chunk[start..end]);
                guard.screen().cursor_position()
            };
            on_dsr(format!("\x1b[{};{}R", row + 1, col + 1).into_bytes());
            start = end;
        }
    }
    if start < chunk.len() {
        parser
            .lock()
            .map_err(|_| anyhow!("PTY parser lock poisoned"))?
            .process(&chunk[start..]);
    }
    Ok(())
}

pub struct PtyWorker {
    master: Option<Box<dyn MasterPty + Send>>,
    input: Option<InputChannel>,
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
    on_dsr: impl Fn(Vec<u8>),
    on_dirty: impl Fn(),
    mut sink: Option<Box<dyn Write + Send>>,
) -> Result<Option<u8>> {
    let mut last_byte = None;
    let mut scanner = DsrScanner::default();
    let mut buf = [0u8; 4096];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => return Ok(last_byte),
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e).context("Reading PTY output"),
        };
        process_chunk(&buf[..n], &parser, &mut scanner, &on_dsr)?;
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
        let writer = pair.master.take_writer().context("Opening PTY writer")?;
        // A paste can exceed the kernel input buffer, and Windows ConPTY needs
        // an active writer to answer ESC[6n cursor-position queries on startup.
        let input = InputChannel::new();
        let writer_input = input.clone();
        let dsr_grace = if cfg!(windows) {
            Duration::from_millis(200)
        } else {
            Duration::ZERO
        };
        thread::Builder::new()
            .name("pty-write".into())
            .spawn(move || run_writer(writer, writer_input, dsr_grace))
            .context("Starting PTY writer")?;
        let mut cmd = CommandBuilder::new(&cfg.command.program);
        cmd.args(cfg.command.args);
        cmd.cwd(cfg.cwd);
        for (key, value) in cfg.command.extra_env.into_iter().chain(cfg.env) {
            cmd.env(key, value);
        }
        let mut child = pair
            .slave
            .spawn_command(cmd)
            .inspect_err(|_| input.close())
            .with_context(|| format!("Starting {} in PTY", cfg.command.program))?;
        drop(pair.slave);
        let pid = child.process_id();
        let mut killer = child.clone_killer();
        let mut parser = vt100::Parser::new(cfg.rows, cfg.cols, cfg.scrollback);
        if !cfg.initial_output.is_empty() {
            parser.process(&cfg.initial_output);
        }
        let parser = Arc::new(Mutex::new(parser));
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
                input.close();
            })
            .context("Starting PTY waiter")?;
        let dsr_input = input.clone();
        let mut worker = Self {
            master: Some(pair.master),
            input: Some(input),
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
                .spawn(move || {
                    read_output(
                        reader,
                        output,
                        move |reply| dsr_input.send_dsr(reply),
                        on_dirty,
                        sink,
                    )
                })
                .context("Starting PTY reader")?,
        );
        Ok(worker)
    }

    pub fn parser(&self) -> Arc<Mutex<vt100::Parser>> {
        Arc::clone(&self.parser)
    }

    fn close_input(&mut self) {
        if let Some(input) = self.input.take() {
            input.close();
        }
    }

    pub fn write_input(&self, bytes: impl Into<Vec<u8>>) -> Result<()> {
        self.input
            .as_ref()
            .context("PTY closed")?
            .send_user(bytes.into())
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
            self.close_input();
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
            match self.killer.kill() {
                Ok(()) => {}
                // portable-pty 0.9.0 inverts TerminateProcess's non-zero success check on Windows.
                #[cfg(windows)]
                Err(err) if err.raw_os_error() == Some(0) => {}
                Err(err) => return Err(err).context("Killing PTY child"),
            }
        }
        Ok(())
    }
}

impl Drop for PtyWorker {
    fn drop(&mut self) {
        let _ = self.kill();
        self.close_input();
        self.master.take();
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
            initial_output: Vec::new(),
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
        read_output(data.as_slice(), parser, |_| {}, || {}, Some(Box::new(sink)))?;
        let flushes = rx.iter().collect::<Vec<_>>();
        assert!(flushes.len() > 1);
        assert_eq!(flushes.last(), Some(&data));
        Ok(())
    }

    #[test]
    fn dsr_queries_reply_with_cursor_position_across_chunks() -> Result<()> {
        struct SplitReader<'a>(&'a [&'a [u8]]);
        impl Read for SplitReader<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let Some((first, rest)) = self.0.split_first() else {
                    return Ok(0);
                };
                self.0 = rest;
                let n = first.len().min(buf.len());
                buf[..n].copy_from_slice(&first[..n]);
                Ok(n)
            }
        }
        let _repo = TempRepo::new()?;
        let parser = Arc::new(Mutex::new(vt100::Parser::new(24, 80, 0)));
        let replies = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&replies);
        let chunks: &[&[u8]] = &[b"\x1b[6n", b"abc\r\nxy\x1b", b"[6n\x1b\x1b[6n"];
        read_output(
            SplitReader(chunks),
            parser,
            move |reply| recorded.lock().unwrap().push(reply),
            || {},
            None,
        )?;
        assert_eq!(
            *replies.lock().unwrap(),
            vec![
                b"\x1b[1;1R".to_vec(),
                b"\x1b[2;3R".to_vec(),
                b"\x1b[2;3R".to_vec()
            ]
        );
        Ok(())
    }

    #[test]
    fn writer_prioritizes_dsr_reply_before_early_user_input() -> Result<()> {
        let _repo = TempRepo::new()?;
        let input = InputChannel::new();
        let writer_input = input.clone();
        let (tx, rx) = mpsc::channel();
        struct ChannelWriter(mpsc::Sender<Vec<u8>>);
        impl Write for ChannelWriter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.send(buf.to_vec()).unwrap();
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let handle = thread::spawn(move || {
            run_writer(ChannelWriter(tx), writer_input, Duration::from_millis(200));
        });
        input.send_user(b"hello\r".to_vec())?;
        thread::sleep(Duration::from_millis(10));
        input.send_dsr(b"\x1b[1;1R".to_vec());
        assert_eq!(rx.recv_timeout(Duration::from_secs(1))?, b"\x1b[1;1R");
        assert_eq!(rx.recv_timeout(Duration::from_secs(1))?, b"hello\r");
        input.close();
        handle.join().unwrap();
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
