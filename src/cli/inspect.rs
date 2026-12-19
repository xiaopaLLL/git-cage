use crate::{
    adapter::probe::{open_in_editor, probe_adapters, probe_binary, probe_editors, ProbeResult},
    config::CageConfig,
    event::VerifyOutcome,
    git::{self, worktree, RepoContext},
    runner::{
        plain::{plain_tail_lines, strip_plain, PlainTextFilter},
        tailer::{LogTracker, LogUpdate},
        SignalShutdown,
    },
    sandbox::{detect_host_tier, SandboxTier},
};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::{
    env::consts::{ARCH, OS},
    io::{self, Write},
    path::Path,
    time::Duration,
};

#[derive(Serialize)]
struct TaskRow<'a> {
    id: &'a str,
    agent: Option<&'a str>,
    state: String,
    last_exit_code: Option<i32>,
    branch: &'a str,
    port: u16,
    path: &'a Path,
    verify: String,
    started_at_ms: Option<u64>,
    finished_at_ms: Option<u64>,
    duration_ms: Option<u64>,
    changes: usize,
    last_error: Option<&'a str>,
}

fn task_row<'a>(ctx: &RepoContext, record: &'a worktree::WorktreeRecord) -> Result<TaskRow<'a>> {
    let active = worktree::is_task_active(ctx, &record.id)?;
    let state = if active {
        if matches!(record.last_verify, Some(VerifyOutcome::Running)) {
            "VERIFYING".into()
        } else {
            "ACTIVE".into()
        }
    } else if record.killed {
        "KILLED".into()
    } else if record.last_error.is_some() {
        "ERROR".into()
    } else if let Some(code) = record.last_exit_code {
        format!("EXITED({code})")
    } else {
        "IDLE".into()
    };
    let verify = match &record.last_verify {
        Some(VerifyOutcome::Passed { .. }) => "PASS".into(),
        Some(VerifyOutcome::Stale) => "STALE".into(),
        Some(VerifyOutcome::Failed { exit_code, .. }) => format!("FAIL({exit_code})"),
        Some(VerifyOutcome::Running) if !active => "INTERRUPTED".into(),
        Some(VerifyOutcome::Running) => "RUNNING".into(),
        Some(VerifyOutcome::Pending) => "PENDING".into(),
        None => "-".into(),
    };
    let changes = if record.path.try_exists().context("Checking task worktree")? {
        git::diff::changed_files_since(&record.path, record.base_commit.as_deref())?
            .iter()
            .filter(|path| {
                !record
                    .hydrated_copies
                    .iter()
                    .chain(&record.hydrated_symlinks)
                    .any(|p| path.starts_with(p.strip_prefix(".").unwrap_or(p)))
            })
            .count()
    } else {
        0
    };
    let duration_ms = record.duration_ms(active, worktree::now_unix_ms());
    Ok(TaskRow {
        id: &record.id,
        agent: record.agent.as_deref(),
        state,
        last_exit_code: record.last_exit_code,
        branch: &record.branch,
        port: record.port,
        path: &record.path,
        verify,
        started_at_ms: record.started_at_ms,
        finished_at_ms: record.finished_at_ms,
        duration_ms,
        changes,
        last_error: record.last_error.as_deref(),
    })
}

pub(super) fn list(json: bool) -> Result<()> {
    let ctx = git::discover(Path::new("."))?;
    let mut records = worktree::list_metadata(&ctx)?;
    for record in &mut records {
        record.refresh_verification();
    }
    let rows = records
        .iter()
        .map(|record| task_row(&ctx, record))
        .collect::<Result<Vec<_>>>()?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&rows).context("Encoding task list")?
        );
    } else {
        println!(
            "{:<24} {:<16} {:<12} {:<30} {:<6} {:<12} {:<10} CHANGES",
            "ID", "AGENT", "STATE", "BRANCH", "PORT", "VERIFY", "DURATION"
        );
        for row in rows {
            let duration = row
                .duration_ms
                .map_or_else(|| "-".into(), worktree::format_duration_ms);
            println!(
                "{:<24} {:<16} {:<12} {:<30} {:<6} {:<12} {:<10} {}",
                row.id,
                row.agent.unwrap_or("-"),
                row.state,
                row.branch,
                row.port,
                row.verify,
                duration,
                row.changes
            );
            if let Some(err) = row.last_error {
                println!("  error: {err}");
            }
        }
    }
    Ok(())
}

pub(super) fn diff(id: &str, stat: bool) -> Result<()> {
    let ctx = git::discover(Path::new("."))?;
    let id = worktree::sanitize_id(id);
    let record = worktree::load_metadata(&ctx, &id)?;
    let fallback = ctx.worktrees_dir.join(&id);
    let path = record.as_ref().map_or(&fallback, |task| &task.path);
    ensure!(
        path.is_dir(),
        "Worktree for task '{id}' not found at {}",
        path.display()
    );
    let base = record.as_ref().and_then(|task| task.base_commit.as_deref());
    let view = git::diff::task_diff(path, base)?;
    if view.stat_text.is_empty() && view.untracked.is_empty() && view.diff_text.is_empty() {
        println!("No changes");
    }
    if !view.stat_text.is_empty() {
        println!("{}", view.stat_text);
    }
    for path in view.untracked {
        println!("?? {}", path.display());
    }
    if !stat && !view.diff_text.is_empty() {
        print!("{}", view.diff_text);
    }
    Ok(())
}

fn tail_lines(bytes: &[u8], lines: usize) -> &[u8] {
    if lines == 0 {
        return &[];
    }
    let body = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    let start = body
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, byte)| **byte == b'\n')
        .nth(lines - 1)
        .map_or(0, |(index, _)| index + 1);
    &bytes[start..]
}

fn write_and_flush(stdout: &mut impl Write, bytes: &[u8], context: &str) -> Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    stdout
        .write_all(bytes)
        .with_context(|| context.to_owned())?;
    stdout.flush().with_context(|| context.to_owned())?;
    Ok(())
}

pub(super) fn logs(id: &str, tail: Option<usize>, follow: bool, plain: bool) -> Result<()> {
    let ctx = git::discover(Path::new("."))?;
    let id = worktree::sanitize_id(id);
    let initial = worktree::read_log(&ctx, &id)?;
    let exists = initial.is_some()
        || worktree::load_metadata(&ctx, &id)?.is_some()
        || ctx.worktrees_dir.join(&id).is_dir();
    if !follow {
        if let Some(bytes) = initial {
            let output = if plain {
                match tail {
                    Some(lines) => plain_tail_lines(&bytes, lines),
                    None => strip_plain(&bytes),
                }
            } else {
                tail.map_or(bytes.as_slice(), |lines| tail_lines(&bytes, lines))
                    .to_vec()
            };
            io::stdout()
                .write_all(&output)
                .context("Writing task log")?;
        } else {
            ensure!(exists, "Unknown task '{id}'");
            println!("No logs recorded for task '{id}'.");
        }
        return Ok(());
    }
    ensure!(exists, "Unknown task '{id}'");
    let log_path = worktree::log_path(&ctx, &id)?;
    let mut stdout = io::stdout();
    let mut filter = PlainTextFilter::new();
    let mut tracker = if let Some(bytes) = initial {
        if plain {
            let output = match tail {
                Some(lines) => plain_tail_lines(&bytes, lines),
                None => filter.feed(&bytes),
            };
            if tail.is_some() {
                // Initial tail already emitted complete historical lines; advance
                // the filter state over the raw log so mid-sequence appends align.
                let _ = filter.feed(&bytes);
                let _ = filter.flush_live();
            }
            write_and_flush(&mut stdout, &output, "Writing task log")?;
        } else {
            let output = tail.map_or(bytes.as_slice(), |lines| tail_lines(&bytes, lines));
            write_and_flush(&mut stdout, output, "Writing task log")?;
        }
        LogTracker::from_content(&bytes)
    } else if !worktree::is_task_active(&ctx, &id)? {
        println!("No logs recorded for task '{id}'.");
        return Ok(());
    } else {
        LogTracker::new()
    };
    let shutdown = SignalShutdown::new()?;
    loop {
        if shutdown.interrupted() {
            if plain {
                write_and_flush(&mut stdout, &filter.finish(), "Flushing followed task log")?;
            }
            return Ok(());
        }
        let active = worktree::is_task_active(&ctx, &id)?;
        match tracker.poll(&log_path)? {
            LogUpdate::Appended(bytes) => {
                let output = if plain { filter.feed(&bytes) } else { bytes };
                write_and_flush(&mut stdout, &output, "Writing followed task log")?;
            }
            LogUpdate::Reset(bytes) => {
                let output = if plain {
                    filter.reset();
                    filter.feed(&bytes)
                } else {
                    bytes
                };
                write_and_flush(&mut stdout, &output, "Writing followed task log")?;
            }
            LogUpdate::Unchanged | LogUpdate::Missing => {}
        }
        if !active {
            break;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    if plain {
        write_and_flush(&mut stdout, &filter.finish(), "Flushing followed task log")?;
    }
    Ok(())
}

pub(super) fn clean(id: Option<&str>, force: bool) -> Result<()> {
    let ctx = git::discover(Path::new("."))?;
    if let Some(id) = id {
        worktree::remove_worktree(&ctx, id, force)?;
        println!("Cleaned {id}");
    } else {
        let ids = worktree::clean_all(&ctx, force)?;
        println!("Cleaned {} tasks {}", ids.len(), ids.join(", "));
    }
    Ok(())
}

pub(super) fn open_task(ctx: &RepoContext, id: &str, preferred: Option<&str>) -> Result<String> {
    let id = worktree::sanitize_id(id);
    let path = worktree::task_path(ctx, &id)?;
    let editor = open_in_editor(&path, preferred)?;
    Ok(format!("Opened {id} in {editor} ({})", path.display()))
}

pub(super) fn accept_task(
    ctx: &RepoContext,
    id: &str,
    squash: bool,
    keep: bool,
    prune_others: bool,
    allow_failed: bool,
) -> Result<String> {
    let report = worktree::accept_with_policy(ctx, id, squash, keep, prune_others, allow_failed)?;
    Ok(format!(
        "Merged {} -> {} (squashed={}, auto-committed={}, cleaned={} tasks)",
        report.branch,
        report.target_branch,
        report.squashed,
        report.auto_committed,
        report.cleaned.len()
    ))
}

fn print_probe(probe: ProbeResult) {
    let path = probe
        .installed_path
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "not found".into());
    println!("  {:<20} {path}", probe.id);
}

pub(super) fn doctor() -> Result<()> {
    let repo_ctx = git::discover(Path::new(".")).ok();
    let config = match &repo_ctx {
        Some(ctx) => CageConfig::load(&ctx.repo_root)?,
        None => CageConfig::default(),
    };
    let tier = detect_host_tier();
    let adapters = probe_adapters(&config);
    let has_agent = adapters.iter().any(|probe| probe.installed_path.is_some());
    let has_config = repo_ctx
        .as_ref()
        .is_some_and(|ctx| ctx.repo_root.join(".cage.toml").is_file());
    println!("  {:<20} {OS}/{ARCH}", "OS/Arch");
    print_probe(probe_binary("git", "git"));
    println!("  {:<20} {tier}", "Host Sandbox Tier");
    println!("Agent CLIs");
    for probe in adapters {
        print_probe(probe);
    }
    println!("Desktop Editors");
    for probe in probe_editors() {
        print_probe(probe);
    }
    println!("Next Steps");
    if repo_ctx.is_none() {
        println!(
            "  Run `cd <git-repo>` and `cage init --write-config` to initialize a repository."
        );
    } else if !has_config {
        println!("  Run `cage init --write-config` to create .cage.toml.");
    }
    if tier != SandboxTier::OsFilesystem {
        println!(
            "  Non-interactive agent adapters need `sandbox.allow_unsafe_auto_approve = true` in .cage.toml or `--unsafe-auto-approve` on this host."
        );
    }
    if !has_agent {
        println!(
            "  No agent CLI found; raw passthrough `cage run --wait -- <cmd...>` works without one."
        );
    }
    println!("  Smoke test: cage run --name smoke --wait -- git status --short --branch");
    Ok(())
}
