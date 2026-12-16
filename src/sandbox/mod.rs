pub mod hydrate;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

use anyhow::{bail, Result};
use std::ffi::OsString;

pub fn run_sandbox_exec_trampoline(_args: &[OsString]) -> Result<()> {
    bail!("__sandbox-exec trampoline is not implemented yet")
}
