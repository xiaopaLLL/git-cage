pub mod hydrate;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

use crate::adapter::CommandSpec;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    fmt, fs,
    path::{Path, PathBuf},
};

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

pub fn should_auto_approve(tier: SandboxTier, unsafe_auto_approve: bool) -> bool {
    tier == SandboxTier::OsFilesystem || unsafe_auto_approve
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn is_windows_process_gone(raw_os_error: Option<i32>, exited: bool) -> bool {
    // OpenProcess reports ERROR_INVALID_PARAMETER once the PID has vanished.
    exited || raw_os_error == Some(87)
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn seatbelt_profile_filename(worktree_id: &str, pid: u32, seq: u64) -> String {
    format!("cage-seatbelt-{worktree_id}-{pid}-{seq}.sb")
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

    fn attach_guard_for(
        &self,
        pid: Option<u32>,
        policy: &SandboxPolicy,
        _wrapped_cmd: &CommandSpec,
    ) -> Result<Box<dyn SandboxGuard>> {
        self.attach_guard(pid, policy)
    }

    fn discard_wrapped(&self, _wrapped_cmd: &CommandSpec, _policy: &SandboxPolicy) {}
}

fn cage_namespaces(git: &Path) -> [PathBuf; 2] {
    [
        git.join("refs").join("heads").join("cage"),
        git.join("logs").join("refs").join("heads").join("cage"),
    ]
}

fn resolved(path: &Path) -> PathBuf {
    crate::git::canonicalize_path(path).unwrap_or_else(|_| path.to_owned())
}

fn protected_home(path: &Path) -> bool {
    ["HOME", "USERPROFILE"]
        .into_iter()
        .filter_map(std::env::var_os)
        .filter(|home| !home.is_empty())
        .map(|home| resolved(Path::new(&home)))
        // Creating a nested config directory must not create a missing home.
        .any(|home| path == home || (path.starts_with(&home) && !home.is_dir()))
}

pub fn resolve_config_rw_dir(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        return Ok(path.to_owned());
    }
    if let Ok(rest) = path.strip_prefix("~") {
        if rest.as_os_str().is_empty() {
            bail!("Adapter rw_config_dirs cannot grant access to the entire home directory (~)");
        }
        let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let home = std::env::var_os(key)
            .map(PathBuf::from)
            .filter(|home| home.is_absolute())
            .with_context(|| {
                format!(
                    "Expanding rw_config_dirs entry '{}': {key} must be set to an absolute path",
                    path.display()
                )
            })?;
        return Ok(home.join(rest));
    }
    bail!(
        "Adapter rw_config_dirs entry '{}' must be an absolute path or start with ~/",
        path.display()
    )
}

pub fn prepare_sandbox_paths(policy: &SandboxPolicy, adapter_rw_dirs: &[PathBuf]) -> Result<()> {
    let dirs = adapter_rw_dirs
        .iter()
        .map(|dir| resolve_config_rw_dir(dir))
        .collect::<Result<Vec<_>>>()?;
    if policy.disabled {
        return Ok(());
    }
    for path in cage_namespaces(&policy.git_common_dir) {
        fs::create_dir_all(&path)
            .with_context(|| format!("Creating Git namespace {}", path.display()))?;
    }
    for path in dirs {
        if covers_repo(&path, policy)
            || protected_home(&resolved(&path))
            || path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            || path
                .try_exists()
                .with_context(|| format!("Checking adapter path {}", path.display()))?
        {
            continue;
        }
        fs::create_dir_all(&path)
            .with_context(|| format!("Creating adapter directory {}", path.display()))?;
    }
    Ok(())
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
    ];
    paths.extend(cage_namespaces(git));
    paths.extend_from_slice(&policy.extra_rw_paths);
    let mut seen = std::collections::HashSet::new();
    // Extra paths and aliases must not reopen the shared refs or reflogs.
    let git = resolved(git);
    let namespaces = cage_namespaces(&git);
    let refs = git.join("refs");
    let logs = git.join("logs");
    paths.retain(|path| {
        let target = resolved(path);
        path != &policy.repo_root
            && target != git
            && !protected_home(&target)
            && (!(target.starts_with(&refs) || target.starts_with(&logs))
                || namespaces.iter().any(|dir| target.starts_with(dir)))
            && seen.insert(path.clone())
    });
    paths
}

fn covers_repo(path: &Path, policy: &SandboxPolicy) -> bool {
    // A recursive grant on a temp directory containing the repository would
    // also make the main checkout writable. Check aliases such as /private/tmp.
    let target = resolved(path);
    resolved(&policy.repo_root).starts_with(&target)
        || resolved(&policy.git_common_dir).starts_with(&target)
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

pub(crate) struct DisabledGuard;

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

// Verification needs only the platform process guard, with no command wrapping
// or filesystem grants. The native driver owns descendant discovery and reaping.
pub(crate) fn attach_process_tree(pid: u32) -> Result<Box<dyn SandboxGuard>> {
    #[cfg(target_os = "linux")]
    {
        Ok(linux::process_tree_guard(pid))
    }
    #[cfg(target_os = "macos")]
    {
        Ok(macos::process_tree_guard(pid))
    }
    #[cfg(target_os = "windows")]
    {
        windows::process_tree_guard(pid)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        Ok(Box::new(DisabledGuard))
    }
}

pub fn detect_host_tier() -> SandboxTier {
    create_driver(false).tier()
}

#[doc(hidden)]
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
            policy.git_common_dir.clone(),
            policy.git_common_dir.join("refs"),
            policy.git_common_dir.join("refs").join("heads"),
            policy.git_common_dir.join("logs"),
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
            git.join("refs").join("heads").join("cage"),
            git.join("logs").join("refs").join("heads").join("cage"),
            extra,
        ]);
        let paths = compute_rw_paths(&policy);
        assert_eq!(paths, expected);
        assert!(!paths.contains(&git.join("refs")));
        assert!(!paths.contains(&git.join("logs")));
        Ok(())
    }

    #[test]
    fn config_dirs_require_absolute_or_home_paths() -> Result<()> {
        let repo = TempRepo::new()?;
        assert_eq!(resolve_config_rw_dir(&repo.0)?, repo.0);
        let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let home = PathBuf::from(std::env::var_os(key).context("Missing test home")?);
        assert_eq!(
            resolve_config_rw_dir(Path::new("~/subdir"))?,
            home.join("subdir")
        );
        for invalid in ["~", "settings", "./foo", "../bar", "~other"] {
            assert!(resolve_config_rw_dir(Path::new(invalid)).is_err());
        }
        Ok(())
    }

    #[test]
    fn preparation_rejects_relative_config_before_creating_directories() -> Result<()> {
        let repo = TempRepo::new()?;
        let mut policy = policy(&repo)?;
        for disabled in [false, true] {
            policy.disabled = disabled;
            let error = prepare_sandbox_paths(&policy, &[PathBuf::from("settings")]).unwrap_err();
            assert!(error
                .to_string()
                .contains("'settings' must be an absolute path or start with ~/"));
            assert!(!policy.repo_root.join("settings").exists());
        }
        Ok(())
    }

    #[test]
    fn preparation_creates_only_git_namespaces_and_selected_config_dirs() -> Result<()> {
        let repo = TempRepo::new()?;
        let mut policy = policy(&repo)?;
        let git = &policy.git_common_dir;
        let refs = git.join("refs").join("heads").join("cage");
        let logs = git.join("logs").join("refs").join("heads").join("cage");
        let config = repo.0.join(".config").join("codex");
        let file = repo.0.join(".claude.json");
        let existing = repo.0.join("single-file");
        std::fs::write(&existing, "file")?;
        let dirs = [config.clone(), file.clone(), existing.clone()];
        policy.extra_rw_paths.push(repo.0.join("unselected"));
        policy.disabled = true;
        prepare_sandbox_paths(&policy, &dirs)?;
        assert!(!refs.exists() && !logs.exists() && !config.exists());
        policy.disabled = false;
        prepare_sandbox_paths(&policy, &dirs)?;
        prepare_sandbox_paths(&policy, &dirs)?;
        assert!(refs.is_dir() && logs.is_dir() && config.is_dir());
        assert!(existing.is_file());
        assert!(!file.exists() && !repo.0.join("unselected").exists());
        Ok(())
    }

    #[test]
    fn auto_approval_requires_filesystem_isolation_or_opt_in() -> Result<()> {
        let _repo = TempRepo::new()?;
        for flag in [false, true] {
            assert!(should_auto_approve(SandboxTier::OsFilesystem, flag));
            assert_eq!(
                should_auto_approve(SandboxTier::ProcessTreeOnly, flag),
                flag
            );
            assert_eq!(should_auto_approve(SandboxTier::Disabled, flag), flag);
        }
        Ok(())
    }

    #[test]
    fn windows_fast_exit_does_not_mask_live_process_errors() -> Result<()> {
        let _repo = TempRepo::new()?;
        assert!(is_windows_process_gone(Some(87), false));
        assert!(is_windows_process_gone(Some(5), true));
        assert!(!is_windows_process_gone(Some(5), false));
        assert!(!is_windows_process_gone(Some(6), false));
        assert!(is_windows_process_gone(None, true));
        Ok(())
    }

    #[test]
    fn seatbelt_profiles_are_unique_for_repeated_launches() -> Result<()> {
        let _repo = TempRepo::new()?;
        let first = seatbelt_profile_filename("one", 42, 1);
        assert_eq!(first, "cage-seatbelt-one-42-1.sb");
        assert_ne!(first, seatbelt_profile_filename("one", 42, 2));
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
            let next = driver.wrap_command(&command, &policy)?;
            let pending = PathBuf::from(&next.args[1]);
            assert_ne!(profile_path, pending);
            assert!(driver.attach_guard(None, &policy).is_err());
            let guard = driver.attach_guard_for(None, &policy, &next)?;
            driver.discard_wrapped(&wrapped, &policy);
            assert!(!profile_path.exists());
            assert_eq!(std::fs::read_to_string(&pending)?, profile);
            drop(guard);
            assert!(!pending.exists());
            let wrapped = driver.wrap_command(&command, &policy)?;
            let profile_path = PathBuf::from(&wrapped.args[1]);
            let guard = driver.attach_guard(None, &policy)?;
            let next = driver.wrap_command(&command, &policy)?;
            let pending = PathBuf::from(&next.args[1]);
            assert_eq!(std::fs::read_to_string(&profile_path)?, profile);
            drop(guard);
            assert!(!profile_path.exists());
            assert!(pending.exists());
            drop(driver);
            assert!(!pending.exists());
        }
        Ok(())
    }
}
