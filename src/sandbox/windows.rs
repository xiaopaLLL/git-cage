//! Windows Win32 Job Object process-tree isolation driver.

use super::{SandboxDriver, SandboxGuard, SandboxPolicy, SandboxTier};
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
        Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE},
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

impl SandboxDriver for WindowsSandboxDriver {
    fn tier(&self) -> SandboxTier {
        SandboxTier::ProcessTreeOnly
    }

    fn wrap_command(&self, cmd: &CommandSpec, _: &SandboxPolicy) -> Result<CommandSpec> {
        Ok(cmd.clone())
    }

    fn attach_guard(&self, pid: Option<u32>, _: &SandboxPolicy) -> Result<Box<dyn SandboxGuard>> {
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
            guard.assign(pid)?;
        }
        Ok(Box::new(guard))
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
    fn assign(&self, pid: u32) -> Result<()> {
        // SAFETY: OpenProcess returns an owned handle or null. Capture errors
        // before closing the temporary handle on both assignment paths.
        unsafe {
            let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if process.is_null() {
                return Err(io::Error::last_os_error()).context("Opening PTY process");
            }
            let assigned = checked(AssignProcessToJobObject(self.job, process));
            let closed = checked(CloseHandle(process));
            assigned.context("Assigning PTY process to sandbox job")?;
            closed.context("Closing PTY process handle")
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
