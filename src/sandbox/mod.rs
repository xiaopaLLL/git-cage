pub mod hydrate;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

use anyhow::Result;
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

pub fn compute_rw_paths(policy: &SandboxPolicy) -> Vec<PathBuf> {
    let git = &policy.git_common_dir;
    let mut paths = vec![
        policy.worktree_path.clone(),
        std::env::temp_dir(),
        #[cfg(unix)]
        PathBuf::from("/tmp"),
        git.join("worktrees").join(&policy.worktree_id),
        git.join("objects"),
        git.join("refs"),
        git.join("logs"),
    ];
    paths.extend_from_slice(&policy.extra_rw_paths);
    let mut seen = std::collections::HashSet::new();
    paths.retain(|path| path != &policy.repo_root && seen.insert(path.clone()));
    paths
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn covers_repo(path: &std::path::Path, policy: &SandboxPolicy) -> bool {
    // A recursive grant on a temp directory containing the repository would
    // also make the main checkout writable. Check aliases such as /private/tmp.
    let root = policy
        .repo_root
        .canonicalize()
        .unwrap_or_else(|_| policy.repo_root.clone());
    root.starts_with(path.canonicalize().as_deref().unwrap_or(path))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn terminate_process_group(pid: u32, children: Vec<u32>) -> Result<()> {
    use anyhow::{ensure, Context};
    use std::{process::Command, thread, time::Duration};

    ensure!(pid > 1 && pid <= i32::MAX as u32, "Invalid PTY pid {pid}");
    let signal = |name: &str, targets: &[String]| -> Result<bool> {
        let mut kill = Command::new("kill");
        kill.arg(name);
        #[cfg(target_os = "linux")]
        kill.arg("--");
        // An already exited task or group is normal during guard cleanup.
        Ok(kill
            .args(targets)
            .output()
            .context("Signalling PTY processes")?
            .status
            .success())
    };
    let mut targets: Vec<_> = children.iter().map(u32::to_string).collect();
    if !targets.is_empty() {
        signal("-TERM", &targets)?;
        // Give a shell blocked in wait a chance to reap its children first.
        thread::sleep(Duration::from_millis(10));
    }
    // portable-pty starts a new session with the PTY child as group leader.
    let group = format!("-{pid}");
    targets.extend([pid.to_string(), group.clone()]);
    let sent = signal("-TERM", &targets)?;
    // kill can report failure for a missing leader even if its group survives.
    if sent || !children.is_empty() || signal("-0", &[group])? {
        thread::sleep(Duration::from_millis(50));
        signal("-KILL", &targets)?;
    }
    Ok(())
}

pub struct DisabledSandboxDriver;

struct DisabledGuard;

impl SandboxGuard for DisabledGuard {
    fn terminate(&mut self) -> Result<()> {
        Ok(())
    }
}

impl Drop for DisabledGuard {
    fn drop(&mut self) {
        let _ = self.terminate();
    }
}

impl SandboxDriver for DisabledSandboxDriver {
    fn tier(&self) -> SandboxTier {
        SandboxTier::Disabled
    }

    fn wrap_command(&self, cmd: &CommandSpec, _: &SandboxPolicy) -> Result<CommandSpec> {
        Ok(cmd.clone())
    }

    fn attach_guard(&self, _: Option<u32>, _: &SandboxPolicy) -> Result<Box<dyn SandboxGuard>> {
        Ok(Box::new(DisabledGuard))
    }
}

pub fn create_driver(disabled: bool) -> Box<dyn SandboxDriver> {
    if disabled {
        return Box::new(DisabledSandboxDriver);
    }
    #[cfg(target_os = "linux")]
    return Box::new(linux::LinuxSandboxDriver::new());
    #[cfg(target_os = "macos")]
    return Box::new(macos::MacOsSandboxDriver::new());
    #[cfg(target_os = "windows")]
    return Box::new(windows::WindowsSandboxDriver::new());
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    Box::new(DisabledSandboxDriver)
}

pub fn detect_host_tier() -> SandboxTier {
    create_driver(false).tier()
}

pub fn run_sandbox_exec_trampoline(args: &[OsString]) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        linux::run_trampoline(args)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = args;
        anyhow::bail!("__sandbox-exec trampoline is only supported on Linux")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{discover, tests::TempRepo};

    fn policy(repo: &TempRepo) -> Result<SandboxPolicy> {
        let ctx = discover(&repo.0)?;
        Ok(SandboxPolicy {
            worktree_path: ctx.worktrees_dir.join("one"),
            repo_root: ctx.repo_root,
            git_common_dir: ctx.git_common_dir,
            worktree_id: "one".into(),
            extra_rw_paths: vec![],
            disabled: false,
        })
    }

    #[test]
    fn writable_paths_preserve_order_and_exclude_main_checkout() -> Result<()> {
        let repo = TempRepo::new()?;
        let mut policy = policy(&repo)?;
        let extra = repo.0.join("cache");
        policy.extra_rw_paths = vec![
            policy.repo_root.clone(),
            policy.worktree_path.clone(),
            extra.clone(),
            extra.clone(),
        ];
        let git = &policy.git_common_dir;
        let mut expected = vec![policy.worktree_path.clone(), std::env::temp_dir()];
        #[cfg(unix)]
        if !expected.contains(&PathBuf::from("/tmp")) {
            expected.push("/tmp".into());
        }
        expected.extend([
            git.join("worktrees").join("one"),
            git.join("objects"),
            git.join("refs"),
            git.join("logs"),
            extra,
        ]);
        assert_eq!(compute_rw_paths(&policy), expected);
        Ok(())
    }

    #[test]
    fn disabled_driver_preserves_command() -> Result<()> {
        let repo = TempRepo::new()?;
        let policy = policy(&repo)?;
        let command = CommandSpec {
            program: "git".into(),
            args: vec!["status".into()],
            extra_env: vec![("LANG".into(), "C".into())],
            rw_config_dirs: vec![repo.0.clone()],
        };
        let driver = create_driver(true);
        assert_eq!(driver.tier(), SandboxTier::Disabled);
        assert_eq!(driver.wrap_command(&command, &policy)?, command);
        let mut guard = driver.attach_guard(None, &policy)?;
        guard.terminate()?;
        guard.terminate()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn seatbelt_escapes_paths_and_guard_removes_profile() -> Result<()> {
        let repo = TempRepo::new()?;
        let mut policy = policy(&repo)?;
        policy.extra_rw_paths.push(repo.0.join("a\"b\\c"));
        let profile = macos::render_seatbelt_profile(&policy);
        assert!(profile.starts_with("(version 1)\n(allow default)\n(deny file-write*)\n"));
        assert!(profile.contains(r#"a\"b\\c"#));
        let driver = macos::MacOsSandboxDriver::new();
        if driver.tier() == SandboxTier::OsFilesystem {
            let command = CommandSpec {
                program: "git".into(),
                args: vec!["status".into()],
                extra_env: vec![],
                rw_config_dirs: vec![],
            };
            let wrapped = driver.wrap_command(&command, &policy)?;
            let profile_path = PathBuf::from(&wrapped.args[1]);
            let guard = driver.attach_guard(None, &policy)?;
            assert_eq!(std::fs::read_to_string(&profile_path)?, profile);
            drop(guard);
            assert!(!profile_path.exists());
        }
        Ok(())
    }
}
