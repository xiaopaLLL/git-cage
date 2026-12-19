use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct TempRepo(PathBuf);

impl TempRepo {
    fn new() -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "cage-show-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path)?;
        let repo = Self(path);
        for args in [
            vec!["init", "-q"],
            vec!["config", "core.autocrlf", "false"],
            vec!["config", "user.name", "Test"],
            vec!["config", "user.email", "test@example.invalid"],
            vec!["config", "commit.gpgsign", "false"],
        ] {
            let status = Command::new("git")
                .current_dir(&repo.0)
                .args(args)
                .status()?;
            ensure!(status.success(), "git setup failed");
        }
        fs::write(repo.0.join("README.md"), "base\n")?;
        for args in [
            vec!["add", "README.md"],
            vec!["commit", "-q", "-m", "initial"],
        ] {
            let status = Command::new("git")
                .current_dir(&repo.0)
                .args(args)
                .status()?;
            ensure!(status.success(), "git commit failed");
        }
        Ok(repo)
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn cage(repo: &TempRepo) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cage"));
    cmd.current_dir(&repo.0);
    cmd
}

#[test]
fn show_reports_real_fields_and_hides_verify_command() -> Result<()> {
    let repo = TempRepo::new()?;
    let (shell, flag, cmd_str) = if cfg!(windows) {
        ("cmd", "/C", "echo line1> note.txt & echo line2>> note.txt")
    } else {
        ("sh", "-c", "printf 'line1\nline2\n' > note.txt")
    };
    let secret = "echo verify-ok-TOKEN12345";
    let run = cage(&repo)
        .args([
            "run", "--wait", "--name", "demo", "--verify", secret, "--", shell, flag, cmd_str,
        ])
        .output()?;
    ensure!(run.status.success(), "{run:?}");

    let json_out = cage(&repo).args(["show", "demo", "--json"]).output()?;
    ensure!(json_out.status.success(), "{json_out:?}");
    let stdout = String::from_utf8(json_out.stdout)?;
    assert!(!stdout.contains("TOKEN12345"), "{stdout}");
    assert!(!stdout.contains("verify_cmd"), "{stdout}");
    let value: Value = serde_json::from_str(&stdout).context("parse show json")?;
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["id"], "demo");
    assert_eq!(value["state"], "EXITED(0)");
    assert_eq!(value["active"], false);
    assert_eq!(value["exit_code"], 0);
    assert_eq!(value["verify_configured"], true);
    assert_eq!(value["verify"], "PASS");
    assert_eq!(value["verify_stale"], false);
    assert_eq!(value["untracked_files"], 1);
    assert!(value["sandbox_tier"].is_string(), "{value}");
    assert!(value["head_commit"].is_string(), "{value}");
    assert!(value["base_commit"].is_string(), "{value}");

    let human = cage(&repo).args(["show", "demo"]).output()?;
    ensure!(human.status.success(), "{human:?}");
    let text = String::from_utf8(human.stdout)?;
    assert!(
        text.contains("demo") && text.contains("PASS") && !text.contains("TOKEN12345"),
        "{text}"
    );

    let unknown = cage(&repo).args(["show", "does-not-exist"]).output()?;
    assert!(!unknown.status.success());
    Ok(())
}

#[test]
fn show_marks_legacy_metadata_sandbox_and_stale_honestly() -> Result<()> {
    let repo = TempRepo::new()?;
    let spawned = cage(&repo).args(["spawn", "legacy"]).output()?;
    ensure!(spawned.status.success(), "{spawned:?}");
    let meta_path = repo.0.join(".cage").join("meta").join("legacy.json");
    let mut meta: Value = serde_json::from_slice(&fs::read(&meta_path)?)?;
    meta.as_object_mut()
        .context("meta object")?
        .remove("sandbox_tier");
    meta["last_verify"] = serde_json::json!({"Passed": {"summary": "old"}});
    fs::write(&meta_path, serde_json::to_vec_pretty(&meta)?)?;

    let out = cage(&repo).args(["show", "legacy", "--json"]).output()?;
    ensure!(out.status.success(), "{out:?}");
    let value: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(value["sandbox_tier"], Value::Null);
    assert_eq!(value["verify"], "STALE");
    assert_eq!(value["verify_stale"], true);
    assert_eq!(value["state"], "IDLE");

    let human = cage(&repo).args(["show", "legacy"]).output()?;
    ensure!(human.status.success(), "{human:?}");
    let text = String::from_utf8(human.stdout)?;
    assert!(text.contains("unknown") && text.contains("STALE"), "{text}");
    Ok(())
}
