pub mod presets;
pub mod probe;
pub mod resolve;

use crate::config::CageConfig;
use anyhow::{bail, Result};
use presets::{builtin_adapters, CustomAdapter, GenericAdapter};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub extra_env: Vec<(String, String)>,
    pub rw_config_dirs: Vec<PathBuf>,
}

pub trait AgentAdapter: Send + Sync {
    fn id(&self) -> &str;
    fn binary_name(&self) -> &str;
    fn build_command(
        &self,
        prompt: Option<&str>,
        auto_approve: bool,
        passthrough_args: &[String],
    ) -> Result<CommandSpec>;
    fn resume_command(
        &self,
        prompt: Option<&str>,
        auto_approve: bool,
        passthrough_args: &[String],
    ) -> Result<CommandSpec>;
    fn config_rw_paths(&self) -> Vec<PathBuf>;
}

pub fn resolve_adapter(
    name: Option<&str>,
    passthrough_args: &[String],
    config: &CageConfig,
) -> Result<Box<dyn AgentAdapter>> {
    if name == Some("generic") || (name.is_none() && !passthrough_args.is_empty()) {
        return Ok(Box::new(GenericAdapter));
    }
    let mut builtins = builtin_adapters();
    if let Some(id) = name {
        if let Some(cfg) = config.adapters.get(id) {
            return Ok(Box::new(CustomAdapter::new(id.to_owned(), cfg.clone())));
        }
        if let Some(index) = builtins.iter().position(|a| a.id() == id) {
            return Ok(builtins.swap_remove(index));
        }
    }
    let mut available: Vec<_> = builtins.iter().map(|adapter| adapter.id()).collect();
    available.push("generic");
    for id in config.adapters.keys() {
        if !available.contains(&id.as_str()) {
            available.push(id);
        }
    }
    bail!(
        "Unknown or missing adapter '{}'. Available adapters: {}. Use -- <cmd...> for passthrough.",
        name.unwrap_or(""),
        available.join(", ")
    )
}

pub fn require_prompt<'a>(adapter_id: &str, prompt: Option<&'a str>) -> Result<&'a str> {
    match prompt.filter(|text| !text.trim().is_empty()) {
        Some(text) => Ok(text),
        None => bail!(
            "Agent adapter '{adapter_id}' is non-interactive and requires a non-empty prompt; pass -p/--prompt <text>"
        ),
    }
}
