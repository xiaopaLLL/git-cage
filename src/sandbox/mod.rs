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
pub(crate) fn is_windows_missing_pid(raw_os_error: Option<i32>) -> bool {
    // OpenProcess reports ERROR_INVALID_PARAMETER once the PID has vanished.
    raw_os_error == Some(87)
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
    #[serde(default)]
    pub task_id: String,
    #[serde(default)]
    pub tmp_dir: Option<PathBuf>,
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

fn effective_task_id(policy: &SandboxPolicy) -> &str {
    if policy.task_id.is_empty() {
        &policy.worktree_id
    } else {
        &policy.task_id
    }
}

fn safe_namespace_segment(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && !id.contains("..")
        && !id.contains('/')
        && !id.contains('\\')
        && !id.contains('\0')
}

fn cage_namespaces(git: &Path, task_id: &str) -> Option<[PathBuf; 2]> {
    if !safe_namespace_segment(task_id) {
        return None;
    }
    Some([
        git.join("refs").join("heads").join("cage").join(task_id),
        git.join("logs")
            .join("refs")
            .join("heads")
            .join("cage")
            .join(task_id),
    ])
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
    let task_id = effective_task_id(policy);
    let namespaces = cage_namespaces(&policy.git_common_dir, task_id)
        .with_context(|| format!("Invalid task id for sandbox Git namespace: {task_id:?}"))?;
    for path in namespaces {
        // Legacy tasks store refs/heads/cage/<id> as a file, not a directory.
        if !path
            .try_exists()
            .with_context(|| format!("Checking Git namespace {}", path.display()))?
        {
            fs::create_dir_all(&path)
                .with_context(|| format!("Creating Git namespace {}", path.display()))?;
        }
    }
    if let Some(tmp_dir) = &policy.tmp_dir {
        crate::git::worktree::ensure_private_dir(tmp_dir)?;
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
    let task_id = effective_task_id(policy);
    let mut paths = vec![policy.worktree_path.clone()];
    if let Some(tmp_dir) = &policy.tmp_dir {
        paths.push(tmp_dir.clone());
    }
    let git = resolved(&policy.git_common_dir);
    let mut git_grants = Vec::with_capacity(4);
    if safe_namespace_segment(&policy.worktree_id) {
        git_grants.push(git.join("worktrees").join(&policy.worktree_id));
    }
    git_grants.push(git.join("objects"));
    git_grants.extend(cage_namespaces(&git, task_id).into_iter().flatten());
    paths.extend_from_slice(&git_grants);
    paths.extend_from_slice(&policy.extra_rw_paths);

    // Even explicit grants and symlink aliases must respect per-task boundaries.
    let repo = resolved(&policy.repo_root);
    let cage = repo.join(".cage");
    let mut seen = std::collections::HashSet::new();
    paths.retain(|path| {
        let target = resolved(path);
        if (path.starts_with(&git) || target.starts_with(&git))
            && !git_grants.iter().any(|root| target.starts_with(root))
        {
            return false;
        }
        if (path.starts_with(&cage) || target.starts_with(&cage))
            && !(safe_namespace_segment(task_id)
                && (target.starts_with(cage.join("worktrees").join(task_id))
                    || target.starts_with(cage.join("tmp").join(task_id))))
        {
            return false;
        }
        !target
            .components()
            .any(|part| part == std::path::Component::ParentDir)
            && !repo.starts_with(&target)
            && !git.starts_with(&target)
            && !protected_home(&target)
            && seen.insert(target)
    });
    paths
}

fn abs_env_dir(name: &str) -> Option<PathBuf> {
    let raw = std::env::var_os(name)?;
    if raw.is_empty() {
        return None;
    }
    let path = PathBuf::from(raw);
    path.is_absolute().then_some(path)
}

fn collect_verify_cache_dirs(policy: &SandboxPolicy, candidates: Vec<PathBuf>) -> Vec<PathBuf> {
    let repo = resolved(&policy.repo_root);
    let git = resolved(&policy.git_common_dir);
    let mut seen = std::collections::HashSet::new();
    let mut dirs = Vec::new();
    for path in candidates {
        if !path.is_dir() {
            continue;
        }
        let target = resolved(&path);
        if covers_repo(&path, policy)
            || protected_home(&target)
            || target.starts_with(&git)
            || target.starts_with(&repo)
        {
            continue;
        }
        if seen.insert(target) {
            dirs.push(path);
        }
    }
    dirs
}

pub(crate) fn default_verify_cache_dirs(policy: &SandboxPolicy) -> Vec<PathBuf> {
    let home = if cfg!(windows) {
        abs_env_dir("USERPROFILE")
    } else {
        abs_env_dir("HOME")
    };
    let mut candidates = Vec::new();
    if let Some(cargo) =
        abs_env_dir("CARGO_HOME").or_else(|| home.as_ref().map(|h| h.join(".cargo")))
    {
        candidates.push(cargo);
    }
    if let Some(gopath) = std::env::var_os("GOPATH").filter(|val| !val.is_empty()) {
        for root in std::env::split_paths(&gopath) {
            if root.is_absolute() {
                candidates.push(root.join("pkg").join("mod"));
            }
        }
    } else if let Some(h) = &home {
        candidates.push(h.join("go").join("pkg").join("mod"));
    }
    let go_cache = abs_env_dir("GOCACHE").or_else(|| {
        #[cfg(target_os = "macos")]
        {
            home.as_ref()
                .map(|h| h.join("Library").join("Caches").join("go-build"))
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            home.as_ref().map(|h| h.join(".cache").join("go-build"))
        }
        #[cfg(windows)]
        {
            abs_env_dir("LOCALAPPDATA").map(|dir| dir.join("go-build"))
        }
        #[cfg(not(any(unix, windows)))]
        {
            None
        }
    });
    if let Some(dir) = go_cache {
        candidates.push(dir);
    }
    if let Some(npm) = abs_env_dir("NPM_CONFIG_CACHE")
        .or_else(|| abs_env_dir("npm_config_cache"))
        .or_else(|| home.as_ref().map(|h| h.join(".npm")))
    {
        candidates.push(npm);
    }
    if let Some(h) = &home {
        for name in ["yarn", "pnpm", "pip", "uv"] {
            candidates.push(h.join(".cache").join(name));
        }
    }
    collect_verify_cache_dirs(policy, candidates)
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
            tmp_dir: Some(ctx.cage_dir.join("tmp").join("one")),
            repo_root: ctx.repo_root,
            git_common_dir: ctx.git_common_dir,
            worktree_id: "one".into(),
            task_id: "one".into(),
            extra_rw_paths: vec![],
            disabled: false,
        })
    }

    #[test]
    fn writable_paths_preserve_order_and_exclude_main_checkout() -> Result<()> {
        let repo = TempRepo::new()?;
        let mut policy = policy(&repo)?;
        let extra = repo.0.join("cache");
        let git = policy.git_common_dir.clone();
        let tmp_dir = policy.tmp_dir.clone().context("Missing tmp_dir")?;
        let own_refs = git.join("refs").join("heads").join("cage").join("one");
        let own_logs = git
            .join("logs")
            .join("refs")
            .join("heads")
            .join("cage")
            .join("one");
        policy.extra_rw_paths = vec![
            policy.repo_root.clone(),
            policy.worktree_path.clone(),
            git.clone(),
            git.join("worktrees"),
            git.join("worktrees").join("other"),
            git.join("info"),
            policy.repo_root.join(".cage"),
            policy.repo_root.join(".cage").join("tmp"),
            policy.repo_root.join(".cage").join("tmp").join("other"),
            git.join("refs"),
            git.join("refs").join("heads"),
            git.join("refs").join("heads").join("cage"),
            git.join("refs").join("heads").join("cage").join("other"),
            git.join("logs"),
            git.join("HEAD"),
            git.join("config"),
            git.join("hooks"),
            git.join("hooks").join("pre-commit"),
            git.join("packed-refs"),
            own_refs.join("..").join("other"),
            extra.clone(),
            extra.clone(),
        ];
        let expected = vec![
            policy.worktree_path.clone(),
            tmp_dir.clone(),
            git.join("worktrees").join("one"),
            git.join("objects"),
            own_refs.clone(),
            own_logs.clone(),
            extra,
        ];
        let paths = compute_rw_paths(&policy);
        assert_eq!(paths, expected);
        assert!(!paths.contains(&std::env::temp_dir()));
        #[cfg(unix)]
        assert!(!paths.contains(&PathBuf::from("/tmp")));
        assert!(paths.contains(&tmp_dir));
        assert!(paths.contains(&own_refs));
        assert!(paths.contains(&own_logs));
        for forbidden in [
            git.join("refs"),
            git.join("refs").join("heads").join("cage"),
            git.join("refs").join("heads").join("cage").join("other"),
            git.join("logs"),
            git.join("HEAD"),
            git.join("config"),
            git.join("hooks"),
            git.join("hooks").join("pre-commit"),
            git.join("packed-refs"),
        ] {
            assert!(
                !paths.contains(&forbidden),
                "unexpectedly allowed {forbidden:?}"
            );
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn git_grants_cannot_be_redirected_into_the_checkout() -> Result<()> {
        let repo = TempRepo::new()?;
        let policy = policy(&repo)?;
        let refs = cage_namespaces(&policy.git_common_dir, "one").unwrap()[0].clone();
        fs::create_dir_all(refs.parent().unwrap())?;
        let checkout = repo.0.join("checkout-data");
        fs::create_dir(&checkout)?;
        std::os::unix::fs::symlink(checkout, &refs)?;
        assert!(!compute_rw_paths(&policy).contains(&refs));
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
        let refs = git.join("refs").join("heads").join("cage").join("one");
        let logs = git
            .join("logs")
            .join("refs")
            .join("heads")
            .join("cage")
            .join("one");
        let tmp_dir = policy.tmp_dir.clone().context("Missing tmp_dir")?;
        let config = repo.0.join(".config").join("codex");
        let file = repo.0.join(".claude.json");
        let existing = repo.0.join("single-file");
        std::fs::write(&existing, "file")?;
        let dirs = [config.clone(), file.clone(), existing.clone()];
        policy.extra_rw_paths.push(repo.0.join("unselected"));
        policy.disabled = true;
        prepare_sandbox_paths(&policy, &dirs)?;
        assert!(!refs.exists() && !logs.exists() && !tmp_dir.exists() && !config.exists());
        policy.disabled = false;
        prepare_sandbox_paths(&policy, &dirs)?;
        prepare_sandbox_paths(&policy, &dirs)?;
        assert!(refs.is_dir() && logs.is_dir() && tmp_dir.is_dir() && config.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&tmp_dir)?.permissions().mode() & 0o777, 0o700);
        }
        assert!(existing.is_file());
        assert!(!file.exists() && !repo.0.join("unselected").exists());
        Ok(())
    }

    #[test]
    fn verify_cache_dirs_skip_repo_git_and_home() -> Result<()> {
        let repo = TempRepo::new()?;
        let policy = policy(&repo)?;
        let outside = TempRepo::new()?;
        let valid_cache = outside.0.join("toolchain-cache");
        let checkout_cache = repo.0.join("toolchain-cache");
        fs::create_dir(&checkout_cache)?;
        let file_cache = repo.0.join("cache-file");
        fs::create_dir(&valid_cache)?;
        fs::write(&file_cache, "not a dir")?;
        let parent = repo.0.parent().context("Missing repo parent")?.to_owned();
        let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let home = std::env::var_os(key).map(PathBuf::from);
        let mut candidates = vec![
            policy.repo_root.clone(),
            parent,
            policy.git_common_dir.clone(),
            policy.git_common_dir.join("objects"),
            repo.0.join("missing-cache"),
            file_cache,
            checkout_cache,
            valid_cache.clone(),
            valid_cache.clone(),
        ];
        if let Some(home) = &home {
            candidates.push(home.clone());
        }
        let filtered = collect_verify_cache_dirs(&policy, candidates);
        assert_eq!(filtered, vec![valid_cache]);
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
        assert!(is_windows_missing_pid(Some(87)));
        for code in [Some(5), Some(6), None] {
            assert!(!is_windows_missing_pid(code));
        }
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
        assert!(!profile.contains("\"/private/tmp\""));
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
            assert_eq!(
                profile_path.parent(),
                Some(policy.repo_root.join(".cage").join("tmp").as_path())
            );
            assert!(wrapped.extra_env.contains(&(
                "TMPDIR".into(),
                policy.tmp_dir.as_ref().unwrap().display().to_string()
            )));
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
