use super::{AgentAdapter, CommandSpec};
use crate::config::CustomAdapterConfig;
use anyhow::{bail, Context, Result};
use std::{
    env,
    ffi::OsStr,
    path::{Path, PathBuf},
};

pub struct CodexAdapter;
pub struct ClaudeAdapter;
pub struct AiderAdapter;
pub struct GenericAdapter;

pub fn builtin_adapters() -> Vec<Box<dyn AgentAdapter>> {
    vec![
        Box::new(CodexAdapter),
        Box::new(ClaudeAdapter),
        Box::new(AiderAdapter),
    ]
}

fn config_paths(dir: &str, name: &str) -> Vec<PathBuf> {
    let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let Some(home) = env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    else {
        return Vec::new();
    };
    let mut paths = vec![home.join(dir)];
    if name == "claude" {
        let file = home.join(".claude.json");
        if file.is_file() {
            paths.push(file);
        }
    } else {
        paths.push(home.join(".config").join(name));
    }
    paths
}

fn command(
    adapter: &dyn AgentAdapter,
    mut args: Vec<String>,
    prompt: Option<&str>,
    tail: &[String],
) -> CommandSpec {
    args.extend(prompt.map(str::to_owned));
    args.extend_from_slice(tail);
    CommandSpec {
        program: adapter.binary_name().to_owned(),
        args,
        extra_env: vec![],
        rw_config_dirs: adapter.config_rw_paths(),
    }
}

impl AgentAdapter for CodexAdapter {
    fn id(&self) -> &str {
        "codex"
    }
    fn binary_name(&self) -> &str {
        self.id()
    }
    fn config_rw_paths(&self) -> Vec<PathBuf> {
        config_paths(".codex", self.id())
    }
    fn build_command(
        &self,
        prompt: Option<&str>,
        auto_approve: bool,
        tail: &[String],
    ) -> Result<CommandSpec> {
        let mut args = vec![];
        if prompt.is_some() {
            args.push("exec".into());
        }
        if auto_approve {
            args.push("--full-auto".into());
        }
        Ok(command(self, args, prompt, tail))
    }
}

impl ClaudeAdapter {
    fn config_dirs(&self, env_dir: Option<&OsStr>) -> Vec<PathBuf> {
        let Some(dir) = env_dir.filter(|dir| !dir.is_empty()) else {
            return config_paths(".claude", self.id());
        };
        let path = Path::new(dir);
        // Keep invalid entries for sandbox validation instead of granting the defaults.
        vec![crate::sandbox::resolve_config_rw_dir(path).unwrap_or_else(|_| path.to_owned())]
    }

    fn configured_command(&self, args: Vec<String>, env_dir: Option<&OsStr>) -> CommandSpec {
        let rw_config_dirs = self.config_dirs(env_dir);
        let mut extra_env = Vec::new();
        if env_dir.is_none_or(OsStr::is_empty) {
            if let Some(dir) = rw_config_dirs.first().and_then(|path| path.to_str()) {
                extra_env.push(("CLAUDE_CONFIG_DIR".into(), dir.into()));
            }
        }
        CommandSpec {
            program: self.binary_name().into(),
            args,
            extra_env,
            rw_config_dirs,
        }
    }
}

impl AgentAdapter for ClaudeAdapter {
    fn id(&self) -> &str {
        "claude"
    }
    fn binary_name(&self) -> &str {
        self.id()
    }
    fn config_rw_paths(&self) -> Vec<PathBuf> {
        self.config_dirs(env::var_os("CLAUDE_CONFIG_DIR").as_deref())
    }
    fn build_command(
        &self,
        prompt: Option<&str>,
        auto_approve: bool,
        tail: &[String],
    ) -> Result<CommandSpec> {
        let mut args = vec![];
        if auto_approve {
            args.push("--dangerously-skip-permissions".into());
        }
        if prompt.is_some() {
            args.push("-p".into());
        }
        args.extend(prompt.map(str::to_owned));
        args.extend_from_slice(tail);
        Ok(self.configured_command(args, env::var_os("CLAUDE_CONFIG_DIR").as_deref()))
    }
}

impl AgentAdapter for AiderAdapter {
    fn id(&self) -> &str {
        "aider"
    }
    fn binary_name(&self) -> &str {
        self.id()
    }
    fn config_rw_paths(&self) -> Vec<PathBuf> {
        config_paths(".aider", self.id())
    }
    fn build_command(
        &self,
        prompt: Option<&str>,
        auto_approve: bool,
        tail: &[String],
    ) -> Result<CommandSpec> {
        let mut args = vec![];
        if auto_approve {
            args.push("--yes-always".into());
        }
        if prompt.is_some() {
            args.push("--message".into());
        }
        Ok(command(self, args, prompt, tail))
    }
}

impl AgentAdapter for GenericAdapter {
    fn id(&self) -> &str {
        "generic"
    }
    fn binary_name(&self) -> &str {
        ""
    }
    fn config_rw_paths(&self) -> Vec<PathBuf> {
        vec![]
    }
    fn build_command(&self, _: Option<&str>, _: bool, tail: &[String]) -> Result<CommandSpec> {
        let (program, args) = tail
            .split_first()
            .context("Generic adapter requires -- <cmd...>")?;
        Ok(CommandSpec {
            program: program.clone(),
            args: args.to_vec(),
            extra_env: vec![],
            rw_config_dirs: vec![],
        })
    }
}

pub struct CustomAdapter {
    id: String,
    cfg: CustomAdapterConfig,
}

impl CustomAdapter {
    pub fn new(id: String, cfg: CustomAdapterConfig) -> Self {
        Self { id, cfg }
    }
}

impl AgentAdapter for CustomAdapter {
    fn id(&self) -> &str {
        &self.id
    }
    fn binary_name(&self) -> &str {
        &self.cfg.program
    }
    fn config_rw_paths(&self) -> Vec<PathBuf> {
        self.cfg.rw_config_dirs.clone()
    }
    fn build_command(
        &self,
        prompt: Option<&str>,
        auto_approve: bool,
        tail: &[String],
    ) -> Result<CommandSpec> {
        let mut args = self.cfg.args.clone();
        let mut substituted = false;
        for arg in &mut args {
            if arg.contains("{prompt}") {
                let Some(text) = prompt else {
                    bail!(
                        "Custom adapter '{}' requires --prompt for {{prompt}} placeholder",
                        self.id
                    );
                };
                *arg = arg.replace("{prompt}", text);
                substituted = true;
            }
        }
        if auto_approve {
            args.extend_from_slice(&self.cfg.auto_approve_args);
        }
        if substituted {
            return Ok(command(self, args, None, tail));
        }
        if prompt.is_some() {
            args.extend(self.cfg.prompt_flag.iter().cloned());
        }
        Ok(command(self, args, prompt, tail))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        adapter::{probe::probe_adapters, resolve_adapter},
        config::CageConfig,
        git::tests::TempRepo,
    };

    #[test]
    fn builtin_commands() -> Result<()> {
        let _repo = TempRepo::new()?;
        let tail = ["--tail".into()];
        for (adapter, expected) in builtin_adapters().into_iter().zip([
            ["exec", "--full-auto", "two words", "--tail"],
            [
                "--dangerously-skip-permissions",
                "-p",
                "two words",
                "--tail",
            ],
            ["--yes-always", "--message", "two words", "--tail"],
        ]) {
            let spec = adapter.build_command(Some("two words"), true, &tail)?;
            assert_eq!(spec.program, adapter.id());
            assert_eq!(spec.args, expected);
            assert_eq!(spec.rw_config_dirs, adapter.config_rw_paths());
            assert_eq!(adapter.build_command(None, false, &tail)?.args, tail);
        }
        assert_eq!(
            CodexAdapter.build_command(None, true, &[])?.args,
            ["--full-auto"]
        );
        assert_eq!(
            CodexAdapter.build_command(Some("p"), false, &[])?.args,
            ["exec", "p"]
        );
        assert_eq!(
            ClaudeAdapter.build_command(Some("p"), false, &[])?.args,
            ["-p", "p"]
        );
        assert_eq!(
            AiderAdapter.build_command(Some("p"), false, &[])?.args,
            ["--message", "p"]
        );
        Ok(())
    }

    #[test]
    fn generic_passthrough() -> Result<()> {
        let _repo = TempRepo::new()?;
        let args = ["echo".into(), "two words".into()];
        let adapter = resolve_adapter(None, &args, &CageConfig::default())?;
        let spec = adapter.build_command(Some("ignored"), true, &args)?;
        assert_eq!(spec.program, "echo");
        assert_eq!(spec.args, ["two words"]);
        assert!(GenericAdapter.build_command(None, false, &[]).is_err());
        Ok(())
    }

    #[test]
    fn claude_honors_custom_config_without_overriding_env() -> Result<()> {
        let repo = TempRepo::new()?;
        let custom = repo.0.join("custom-claude-cfg");
        let spec = ClaudeAdapter.configured_command(vec![], Some(custom.as_os_str()));
        assert_eq!(spec.rw_config_dirs, [custom]);
        assert!(spec.extra_env.is_empty());
        Ok(())
    }

    #[test]
    fn claude_defaults_to_its_config_directory() -> Result<()> {
        let _repo = TempRepo::new()?;
        for value in [None, Some(OsStr::new(""))] {
            let spec = ClaudeAdapter.configured_command(vec![], value);
            assert_eq!(spec.rw_config_dirs, config_paths(".claude", "claude"));
            if let Some(dir) = spec.rw_config_dirs.first().and_then(|p| p.to_str()) {
                assert_eq!(spec.extra_env, [("CLAUDE_CONFIG_DIR".into(), dir.into())]);
            }
        }
        Ok(())
    }

    #[test]
    fn custom_prompt_placeholders_take_priority_and_require_a_prompt() -> Result<()> {
        let _repo = TempRepo::new()?;
        let cfg = toml::from_str(
            r#"
            program = "local-tool"
            args = ["{prompt}", "prefix:{prompt}"]
            prompt_flag = "-p"
            auto_approve_args = ["--yes"]
        "#,
        )?;
        let adapter = CustomAdapter::new("local".into(), cfg);
        let spec = adapter.build_command(Some("two words"), true, &["tail".into()])?;
        assert_eq!(
            spec.args,
            ["two words", "prefix:two words", "--yes", "tail"]
        );
        let error = adapter.build_command(None, false, &[]).unwrap_err();
        assert!(error.to_string().contains("requires --prompt"));
        Ok(())
    }

    #[test]
    fn custom_prompt_flag_only_appears_with_a_prompt() -> Result<()> {
        let _repo = TempRepo::new()?;
        let cfg = toml::from_str(
            r#"
            program = "local-tool"
            args = ["start"]
            prompt_flag = "-p"
            auto_approve_args = ["--yes"]
        "#,
        )?;
        let adapter = CustomAdapter::new("local".into(), cfg);
        let tail = ["tail".into()];
        let spec = adapter.build_command(Some("two words"), true, &tail)?;
        assert_eq!(spec.args, ["start", "--yes", "-p", "two words", "tail"]);
        assert_eq!(
            adapter.build_command(None, false, &tail)?.args,
            ["start", "tail"]
        );
        Ok(())
    }

    #[test]
    fn custom_override() -> Result<()> {
        let repo = TempRepo::new()?;
        std::fs::write(
            repo.0.join(".cage.toml"),
            r#"[adapters.codex]
program="local-tool"
args=["start"]
auto_approve_args=["--yes"]
rw_config_dirs=["~/settings"]
"#,
        )?;
        let config = CageConfig::load(&repo.0)?;
        let adapter = resolve_adapter(Some("codex"), &[], &config)?;
        let spec = adapter.build_command(Some("p"), true, &["tail".into()])?;
        assert_eq!(spec.program, "local-tool");
        assert_eq!(spec.args, ["start", "--yes", "p", "tail"]);
        assert_eq!(
            spec.rw_config_dirs,
            [crate::sandbox::resolve_config_rw_dir(Path::new(
                "~/settings"
            ))?]
        );
        assert_eq!(adapter.build_command(None, false, &[])?.args, ["start"]);
        let probes = probe_adapters(&config);
        assert_eq!(probes.len(), 3);
        assert!(probes
            .iter()
            .any(|p| p.id == "codex" && p.binary == "local-tool"));
        Ok(())
    }
}
