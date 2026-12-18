use super::pty_worker::{PtySpawnConfig, PtyWorker};
use crate::sandbox::{SandboxDriver, SandboxGuard, SandboxPolicy};
use anyhow::{Context, Result};
use std::sync::{Arc, Mutex};

// The PTY waiter and an explicit stop can race. Only the winner runs cleanup,
// outside the lock, so a normal exit never blocks the dashboard on signals.
#[derive(Default)]
struct TaskGuard(Arc<Mutex<Option<Box<dyn SandboxGuard>>>>);

impl TaskGuard {
    fn stop(&self) -> Result<()> {
        let guard = self.0.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut guard) = guard {
            guard.terminate()?;
        }
        Ok(())
    }
}

impl SandboxGuard for TaskGuard {
    fn terminate(&mut self) -> Result<()> {
        self.stop()
    }
}

impl Drop for TaskGuard {
    fn drop(&mut self) {
        let _ = self.terminate();
    }
}

pub(crate) fn spawn_sandboxed_worker(
    mut config: PtySpawnConfig,
    driver: &dyn SandboxDriver,
    policy: &SandboxPolicy,
    sink: Option<Box<dyn std::io::Write + Send>>,
    on_dirty: impl Fn() + Send + 'static,
    on_exit: impl Fn(i32) + Send + 'static,
) -> Result<(PtyWorker, Box<dyn SandboxGuard>)> {
    let wrapped = driver
        .wrap_command(&config.command, policy)
        .context("Wrapping sandbox command")?;
    config.command = wrapped.clone();
    let mut guard = TaskGuard::default();
    let on_child_exit = TaskGuard(Arc::clone(&guard.0));
    let mut worker = PtyWorker::spawn_with_sink(
        config,
        on_dirty,
        move |code| {
            let _ = on_child_exit.stop();
            on_exit(code);
        },
        sink,
    )
    .inspect_err(|_| {
        // Release pre-launch resources such as the Seatbelt profile.
        driver.discard_wrapped(&wrapped, policy);
    })?;
    let attached = if driver.tier() == crate::sandbox::SandboxTier::Disabled {
        // Disabling filesystem isolation must still allow signal cleanup.
        worker
            .pid()
            .context("Missing PTY process ID")
            .and_then(crate::sandbox::attach_process_tree)
    } else {
        driver.attach_guard_for(worker.pid(), policy, &wrapped)
    };
    #[cfg(target_os = "windows")]
    let attached = attached.or_else(|error| {
        if worker.try_exit_code().is_some() {
            Ok(Box::new(crate::sandbox::DisabledGuard) as Box<dyn SandboxGuard>)
        } else {
            Err(error)
        }
    });
    let attached = attached
        .inspect_err(|_| {
            let _ = worker.kill();
            driver.discard_wrapped(&wrapped, policy);
        })
        .context("Attaching sandbox guard")?;
    *guard.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(attached);
    // A short command can exit before attach_guard returns.
    if worker.try_exit_code().is_some() {
        guard.terminate()?;
    }
    Ok((worker, Box::new(guard)))
}
