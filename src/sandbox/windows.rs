//! Windows Win32 Job Object process-tree isolation driver.

use super::{
    is_windows_missing_pid, DisabledGuard, SandboxDriver, SandboxGuard, SandboxPolicy, SandboxTier,
};
use crate::adapter::CommandSpec;
use anyhow::{Context, Result};
use std::{io, mem, ptr};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::{
        JobObjects::{
            AssignProcessToJobObject, JobObjectExtendedLimitInformation, SetInformationJobObject,
            TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
            PROCESS_TERMINATE,
        },
    },
};

// windows-sys gates this one binding on Win32_Security. An anonymous job
// needs neither SECURITY_ATTRIBUTES nor a name, so both pointers are null.
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateJobObjectW(attributes: *const std::ffi::c_void, name: *const u16) -> HANDLE;
}

#[derive(Default)]
pub struct WindowsSandboxDriver;

impl WindowsSandboxDriver {
    pub fn new() -> Self {
        Self
    }
}

fn create_job_guard(pid: Option<u32>) -> Result<Box<dyn SandboxGuard>> {
    // SAFETY: null pointers request default security and an anonymous job.
    let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    if job.is_null() {
        return Err(io::Error::last_os_error()).context("Creating sandbox job");
    }
    let guard = WindowsJobGuard { job };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: the guard owns the job and the pointer matches the information class and size.
    checked(unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            ptr::from_ref(&limits).cast(),
            mem::size_of_val(&limits) as u32,
        )
    })
    .context("Setting kill-on-close for sandbox job")?;
    if let Some(pid) = pid {
        if !guard.assign(pid)? {
            return Ok(Box::new(DisabledGuard));
        }
    }
    Ok(Box::new(guard))
}

pub(crate) fn process_tree_guard(pid: u32) -> Result<Box<dyn SandboxGuard>> {
    create_job_guard(Some(pid))
}

impl SandboxDriver for WindowsSandboxDriver {
    fn tier(&self) -> SandboxTier {
        SandboxTier::ProcessTreeOnly
    }

    fn wrap_command(&self, cmd: &CommandSpec, _: &SandboxPolicy) -> Result<CommandSpec> {
        Ok(cmd.clone())
    }

    fn attach_guard(&self, pid: Option<u32>, _: &SandboxPolicy) -> Result<Box<dyn SandboxGuard>> {
        create_job_guard(pid)
    }
}

fn checked(success: i32) -> io::Result<()> {
    if success == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

struct WindowsJobGuard {
    job: HANDLE,
}

// SAFETY: the job is exclusively owned and Win32 handles have no thread affinity.
unsafe impl Send for WindowsJobGuard {}

impl WindowsJobGuard {
    fn assign(&self, pid: u32) -> Result<bool> {
        const STILL_ACTIVE: u32 = 259;
        // SAFETY: OpenProcess returns an owned handle or null. Capture errors
        // before closing the temporary handle on both assignment paths.
        unsafe {
            let access = PROCESS_SET_QUOTA | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION;
            let process = OpenProcess(access, 0, pid);
            if process.is_null() {
                let err = io::Error::last_os_error();
                if is_windows_missing_pid(err.raw_os_error()) {
                    return Ok(false);
                }
                return Err(err).context("Opening PTY process");
            }
            if let Err(err) = checked(AssignProcessToJobObject(self.job, process)) {
                let mut code = 0;
                let exited = GetExitCodeProcess(process, &mut code) != 0 && code != STILL_ACTIVE;
                let _ = CloseHandle(process);
                // ERROR_INVALID_PARAMETER only establishes a missing PID at OpenProcess.
                if exited {
                    return Ok(false);
                }
                return Err(err).context("Assigning PTY process to sandbox job");
            }
            checked(CloseHandle(process)).context("Closing PTY process handle")?;
            Ok(true)
        }
    }
}

impl SandboxGuard for WindowsJobGuard {
    fn terminate(&mut self) -> Result<()> {
        let job = mem::replace(&mut self.job, ptr::null_mut());
        if job.is_null() {
            return Ok(());
        }
        // SAFETY: taking the handle guarantees one close, even if termination fails.
        unsafe {
            let stopped = checked(TerminateJobObject(job, 1));
            let closed = checked(CloseHandle(job));
            stopped.context("Terminating sandbox job")?;
            closed.context("Closing sandbox job")
        }
    }
}

impl Drop for WindowsJobGuard {
    fn drop(&mut self) {
        let _ = self.terminate();
    }
}
