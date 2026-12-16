use super::presets::builtin_adapters;
use crate::config::CageConfig;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct ProbeResult {
    pub id: String,
    pub binary: String,
    pub installed_path: Option<PathBuf>,
}

pub fn probe_binary(id: &str, binary: &str) -> ProbeResult {
    ProbeResult {
        id: id.to_owned(),
        binary: binary.to_owned(),
        installed_path: which::which(binary).ok(),
    }
}

pub fn probe_adapters(config: &CageConfig) -> Vec<ProbeResult> {
    builtin_adapters()
        .into_iter()
        .filter(|a| !config.adapters.contains_key(a.id()))
        .map(|a| probe_binary(a.id(), a.binary_name()))
        .chain(
            config
                .adapters
                .iter()
                .map(|(id, cfg)| probe_binary(id, &cfg.program)),
        )
        .collect()
}

pub fn probe_editors() -> Vec<ProbeResult> {
    ["cursor", "code", "zed"]
        .into_iter()
        .map(|id| probe_binary(id, id))
        .collect()
}
