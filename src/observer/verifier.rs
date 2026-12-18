//! Automatic post-exit verification runner (`--verify`).

use crate::event::{AppEvent, TaskId, VerifyOutcome};
use anyhow::{anyhow, bail, Context, Result};
use std::{
    collections::VecDeque,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub const DEFAULT_VERIFY_TIMEOUT: Duration = Duration::from_secs(300);
const OUTPUT_LIMIT: usize = 16 * 1024;

fn read_tail(mut reader: impl Read) -> io::Result<String> {
    let mut tail = VecDeque::with_capacity(OUTPUT_LIMIT);
    let mut buf = [0; 4096];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        tail.drain(..(tail.len() + n).saturating_sub(OUTPUT_LIMIT));
        tail.extend(&buf[..n]);
    }
    Ok(String::from_utf8_lossy(tail.make_contiguous())
        .trim()
        .to_owned())
}

fn poll_child(
    child: &mut Child,
    timeout: Duration,
    cancel: &dyn Fn() -> bool,
) -> Result<ExitStatus> {
    let started = Instant::now();
    loop {
        if cancel() {
            bail!("Verification cancelled");
        }
        if started.elapsed() >= timeout {
            bail!("Verification timed out after {}s", timeout.as_secs());
        }
        if let Some(status) = child.try_wait().context("Polling verification")? {
            return Ok(status);
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn spawn_shell(
    path: &Path,
    command: &str,
    env: &[(String, String)],
) -> Result<(Child, io::PipeReader)> {
    #[cfg(unix)]
    let (shell, flag) = ("sh", "-c");
    #[cfg(windows)]
    let (shell, flag) = ("cmd", "/C");

    // A shared pipe preserves write order and lets one reader drain both streams.
    let (reader, writer) = io::pipe().context("Creating verification pipe")?;
    let mut cmd = Command::new(shell);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let child = cmd
        .arg(flag)
        .arg(command)
        .current_dir(path)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(writer.try_clone().context("Cloning verification pipe")?)
        .stderr(writer)
        .spawn()
        .context("Starting verification")?;
    Ok((child, reader))
}

fn completed(status: ExitStatus, output: String) -> VerifyOutcome {
    if status.success() {
        let summary = output
            .lines()
            .next_back()
            .map(str::trim)
            .unwrap_or("passed (exit 0)")
            .to_owned();
        VerifyOutcome::Passed { summary }
    } else {
        VerifyOutcome::Failed {
            exit_code: status.code().unwrap_or(-1),
            output,
        }
    }
}

fn execute(
    path: &Path,
    command: &str,
    env: &[(String, String)],
    timeout: Duration,
    cancel: &dyn Fn() -> bool,
) -> Result<VerifyOutcome> {
    if cancel() {
        bail!("Verification cancelled");
    }
    let (mut child, reader) = spawn_shell(path, command, env)?;
    let attached = crate::sandbox::attach_process_tree(child.id());
    #[cfg(target_os = "windows")]
    let attached = attached.or_else(|error| -> Result<Box<dyn crate::sandbox::SandboxGuard>> {
        if child
            .try_wait()
            .context("Checking verification process exit")?
            .is_some()
        {
            Ok(Box::new(crate::sandbox::DisabledGuard))
        } else {
            Err(error)
        }
    });
    let mut guard = attached
        .inspect_err(|_| {
            let _ = child.kill();
            let _ = child.wait();
        })
        .context("Guarding verification process tree")?;
    let reader = thread::Builder::new()
        .name("verify-output".into())
        .spawn(move || read_tail(reader))
        .inspect_err(|_| {
            let _ = guard.terminate();
            let _ = child.kill();
            let _ = child.wait();
        })
        .context("Starting verification output reader")?;
    let result = poll_child(&mut child, timeout, cancel);
    // A successful shell can leave a background process holding the pipe open.
    let stopped = guard.terminate();
    if result.is_err() {
        let _ = child.kill();
    }
    let waited = child.wait();
    let output = reader
        .join()
        .map_err(|_| anyhow!("Verification reader panicked"))?
        .context("Reading verification output")?;
    stopped.context("Stopping verification process tree")?;
    waited.context("Reaping verification")?;
    Ok(match result {
        Ok(status) => completed(status, output),
        Err(error) => {
            let mut message = format!("{error:#}");
            if !output.is_empty() {
                message.push('\n');
                message.push_str(&output);
            }
            VerifyOutcome::Failed {
                exit_code: -1,
                output: message,
            }
        }
    })
}

pub fn run_verify(
    worktree_path: &Path,
    command: &str,
    extra_env: &[(String, String)],
) -> VerifyOutcome {
    run_verify_with_options(
        worktree_path,
        command,
        extra_env,
        DEFAULT_VERIFY_TIMEOUT,
        &AtomicBool::new(false),
    )
}

pub fn run_verify_with_options(
    worktree_path: &Path,
    command: &str,
    extra_env: &[(String, String)],
    timeout: Duration,
    cancel: &AtomicBool,
) -> VerifyOutcome {
    run_until_cancelled(worktree_path, command, extra_env, timeout, &|| {
        cancel.load(Ordering::Acquire)
    })
}

pub(crate) fn run_until_cancelled(
    worktree_path: &Path,
    command: &str,
    extra_env: &[(String, String)],
    timeout: Duration,
    cancel: &dyn Fn() -> bool,
) -> VerifyOutcome {
    execute(worktree_path, command, extra_env, timeout, cancel).unwrap_or_else(|err| {
        VerifyOutcome::Failed {
            exit_code: -1,
            output: format!("{err:#}"),
        }
    })
}

pub struct VerifyHandle {
    cancel: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl VerifyHandle {
    pub fn cancel_and_join(&mut self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for VerifyHandle {
    fn drop(&mut self) {
        self.cancel_and_join();
    }
}

pub fn spawn_verify(
    task_id: TaskId,
    worktree_path: PathBuf,
    command: String,
    extra_env: Vec<(String, String)>,
    timeout: Duration,
    tx: mpsc::Sender<AppEvent>,
) -> Result<VerifyHandle> {
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancel);
    let handle = thread::Builder::new()
        .name(format!("verify-{task_id}"))
        .spawn(move || {
            let outcome =
                run_verify_with_options(&worktree_path, &command, &extra_env, timeout, &flag);
            let _ = tx.send(AppEvent::VerifyFinished { task_id, outcome });
        })
        .context("Starting verification thread")?;
    Ok(VerifyHandle {
        cancel,
        handle: Some(handle),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::TempRepo;

    #[test]
    fn silent_success_and_invalid_directory() -> Result<()> {
        let repo = TempRepo::new()?;
        assert_eq!(
            run_verify(&repo.0, "exit 0", &[]),
            VerifyOutcome::Passed {
                summary: "passed (exit 0)".into()
            }
        );
        assert!(
            matches!(run_verify(&repo.0.join("gone"), "exit 0", &[]), VerifyOutcome::Failed { exit_code: -1, output } if !output.is_empty())
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn combines_streams_and_keeps_only_the_tail() -> Result<()> {
        let repo = TempRepo::new()?;
        let command = "i=0; while [ $i -lt 5000 ]; do echo abcdefghijklmnopqrstuvwxyz; i=$((i+1)); done; echo first >&2; echo last; exit 9";
        let VerifyOutcome::Failed { exit_code, output } = run_verify(&repo.0, command, &[]) else {
            panic!("expected failure")
        };
        assert_eq!(exit_code, 9);
        assert!((OUTPUT_LIMIT - 2..=OUTPUT_LIMIT).contains(&output.len()));
        assert!(output.ends_with("first\nlast"));
        Ok(())
    }
}
