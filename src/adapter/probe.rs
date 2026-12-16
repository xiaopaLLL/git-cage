use super::presets::builtin_adapters;
use crate::config::CageConfig;
use anyhow::{ensure, Context, Result};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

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

pub fn open_in_editor(worktree_path: &Path, preferred: Option<&str>) -> Result<String> {
    ensure!(
        worktree_path.exists(),
        "Task worktree does not exist: {}",
        worktree_path.display()
    );
    let (name, bin) = if let Some(editor) = preferred {
        let bin = if Path::new(editor).is_file() {
            PathBuf::from(editor)
        } else {
            which::which(editor).with_context(|| format!("Finding editor {editor} on PATH"))?
        };
        (editor.to_owned(), bin)
    } else {
        probe_editors()
            .into_iter()
            .find_map(|probe| probe.installed_path.map(|path| (probe.id, path)))
            .context(
                "No supported editor found on PATH (tried cursor, code, zed); pass --with <editor>",
            )?
    };
    let child = Command::new(&bin)
        .arg(worktree_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("Launching editor {}", bin.display()))?;
    drop(child);
    Ok(name)
}
