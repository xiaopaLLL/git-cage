//! macOS Seatbelt (`sandbox-exec`) sandbox driver.

use super::{
    compute_rw_paths, covers_repo, seatbelt_profile_filename, terminate_process_group,
    SandboxDriver, SandboxGuard, SandboxPolicy, SandboxTier,
};
use crate::adapter::CommandSpec;
use anyhow::{ensure, Context, Result};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";
static PROFILE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub fn render_seatbelt_profile(policy: &SandboxPolicy) -> String {
    let mut profile = String::from("(version 1)\n(allow default)\n(deny file-write*)\n");
    let system = ["/dev/null", "/dev/tty", "/dev/dtracehelper"];
    for path in compute_rw_paths(policy)
        .into_iter()
        .chain(system.map(PathBuf::from))
    {
        if covers_repo(&path, policy) {
            continue;
        }
        let resolved = path.canonicalize().unwrap_or(path);
        let escaped = resolved
            .to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
            .replace('\t', "\\t");
        profile.push_str(&format!("(allow file-write* (subpath \"{escaped}\"))\n"));
    }
    profile
}

#[derive(Default)]
pub struct MacOsSandboxDriver {
    profiles: Mutex<HashMap<String, HashSet<PathBuf>>>,
}

impl MacOsSandboxDriver {
    pub fn new() -> Self {
        Self::default()
    }

    fn create_profile(&self, policy: &SandboxPolicy) -> Result<String> {
        let profile = render_seatbelt_profile(policy);
        let profile_dir = match policy.tmp_dir.as_deref().and_then(Path::parent) {
            Some(dir) => dir.to_owned(),
            None => {
                let cage_dir = policy.repo_root.join(".cage");
                ensure!(
                    !cage_dir.is_symlink(),
                    "Refusing symlink directory {}",
                    cage_dir.display()
                );
                cage_dir.join("tmp")
            }
        };
        crate::git::worktree::ensure_private_dir(&profile_dir)?;
        loop {
            let seq = PROFILE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = profile_dir.join(seatbelt_profile_filename(
                &policy.worktree_id,
                std::process::id(),
                seq,
            ));
            let name = path
                .to_str()
                .context("Seatbelt profile path is not UTF-8")?
                .to_owned();
            let mut file = match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
            {
                // A stale profile can outlive a previous process with this PID.
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                result => result.context("Creating Seatbelt profile")?,
            };
            file.write_all(profile.as_bytes())
                .inspect_err(|_| {
                    let _ = fs::remove_file(&path);
                })
                .context("Writing Seatbelt profile")?;
            self.profiles
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .entry(policy.worktree_id.clone())
                .or_default()
                .insert(path);
            return Ok(name);
        }
    }

    fn take_profile(&self, policy: &SandboxPolicy, path: &Path) -> Option<PathBuf> {
        let mut pending = self.profiles.lock().unwrap_or_else(|e| e.into_inner());
        let profiles = pending.get_mut(&policy.worktree_id)?;
        let found = profiles.take(path);
        if profiles.is_empty() {
            pending.remove(&policy.worktree_id);
        }
        found
    }
}

fn wrapped_profile_path(wrapped: &CommandSpec) -> Option<PathBuf> {
    if wrapped.program != SANDBOX_EXEC || wrapped.args.len() < 2 || wrapped.args[0] != "-f" {
        return None;
    }
    Some(PathBuf::from(&wrapped.args[1]))
}

impl Drop for MacOsSandboxDriver {
    fn drop(&mut self) {
        let pending = self.profiles.get_mut().unwrap_or_else(|e| e.into_inner());
        for path in pending.values().flatten() {
            let _ = fs::remove_file(path);
        }
    }
}

impl SandboxDriver for MacOsSandboxDriver {
    fn tier(&self) -> SandboxTier {
        if Path::new(SANDBOX_EXEC).is_file() {
            SandboxTier::OsFilesystem
        } else {
            SandboxTier::ProcessTreeOnly
        }
    }

    fn wrap_command(&self, cmd: &CommandSpec, policy: &SandboxPolicy) -> Result<CommandSpec> {
        if policy.disabled || self.tier() == SandboxTier::ProcessTreeOnly {
            return Ok(cmd.clone());
        }
        ensure!(
            policy
                .worktree_id
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_')),
            "Invalid worktree id for Seatbelt profile"
        );
        let mut args = vec![
            "-f".into(),
            self.create_profile(policy)?,
            cmd.program.clone(),
        ];
        args.extend_from_slice(&cmd.args);
        let mut extra_env = cmd.extra_env.clone();
        if let Some(tmp) = &policy.tmp_dir {
            extra_env.push(("TMPDIR".into(), tmp.to_string_lossy().into_owned()));
        } else if covers_repo(&std::env::temp_dir(), policy) {
            extra_env.push((
                "TMPDIR".into(),
                policy.worktree_path.to_string_lossy().into_owned(),
            ));
        }
        Ok(CommandSpec {
            program: SANDBOX_EXEC.into(),
            args,
            extra_env,
            rw_config_dirs: cmd.rw_config_dirs.clone(),
        })
    }

    fn attach_guard(
        &self,
        pid: Option<u32>,
        policy: &SandboxPolicy,
    ) -> Result<Box<dyn SandboxGuard>> {
        let profile = if policy.disabled {
            None
        } else {
            let mut pending = self.profiles.lock().unwrap_or_else(|e| e.into_inner());
            ensure!(
                pending
                    .get(&policy.worktree_id)
                    .is_none_or(|profiles| profiles.len() <= 1),
                "Multiple pending Seatbelt profiles. Use attach_guard_for with the wrapped command"
            );
            pending
                .remove(&policy.worktree_id)
                .and_then(|profiles| profiles.into_iter().next())
        };
        Ok(Box::new(MacOsSandboxGuard { pid, profile }))
    }

    fn attach_guard_for(
        &self,
        pid: Option<u32>,
        policy: &SandboxPolicy,
        wrapped_cmd: &CommandSpec,
    ) -> Result<Box<dyn SandboxGuard>> {
        let profile = if policy.disabled {
            None
        } else {
            match wrapped_profile_path(wrapped_cmd) {
                Some(path) => Some(
                    self.take_profile(policy, &path)
                        .context("Missing matching Seatbelt profile")?,
                ),
                None => None,
            }
        };
        Ok(Box::new(MacOsSandboxGuard { pid, profile }))
    }

    fn discard_wrapped(&self, wrapped_cmd: &CommandSpec, policy: &SandboxPolicy) {
        if let Some(path) = wrapped_profile_path(wrapped_cmd) {
            if let Some(path) = self.take_profile(policy, &path) {
                let _ = fs::remove_file(path);
            }
        }
    }
}

struct MacOsSandboxGuard {
    pid: Option<u32>,
    profile: Option<PathBuf>,
}

pub(crate) fn process_tree_guard(pid: u32) -> Box<dyn SandboxGuard> {
    Box::new(MacOsSandboxGuard {
        pid: Some(pid),
        profile: None,
    })
}

fn collect_descendants(root_pid: u32) -> Vec<u32> {
    let Ok(output) = Command::new("/bin/ps")
        .args(["-axo", "pid=,ppid="])
        .output()
    else {
        return vec![];
    };
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let mut fields = line.split_whitespace();
        let (Some(pid), Some(parent)) = (fields.next(), fields.next()) else {
            continue;
        };
        if let (Ok(pid), Ok(parent)) = (pid.parse::<u32>(), parent.parse::<u32>()) {
            if pid > 1 && pid != root_pid {
                children.entry(parent).or_default().push(pid);
            }
        }
    }
    let mut pending = vec![root_pid];
    let mut descendants = Vec::new();
    while let Some(parent) = pending.pop() {
        if let Some(pids) = children.remove(&parent) {
            pending.extend_from_slice(&pids);
            descendants.extend(pids);
        }
    }
    descendants.reverse();
    descendants
}

impl SandboxGuard for MacOsSandboxGuard {
    fn terminate(&mut self) -> Result<()> {
        let stopped = self
            .pid
            .take()
            .map(|pid| terminate_process_group(pid, collect_descendants(pid)))
            .transpose();
        if let Some(path) = &self.profile {
            match fs::remove_file(path) {
                Err(err) if err.kind() == ErrorKind::NotFound => (),
                result => result.context("Removing Seatbelt profile")?,
            }
            self.profile = None;
        }
        stopped?;
        Ok(())
    }
}

impl Drop for MacOsSandboxGuard {
    fn drop(&mut self) {
        let _ = self.terminate();
    }
}
