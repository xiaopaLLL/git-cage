use anyhow::{ensure, Result};
use git_cage::git::run_git;
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

pub const CAGE: &str = env!("CARGO_BIN_EXE_cage");

pub struct TempRepo(pub PathBuf);

impl TempRepo {
    pub fn new(prefix: &str) -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path)?;
        let repo = Self(path);
        run_git(&repo.0, &["init", "-q", "-b", "main"])?;
        for (key, value) in [
            ("core.autocrlf", "false"),
            ("user.name", "Cage Test"),
            ("user.email", "test@example.invalid"),
            ("commit.gpgsign", "false"),
        ] {
            run_git(&repo.0, &["config", key, value])?;
        }
        Ok(repo)
    }

    pub fn output(&self, args: &[&str]) -> Result<Output> {
        Ok(Command::new(CAGE)
            .current_dir(&self.0)
            .args(args)
            .output()?)
    }

    pub fn cage(&self, args: &[&str]) -> Result<String> {
        let output = self.output(args)?;
        ensure!(
            output.status.success(),
            "cage {args:?} failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8(output.stdout)?)
    }

    pub fn commit_config(&self, config: &str) -> Result<()> {
        fs::write(self.0.join(".cage.toml"), config)?;
        run_git(&self.0, &["add", ".cage.toml"])?;
        run_git(&self.0, &["commit", "-q", "-m", "config"])?;
        Ok(())
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
