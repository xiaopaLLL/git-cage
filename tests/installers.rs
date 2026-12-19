mod common;

use anyhow::{ensure, Result};
use common::{TempRepo, CAGE};
use std::{env, fs, path::Path, process::Command};

#[test]
fn offline_installer_checks_channels_path_and_downgrades() -> Result<()> {
    let repo = TempRepo::new("cage installer")?;
    repo.commit_config("")?;
    let version = repo.cage(&["--version"])?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixtures = root.join("tests").join("install");
    let bin = repo.0.join("tools");
    fs::create_dir(&bin)?;
    // Only this fake Cargo is visible to the installer. Also use it as an
    // older release binary so the Windows test exercises a real PE file.
    let compiler = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let status = Command::new(compiler)
        .current_dir(&repo.0)
        .arg(fixtures.join("cargo.rs"))
        .arg("-o")
        .arg(bin.join(format!("cargo{}", env::consts::EXE_SUFFIX)))
        .status()?;
    ensure!(status.success(), "Building the offline installer fixture");
    #[cfg(windows)]
    let shells = ["powershell.exe"];
    #[cfg(unix)]
    let shells = ["sh"];
    for shell in shells {
        let mut command = Command::new(shell);
        #[cfg(windows)]
        command.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ]);
        let script = if cfg!(windows) {
            "install.ps1"
        } else {
            "install.sh"
        };
        let output = command
            .arg(fixtures.join(script))
            .arg(root.join(script))
            .current_dir(&repo.0)
            .env("TEST_CAGE", CAGE)
            .env("TEST_VERSION", version.trim())
            .env("CAGE_NO_MODIFY_PATH", "1")
            .env("CARGO_NET_OFFLINE", "true")
            .env_remove("CAGE_CHANNEL")
            .env_remove("CAGE_LIBC")
            .env_remove("TEST_GLIBC_WARNING")
            .env_remove("PSModulePath")
            .env_remove("CAGE_VERSION")
            .env_remove("CAGE_ALLOW_DOWNGRADE")
            .output()?;
        ensure!(
            output.status.success(),
            "Installer test failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}
