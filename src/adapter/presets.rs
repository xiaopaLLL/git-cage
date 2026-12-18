use super::{require_prompt, AgentAdapter, CommandSpec};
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
pub struct DshAdapter;
pub struct GeminiAdapter;
pub struct OpenCodeAdapter;
pub struct GenericAdapter;

pub fn builtin_adapters() -> Vec<Box<dyn AgentAdapter>> {
    vec![
        Box::new(CodexAdapter),
        Box::new(ClaudeAdapter),
        Box::new(AiderAdapter),
        Box::new(DshAdapter),
        Box::new(GeminiAdapter),
        Box::new(OpenCodeAdapter),
    ]
}

fn home_dir() -> Option<PathBuf> {
    let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn config_override(value: Option<&OsStr>) -> Option<PathBuf> {
    let path = Path::new(value.filter(|v| !v.is_empty())?);
    // Preserve invalid overrides so sandbox validation can reject them.
    Some(crate::sandbox::resolve_config_rw_dir(path).unwrap_or_else(|_| path.to_owned()))
}

fn config_paths(dir: &str, name: &str) -> Vec<PathBuf> {
    let Some(home) = home_dir() else {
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

fn builtin_args(
    mut args: Vec<String>,
    tail: &[String],
    prompt_flag: Option<&str>,
    prompt: Option<&str>,
) -> Vec<String> {
    args.extend_from_slice(tail);
    if let Some(text) = prompt {
        args.extend(prompt_flag.map(str::to_owned));
        args.push(text.into());
    }
    args
}

fn command(adapter: &dyn AgentAdapter, args: Vec<String>) -> CommandSpec {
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
        match config_override(env::var_os("CODEX_HOME").as_deref()) {
            Some(dir) => vec![dir],
            None => config_paths(".codex", self.id()),
        }
    }
    fn build_command(
        &self,
        prompt: Option<&str>,
        auto_approve: bool,
        tail: &[String],
    ) -> Result<CommandSpec> {
        let prompt = Some(require_prompt(self.id(), prompt)?);
        let mut args = vec!["exec".into()];
        if auto_approve {
            args.push("--dangerously-bypass-approvals-and-sandbox".into());
        }
        Ok(command(self, builtin_args(args, tail, None, prompt)))
    }

    fn resume_command(
        &self,
        prompt: Option<&str>,
        auto_approve: bool,
        tail: &[String],
    ) -> Result<CommandSpec> {
        let prompt = Some(require_prompt(self.id(), prompt)?);
        let mut args = vec!["exec".into(), "resume".into(), "--last".into()];
        if auto_approve {
            args.push("--dangerously-bypass-approvals-and-sandbox".into());
        }
        Ok(command(self, builtin_args(args, tail, None, prompt)))
    }
}

impl ClaudeAdapter {
    fn config_dirs(&self, env_dir: Option<&OsStr>) -> Vec<PathBuf> {
        match config_override(env_dir) {
            Some(dir) => vec![dir],
            None => config_paths(".claude", self.id()),
        }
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
        let prompt = Some(require_prompt(self.id(), prompt)?);
        let mut args = vec![];
        if auto_approve {
            args.push("--dangerously-skip-permissions".into());
        }
        let args = builtin_args(args, tail, Some("-p"), prompt);
        Ok(self.configured_command(args, env::var_os("CLAUDE_CONFIG_DIR").as_deref()))
    }

    fn resume_command(
        &self,
        prompt: Option<&str>,
        auto_approve: bool,
        tail: &[String],
    ) -> Result<CommandSpec> {
        let mut spec = self.build_command(prompt, auto_approve, tail)?;
        spec.args.insert(0, "--continue".into());
        Ok(spec)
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
        let prompt = Some(require_prompt(self.id(), prompt)?);
        let mut args = vec![];
        if auto_approve {
            args.push("--yes-always".into());
        }
        Ok(command(
            self,
            builtin_args(args, tail, Some("--message"), prompt),
        ))
    }

    fn resume_command(
        &self,
        prompt: Option<&str>,
        auto_approve: bool,
        tail: &[String],
    ) -> Result<CommandSpec> {
        let mut spec = self.build_command(prompt, auto_approve, tail)?;
        spec.args.insert(0, "--restore-chat-history".into());
        Ok(spec)
    }
}

impl AgentAdapter for DshAdapter {
    fn id(&self) -> &str {
        "dsh"
    }
    fn binary_name(&self) -> &str {
        self.id()
    }
    fn config_rw_paths(&self) -> Vec<PathBuf> {
        config_override(env::var_os("DSH_HOME").as_deref())
            .or_else(|| home_dir().map(|home| home.join(".dsh")))
            .into_iter()
            .collect()
    }
    fn build_command(
        &self,
        prompt: Option<&str>,
        auto_approve: bool,
        tail: &[String],
    ) -> Result<CommandSpec> {
        let prompt = Some(require_prompt(self.id(), prompt)?);
        let mut args = vec!["headless".into()];
        if auto_approve {
            args.extend(["--approval-policy".into(), "never".into()]);
        }
        Ok(command(self, builtin_args(args, tail, None, prompt)))
    }

    fn resume_command(
        &self,
        prompt: Option<&str>,
        auto_approve: bool,
        tail: &[String],
    ) -> Result<CommandSpec> {
        let prompt = Some(require_prompt(self.id(), prompt)?);
        let has_flag = |flag: &str| {
            tail.iter()
                .any(|arg| arg == flag || arg.split_once('=').is_some_and(|(key, _)| key == flag))
        };
        if !has_flag("--session-id") {
            bail!("dsh requires an explicit session id to resume; pass -- --session-id <id>");
        }
        self.build_command(prompt, auto_approve, tail)
    }
}

impl AgentAdapter for GeminiAdapter {
    fn id(&self) -> &str {
        "gemini"
    }
    fn binary_name(&self) -> &str {
        self.id()
    }
    fn config_rw_paths(&self) -> Vec<PathBuf> {
        config_override(env::var_os("GEMINI_CLI_HOME").as_deref())
            .or_else(home_dir)
            .map(|home| home.join(".gemini"))
            .into_iter()
            .collect()
    }
    fn build_command(
        &self,
        prompt: Option<&str>,
        auto_approve: bool,
        tail: &[String],
    ) -> Result<CommandSpec> {
        let prompt = Some(require_prompt(self.id(), prompt)?);
        let mut args = vec![];
        if auto_approve {
            args.extend(["--approval-mode".into(), "yolo".into()]);
        }
        Ok(command(
            self,
            builtin_args(args, tail, Some("--prompt"), prompt),
        ))
    }

    fn resume_command(
        &self,
        prompt: Option<&str>,
        auto_approve: bool,
        tail: &[String],
    ) -> Result<CommandSpec> {
        let mut spec = self.build_command(prompt, auto_approve, tail)?;
        spec.args.splice(..0, ["--resume".into(), "latest".into()]);
        Ok(spec)
    }
}

impl AgentAdapter for OpenCodeAdapter {
    fn id(&self) -> &str {
        "opencode"
    }
    fn binary_name(&self) -> &str {
        self.id()
    }
    fn config_rw_paths(&self) -> Vec<PathBuf> {
        let home = home_dir();
        let mut paths = Vec::new();
        let config = config_override(env::var_os("OPENCODE_CONFIG_DIR").as_deref()).or_else(|| {
            home.as_ref()
                .map(|dir| dir.join(".config").join("opencode"))
        });
        paths.extend(config);
        if let Some(home) = home {
            paths.push(home.join(".local").join("share").join("opencode"));
            paths.push(home.join(".cache").join("opencode"));
        }
        paths
    }
    fn build_command(
        &self,
        prompt: Option<&str>,
        auto_approve: bool,
        tail: &[String],
    ) -> Result<CommandSpec> {
        let prompt = Some(require_prompt(self.id(), prompt)?);
        let mut args = vec!["run".into()];
        if auto_approve {
            args.push("--auto".into());
        }
        Ok(command(self, builtin_args(args, tail, None, prompt)))
    }

    fn resume_command(
        &self,
        prompt: Option<&str>,
        auto_approve: bool,
        tail: &[String],
    ) -> Result<CommandSpec> {
        let mut spec = self.build_command(prompt, auto_approve, tail)?;
        spec.args.insert(1, "--continue".into());
        Ok(spec)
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

    fn resume_command(
        &self,
        prompt: Option<&str>,
        auto_approve: bool,
        tail: &[String],
    ) -> Result<CommandSpec> {
        if tail.is_empty() {
            bail!("Generic tasks cannot be resumed without -- <cmd...>; pass --agent <name> or -- <cmd...>");
        }
        self.build_command(prompt, auto_approve, tail)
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

    fn expand(
        &self,
        mut args: Vec<String>,
        prompt: Option<&str>,
        auto_approve: bool,
        tail: &[String],
    ) -> Result<CommandSpec> {
        let prompt = require_prompt(&self.id, prompt)?;
        let mut substituted = false;
        for arg in &mut args {
            if arg.contains("{prompt}") {
                *arg = arg.replace("{prompt}", prompt);
                substituted = true;
            }
        }
        if auto_approve {
            args.extend_from_slice(&self.cfg.auto_approve_args);
        }
        if !substituted {
            args.extend(self.cfg.prompt_flag.iter().cloned());
            args.push(prompt.into());
        }
        args.extend_from_slice(tail);
        Ok(command(self, args))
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
        self.expand(self.cfg.args.clone(), prompt, auto_approve, tail)
    }

    fn resume_command(
        &self,
        prompt: Option<&str>,
        auto_approve: bool,
        tail: &[String],
    ) -> Result<CommandSpec> {
        if self.cfg.resume_args.is_empty() {
            bail!(
                "Custom adapter '{}' does not configure resume_args in .cage.toml",
                self.id
            );
        }
        self.expand(self.cfg.resume_args.clone(), prompt, auto_approve, tail)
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
    fn builtin_resume_commands() -> Result<()> {
        let _repo = TempRepo::new()?;
        let cases = [
            (
                "codex",
                vec![
                    "exec",
                    "resume",
                    "--last",
                    "--dangerously-bypass-approvals-and-sandbox",
                    "tail",
                    "do more",
                ],
            ),
            (
                "claude",
                vec![
                    "--continue",
                    "--dangerously-skip-permissions",
                    "tail",
                    "-p",
                    "do more",
                ],
            ),
            (
                "aider",
                vec![
                    "--restore-chat-history",
                    "--yes-always",
                    "tail",
                    "--message",
                    "do more",
                ],
            ),
            (
                "gemini",
                vec![
                    "--resume",
                    "latest",
                    "--approval-mode",
                    "yolo",
                    "tail",
                    "--prompt",
                    "do more",
                ],
            ),
            (
                "opencode",
                vec!["run", "--continue", "--auto", "tail", "do more"],
            ),
        ];
        let tail = ["tail".into()];
        for (id, prompted) in cases {
            let adapter = resolve_adapter(Some(id), &[], &CageConfig::default())?;
            let spec = adapter.resume_command(Some("do more"), true, &tail)?;
            assert_eq!(spec.program, id);
            assert_eq!(spec.args, prompted);
            assert_eq!(spec.rw_config_dirs, adapter.config_rw_paths());
            assert_eq!(
                spec.extra_env,
                adapter.build_command(Some("hi"), false, &[])?.extra_env
            );
            for prompt in [None, Some(""), Some("   ")] {
                assert!(adapter.resume_command(prompt, true, &tail).is_err());
                assert!(adapter.build_command(prompt, true, &tail).is_err());
            }
        }
        Ok(())
    }

    #[test]
    fn dsh_resume_requires_mode_specific_session_flags() -> Result<()> {
        let _repo = TempRepo::new()?;
        for prompt in [None, Some(""), Some("   ")] {
            let tail = vec!["--session-id".into(), "123".into()];
            let error = DshAdapter
                .resume_command(prompt, true, &tail)
                .unwrap_err()
                .to_string();
            assert!(error.contains("prompt"), "{error}");
        }
        for tail in [vec![], vec!["--resume".into(), "123".into()]] {
            assert!(DshAdapter
                .resume_command(Some("more"), true, &tail)
                .unwrap_err()
                .to_string()
                .contains("--session-id"));
        }
        for tail in [
            vec!["--session-id".into(), "123".into()],
            vec!["--session-id=123".into()],
        ] {
            let mut expected = vec!["headless", "--approval-policy", "never"];
            expected.extend(tail.iter().map(String::as_str));
            expected.push("more");
            assert_eq!(
                DshAdapter.resume_command(Some("more"), true, &tail)?.args,
                expected
            );
        }
        Ok(())
    }

    #[test]
    fn generic_and_custom_resume_require_explicit_commands() -> Result<()> {
        let _repo = TempRepo::new()?;
        let spec =
            GenericAdapter.resume_command(None, true, &["git".into(), "--version".into()])?;
        assert_eq!(spec.program, "git");
        assert_eq!(spec.args, ["--version"]);
        assert!(GenericAdapter
            .resume_command(None, false, &[])
            .unwrap_err()
            .to_string()
            .contains("--agent"));
        let cfg = toml::from_str(
            r#"
            program = "local"
            args = ["start"]
            auto_approve_args = ["--yes"]
            prompt_flag = "-p"
        "#,
        )?;
        let mut adapter = CustomAdapter::new("local".into(), cfg);
        let tail = ["tail".into()];
        assert!(adapter
            .resume_command(Some("more"), false, &tail)
            .unwrap_err()
            .to_string()
            .contains("resume_args"));
        adapter.cfg.resume_args = vec!["resume".into()];
        assert!(adapter.resume_command(None, false, &tail).is_err());
        assert_eq!(
            adapter.resume_command(Some("more"), true, &tail)?.args,
            ["resume", "--yes", "-p", "more", "tail"]
        );
        adapter.cfg.resume_args.push("text={prompt}".into());
        assert_eq!(
            adapter.resume_command(Some("more"), true, &tail)?.args,
            ["resume", "text=more", "--yes", "tail"]
        );
        assert!(adapter.resume_command(None, false, &tail).is_err());
        Ok(())
    }

    #[test]
    fn builtin_commands() -> Result<()> {
        let _repo = TempRepo::new()?;
        let tail = ["--model".into(), "model name".into()];
        let bypass = "--dangerously-bypass-approvals-and-sandbox";
        let skip = "--dangerously-skip-permissions";
        let cases = [
            (
                "codex",
                vec!["exec", bypass, "--model", "model name", "two words"],
                vec!["exec", "two words"],
            ),
            (
                "claude",
                vec![skip, "--model", "model name", "-p", "two words"],
                vec!["-p", "two words"],
            ),
            (
                "aider",
                vec![
                    "--yes-always",
                    "--model",
                    "model name",
                    "--message",
                    "two words",
                ],
                vec!["--message", "two words"],
            ),
            (
                "dsh",
                vec![
                    "headless",
                    "--approval-policy",
                    "never",
                    "--model",
                    "model name",
                    "two words",
                ],
                vec!["headless", "two words"],
            ),
            (
                "gemini",
                vec![
                    "--approval-mode",
                    "yolo",
                    "--model",
                    "model name",
                    "--prompt",
                    "two words",
                ],
                vec!["--prompt", "two words"],
            ),
            (
                "opencode",
                vec!["run", "--auto", "--model", "model name", "two words"],
                vec!["run", "two words"],
            ),
        ];
        let adapters = builtin_adapters();
        assert_eq!(adapters.len(), cases.len());
        for (adapter, (id, approved, plain)) in adapters.iter().zip(cases) {
            assert_eq!(adapter.id(), id);
            let resolved = resolve_adapter(Some(id), &[], &CageConfig::default())?;
            let spec = resolved.build_command(Some("two words"), true, &tail)?;
            assert_eq!(spec.program, id);
            assert_eq!(spec.args, approved, "{id}");
            assert_eq!(spec.rw_config_dirs, adapter.config_rw_paths());
            assert_eq!(
                adapter.build_command(Some("two words"), false, &[])?.args,
                plain,
                "{id}"
            );
            assert!(adapter.build_command(None, false, &tail).is_err(), "{id}");
            assert!(
                adapter.build_command(Some(" "), true, &tail).is_err(),
                "{id}"
            );
        }
        Ok(())
    }

    #[test]
    fn builtin_config_overrides() -> Result<()> {
        const CASE: &str = "CAGE_TEST_ADAPTER_CONFIG_CASE";
        let repo = TempRepo::new()?;
        if let Ok(case) = env::var(CASE) {
            let home = home_dir().context("Missing test home")?;
            let config = home.join(".config");
            let custom = match case.as_str() {
                "absolute" => Some(home.join("custom dir")),
                "expanded" => Some(home.join("settings")),
                "invalid" => Some(PathBuf::from("relative")),
                _ => None,
            };
            let codex = match &custom {
                Some(dir) => vec![dir.clone()],
                None => vec![home.join(".codex"), config.join("codex")],
            };
            assert_eq!(CodexAdapter.config_rw_paths(), codex);
            assert_eq!(
                DshAdapter.config_rw_paths(),
                [custom.clone().unwrap_or_else(|| home.join(".dsh"))]
            );
            assert_eq!(
                GeminiAdapter.config_rw_paths(),
                [custom.as_ref().unwrap_or(&home).join(".gemini")]
            );
            assert_eq!(
                OpenCodeAdapter.config_rw_paths(),
                [
                    custom.unwrap_or_else(|| config.join("opencode")),
                    home.join(".local").join("share").join("opencode"),
                    home.join(".cache").join("opencode"),
                ]
            );
            assert_eq!(
                AiderAdapter.config_rw_paths(),
                [home.join(".aider"), config.join("aider")]
            );
            assert_eq!(
                ClaudeAdapter.config_rw_paths(),
                [home.join(".claude"), home.join(".claude.json")]
            );
            return Ok(());
        }

        // Isolate environment changes from parallel tests.
        std::fs::write(repo.0.join(".claude.json"), "{}")?;
        for (case, value) in [
            ("unset", None),
            ("empty", Some(PathBuf::new())),
            ("absolute", Some(repo.0.join("custom dir"))),
            ("expanded", Some(Path::new("~").join("settings"))),
            ("invalid", Some(PathBuf::from("relative"))),
        ] {
            let mut child = std::process::Command::new(env::current_exe()?);
            child
                .arg("builtin_config_overrides")
                .env(CASE, case)
                .env("HOME", &repo.0)
                .env("USERPROFILE", &repo.0)
                .env_remove("CLAUDE_CONFIG_DIR");
            for key in [
                "CODEX_HOME",
                "DSH_HOME",
                "GEMINI_CLI_HOME",
                "OPENCODE_CONFIG_DIR",
            ] {
                if let Some(path) = &value {
                    child.env(key, path);
                } else {
                    child.env_remove(key);
                }
            }
            let output = child.output()?;
            assert!(output.status.success(), "{case}: {output:?}");
        }
        Ok(())
    }

    #[test]
    fn available_adapters_include_custom_names_once() -> Result<()> {
        let _repo = TempRepo::new()?;
        let config = toml::from_str(
            "[adapters.codex]\nprogram='override'\n[adapters.local]\nprogram='echo'",
        )?;
        let error = resolve_adapter(Some("unknown"), &[], &config)
            .err()
            .context("Expected unknown adapter")?;
        assert!(
            error.to_string().contains(
                "Available adapters: codex, claude, aider, dsh, gemini, opencode, generic, local."
            ),
            "{error}"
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
        assert!(error.to_string().contains("prompt"));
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
        assert!(adapter.build_command(None, false, &tail).is_err());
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
        assert!(adapter.build_command(None, false, &[]).is_err());
        let probes = probe_adapters(&config);
        assert_eq!(probes.len(), builtin_adapters().len());
        assert!(probes
            .iter()
            .any(|p| p.id == "codex" && p.binary == "local-tool"));
        Ok(())
    }
}
