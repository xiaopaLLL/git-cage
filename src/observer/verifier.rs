//! Automatic post-exit verification runner (`--verify`).

use crate::event::{AppEvent, TaskId, VerifyOutcome};
use anyhow::{Context, Result};
use std::{
    collections::VecDeque,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};

const OUTPUT_LIMIT: usize = 16 * 1024;

fn read_tail(mut reader: impl Read) -> io::Result<String> {
    let mut tail = VecDeque::with_capacity(OUTPUT_LIMIT);
    let mut buf = [0; 4096];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        tail.drain(..(tail.len() + n).saturating_sub(OUTPUT_LIMIT));
        tail.extend(&buf[..n]);
    }
    Ok(String::from_utf8_lossy(tail.make_contiguous())
        .trim()
        .to_owned())
}

fn execute(path: &Path, command: &str, env: &[(String, String)]) -> Result<VerifyOutcome> {
    #[cfg(unix)]
    let (shell, flag) = ("sh", "-c");
    #[cfg(windows)]
    let (shell, flag) = ("cmd", "/C");

    // A shared pipe preserves write order and lets one reader drain both streams.
    let (reader, writer) = io::pipe().context("Creating verification pipe")?;
    let mut child = Command::new(shell)
        .arg(flag)
        .arg(command)
        .current_dir(path)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(writer.try_clone().context("Cloning verification pipe")?)
        .stderr(writer)
        .spawn()
        .context("Starting verification")?;
    let output = read_tail(reader);
    let status = child.wait().context("Waiting for verification")?;
    let output = output.context("Reading verification output")?;
    if status.success() {
        let summary = output
            .lines()
            .next_back()
            .map(str::trim)
            .unwrap_or("passed (exit 0)")
            .to_owned();
        Ok(VerifyOutcome::Passed { summary })
    } else {
        Ok(VerifyOutcome::Failed {
            exit_code: status.code().unwrap_or(-1),
            output,
        })
    }
}

pub fn run_verify(
    worktree_path: &Path,
    command: &str,
    extra_env: &[(String, String)],
) -> VerifyOutcome {
    execute(worktree_path, command, extra_env).unwrap_or_else(|err| VerifyOutcome::Failed {
        exit_code: -1,
        output: format!("{err:#}"),
    })
}

pub fn spawn_verify(
    task_id: TaskId,
    worktree_path: PathBuf,
    command: String,
    extra_env: Vec<(String, String)>,
    tx: mpsc::Sender<AppEvent>,
) -> Result<()> {
    thread::Builder::new()
        .name(format!("verify-{task_id}"))
        .spawn(move || {
            let outcome = run_verify(&worktree_path, &command, &extra_env);
            let _ = tx.send(AppEvent::VerifyFinished { task_id, outcome });
        })
        .context("Starting verification thread")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::tests::TempRepo;

    #[test]
    fn silent_success_and_invalid_directory() -> Result<()> {
        let repo = TempRepo::new()?;
        assert_eq!(
            run_verify(&repo.0, "exit 0", &[]),
            VerifyOutcome::Passed {
                summary: "passed (exit 0)".into()
            }
        );
        assert!(
            matches!(run_verify(&repo.0.join("gone"), "exit 0", &[]), VerifyOutcome::Failed { exit_code: -1, output } if !output.is_empty())
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn combines_streams_and_keeps_only_the_tail() -> Result<()> {
        let repo = TempRepo::new()?;
        let command = "i=0; while [ $i -lt 5000 ]; do echo abcdefghijklmnopqrstuvwxyz; i=$((i+1)); done; echo first >&2; echo last; exit 9";
        let VerifyOutcome::Failed { exit_code, output } = run_verify(&repo.0, command, &[]) else {
            panic!("expected failure")
        };
        assert_eq!(exit_code, 9);
        assert!((OUTPUT_LIMIT - 2..=OUTPUT_LIMIT).contains(&output.len()));
        assert!(output.ends_with("first\nlast"));
        Ok(())
    }
}
