//! Detached background worker subprocess (`cage __worker --job <path>`).

use crate::{
    adapter::CommandSpec,
    event::{TaskId, VerifyOutcome},
    git::{self, worktree},
    observer::verifier::{run_until_cancelled_sandboxed, DEFAULT_VERIFY_TIMEOUT},
    runner::{guard::spawn_sandboxed_worker, pty_worker::PtySpawnConfig},
    sandbox::{create_driver, default_verify_cache_dirs, prepare_sandbox_paths, SandboxPolicy},
};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

const WORKER_ROWS: u16 = 40;
const WORKER_COLS: u16 = 120;
const WORKER_POLL: Duration = Duration::from_millis(30);

fn default_verify_sandbox() -> bool {
    true
}

#[derive(Serialize, Deserialize)]
pub(crate) struct WorkerJob {
    pub id: TaskId,
    pub agent_label: String,
    pub command: CommandSpec,
    pub extra_env: Vec<(String, String)>,
    pub verify_cmd: Option<String>,
    pub verify_timeout_secs: Option<u64>,
    #[serde(default = "default_verify_sandbox")]
    pub verify_sandbox: bool,
    #[serde(default)]
    pub verify_extra_rw_paths: Vec<PathBuf>,
    pub policy: SandboxPolicy,
    pub persist_logs: bool,
    pub max_log_bytes: u64,
    pub scrollback: usize,
    pub append_log: bool,
}

pub(crate) fn write_job(ctx: &git::RepoContext, job: &WorkerJob) -> Result<PathBuf> {
    let path = worktree::worker_job_path(ctx, &job.id)?;
    fs::create_dir_all(path.parent().context("Missing locks directory")?)
        .context("Creating locks directory")?;
    let data = serde_json::to_vec_pretty(job).context("Encoding worker job")?;
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(&path)
        .with_context(|| format!("Writing worker job {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .context("Restricting worker job permissions")?;
    }
    let result = (|| {
        file.write_all(&data)?;
        file.flush()?;
        file.sync_all()
    })();
    if let Err(err) = result {
        let _ = fs::remove_file(&path);
        return Err(err).with_context(|| format!("Writing worker job {}", path.display()));
    }
    Ok(path)
}

pub(crate) fn launch_worker(
    ctx: &git::RepoContext,
    job_path: &Path,
    lease: worktree::TaskLease,
) -> Result<()> {
    let exe = std::env::current_exe().context("Locating cage binary")?;
    let mut command = Command::new(exe);
    command
        .arg("__worker")
        .arg("--job")
        .arg(job_path)
        .current_dir(&ctx.repo_root)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
        command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    let transition = worktree::lock_lifecycle(ctx)?;
    drop(lease);
    let mut child = {
        #[cfg(windows)]
        let _stdio_guard = windows_stdio::suppress_stdio_inheritance();
        command.spawn().context("Spawning detached cage worker")?
    };
    let stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Detached worker has no startup handshake pipe");
        }
    };
    let mut stdout = BufReader::new(stdout);
    let mut line = String::new();
    let read = (|| -> Result<()> {
        stdout.read_line(&mut line)?;
        drop(transition);
        if line.trim_end() == "LEASED" {
            line.clear();
            stdout.read_line(&mut line)?;
        }
        Ok(())
    })();
    if let Err(err) = read {
        let _ = child.kill();
        let _ = child.wait();
        return Err(err).context("Reading worker startup handshake");
    }
    let line = line.trim_end_matches(['\r', '\n']);
    if line == "OK" {
        // A dashboard can launch many follow-ups before it exits. Reap each
        // worker without tying its lifetime to the terminal.
        #[cfg(unix)]
        let _ = std::thread::Builder::new()
            .name("worker-reaper".into())
            .spawn(move || child.wait());
        return Ok(());
    }
    if let Some(message) = line.strip_prefix("ERR:") {
        let _ = child.wait();
        bail!("{message}");
    }
    let _ = child.kill();
    let _ = child.wait();
    bail!("Worker startup handshake failed: {}", line.trim());
}

fn write_handshake(line: &str) {
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(line.as_bytes());
    let _ = stdout.flush();
}

fn single_line(message: &str) -> String {
    message.replace(['\r', '\n'], " ")
}

#[cfg(unix)]
fn worker_signals() -> Result<Arc<AtomicBool>> {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let terminate = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(SIGTERM, Arc::clone(&terminate))
        .context("Registering worker termination handler")?;
    // Terminal signals must not cancel a detached task.
    let flag = Arc::new(AtomicBool::new(false));
    for signal in [SIGHUP, SIGINT] {
        let _ = signal_hook::flag::register(signal, Arc::clone(&flag))
            .context("Registering worker signal handler")?;
    }
    Ok(terminate)
}

#[cfg(not(unix))]
fn worker_signals() -> Result<Arc<AtomicBool>> {
    Ok(Arc::new(AtomicBool::new(false)))
}

#[cfg(windows)]
mod windows_stdio {
    use std::sync::{Mutex, MutexGuard};
    use windows_sys::Win32::Foundation::{
        GetHandleInformation, SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT,
        INVALID_HANDLE_VALUE,
    };

    const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
    const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
    const STD_ERROR_HANDLE: u32 = (-12i32) as u32;
    const STD_HANDLES: [u32; 3] = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];

    // windows-sys gates GetStdHandle on Win32_System_Console.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(n_std_handle: u32) -> HANDLE;
    }

    static LOCK: Mutex<()> = Mutex::new(());

    pub(super) struct InheritGuard {
        _lock: MutexGuard<'static, ()>,
        restored: Vec<HANDLE>,
    }

    /// Temporarily clears `HANDLE_FLAG_INHERIT` on the current process's stdio handles so a
    /// detached worker spawned via `Command` does not keep the caller's stdout/stderr pipes open.
    pub(super) fn suppress_stdio_inheritance() -> InheritGuard {
        let lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let restored = clear_stdio_inherit_flags();
        InheritGuard {
            _lock: lock,
            restored,
        }
    }

    /// Prevents child processes spawned by `__worker` from inheriting its handshake pipe.
    pub(super) fn disable_stdio_inheritance_permanently() {
        let _lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = clear_stdio_inherit_flags();
    }

    fn clear_stdio_inherit_flags() -> Vec<HANDLE> {
        let mut cleared = Vec::with_capacity(STD_HANDLES.len());
        for id in STD_HANDLES {
            // SAFETY: GetStdHandle and Get/SetHandleInformation operate on valid process handles;
            // null and INVALID_HANDLE_VALUE are filtered out before inspecting or modifying flags.
            unsafe {
                let handle = GetStdHandle(id);
                if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                    continue;
                }
                let mut flags = 0u32;
                if GetHandleInformation(handle, &mut flags) != 0
                    && (flags & HANDLE_FLAG_INHERIT) != 0
                    && SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) != 0
                {
                    cleared.push(handle);
                }
            }
        }
        cleared
    }

    #[cfg(test)]
    pub(super) fn stdio_inherit_flags() -> Vec<(HANDLE, bool)> {
        let mut out = Vec::with_capacity(STD_HANDLES.len());
        for id in STD_HANDLES {
            // SAFETY: GetStdHandle and GetHandleInformation are read-only queries on process stdio.
            unsafe {
                let handle = GetStdHandle(id);
                if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                    continue;
                }
                let mut flags = 0u32;
                if GetHandleInformation(handle, &mut flags) != 0 {
                    out.push((handle, (flags & HANDLE_FLAG_INHERIT) != 0));
                }
            }
        }
        out
    }

    impl Drop for InheritGuard {
        fn drop(&mut self) {
            for &handle in &self.restored {
                // SAFETY: each saved handle was valid and inheritable when captured.
                unsafe {
                    let _ = SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT);
                }
            }
        }
    }
}

#[doc(hidden)]
pub fn run_worker_command(args: &[OsString]) -> Result<()> {
    #[cfg(windows)]
    windows_stdio::disable_stdio_inheritance_permanently();
    let terminate = worker_signals()?;
    let mut handshake_ok = false;
    let result = run_worker_inner(args, &mut handshake_ok, &terminate);
    if let Err(error) = &result {
        if !handshake_ok {
            write_handshake(&format!("ERR:{}\n", single_line(&format!("{error:#}"))));
        }
    }
    result
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic")
}

fn run_worker_inner(
    args: &[OsString],
    handshake_ok: &mut bool,
    terminate: &AtomicBool,
) -> Result<()> {
    let [flag, path] = args else {
        bail!("Expected __worker --job <path>");
    };
    ensure!(
        flag == std::ffi::OsStr::new("--job"),
        "Expected __worker --job <path>"
    );
    let job_path = PathBuf::from(path);
    let data = fs::read(&job_path)
        .with_context(|| format!("Reading worker job {}", job_path.display()))?;
    fs::remove_file(&job_path)
        .with_context(|| format!("Removing worker job {}", job_path.display()))?;
    let job: WorkerJob = serde_json::from_slice(&data).context("Parsing worker job")?;
    let ctx = git::discover(&job.policy.repo_root).context("Discovering repository for worker")?;
    let lease = worktree::acquire_worker_lease(&ctx, &job.id)?;
    write_handshake("LEASED\n");
    let id = job.id.clone();
    let cancelled =
        || terminate.load(Ordering::Acquire) || worktree::stop_sentinel_exists(&ctx, &id);
    let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_job(&ctx, job, handshake_ok, &cancelled)
    })) {
        Ok(result) => result,
        Err(payload) => Err(anyhow::anyhow!(
            "Worker panicked: {}",
            panic_message(payload.as_ref())
        )),
    };
    // Keep potentially slow temporary file cleanup under the task lease only.
    let cleanup = worktree::cleanup_task_tmp_dir(&ctx, &id);
    let result = result.and(cleanup);
    // No stop request can slip between this final check and lease release.
    let transition = worktree::lock_lifecycle(&ctx)?;
    if cancelled() {
        let killed = worktree::record_task_killed(&ctx, &id);
        worktree::remove_stop_sentinel(&ctx, &id)?;
        killed?;
    }
    if let Err(ref err) = result {
        if *handshake_ok {
            worktree::record_task_error(&ctx, &id, &format!("{err:#}"))?;
        }
    }
    drop(lease);
    drop(transition);
    worktree::sweep_orphan_tmp_files(&ctx);
    result
}

pub(crate) fn push_tmp_env(env: &mut Vec<(String, String)>, tmp_dir: Option<&Path>) {
    let Some(tmp) = tmp_dir else {
        return;
    };
    let value = tmp.to_string_lossy().into_owned();
    #[cfg(unix)]
    env.push(("TMPDIR".into(), value));
    #[cfg(windows)]
    {
        env.push(("TEMP".into(), value.clone()));
        env.push(("TMP".into(), value));
    }
}

fn run_job(
    ctx: &git::RepoContext,
    mut job: WorkerJob,
    handshake_ok: &mut bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    let id = &job.id;
    let record =
        worktree::load_metadata(ctx, id)?.with_context(|| format!("Unknown task '{id}'"))?;
    ensure!(
        record.id == *id && record.path == job.policy.worktree_path,
        "Mismatched worker metadata"
    );
    let race = job
        .extra_env
        .iter()
        .any(|(key, _)| key == "CAGE_RACE_AGENT");
    let acknowledge_start = |verify_cmd| -> Result<()> {
        worktree::mark_run_started(
            ctx,
            id,
            job.agent_label,
            verify_cmd,
            job.verify_timeout_secs,
            race,
        )?;
        write_handshake("OK\n");
        *handshake_ok = true;
        Ok(())
    };
    if cancelled() {
        // A stop during handoff belongs to this attempt, even on resume.
        return acknowledge_start(job.verify_cmd);
    }
    let sink: Option<Box<dyn Write + Send>> = if job.persist_logs {
        Some(Box::new(worktree::open_log_writer(
            ctx,
            id,
            job.max_log_bytes,
            job.append_log,
        )?))
    } else {
        None
    };
    push_tmp_env(&mut job.extra_env, job.policy.tmp_dir.as_deref());
    let verify_env = if job.verify_cmd.is_some() {
        job.command
            .extra_env
            .iter()
            .chain(&job.extra_env)
            .cloned()
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let driver = create_driver(job.policy.disabled);
    let actual_tier = driver.tier();
    let cfg = PtySpawnConfig {
        command: job.command,
        cwd: job.policy.worktree_path.clone(),
        env: job.extra_env,
        rows: WORKER_ROWS,
        cols: WORKER_COLS,
        scrollback: job.scrollback,
    };
    if cancelled() {
        return acknowledge_start(job.verify_cmd);
    }
    let (mut worker, mut guard) =
        spawn_sandboxed_worker(cfg, driver.as_ref(), &job.policy, sink, || {}, |_| {})
            .with_context(|| format!("Starting task {id}"))?;
    acknowledge_start(job.verify_cmd.clone())?;
    let _ = worktree::record_task_sandbox_tier(ctx, id, actual_tier);
    let code = loop {
        if cancelled() {
            let stopped = guard.terminate();
            let killed = worker.kill();
            let waited = worker.wait_timeout(Duration::from_secs(1));
            stopped.context("Stopping task process tree")?;
            if waited?.is_none() && worker.try_exit_code().is_none() {
                killed.context("Stopping PTY child")?;
                bail!("Timed out reaping PTY child");
            }
            return Ok(());
        }
        let exited = worker.wait_timeout(WORKER_POLL)?;
        if worker.try_exit_code().is_some() {
            // Stop any grandchild holding ConPTY open before waiting for reader drain.
            let _ = guard.terminate();
        }
        if let Some(code) = exited {
            break code;
        }
    };
    guard.terminate()?;
    if cancelled() {
        return Ok(());
    }
    let verify = job.verify_cmd.filter(|_| code == 0);
    worktree::record_task_running_exit(ctx, id, code, verify.is_some())?;
    if let Some(command) = verify {
        let timeout = job
            .verify_timeout_secs
            .map(Duration::from_secs)
            .unwrap_or(DEFAULT_VERIFY_TIMEOUT);
        let verify_policy = SandboxPolicy {
            extra_rw_paths: job.verify_extra_rw_paths,
            disabled: job.policy.disabled || !job.verify_sandbox,
            ..job.policy
        };
        let (outcome, fingerprint) = verify_task(
            &record,
            verify_policy,
            &command,
            &verify_env,
            timeout,
            cancelled,
        )
        .unwrap_or_else(verification_error);
        if !cancelled() {
            worktree::record_verification_result(ctx, id, outcome, fingerprint)?;
        }
    }
    Ok(())
}

pub(crate) fn verification_error(error: anyhow::Error) -> (VerifyOutcome, Option<String>) {
    (
        VerifyOutcome::Failed {
            exit_code: -1,
            output: format!("{error:#}"),
        },
        None,
    )
}

pub(crate) fn verify_task(
    record: &worktree::WorktreeRecord,
    mut policy: SandboxPolicy,
    command: &str,
    env: &[(String, String)],
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Result<(VerifyOutcome, Option<String>)> {
    if !policy.disabled {
        policy
            .extra_rw_paths
            .extend(default_verify_cache_dirs(&policy));
        prepare_sandbox_paths(&policy, &[]).context("Preparing verification sandbox")?;
    }
    let before = worktree::verification_fingerprint(record)
        .context("Capturing worktree before verification")?;
    let driver = create_driver(policy.disabled);
    let outcome = run_until_cancelled_sandboxed(
        &policy.worktree_path,
        command,
        env,
        timeout,
        cancelled,
        Some((driver.as_ref(), &policy)),
    );
    if cancelled() || !matches!(outcome, VerifyOutcome::Passed { .. }) {
        return Ok((outcome, None));
    }
    // A successful command may itself change files that accept would snapshot.
    let after = worktree::verification_fingerprint(record)
        .context("Checking worktree after verification")?;
    if before != after {
        return Ok((VerifyOutcome::Stale, None));
    }
    Ok((outcome, Some(before)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_errors_are_single_line() {
        assert_eq!(single_line("bad\nnews\rhere"), "bad news here");
    }

    #[cfg(windows)]
    #[test]
    fn windows_stdio_guard_clears_and_restores_inherit_flags() {
        let before = windows_stdio::stdio_inherit_flags();
        {
            let _guard = windows_stdio::suppress_stdio_inheritance();
            for (_, inheritable) in windows_stdio::stdio_inherit_flags() {
                assert!(!inheritable, "stdio handle remained inheritable");
            }
        }
        assert_eq!(windows_stdio::stdio_inherit_flags(), before);
    }
}
