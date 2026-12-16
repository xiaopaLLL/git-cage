pub mod hydrate;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

use anyhow::{bail, Result};
use std::ffi::OsString;

use crate::adapter::CommandSpec;
use serde::{Deserialize, Serialize};
use std::{fmt, path::PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SandboxTier {
    OsFilesystem,
    ProcessTreeOnly,
    Disabled,
}

impl fmt::Display for SandboxTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::OsFilesystem => "OS Filesystem",
            Self::ProcessTreeOnly => "Process Tree Only",
            Self::Disabled => "Disabled",
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxPolicy {
    pub worktree_path: PathBuf,
    pub repo_root: PathBuf,
    pub git_common_dir: PathBuf,
    pub worktree_id: String,
    pub extra_rw_paths: Vec<PathBuf>,
    pub disabled: bool,
}

/// Implementations must also terminate idempotently on drop.
pub trait SandboxGuard: Send {
    fn terminate(&mut self) -> Result<()>;
}

pub trait SandboxDriver: Send + Sync {
    fn tier(&self) -> SandboxTier;
    fn wrap_command(&self, cmd: &CommandSpec, policy: &SandboxPolicy) -> Result<CommandSpec>;
    fn attach_guard(
        &self,
        pid: Option<u32>,
        policy: &SandboxPolicy,
    ) -> Result<Box<dyn SandboxGuard>>;
}

pub fn detect_host_tier() -> SandboxTier {
    if cfg!(any(target_os = "linux", target_os = "macos")) {
        SandboxTier::OsFilesystem
    } else {
        SandboxTier::ProcessTreeOnly
    }
}

pub fn run_sandbox_exec_trampoline(_args: &[OsString]) -> Result<()> {
    bail!("__sandbox-exec trampoline is not implemented yet")
}
