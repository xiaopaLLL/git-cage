//! Automatic post-exit verification runner (`--verify`).

use crate::{
    adapter::CommandSpec,
    event::VerifyOutcome,
    sandbox::{SandboxDriver, SandboxPolicy, SandboxTier},
};
use anyhow::{anyhow, bail, Context, Result};
use std::{
    collections::VecDeque,
    io::{self, Read},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

pub const DEFAULT_VERIFY_TIMEOUT: Duration = Duration::from_secs(300);
const OUTPUT_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);
const OUTPUT_LIMIT: usize = 16 * 1024;
const PERMISSION_MARKERS: &[&str] = &[
    "Permission denied",
    "Read-only file system",
    "Operation not permitted",
    "EACCES",
    "EPERM",
];
const SANDBOX_HINT: &str = "\n[cage] Hint: verification ran inside the OS write sandbox. Configure [verify].extra_rw_paths in .cage.toml or pass --unsafe-verify.";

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

fn drain_output(
    reader: thread::JoinHandle<io::Result<String>>,
    timeout: Duration,
) -> Result<String> {
    // A descendant outside the process group can still own a pipe writer.
    let start = Instant::now();
    while !reader.is_finished() {
        if start.elapsed() >= timeout {
            bail!("Timed out draining verification output after process exit");
        }
        thread::sleep(Duration::from_millis(2));
    }
    reader
        .join()
        .map_err(|_| anyhow!("Verification reader panicked"))?
        .context("Reading verification output")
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

fn spawn_command_spec(path: &Path, spec: &CommandSpec) -> Result<(Child, io::PipeReader)> {
    // A shared pipe preserves write order and lets one reader drain both streams.
    let (reader, writer) = io::pipe().context("Creating verification pipe")?;
    let mut cmd = Command::new(&spec.program);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let child = cmd
        .args(&spec.args)
        .current_dir(path)
        .envs(spec.extra_env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(writer.try_clone().context("Cloning verification pipe")?)
        .stderr(writer)
        .spawn()
        .context("Starting verification")?;
    Ok((child, reader))
}

fn append_sandbox_hint(outcome: VerifyOutcome, sandboxed: bool) -> VerifyOutcome {
    if !sandboxed {
        return outcome;
    }
    match outcome {
        VerifyOutcome::Failed {
            exit_code,
            mut output,
        } => {
            if PERMISSION_MARKERS
                .iter()
                .any(|marker| output.contains(marker))
            {
                output.push_str(SANDBOX_HINT);
            }
            VerifyOutcome::Failed { exit_code, output }
        }
        other => other,
    }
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
    sandbox: Option<(&dyn SandboxDriver, &SandboxPolicy)>,
) -> Result<VerifyOutcome> {
    if cancel() {
        bail!("Verification cancelled");
    }
    #[cfg(unix)]
    let (shell, flag) = ("sh", "-c");
    #[cfg(windows)]
    let (shell, flag) = ("cmd", "/C");
    let spec = CommandSpec {
        program: shell.into(),
        args: vec![flag.into(), command.into()],
        extra_env: env.to_vec(),
        rw_config_dirs: Vec::new(),
    };
    let active_sandbox = sandbox
        .filter(|(driver, policy)| driver.tier() == SandboxTier::OsFilesystem && !policy.disabled);
    let (wrapped, sandboxed) = match active_sandbox {
        Some((driver, policy)) => (driver.wrap_command(&spec, policy)?, true),
        None => (spec, false),
    };
    let (mut child, reader) = match spawn_command_spec(path, &wrapped) {
        Ok(pair) => pair,
        Err(err) => {
            if let Some((driver, policy)) = active_sandbox {
                driver.discard_wrapped(&wrapped, policy);
            }
            return Err(err);
        }
    };
    let attached = match active_sandbox {
        Some((driver, policy)) => driver.attach_guard_for(Some(child.id()), policy, &wrapped),
        None => crate::sandbox::attach_process_tree(child.id()),
    };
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
            if let Some((driver, policy)) = active_sandbox {
                driver.discard_wrapped(&wrapped, policy);
            }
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
    stopped.context("Stopping verification process tree")?;
    waited.context("Reaping verification")?;
    let output = drain_output(reader, OUTPUT_DRAIN_TIMEOUT)?;
    let outcome = match result {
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
    };
    Ok(append_sandbox_hint(outcome, sandboxed))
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
    run_until_cancelled_sandboxed(worktree_path, command, extra_env, timeout, cancel, None)
}

pub(crate) fn run_until_cancelled_sandboxed(
    worktree_path: &Path,
    command: &str,
    extra_env: &[(String, String)],
    timeout: Duration,
    cancel: &dyn Fn() -> bool,
    sandbox: Option<(&dyn SandboxDriver, &SandboxPolicy)>,
) -> VerifyOutcome {
    execute(worktree_path, command, extra_env, timeout, cancel, sandbox).unwrap_or_else(|err| {
        VerifyOutcome::Failed {
            exit_code: -1,
            output: format!("{err:#}"),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::TempRepo;

    #[test]
    fn inherited_pipe_does_not_block_verification_forever() -> Result<()> {
        let _repo = TempRepo::new()?;
        let (reader, writer) = io::pipe()?;
        let handle = thread::spawn(move || read_tail(reader));
        let error = drain_output(handle, Duration::from_millis(20)).unwrap_err();
        drop(writer);
        assert!(error.to_string().contains("draining verification output"));
        Ok(())
    }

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
