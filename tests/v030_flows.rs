mod common;
#[cfg(unix)]
#[path = "common/polling.rs"]
mod polling;
#[path = "common/shell.rs"]
mod shell;

use anyhow::{ensure, Context, Result};
use common::{TempRepo, CAGE};
use git_cage::{
    event::VerifyOutcome,
    git::{
        self, run_git,
        worktree::{self, WorktreeRecord},
    },
};
#[cfg(unix)]
use polling::wait_until;
use shell::shell_cmd;
use std::{
    fs,
    io::{BufRead, BufReader},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

fn temp_repo() -> Result<TempRepo> {
    let repo = TempRepo::new("cage-v030")?;
    fs::write(repo.0.join("tracked"), "original\n")?;
    run_git(&repo.0, &["add", "tracked"])?;
    run_git(&repo.0, &["commit", "-q", "-m", "initial"])?;
    Ok(repo)
}

fn commit_helper_and_config(repo: &TempRepo, files: &[(&str, &str)], config: &str) -> Result<()> {
    for (name, content) in files {
        fs::write(repo.0.join(name), content)?;
        run_git(&repo.0, &["add", name])?;
    }
    repo.commit_config(config)
}

fn wait_record(
    ctx: &git::RepoContext,
    id: &str,
    predicate: impl Fn(&WorktreeRecord) -> bool,
) -> Result<WorktreeRecord> {
    let start = Instant::now();
    loop {
        let record = worktree::load_metadata(ctx, id)?
            .with_context(|| format!("Missing metadata for {id}"))?;
        if predicate(&record) {
            return Ok(record);
        }
        ensure!(start.elapsed() < Duration::from_secs(8), "metadata timeout");
        thread::sleep(Duration::from_millis(20));
    }
}

fn wait_inactive(ctx: &git::RepoContext, id: &str) -> Result<WorktreeRecord> {
    let start = Instant::now();
    loop {
        if !worktree::is_task_active(ctx, id)? {
            return worktree::load_metadata(ctx, id)?.context("Missing task metadata");
        }
        ensure!(
            start.elapsed() < Duration::from_secs(8),
            "task {id} stayed active"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
fn wait_file(path: &std::path::Path) -> Result<String> {
    let start = Instant::now();
    loop {
        if let Ok(text) = fs::read_to_string(path) {
            if !text.trim().is_empty() {
                return Ok(text);
            }
        }
        ensure!(
            start.elapsed() < Duration::from_secs(8),
            "missing file {}",
            path.display()
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(unix)]
fn pid_alive(pid: &str) -> Result<bool> {
    Ok(Command::new("kill")
        .args(["-0", pid.trim()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?
        .success())
}

#[test]
fn detached_worker_lifecycle_and_metadata() -> Result<()> {
    let repo = temp_repo()?;
    let verify_cmd = if cfg!(windows) {
        "powershell -NoProfile -Command Start-Sleep -Milliseconds 400; Write-Output VERIFY-OK"
    } else {
        "sleep 0.4; echo VERIFY-OK"
    };
    let (program, run_args) = shell_cmd(
        "echo START; sleep 0.8; echo END",
        "powershell -NoProfile -Command Write-Output START; Start-Sleep -Milliseconds 800; Write-Output END",
    );
    let mut args = vec![
        "run",
        "--no-sandbox",
        "--name",
        "detached",
        "--verify",
        verify_cmd,
        "--verify-timeout",
        "7",
        "--",
        program,
    ];
    args.extend(run_args);
    let start = Instant::now();
    let output = repo.output(&args)?;
    ensure!(output.status.success(), "{output:?}");
    assert!(start.elapsed() < Duration::from_secs(2), "cage run blocked");
    let stdout = String::from_utf8(output.stdout)?;
    assert!(
        stdout.contains("Started detached")
            && stdout.contains("agent=generic")
            && stdout.contains("branch=cage/detached/work")
            && stdout.contains("port="),
        "{stdout}"
    );
    let ctx = git::discover(&repo.0)?;
    assert!(worktree::is_task_active(&ctx, "detached")?);
    assert!(!worktree::worker_job_path(&ctx, "detached")?.exists());
    let error = worktree::acquire_task_lease(&ctx, "detached")
        .err()
        .context("active task lease should block")?;
    assert!(error.to_string().contains("currently active"), "{error}");

    let started = wait_record(&ctx, "detached", |record| {
        record.has_run && record.verify_cmd.is_some()
    })?;
    assert!(!started.killed);
    assert!(started.started_at_ms.is_some());
    assert!(started.finished_at_ms.is_none());
    assert_eq!(started.verify_timeout_secs, Some(7));
    assert_eq!(started.verify_cmd.as_deref(), Some(verify_cmd));
    assert!(worktree::is_task_active(&ctx, "detached")?);
    let active_rows: serde_json::Value = serde_json::from_str(&repo.cage(&["list", "--json"])?)?;
    assert_eq!(
        active_rows[0]["started_at_ms"],
        started.started_at_ms.context("Missing started_at_ms")?
    );
    assert!(active_rows[0]["finished_at_ms"].is_null());
    assert!(active_rows[0]["duration_ms"].is_u64());

    wait_record(&ctx, "detached", |record| {
        record.last_verify == Some(VerifyOutcome::Running)
    })?;
    assert!(worktree::is_task_active(&ctx, "detached")?);

    let finished = wait_inactive(&ctx, "detached")?;
    assert_eq!(finished.last_exit_code, Some(0));
    assert!(finished.has_run && !finished.killed);
    let start_ms = finished.started_at_ms.context("Missing started_at_ms")?;
    let end_ms = finished.finished_at_ms.context("Missing finished_at_ms")?;
    assert!(end_ms >= start_ms);
    let finished_rows: serde_json::Value = serde_json::from_str(&repo.cage(&["list", "--json"])?)?;
    assert_eq!(finished_rows[0]["started_at_ms"], start_ms);
    assert_eq!(finished_rows[0]["finished_at_ms"], end_ms);
    assert_eq!(finished_rows[0]["duration_ms"], end_ms - start_ms);
    let table = repo.cage(&["list"])?;
    assert!(
        table.contains("DURATION")
            && table.contains(&worktree::format_duration_ms(end_ms - start_ms)),
        "{table}"
    );
    assert_eq!(finished.verify_timeout_secs, Some(7));
    assert_eq!(
        finished.last_verify,
        Some(VerifyOutcome::Passed {
            summary: "VERIFY-OK".into()
        })
    );
    let log = worktree::read_log(&ctx, "detached")?.context("Missing log")?;
    let log = String::from_utf8_lossy(&log);
    assert!(log.contains("START") && log.contains("END"), "{log}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(worktree::log_path(&ctx, "detached")?)?
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
    Ok(())
}

#[test]
fn stop_terminates_running_worker_and_reaps_process_tree() -> Result<()> {
    let repo = temp_repo()?;
    let (program, sleep_args) = shell_cmd(
        "sleep 30 & echo $! > child.pid; echo READY; wait",
        "powershell -NoProfile -Command Start-Sleep 30",
    );
    let mut args = vec!["run", "--no-sandbox", "--name", "sleeper", "--", program];
    args.extend(sleep_args);
    repo.cage(&args)?;
    let ctx = git::discover(&repo.0)?;
    wait_record(&ctx, "sleeper", |record| record.has_run)?;
    #[cfg(unix)]
    let pid = {
        let pid_file = ctx.worktrees_dir.join("sleeper").join("child.pid");
        let pid = wait_file(&pid_file)?;
        assert!(pid_alive(&pid)?);
        pid
    };
    let output = repo.cage(&["stop", "sleeper"])?;
    assert!(output.contains("Stopped sleeper"), "{output}");
    let record = wait_inactive(&ctx, "sleeper")?;
    assert!(record.killed);
    assert!(record.last_exit_code.is_none());
    assert!(!worktree::stop_path(&ctx, "sleeper")?.exists());
    #[cfg(unix)]
    wait_until(Duration::from_secs(3), || Ok(!pid_alive(&pid)?))?;
    let listed = repo.cage(&["list"])?;
    assert!(listed.contains("KILLED"), "{listed}");
    let lease = worktree::acquire_task_lease(&ctx, "sleeper")?;
    drop(lease);

    // Not running and unknown tasks are reported without side effects.
    let output = repo.cage(&["stop", "sleeper"])?;
    assert!(output.contains("not running"), "{output}");
    let stale = worktree::stop_path(&ctx, "sleeper")?;
    fs::write(&stale, b"")?;
    repo.cage(&["stop", "sleeper"])?;
    assert!(!stale.exists());
    let unknown = repo.output(&["stop", "missing"])?;
    assert!(!unknown.status.success());
    assert!(String::from_utf8(unknown.stderr)?.contains("Unknown task 'missing'"));

    #[cfg(unix)]
    {
        repo.cage(&[
            "run",
            "--no-sandbox",
            "--name",
            "symlink-stop",
            "--",
            "sh",
            "-c",
            "sleep 30",
        ])?;
        wait_record(&ctx, "symlink-stop", |record| record.has_run)?;
        let sentinel = worktree::stop_path(&ctx, "symlink-stop")?;
        let target = repo.0.join("stop-target");
        fs::write(&target, "keep")?;
        std::os::unix::fs::symlink(&target, &sentinel)?;
        let refused = repo.output(&["stop", "symlink-stop"])?;
        assert!(!refused.status.success());
        assert!(String::from_utf8(refused.stderr)?.contains("Refusing stop sentinel symlink"));
        assert_eq!(fs::read(&target)?, b"keep");
        fs::remove_file(&sentinel)?;
        repo.cage(&["stop", "symlink-stop"])?;
    }
    Ok(())
}

#[test]
fn stop_cancels_verification_and_stops_all_active_tasks() -> Result<()> {
    let repo = temp_repo()?;
    let verify_cmd = if cfg!(windows) {
        "powershell -NoProfile -Command Start-Sleep 30"
    } else {
        "sleep 30 & echo $! > verify.pid; wait"
    };
    let (program, done_args) = shell_cmd("echo AGENT-DONE", "echo AGENT-DONE");
    let mut args = vec![
        "run",
        "--no-sandbox",
        "--name",
        "verifier",
        "--verify",
        verify_cmd,
        "--",
        program,
    ];
    args.extend(done_args);
    repo.cage(&args)?;
    let ctx = git::discover(&repo.0)?;
    wait_record(&ctx, "verifier", |record| {
        record.last_verify == Some(VerifyOutcome::Running)
    })?;
    #[cfg(unix)]
    let pid = {
        let pid_file = ctx.worktrees_dir.join("verifier").join("verify.pid");
        let pid = wait_file(&pid_file)?;
        assert!(pid_alive(&pid)?);
        pid
    };
    let output = repo.cage(&["stop", "verifier"])?;
    assert!(output.contains("Stopped verifier"), "{output}");
    let record = wait_inactive(&ctx, "verifier")?;
    assert!(record.killed);
    assert!(record.last_verify.is_none());
    assert_eq!(record.last_exit_code, Some(0));
    assert!(!worktree::stop_path(&ctx, "verifier")?.exists());
    #[cfg(unix)]
    wait_until(Duration::from_secs(3), || Ok(!pid_alive(&pid)?))?;

    for name in ["all-a", "all-b"] {
        let (sleep_prog, sleep_args) =
            shell_cmd("sleep 30", "powershell -NoProfile -Command Start-Sleep 30");
        let mut args = vec!["run", "--no-sandbox", "--name", name, "--", sleep_prog];
        args.extend(sleep_args);
        repo.cage(&args)?;
    }
    for name in ["all-a", "all-b"] {
        wait_record(&ctx, name, |record| record.has_run)?;
    }
    let output = repo.cage(&["stop", "--all"])?;
    assert!(output.contains("Stopped 2 tasks"), "{output}");
    for name in ["all-a", "all-b"] {
        let record = wait_inactive(&ctx, name)?;
        assert!(record.killed, "{name}");
        assert!(!worktree::stop_path(&ctx, name)?.exists());
    }
    Ok(())
}

#[test]
fn logs_follow_streams_live_and_ctrl_c_keeps_worker_alive() -> Result<()> {
    let repo = temp_repo()?;
    let (program, stream_args) = shell_cmd(
        "echo ONE; sleep 0.3; echo TWO; sleep 0.3; echo THREE",
        "powershell -NoProfile -Command Write-Output ONE; Start-Sleep -Milliseconds 300; Write-Output TWO; Start-Sleep -Milliseconds 300; Write-Output THREE",
    );
    let mut args = vec!["run", "--no-sandbox", "--name", "follow", "--", program];
    args.extend(stream_args);
    repo.cage(&args)?;
    let mut child = Command::new(CAGE)
        .current_dir(&repo.0)
        .args(["logs", "-f", "follow"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let stdout = child.stdout.take().context("Missing stdout")?;
    let (line_tx, line_rx) = std::sync::mpsc::channel();
    let reader = thread::spawn(move || -> Result<String> {
        let mut reader = BufReader::new(stdout);
        let mut output = String::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line)? == 0 {
                break;
            }
            output.push_str(&line);
            let _ = line_tx.send(());
        }
        Ok(output)
    });
    line_rx.recv_timeout(Duration::from_secs(5))?;
    assert!(
        child.try_wait()?.is_none(),
        "logs -f exited before worker finished"
    );
    let status = child.wait()?;
    assert!(status.success());
    let output = reader
        .join()
        .map_err(|_| anyhow::anyhow!("reader panicked"))??;
    let one = output.find("ONE").context("Missing ONE")?;
    let two = output.find("TWO").context("Missing TWO")?;
    let three = output.find("THREE").context("Missing THREE")?;
    assert!(one < two && two < three, "{output}");

    #[cfg(unix)]
    {
        use std::io::Read;
        repo.cage(&[
            "run",
            "--no-sandbox",
            "--name",
            "long-follow",
            "--",
            "sh",
            "-c",
            "echo READY; sleep 30",
        ])?;
        let ctx = git::discover(&repo.0)?;
        wait_until(Duration::from_secs(5), || {
            Ok(worktree::read_log(&ctx, "long-follow")?
                .map(|bytes| String::from_utf8_lossy(&bytes).contains("READY"))
                .unwrap_or(false))
        })?;
        let mut logs = Command::new(CAGE)
            .current_dir(&repo.0)
            .args(["logs", "-f", "long-follow"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdout = logs.stdout.take().context("Missing logs stdout")?;
        let mut seen = Vec::new();
        let mut buf = [0u8; 64];
        while !String::from_utf8_lossy(&seen).contains("READY") {
            let n = stdout.read(&mut buf)?;
            ensure!(n > 0, "logs -f closed before printing READY");
            seen.extend_from_slice(&buf[..n]);
        }
        thread::sleep(Duration::from_millis(100));
        assert!(Command::new("kill")
            .args(["-INT", &logs.id().to_string()])
            .status()?
            .success());
        let status = logs.wait()?;
        assert!(status.success());
        assert!(worktree::is_task_active(&ctx, "long-follow")?);
        repo.cage(&["stop", "long-follow"])?;
    }
    Ok(())
}

#[test]
fn multi_agent_ids_deduplicate_and_respect_base_revision() -> Result<()> {
    let repo = temp_repo()?;
    let older = run_git(&repo.0, &["rev-parse", "HEAD"])?;
    fs::write(repo.0.join("tracked"), "newer\n")?;
    run_git(&repo.0, &["commit", "-q", "-am", "newer"])?;
    let config = if cfg!(windows) {
        r#"
[sandbox]
allow_unsafe_auto_approve = true
[adapters.a]
program = "powershell"
args = ["-NoProfile", "-Command", "[IO.File]::WriteAllText((Join-Path $PWD 'info.txt'), '{prompt}:' + $env:CAGE_RACE_AGENT, [Text.UTF8Encoding]::new($false))"]
[adapters.b]
program = "powershell"
args = ["-NoProfile", "-Command", "[IO.File]::WriteAllText((Join-Path $PWD 'info.txt'), '{prompt}:' + $env:CAGE_RACE_AGENT, [Text.UTF8Encoding]::new($false))"]
"#
    } else {
        r#"
[sandbox]
allow_unsafe_auto_approve = true
[adapters.a]
program = "sh"
args = ["-c", 'printf "%s:%s" "{prompt}" "$CAGE_RACE_AGENT" > info.txt']
[adapters.b]
program = "sh"
args = ["-c", 'printf "%s:%s" "{prompt}" "$CAGE_RACE_AGENT" > info.txt']
"#
    };
    repo.commit_config(config)?;
    let table = repo.cage(&[
        "run", "--wait", "-a", "a,b", "-p", "go", "--name", "batch", "--base", &older,
    ])?;
    for (id, agent) in [("batch-a", "a"), ("batch-b", "b")] {
        let row = table
            .lines()
            .find(|line| line.starts_with(id))
            .with_context(|| format!("Missing {id} in {table}"))?;
        assert!(row.contains(agent), "{row}");
        let ctx = git::discover(&repo.0)?;
        let record = worktree::load_metadata(&ctx, id)?.context("Missing record")?;
        assert_eq!(run_git(&record.path, &["rev-parse", "HEAD"])?, older);
        assert_eq!(
            fs::read_to_string(record.path.join("info.txt"))?,
            format!("go:{agent}")
        );
    }
    let ctx = git::discover(&repo.0)?;
    assert_eq!(worktree::list_metadata(&ctx)?.len(), 2);

    let table = repo.cage(&[
        "run", "--wait", "-a", "a,b", "-p", "go", "--name", "batch", "--base", &older,
    ])?;
    for id in ["batch-a-2", "batch-b-2"] {
        assert!(
            table.lines().any(|line| line.starts_with(id)),
            "missing {id} in {table}"
        );
    }
    assert_eq!(worktree::list_metadata(&ctx)?.len(), 4);

    let table = repo.cage(&[
        "run", "--wait", "-a", "a,a", "-p", "go", "--name", "dup", "--base", &older,
    ])?;
    for id in ["dup-a-1", "dup-a-2"] {
        assert!(
            table.lines().any(|line| line.starts_with(id)),
            "missing {id} in {table}"
        );
    }
    let records = worktree::list_metadata(&ctx)?;
    assert_eq!(records.len(), 6);
    let ids: std::collections::BTreeSet<_> = records.iter().map(|r| r.id.clone()).collect();
    assert_eq!(ids.len(), 6);
    let paths: std::collections::BTreeSet<_> = records.iter().map(|r| r.path.clone()).collect();
    assert_eq!(paths.len(), 6);

    let collision = repo.output(&[
        "run",
        "--name",
        "batch-a",
        "--no-sandbox",
        "--",
        "git",
        "--version",
    ])?;
    assert!(!collision.status.success());
    let error = String::from_utf8(collision.stderr)?;
    assert!(
        error.contains("already exists") && error.contains("cage run -r batch-a"),
        "{error}"
    );
    assert_eq!(worktree::list_metadata(&ctx)?.len(), 6);
    Ok(())
}

#[test]
fn resume_selects_build_or_resume_and_inherits_or_overrides_verify() -> Result<()> {
    let repo = temp_repo()?;
    let config = if cfg!(windows) {
        r#"
[sandbox]
allow_unsafe_auto_approve = true
[adapters.local]
program = "powershell"
args = ["-NoProfile", "-Command", "[IO.File]::WriteAllText((Join-Path $PWD 'cmd.txt'), 'BUILD:{prompt}', [Text.UTF8Encoding]::new($false)); Write-Output 'BUILD:{prompt}'"]
resume_args = ["-NoProfile", "-Command", "[IO.File]::WriteAllText((Join-Path $PWD 'cmd.txt'), 'RESUME:{prompt}', [Text.UTF8Encoding]::new($false)); Write-Output 'RESUME:{prompt}'"]
[adapters.other]
program = "powershell"
args = ["-NoProfile", "-Command", "[IO.File]::WriteAllText((Join-Path $PWD 'cmd.txt'), 'OTHER:{prompt}', [Text.UTF8Encoding]::new($false)); Write-Output 'OTHER:{prompt}'"]
"#
    } else {
        r#"
[sandbox]
allow_unsafe_auto_approve = true
[adapters.local]
program = "sh"
args = ["-c", 'printf "BUILD:%s" "{prompt}" > cmd.txt; cat cmd.txt']
resume_args = ["-c", 'printf "RESUME:%s" "{prompt}" > cmd.txt; cat cmd.txt']
[adapters.other]
program = "sh"
args = ["-c", 'printf "OTHER:%s" "{prompt}" > cmd.txt; cat cmd.txt']
"#
    };
    repo.commit_config(config)?;
    let verify_cat = if cfg!(windows) {
        "type cmd.txt"
    } else {
        "cat cmd.txt"
    };
    let verify_override = if cfg!(windows) {
        "echo override"
    } else {
        "printf override"
    };
    let ctx = git::discover(&repo.0)?;
    repo.cage(&["spawn", "empty"])?;
    let tree = ctx.worktrees_dir.join("empty");

    let output = repo.cage(&[
        "run",
        "--wait",
        "--no-sandbox",
        "-r",
        "empty",
        "-a",
        "local",
        "-p",
        "first",
        "--verify",
        verify_cat,
        "--verify-timeout",
        "9",
    ])?;
    assert!(output.contains("BUILD:first"), "{output}");
    assert_eq!(fs::read_to_string(tree.join("cmd.txt"))?, "BUILD:first");
    let record = worktree::load_metadata(&ctx, "empty")?.context("Missing record")?;
    assert_eq!(record.agent.as_deref(), Some("local"));
    assert!(record.has_run && !record.killed);
    assert_eq!(record.verify_cmd.as_deref(), Some(verify_cat));
    assert_eq!(record.verify_timeout_secs, Some(9));
    assert_eq!(
        record.last_verify,
        Some(VerifyOutcome::Passed {
            summary: "BUILD:first".into()
        })
    );

    let output = repo.cage(&[
        "run",
        "--wait",
        "--no-sandbox",
        "-r",
        "empty",
        "-p",
        "second",
    ])?;
    assert!(output.contains("RESUME:second"), "{output}");
    let record = worktree::load_metadata(&ctx, "empty")?.context("Missing record")?;
    assert_eq!(record.agent.as_deref(), Some("local"));
    assert_eq!(record.verify_cmd.as_deref(), Some(verify_cat));
    assert_eq!(record.verify_timeout_secs, Some(9));
    assert_eq!(
        record.last_verify,
        Some(VerifyOutcome::Passed {
            summary: "RESUME:second".into()
        })
    );
    let log_bytes = worktree::read_log(&ctx, "empty")?.context("Missing log")?;
    let log = String::from_utf8_lossy(&log_bytes);
    assert!(log.contains("BUILD:first") && log.contains("RESUME:second"));
    assert!(!log.contains("--- cage resume ---"));

    let output = repo.cage(&[
        "run",
        "--wait",
        "--no-sandbox",
        "-r",
        "empty",
        "-a",
        "other",
        "-p",
        "third",
    ])?;
    assert!(output.contains("OTHER:third"), "{output}");
    let record = worktree::load_metadata(&ctx, "empty")?.context("Missing record")?;
    assert_eq!(record.agent.as_deref(), Some("other"));
    assert_eq!(
        record.last_verify,
        Some(VerifyOutcome::Passed {
            summary: "OTHER:third".into()
        })
    );

    let output = repo.cage(&[
        "run",
        "--wait",
        "--no-sandbox",
        "-r",
        "empty",
        "-a",
        "local",
        "-p",
        "fourth",
        "--verify",
        verify_override,
        "--verify-timeout",
        "2",
    ])?;
    assert!(
        output.contains("BUILD:fourth") && output.contains("override"),
        "{output}"
    );
    let record = worktree::load_metadata(&ctx, "empty")?.context("Missing record")?;
    assert_eq!(record.verify_cmd.as_deref(), Some(verify_override));
    assert_eq!(record.verify_timeout_secs, Some(2));
    assert_eq!(
        record.last_verify,
        Some(VerifyOutcome::Passed {
            summary: "override".into()
        })
    );

    let output = repo.cage(&[
        "run",
        "--wait",
        "--no-sandbox",
        "-r",
        "empty",
        "-p",
        "fifth",
    ])?;
    assert!(output.contains("RESUME:fifth"), "{output}");
    assert_eq!(fs::read_to_string(tree.join("cmd.txt"))?, "RESUME:fifth");
    let record = worktree::load_metadata(&ctx, "empty")?.context("Missing record")?;
    assert_eq!(record.verify_cmd.as_deref(), Some(verify_override));
    assert_eq!(record.verify_timeout_secs, Some(2));
    assert_eq!(
        record.last_verify,
        Some(VerifyOutcome::Passed {
            summary: "override".into()
        })
    );

    let collision = repo.output(&[
        "run",
        "--name",
        "empty",
        "--no-sandbox",
        "--",
        "git",
        "--version",
    ])?;
    assert!(!collision.status.success());
    let error = String::from_utf8(collision.stderr)?;
    assert!(
        error.contains("already exists") && error.contains("cage run -r empty"),
        "{error}"
    );
    Ok(())
}

#[test]
fn prompt_requirement_and_auto_approve_guard() -> Result<()> {
    let repo = temp_repo()?;
    let output = repo.output(&["run", "--name", "needs-prompt", "-a", "codex"])?;
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr)?;
    assert!(error.contains("requires a non-empty prompt"), "{error}");
    assert!(!repo.0.join(".cage").exists());

    let (adapter_helpers, guard_config, allowed_config) = if cfg!(windows) {
        (
            vec![(
                "write-args.ps1",
                "[IO.File]::WriteAllText((Join-Path $PWD 'args.txt'), ($args -join ' '), [Text.UTF8Encoding]::new($false))",
            )],
            r#"
[adapters.local]
program = "powershell"
args = ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "write-args.ps1"]
auto_approve_args = ["--yes"]
prompt_flag = "-p"
"#,
            r#"
[sandbox]
allow_unsafe_auto_approve = true
[adapters.local]
program = "powershell"
args = ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "write-args.ps1"]
auto_approve_args = ["--yes"]
prompt_flag = "-p"
"#,
        )
    } else {
        (
            vec![],
            r#"
[adapters.local]
program = "sh"
args = ["-c", 'printf "%s" "$*" > args.txt', "_"]
auto_approve_args = ["--yes"]
prompt_flag = "-p"
"#,
            r#"
[sandbox]
allow_unsafe_auto_approve = true
[adapters.local]
program = "sh"
args = ["-c", 'printf "%s" "$*" > args.txt', "_"]
auto_approve_args = ["--yes"]
prompt_flag = "-p"
"#,
        )
    };
    commit_helper_and_config(&repo, &adapter_helpers, guard_config)?;
    let output = repo.output(&[
        "run",
        "--name",
        "blank",
        "--no-sandbox",
        "-a",
        "local",
        "-p",
        "   ",
    ])?;
    assert!(!output.status.success());
    assert!(String::from_utf8(output.stderr)?.contains("requires a non-empty prompt"));
    assert!(!repo.0.join(".cage").exists());

    let (program, generic_args) = shell_cmd("echo generic-ok", "echo generic-ok");
    let mut args = vec![
        "run",
        "--wait",
        "--no-sandbox",
        "--name",
        "generic-ok",
        "--",
        program,
    ];
    args.extend(generic_args);
    let output = repo.cage(&args)?;
    assert!(output.contains("generic-ok"), "{output}");
    let ctx = git::discover(&repo.0)?;
    assert_eq!(
        worktree::load_metadata(&ctx, "generic-ok")?
            .context("Missing record")?
            .agent
            .as_deref(),
        Some("generic")
    );

    let output = repo.output(&[
        "run",
        "--name",
        "guard-fail",
        "--no-sandbox",
        "-a",
        "local",
        "-p",
        "hello",
    ])?;
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr)?;
    assert!(
        error.contains("--unsafe-auto-approve")
            && error.contains("sandbox.allow_unsafe_auto_approve = true")
            && error.contains("sandbox tier: Disabled"),
        "{error}"
    );
    assert_eq!(worktree::list_metadata(&ctx)?.len(), 1);

    repo.commit_config(allowed_config)?;
    let output = repo.output(&[
        "run",
        "--wait",
        "--no-sandbox",
        "-a",
        "local",
        "-p",
        "hello",
        "--name",
        "allowed",
    ])?;
    ensure!(output.status.success(), "{output:?}");
    let stderr = String::from_utf8(output.stderr)?;
    assert!(
        stderr.contains("auto-approval without OS filesystem sandboxing (sandbox tier: Disabled)"),
        "{stderr}"
    );
    let record = worktree::load_metadata(&ctx, "allowed")?.context("Missing record")?;
    assert_eq!(
        fs::read_to_string(record.path.join("args.txt"))?,
        "--yes -p hello"
    );
    Ok(())
}

#[test]
fn accept_lock_serializes_and_rejects_symlink() -> Result<()> {
    let repo = temp_repo()?;
    let ctx = git::discover(&repo.0)?;
    repo.cage(&["spawn", "alpha"])?;
    let tree = ctx.worktrees_dir.join("alpha");
    fs::write(tree.join("solution"), "result")?;

    let lock = worktree::lock_accept(&ctx)?;
    let mut child = Command::new(CAGE)
        .current_dir(&repo.0)
        .args(["accept", "alpha"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    thread::sleep(Duration::from_millis(250));
    assert!(
        child.try_wait()?.is_none(),
        "accept must wait for the repo-wide accept lock"
    );
    drop(lock);
    let output = child.wait_with_output()?;
    ensure!(
        output.status.success(),
        "accept failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read(repo.0.join("solution"))?, b"result");
    assert!(!tree.exists());

    #[cfg(unix)]
    {
        repo.cage(&["spawn", "beta"])?;
        let accept_lock = ctx.cage_dir.join("accept.lock");
        let _ = fs::remove_file(&accept_lock);
        let target = repo.0.join("target");
        fs::write(&target, "safe")?;
        std::os::unix::fs::symlink(&target, &accept_lock)?;
        let error = worktree::lock_accept(&ctx).unwrap_err().to_string();
        assert!(error.contains("Refusing symlink"), "{error}");
        assert_eq!(fs::read(&target)?, b"safe");
        fs::remove_file(&accept_lock)?;
    }
    Ok(())
}

#[test]
fn worker_startup_failure_rolls_back_new_worktree() -> Result<()> {
    let repo = temp_repo()?;
    let ctx = git::discover(&repo.0)?;
    let log = worktree::log_path(&ctx, "broken")?;
    fs::create_dir_all(&log)?;
    let output = repo.output(&[
        "run",
        "--no-sandbox",
        "--name",
        "broken",
        "--",
        "git",
        "--version",
    ])?;
    assert!(!output.status.success());
    let error = String::from_utf8(output.stderr)?;
    assert!(error.contains("regular log file"), "{error}");
    assert!(worktree::list_metadata(&ctx)?.is_empty());
    assert!(!ctx.worktrees_dir.join("broken").exists());
    assert!(run_git(&repo.0, &["branch", "--list", "cage/broken/work"])?.is_empty());
    assert!(!worktree::worker_job_path(&ctx, "broken")?.exists());
    assert!(!worktree::stop_path(&ctx, "broken")?.exists());
    Ok(())
}

#[test]
fn stop_at_pty_or_verifier_exit_wins_over_success() -> Result<()> {
    let repo = temp_repo()?;
    let ctx = git::discover(&repo.0)?;
    for id in ["exit-stop", "before-verify", "finish-stop"] {
        let sentinel = worktree::stop_path(&ctx, id)?;
        #[cfg(unix)]
        let sentinel_str = sentinel.to_str().context("Invalid stop path")?;
        let mut args = vec!["run", "--no-sandbox", "--name", id, "--wait"];
        #[cfg(unix)]
        let (cmd, check) = match id {
            "exit-stop" => (": > \"$1\"", None),
            "before-verify" => (": > \"$1\"", Some("touch unexpected")),
            _ => ("exit 0", Some(": > ../../locks/finish-stop.stop")),
        };
        #[cfg(windows)]
        let win_create = format!("type nul > ..\\..\\locks\\{id}.stop");
        #[cfg(windows)]
        let (cmd, check) = match id {
            "exit-stop" => (win_create.as_str(), None),
            "before-verify" => (win_create.as_str(), Some("type nul > unexpected")),
            _ => (
                "exit /b 0",
                Some("type nul > ..\\..\\locks\\finish-stop.stop"),
            ),
        };
        if let Some(check) = check {
            args.extend(["--verify", check]);
        }
        #[cfg(unix)]
        args.extend(["--", "sh", "-c", cmd, "sh", sentinel_str]);
        #[cfg(windows)]
        args.extend(["--", "cmd", "/d", "/c", cmd]);
        let output = repo.output(&args)?;
        assert!(!output.status.success());
        let error = String::from_utf8(output.stderr)?;
        assert!(error.contains("stopped"), "{error}");
        let record = wait_inactive(&ctx, id)?;
        assert!(record.killed);
        assert_eq!(record.last_verify, None);
        assert!(!record.path.join("unexpected").exists());
        assert!(!sentinel.exists());
    }
    Ok(())
}

#[test]
fn resume_inherits_timeout_even_when_first_run_had_no_check() -> Result<()> {
    let repo = temp_repo()?;
    let ctx = git::discover(&repo.0)?;
    repo.cage(&[
        "run",
        "--wait",
        "--name",
        "delayed",
        "--verify-timeout",
        "7",
        "--",
        "git",
        "--version",
    ])?;
    let record = wait_inactive(&ctx, "delayed")?;
    assert!(record.verify_cmd.is_none());
    assert_eq!(record.verify_timeout_secs, Some(7));
    repo.commit_config("[verify]\ncommand='echo checked'\ntimeout_secs=17\n")?;
    repo.cage(&["run", "--wait", "-r", "delayed", "--", "git", "--version"])?;
    let record = wait_inactive(&ctx, "delayed")?;
    assert_eq!(record.verify_timeout_secs, Some(7));
    assert_eq!(
        record.last_verify,
        Some(VerifyOutcome::Passed {
            summary: "checked".into()
        })
    );
    repo.cage(&[
        "run",
        "--wait",
        "-r",
        "delayed",
        "--verify-timeout",
        "4",
        "--",
        "git",
        "--version",
    ])?;
    assert_eq!(wait_inactive(&ctx, "delayed")?.verify_timeout_secs, Some(4));
    Ok(())
}

#[test]
fn prompt_file_and_stdin_inputs_and_conflicts() -> Result<()> {
    use std::io::Write;

    let repo = temp_repo()?;
    if cfg!(windows) {
        commit_helper_and_config(
            &repo,
            &[(
                "write-prompt.ps1",
                "[IO.File]::WriteAllText((Join-Path $PWD 'prompt.txt'), $args[0], [Text.UTF8Encoding]::new($false))",
            )],
            r#"
[sandbox]
allow_unsafe_auto_approve = true
[adapters.echoer]
program = "powershell"
args = ["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "write-prompt.ps1", "{prompt}"]
"#,
        )?;
    } else {
        repo.commit_config(
            r#"
[sandbox]
allow_unsafe_auto_approve = true
[adapters.echoer]
program = "sh"
args = ["-c", 'printf "%s" "{prompt}" > prompt.txt']
"#,
        )?;
    }
    let ctx = git::discover(&repo.0)?;

    let prompt_file = repo.0.join("prompt.txt");
    let multiline = "first line\n你好世界\nthird line";
    fs::write(&prompt_file, multiline)?;
    repo.cage(&[
        "run",
        "--wait",
        "-a",
        "echoer",
        "--name",
        "from-file",
        "--prompt-file",
        prompt_file.to_str().context("Non-UTF-8 prompt path")?,
    ])?;
    let record = worktree::load_metadata(&ctx, "from-file")?.context("Missing record")?;
    assert_eq!(
        fs::read_to_string(record.path.join("prompt.txt"))?,
        multiline
    );

    let run_with_stdin = |args: &[&str], input: &str| -> Result<Output> {
        let mut child = Command::new(CAGE)
            .current_dir(&repo.0)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child
            .stdin
            .as_mut()
            .context("Missing stdin")?
            .write_all(input.as_bytes())?;
        Ok(child.wait_with_output()?)
    };

    let output = run_with_stdin(
        &[
            "run",
            "--wait",
            "-a",
            "echoer",
            "--name",
            "from-p-dash",
            "-p",
            "-",
        ],
        "stdin via -p\nsecond line",
    )?;
    ensure!(output.status.success(), "{output:?}");
    let record = worktree::load_metadata(&ctx, "from-p-dash")?.context("Missing record")?;
    assert_eq!(
        fs::read_to_string(record.path.join("prompt.txt"))?,
        "stdin via -p\nsecond line"
    );

    let output = run_with_stdin(
        &[
            "run",
            "--wait",
            "-a",
            "echoer",
            "--name",
            "from-file-dash",
            "--prompt-file",
            "-",
        ],
        "stdin via --prompt-file",
    )?;
    ensure!(output.status.success(), "{output:?}");
    let record = worktree::load_metadata(&ctx, "from-file-dash")?.context("Missing record")?;
    assert_eq!(
        fs::read_to_string(record.path.join("prompt.txt"))?,
        "stdin via --prompt-file"
    );

    let blank_file = repo.0.join("blank.txt");
    fs::write(&blank_file, "  \n\t  ")?;
    let blank_out = repo.output(&[
        "run",
        "-a",
        "echoer",
        "--name",
        "blank-file",
        "--prompt-file",
        blank_file.to_str().context("Non-UTF-8 blank path")?,
    ])?;
    assert!(!blank_out.status.success());
    assert!(String::from_utf8_lossy(&blank_out.stderr).contains("empty or whitespace-only"));

    let blank_stdin = run_with_stdin(
        &["run", "-a", "echoer", "--name", "blank-stdin", "-p", "-"],
        " \n\t",
    )?;
    assert!(!blank_stdin.status.success());
    assert!(String::from_utf8_lossy(&blank_stdin.stderr).contains("empty or whitespace-only"));

    for flag in [vec!["-p", "-"], vec!["--prompt-file", "-"]] {
        let mut args = vec!["run", "-a", "echoer", "--ui"];
        args.extend(flag);
        let ui_conflict = repo.output(&args)?;
        assert!(!ui_conflict.status.success());
        assert!(
            String::from_utf8_lossy(&ui_conflict.stderr).contains("--ui"),
            "{ui_conflict:?}"
        );
    }
    Ok(())
}

#[test]
fn run_json_single_multi_no_logs_and_conflicts() -> Result<()> {
    let repo = temp_repo()?;
    let config = if cfg!(windows) {
        r#"
[sandbox]
allow_unsafe_auto_approve = true
[adapters.a]
program = "cmd"
args = ["/d", "/c", "echo a"]
[adapters.b]
program = "cmd"
args = ["/d", "/c", "echo b"]
"#
    } else {
        r#"
[sandbox]
allow_unsafe_auto_approve = true
[adapters.a]
program = "sh"
args = ["-c", "echo a"]
[adapters.b]
program = "sh"
args = ["-c", "echo b"]
"#
    };
    repo.commit_config(config)?;
    let ctx = git::discover(&repo.0)?;

    let (program, hi_args) = shell_cmd("echo hi", "echo hi");
    let mut args = vec![
        "run",
        "--json",
        "--no-sandbox",
        "--name",
        "one",
        "--",
        program,
    ];
    args.extend(hi_args);
    let single: serde_json::Value = serde_json::from_str(&repo.cage(&args)?)?;
    let single_arr = single.as_array().context("Expected JSON array")?;
    assert_eq!(single_arr.len(), 1);
    assert_eq!(single_arr[0]["id"], "one");
    assert_eq!(single_arr[0]["agent"], "generic");
    assert_eq!(single_arr[0]["branch"], "cage/one/work");
    assert_eq!(
        single_arr[0]["path"],
        serde_json::json!(ctx.worktrees_dir.join("one"))
    );
    assert!(single_arr[0]["port"].is_u64());
    assert_eq!(
        single_arr[0]["log_path"],
        serde_json::json!(worktree::log_path(&ctx, "one")?)
    );
    wait_inactive(&ctx, "one")?;

    let multi: serde_json::Value = serde_json::from_str(
        &repo.cage(&["run", "--json", "-a", "a,b", "-p", "go", "--name", "race"])?,
    )?;
    let multi_arr = multi.as_array().context("Expected JSON array")?;
    assert_eq!(multi_arr.len(), 2);
    assert_eq!(multi_arr[0]["id"], "race-a");
    assert_eq!(multi_arr[0]["agent"], "a");
    assert_eq!(multi_arr[1]["id"], "race-b");
    assert_eq!(multi_arr[1]["agent"], "b");
    for item in multi_arr {
        let id = item["id"].as_str().context("Missing id")?;
        assert_eq!(item["branch"], worktree::branch_name(id));
        assert_eq!(item["path"], serde_json::json!(ctx.worktrees_dir.join(id)));
        assert!(item["port"].is_u64());
        assert_eq!(
            item["log_path"],
            serde_json::json!(worktree::log_path(&ctx, id)?)
        );
        wait_inactive(&ctx, id)?;
    }

    fs::write(repo.0.join(".cage.toml"), "persist_logs = false\n")?;
    let (program, quiet_args) = shell_cmd("echo quiet", "echo quiet");
    let mut args = vec![
        "run",
        "--json",
        "--no-sandbox",
        "--name",
        "quiet",
        "--",
        program,
    ];
    args.extend(quiet_args);
    let no_logs: serde_json::Value = serde_json::from_str(&repo.cage(&args)?)?;
    assert!(no_logs[0]["log_path"].is_null(), "{no_logs}");
    wait_inactive(&ctx, "quiet")?;

    for conflict in ["--ui", "--plain", "--raw"] {
        let out = repo.output(&["run", "--json", conflict, "--", "git", "--version"])?;
        assert!(!out.status.success(), "{conflict} should fail");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(conflict), "{stderr}");
    }
    Ok(())
}

#[test]
fn last_error_visible_in_list_and_json() -> Result<()> {
    let repo = temp_repo()?;
    let ctx = git::discover(&repo.0)?;
    repo.cage(&["spawn", "errored"])?;
    worktree::record_task_error(&ctx, "errored", "worker boom")?;

    let table = repo.cage(&["list"])?;
    assert!(
        table.contains("ERROR") && table.contains("error: worker boom"),
        "{table}"
    );
    let rows: serde_json::Value = serde_json::from_str(&repo.cage(&["list", "--json"])?)?;
    assert_eq!(rows[0]["id"], "errored");
    assert_eq!(rows[0]["state"], "ERROR");
    assert_eq!(rows[0]["last_error"], "worker boom");
    Ok(())
}
