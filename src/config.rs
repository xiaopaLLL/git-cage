use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    time::Duration,
};

pub const DEFAULT_SCROLLBACK: usize = 4000;
pub const DEFAULT_PERSIST_LOGS: bool = true;
pub const DEFAULT_MAX_LOG_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct CageConfig {
    pub hydrate: HydrateConfig,
    pub verify: Option<VerifyConfig>,
    pub base_port: u16,
    pub scrollback: usize,
    pub persist_logs: bool,
    pub max_log_bytes: u64,
    pub sandbox: SandboxConfig,
    pub adapters: BTreeMap<String, CustomAdapterConfig>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum VerifyConfig {
    Command(String),
    Table {
        command: Option<String>,
        #[serde(default = "default_timeout_secs")]
        timeout_secs: u64,
        #[serde(default = "default_verify_sandbox")]
        sandbox: bool,
        #[serde(default)]
        extra_rw_paths: Vec<PathBuf>,
    },
}

fn default_timeout_secs() -> u64 {
    crate::observer::verifier::DEFAULT_VERIFY_TIMEOUT.as_secs()
}

fn default_verify_sandbox() -> bool {
    true
}

impl VerifyConfig {
    pub fn command(&self) -> Option<&str> {
        match self {
            Self::Command(cmd) => Some(cmd),
            Self::Table { command, .. } => command.as_deref(),
        }
    }

    pub fn timeout(&self) -> Duration {
        match self {
            Self::Command(_) => crate::observer::verifier::DEFAULT_VERIFY_TIMEOUT,
            Self::Table { timeout_secs, .. } => Duration::from_secs(*timeout_secs),
        }
    }

    pub fn sandbox(&self) -> bool {
        match self {
            Self::Command(_) => true,
            Self::Table { sandbox, .. } => *sandbox,
        }
    }

    pub fn extra_rw_paths(&self) -> &[PathBuf] {
        match self {
            Self::Command(_) => &[],
            Self::Table { extra_rw_paths, .. } => extra_rw_paths,
        }
    }
}

impl Default for CageConfig {
    fn default() -> Self {
        Self {
            hydrate: HydrateConfig::default(),
            verify: None,
            base_port: 4000,
            scrollback: DEFAULT_SCROLLBACK,
            persist_logs: DEFAULT_PERSIST_LOGS,
            max_log_bytes: DEFAULT_MAX_LOG_BYTES,
            sandbox: SandboxConfig::default(),
            adapters: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(default)]
pub struct SandboxConfig {
    pub extra_rw_paths: Vec<PathBuf>,
    pub disable: bool,
    pub allow_unsafe_auto_approve: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CustomAdapterConfig {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub resume_args: Vec<String>,
    #[serde(default)]
    pub prompt_flag: Option<String>,
    #[serde(default)]
    pub auto_approve_args: Vec<String>,
    #[serde(default)]
    pub rw_config_dirs: Vec<PathBuf>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(default)]
pub struct HydrateConfig {
    pub copy: Vec<PathBuf>,
    pub symlink: Vec<PathBuf>,
}

impl CageConfig {
    pub fn load(repo_root: &Path) -> Result<Self> {
        let path = repo_root.join(".cage.toml");
        let contents = match fs::read_to_string(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            result => result.with_context(|| format!("Reading {}", path.display()))?,
        };
        let mut config: Self =
            toml::from_str(&contents).with_context(|| format!("Parsing {}", path.display()))?;
        for adapter in config.adapters.values_mut() {
            for dir in &mut adapter.rw_config_dirs {
                *dir = crate::sandbox::resolve_config_rw_dir(dir)?;
            }
        }
        Ok(config)
    }

    pub fn write_default_template(repo_root: &Path) -> Result<PathBuf> {
        let path = repo_root.join(".cage.toml");
        let template = r#"# First port to try when assigning CAGE_PORT to a task.
base_port = 4000

# Terminal history lines per task. Set to zero to disable scrollback.
# scrollback = 4000

# Save raw terminal output for cage logs and cage ui. Keep the newest 4 MiB per task.
# persist_logs = true
# max_log_bytes = 4194304

# Run this check after a task succeeds. Override it with --verify.
# verify = "cargo test"
# Or configure verification options as a table:
# [verify]
# command = "cargo test"
# timeout_secs = 300
# sandbox = true
# extra_rw_paths = []

[hydrate]
# To copy local files, replace the next line with copy = [".env"].
# Ensure sensitive files such as .env are in .gitignore before opting in.
copy = []

# To share read-only assets, use symlink = ["assets"].
# Landlock keeps targets outside the worktree read-only. Avoid linking
# target or node_modules if your tools need to write into them.
symlink = []

[sandbox]
# Grant additional write access only to directories the task needs.
# extra_rw_paths = ["shared-cache"]
# disable = false
# Allow agent auto-approval flags without OS filesystem sandboxing.
# Required (or pass --unsafe-auto-approve) for non-interactive agents when
# OS filesystem sandboxing is unavailable (e.g. Windows) or disabled.
# allow_unsafe_auto_approve = false

# Define a custom agent under [adapters.<name>] and run it with --agent local.
# [adapters.local]
# program = "my-agent"
# args = ["run"]
# Set resume_args to let cage run -r and the dashboard follow-up prompt continue a session.
# resume_args = ["resume"]
# By default the prompt is positional. Set prompt_flag to pass it after a flag,
# or put {prompt} in args to control its placement (takes priority).
# prompt_flag = "-p"
# auto_approve_args = []
# rw_config_dirs = []
"#;
        match fs::File::create_new(&path) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists && path.is_file() => (),
            result => result
                .with_context(|| format!("Creating {}", path.display()))?
                .write_all(template.as_bytes())
                .with_context(|| format!("Writing {}", path.display()))?,
        }
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::TempRepo;

    #[test]
    fn log_defaults_and_overrides() -> Result<()> {
        let repo = TempRepo::new()?;
        let path = repo.0.join(".cage.toml");
        let defaults = CageConfig::load(&repo.0)?;
        assert!(defaults.persist_logs);
        assert_eq!(defaults.max_log_bytes, 4_194_304);
        assert!(!defaults.sandbox.allow_unsafe_auto_approve);
        fs::write(&path, "scrollback = 50")?;
        let legacy = CageConfig::load(&repo.0)?;
        assert!(legacy.persist_logs);
        assert_eq!(legacy.max_log_bytes, DEFAULT_MAX_LOG_BYTES);
        fs::write(&path, "persist_logs = false\nmax_log_bytes = 0")?;
        let config = CageConfig::load(&repo.0)?;
        assert!(!config.persist_logs);
        assert_eq!(config.max_log_bytes, 0);
        fs::write(&path, "[sandbox]\nallow_unsafe_auto_approve = true")?;
        assert!(CageConfig::load(&repo.0)?.sandbox.allow_unsafe_auto_approve);
        Ok(())
    }

    #[test]
    fn load_rejects_relative_adapter_config_dirs() -> Result<()> {
        let repo = TempRepo::new()?;
        fs::write(
            repo.0.join(".cage.toml"),
            r#"
[adapters.local]
program = "git"
rw_config_dirs = ["settings"]
"#,
        )?;
        let error = CageConfig::load(&repo.0).unwrap_err();
        assert!(error
            .to_string()
            .contains("rw_config_dirs entry 'settings' must be an absolute path or start with ~/"));
        assert!(!repo.0.join("settings").exists());
        Ok(())
    }

    #[test]
    fn verify_accepts_legacy_strings_and_tables() -> Result<()> {
        let repo = TempRepo::new()?;
        for (value, cmd, secs, sandbox, extra) in [
            ("verify = 'cargo test'", Some("cargo test"), 300, true, vec![]),
            (
                "[verify]\ncommand = 'cargo test'",
                Some("cargo test"),
                300,
                true,
                vec![],
            ),
            ("[verify]\ntimeout_secs = 45", None, 45, true, vec![]),
            (
                "[verify]\ncommand = 'make'\ntimeout_secs = 12\nsandbox = false\nextra_rw_paths = ['cache', '~/tools']",
                Some("make"),
                12,
                false,
                vec![PathBuf::from("cache"), PathBuf::from("~/tools")],
            ),
        ] {
            fs::write(repo.0.join(".cage.toml"), value)?;
            let verify = CageConfig::load(&repo.0)?.verify.unwrap();
            assert_eq!(verify.command(), cmd);
            assert_eq!(verify.timeout(), Duration::from_secs(secs));
            assert_eq!(verify.sandbox(), sandbox);
            assert_eq!(verify.extra_rw_paths(), extra.as_slice());
        }
        Ok(())
    }

    #[test]
    fn template_defaults_and_overrides() -> Result<()> {
        let repo = TempRepo::new()?;
        assert_eq!(CageConfig::load(&repo.0)?.base_port, 4000);
        assert_eq!(CageConfig::load(&repo.0)?.scrollback, 4000);
        let path = CageConfig::write_default_template(&repo.0)?;
        assert!(fs::read_to_string(&path)?.contains("allow_unsafe_auto_approve"));
        assert_eq!(CageConfig::load(&repo.0)?.scrollback, 4000);
        let config = CageConfig::load(&repo.0)?;
        assert!(config.hydrate.copy.is_empty());
        assert!(config.hydrate.symlink.is_empty());
        assert_eq!(config.base_port, 4000);
        fs::write(
            &path,
            r#"base_port = 8000
scrollback = 25
[hydrate]
copy = ["local"]
[sandbox]
disable = true
[adapters.local]
program = "echo"
"#,
        )?;
        CageConfig::write_default_template(&repo.0)?;
        let config = CageConfig::load(&repo.0)?;
        assert_eq!(config.base_port, 8000);
        assert_eq!(config.scrollback, 25);
        assert_eq!(config.hydrate.copy, [PathBuf::from("local")]);
        assert!(config.hydrate.symlink.is_empty());
        assert!(config.sandbox.disable);
        assert_eq!(config.adapters["local"].program, "echo");
        fs::write(path, "base_port = -1")?;
        assert!(CageConfig::load(&repo.0)
            .unwrap_err()
            .to_string()
            .contains(".cage.toml"));
        Ok(())
    }
}
