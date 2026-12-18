//! Linux Landlock sandbox driver and `__sandbox-exec` trampoline.

use super::{
    compute_rw_paths, covers_repo, SandboxDriver, SandboxGuard, SandboxPolicy, SandboxTier,
};
use crate::adapter::CommandSpec;
use anyhow::{bail, ensure, Context, Result};
use landlock::{
    Access, AccessFs, CompatLevel, Compatible, PathBeneath, PathFd, Ruleset, RulesetAttr,
    RulesetCreatedAttr, RulesetStatus, ABI,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    ffi::OsString,
    fs,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

// JSON strings cannot represent arbitrary Unix path bytes.
#[derive(Serialize, Deserialize)]
struct WirePolicy {
    worktree_path: Vec<u8>,
    repo_root: Vec<u8>,
    git_common_dir: Vec<u8>,
    worktree_id: String,
    #[serde(default)]
    task_id: String,
    #[serde(default)]
    tmp_dir: Option<Vec<u8>>,
    extra_rw_paths: Vec<Vec<u8>>,
    disabled: bool,
}

impl From<&SandboxPolicy> for WirePolicy {
    fn from(policy: &SandboxPolicy) -> Self {
        let bytes = |path: &PathBuf| path.as_os_str().as_bytes().to_vec();
        Self {
            worktree_path: bytes(&policy.worktree_path),
            repo_root: bytes(&policy.repo_root),
            git_common_dir: bytes(&policy.git_common_dir),
            worktree_id: policy.worktree_id.clone(),
            task_id: policy.task_id.clone(),
            tmp_dir: policy.tmp_dir.as_ref().map(bytes),
            extra_rw_paths: policy.extra_rw_paths.iter().map(bytes).collect(),
            disabled: policy.disabled,
        }
    }
}

impl From<WirePolicy> for SandboxPolicy {
    fn from(policy: WirePolicy) -> Self {
        let path = |bytes| PathBuf::from(OsString::from_vec(bytes));
        Self {
            worktree_path: path(policy.worktree_path),
            repo_root: path(policy.repo_root),
            git_common_dir: path(policy.git_common_dir),
            worktree_id: policy.worktree_id,
            task_id: policy.task_id,
            tmp_dir: policy.tmp_dir.map(path),
            extra_rw_paths: policy.extra_rw_paths.into_iter().map(path).collect(),
            disabled: policy.disabled,
        }
    }
}

fn decode_policy(json: &[u8]) -> Result<SandboxPolicy> {
    serde_json::from_slice::<WirePolicy>(json)
        .map(SandboxPolicy::from)
        .or_else(|_| serde_json::from_slice(json))
        .context("Decoding sandbox policy")
}

pub fn probe_landlock_supported() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(probe_landlock_uncached)
}

fn probe_landlock_uncached() -> bool {
    Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(AccessFs::from_all(ABI::V1))
        .and_then(|rules| rules.create())
        .is_ok()
}

pub struct LinuxSandboxDriver {
    landlock_supported: bool,
    trampoline_exe: Option<PathBuf>,
}

impl Default for LinuxSandboxDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxSandboxDriver {
    pub fn new() -> Self {
        Self {
            landlock_supported: probe_landlock_supported(),
            trampoline_exe: None,
        }
    }

    /// Hosts embedding git-cage can supply the binary that handles __sandbox-exec.
    pub fn with_trampoline_exe(path: impl Into<PathBuf>) -> Self {
        Self {
            trampoline_exe: Some(path.into()),
            ..Self::new()
        }
    }
}

impl SandboxDriver for LinuxSandboxDriver {
    fn tier(&self) -> SandboxTier {
        if self.landlock_supported {
            SandboxTier::OsFilesystem
        } else {
            SandboxTier::ProcessTreeOnly
        }
    }

    fn wrap_command(&self, cmd: &CommandSpec, policy: &SandboxPolicy) -> Result<CommandSpec> {
        if policy.disabled || !self.landlock_supported {
            return Ok(cmd.clone());
        }
        let exe = match &self.trampoline_exe {
            Some(path) => path.clone(),
            None => std::env::current_exe().context("Locating cage trampoline")?,
        };
        let mut args = vec![
            "__sandbox-exec".into(),
            "--policy-json".into(),
            serde_json::to_string(&WirePolicy::from(policy)).context("Encoding sandbox policy")?,
            "--".into(),
            cmd.program.clone(),
        ];
        args.extend_from_slice(&cmd.args);
        Ok(CommandSpec {
            program: exe.to_str().unwrap_or("/proc/self/exe").into(),
            args,
            extra_env: cmd.extra_env.clone(),
            rw_config_dirs: cmd.rw_config_dirs.clone(),
        })
    }

    fn attach_guard(&self, pid: Option<u32>, _: &SandboxPolicy) -> Result<Box<dyn SandboxGuard>> {
        Ok(Box::new(UnixProcessTreeGuard { pid }))
    }
}

fn apply_landlock(policy: &SandboxPolicy) -> Result<()> {
    let abi = ABI::V5;
    let all = AccessFs::from_all(abi);
    let mut rules = Ruleset::default()
        .set_compatibility(CompatLevel::BestEffort)
        .handle_access(all)
        .context("Selecting Landlock filesystem rights")?
        .create()
        .context("Creating Landlock ruleset")?
        .add_rule(PathBeneath::new(
            PathFd::new("/").context("Opening root directory")?,
            AccessFs::from_read(abi),
        ))
        .context("Granting read and execute access")?;
    let devices = [
        "/dev/null",
        "/dev/zero",
        "/dev/urandom",
        "/dev/tty",
        "/dev/pts",
        "/dev/ptmx",
        "/proc/self/fd",
    ];
    for path in compute_rw_paths(policy)
        .into_iter()
        .chain(devices.map(PathBuf::from))
    {
        if !path
            .try_exists()
            .with_context(|| format!("Checking {}", path.display()))?
            || covers_repo(&path, policy)
        {
            continue;
        }
        let fd = PathFd::new(&path).with_context(|| format!("Opening {}", path.display()))?;
        let access = if path.is_dir() {
            all
        } else {
            AccessFs::from_file(abi)
        };
        rules = rules
            .add_rule(PathBeneath::new(fd, access))
            .with_context(|| format!("Granting write access to {}", path.display()))?;
    }
    let status = rules.restrict_self().context("Enforcing Landlock rules")?;
    ensure!(
        status.ruleset != RulesetStatus::NotEnforced,
        "Landlock rules were not enforced"
    );
    Ok(())
}

pub fn run_trampoline(args: &[OsString]) -> Result<()> {
    let [flag, json, separator, program, program_args @ ..] = args else {
        bail!("Expected --policy-json <json> -- <program> [args...]");
    };
    ensure!(
        flag == "--policy-json" && separator == "--" && !program.is_empty(),
        "Expected --policy-json <json> -- <program> [args...]"
    );
    let policy = decode_policy(json.as_bytes())?;
    let mut cmd = Command::new(program);
    cmd.args(program_args);
    if !policy.disabled {
        if let Some(tmp) = &policy.tmp_dir {
            cmd.env("TMPDIR", tmp);
        } else if covers_repo(&std::env::temp_dir(), &policy) {
            cmd.env("TMPDIR", &policy.worktree_path);
        }
        apply_landlock(&policy)?;
    }
    Err(cmd.exec()).with_context(|| format!("Executing {program:?} in sandbox"))
}

struct UnixProcessTreeGuard {
    pid: Option<u32>,
}

pub(crate) fn process_tree_guard(pid: u32) -> Box<dyn SandboxGuard> {
    Box::new(UnixProcessTreeGuard { pid: Some(pid) })
}

fn descendants(root: u32) -> Vec<u32> {
    let mut seen = HashSet::from([root]);
    let mut pending = vec![root];
    let mut children = Vec::new();
    while let Some(pid) = pending.pop() {
        let tasks = Path::new("/proc").join(pid.to_string()).join("task");
        // Threads can disappear between listing /proc and reading their children.
        let Ok(entries) = fs::read_dir(tasks) else {
            continue;
        };
        for task in entries.flatten() {
            let Ok(ids) = fs::read_to_string(task.path().join("children")) else {
                continue;
            };
            for child in ids
                .split_whitespace()
                .filter_map(|id| id.parse::<u32>().ok())
            {
                if child > 1 && seen.insert(child) {
                    pending.push(child);
                    children.push(child);
                }
            }
        }
    }
    children.reverse();
    children
}

impl SandboxGuard for UnixProcessTreeGuard {
    fn terminate(&mut self) -> Result<()> {
        if let Some(pid) = self.pid.take().filter(|&pid| pid > 1) {
            super::terminate_process_group(pid, descendants(pid))?;
        }
        Ok(())
    }
}

impl Drop for UnixProcessTreeGuard {
    fn drop(&mut self) {
        let _ = self.terminate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::TempRepo;

    #[test]
    fn wire_policy_preserves_non_utf8_paths() -> Result<()> {
        let _repo = TempRepo::new()?;
        let bad = PathBuf::from(OsString::from_vec(b"/tmp/bad-\xff-path".to_vec()));
        let policy = SandboxPolicy {
            worktree_path: bad.join("task"),
            repo_root: bad.clone(),
            git_common_dir: bad.join(".git"),
            worktree_id: "task".into(),
            task_id: "task".into(),
            tmp_dir: Some(bad.join(".cage").join("tmp").join("task")),
            extra_rw_paths: vec![bad.join("config")],
            disabled: false,
        };
        let driver = LinuxSandboxDriver {
            landlock_supported: true,
            trampoline_exe: Some(bad.join("cage")),
        };
        let command = CommandSpec {
            program: "git".into(),
            args: vec!["status".into()],
            extra_env: vec![],
            rw_config_dirs: vec![],
        };
        let wrapped = driver.wrap_command(&command, &policy)?;
        assert_eq!(wrapped.program, "/proc/self/exe");
        let decoded = decode_policy(wrapped.args[2].as_bytes())?;
        assert_eq!(decoded.worktree_path, policy.worktree_path);
        assert_eq!(decoded.repo_root, policy.repo_root);
        assert_eq!(decoded.git_common_dir, policy.git_common_dir);
        assert_eq!(decoded.worktree_id, policy.worktree_id);
        assert_eq!(decoded.task_id, policy.task_id);
        assert_eq!(decoded.tmp_dir, policy.tmp_dir);
        assert_eq!(decoded.extra_rw_paths, policy.extra_rw_paths);
        assert_eq!(decoded.disabled, policy.disabled);
        Ok(())
    }
}
