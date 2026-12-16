//! macOS Seatbelt (`sandbox-exec`) sandbox driver.

use super::{
    compute_rw_paths, covers_repo, terminate_process_group, SandboxDriver, SandboxGuard,
    SandboxPolicy, SandboxTier,
};
use crate::adapter::CommandSpec;
use anyhow::{ensure, Context, Result};
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

pub fn render_seatbelt_profile(policy: &SandboxPolicy) -> String {
    let mut profile = String::from("(version 1)\n(allow default)\n(deny file-write*)\n");
    let system = ["/dev/null", "/dev/tty", "/dev/dtracehelper", "/private/tmp"];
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

fn profile_path(policy: &SandboxPolicy) -> PathBuf {
    policy.git_common_dir.join(format!(
        "cage-seatbelt-{}-{}.sb",
        policy.worktree_id,
        std::process::id()
    ))
}

#[derive(Default)]
pub struct MacOsSandboxDriver;

impl MacOsSandboxDriver {
    pub fn new() -> Self {
        Self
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
        let path = profile_path(policy);
        let name = path
            .to_str()
            .context("Seatbelt profile path is not UTF-8")?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .context("Creating Seatbelt profile")?;
        file.write_all(render_seatbelt_profile(policy).as_bytes())
            .inspect_err(|_| {
                let _ = fs::remove_file(&path);
            })
            .context("Writing Seatbelt profile")?;
        let mut args = vec!["-f".into(), name.into(), cmd.program.clone()];
        args.extend_from_slice(&cmd.args);
        let mut extra_env = cmd.extra_env.clone();
        if covers_repo(&std::env::temp_dir(), policy) {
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
        Ok(Box::new(MacOsSandboxGuard {
            pid,
            profile: (!policy.disabled && self.tier() == SandboxTier::OsFilesystem)
                .then(|| profile_path(policy)),
        }))
    }
}

struct MacOsSandboxGuard {
    pid: Option<u32>,
    profile: Option<PathBuf>,
}

impl SandboxGuard for MacOsSandboxGuard {
    fn terminate(&mut self) -> Result<()> {
        let stopped = self
            .pid
            .take()
            .map(|pid| terminate_process_group(pid, vec![]))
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
