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
    changes: Option<usize>,
    last_error: Option<&'a str>,
}

impl TaskRow<'_> {
    fn changes_text(&self) -> String {
        self.changes.map_or_else(|| "?".into(), |n| n.to_string())
    }
}

fn task_row<'a>(
    ctx: &RepoContext,
    record: &'a worktree::WorktreeRecord,
    fast: bool,
) -> Result<TaskRow<'a>> {
    let active = worktree::is_task_pending(ctx, &record.id)?;
    let state = crate::cli::output::format_task_state(record, active);
    let (current, changes) = if fast {
        (None, None)
    } else if record.path.try_exists().context("Checking task worktree")? {
        let (current, paths) = worktree::inspect_worktree(record)?;
        let count = paths
            .iter()
            .filter(|path| {
                !worktree::is_hydrated_path(
                    path.as_path(),
                    record
                        .hydrated_copies
                        .iter()
                        .chain(&record.hydrated_symlinks),
                )
            })
            .count();
        (current, Some(count))
    } else {
        (None, Some(0))
    };
    let verify = match &record.last_verify {
        Some(VerifyOutcome::Passed { .. }) => match record.verify_fingerprint.as_ref() {
            Some(_) if fast => "PASS?",
            Some(saved) if current.as_ref() == Some(saved) => "PASS",
            _ => "STALE",
        }
        .into(),
        other => crate::cli::output::format_verify_state(other.as_ref(), active),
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

pub(super) fn list(json: bool, fast: bool) -> Result<()> {
    let ctx = git::discover(Path::new("."))?;
    let records = worktree::list_metadata(&ctx)?;
    let inspect = |record| task_row(&ctx, record, fast);
    let rows = if fast || records.len() < 2 {
        records.iter().map(inspect).collect::<Result<Vec<_>>>()?
    } else {
        git::map_worktrees(&records, inspect)
            .into_iter()
            .collect::<Result<Vec<_>>>()?
    };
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
                row.changes_text()
            );
            if let Some(err) = row.last_error {
                println!("  error: {err}");
            }
        }
    }
    Ok(())
}

pub(super) fn diff(id: &str, stat: bool, include_untracked: bool) -> Result<()> {
    let ctx = git::discover(Path::new("."))?;
    worktree::validate_id(id)?;
    let record = worktree::load_metadata(&ctx, id)?;
    let fallback = ctx.worktrees_dir.join(id);
    let path = record.as_ref().map_or(&fallback, |task| &task.path);
    ensure!(
        path.is_dir(),
        "Worktree for task '{id}' not found at {}",
        path.display()
    );
    let base = record.as_ref().and_then(|task| task.base_commit.as_deref());
    let excluded: Vec<_> = record
        .iter()
        .filter(|_| include_untracked)
        .flat_map(|task| task.hydrated_copies.iter().chain(&task.hydrated_symlinks))
        .cloned()
        .collect();
    let view = git::diff::task_diff_with_options(
        path,
        base,
        git::diff::DiffOptions {
            stat_only: stat,
            include_untracked,
            excluded_paths: &excluded,
        },
    )?;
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
    worktree::validate_id(id)?;
    let initial = worktree::read_log(&ctx, id)?;
    let exists = initial.is_some()
        || worktree::load_metadata(&ctx, id)?.is_some()
        || ctx.worktrees_dir.join(id).is_dir();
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
    let log_path = worktree::log_path(&ctx, id)?;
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
    } else if !worktree::is_task_pending(&ctx, id)? {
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
        let active = worktree::is_task_pending(&ctx, id)?;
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

#[derive(Serialize)]
struct CleanPreviewJson {
    schema_version: u32,
    force: bool,
    items: Vec<worktree::CleanPreviewItem>,
}

pub(super) fn clean(targets: super::Targets, force: bool, dry_run: bool, json: bool) -> Result<()> {
    let selected = targets.explicit_ids()?;
    let ctx = git::discover(Path::new("."))?;
    if dry_run {
        let items = worktree::preview_clean_tasks(&ctx, selected.as_deref(), force)?;
        if json {
            let payload = CleanPreviewJson {
                schema_version: crate::cli::output::JSON_SCHEMA_VERSION,
                force,
                items,
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&payload).context("Encoding clean preview")?
            );
            return Ok(());
        }
        if items.is_empty() {
            println!("Nothing to clean.");
            return Ok(());
        }
        for item in items {
            let verdict = if item.would_remove {
                "would remove"
            } else {
                "blocked"
            };
            println!(
                "{} [{}] branch={} path={} log={} meta={} tmp={} active={} dirty={} unmerged={} needs_force={}",
                item.id,
                verdict,
                item.branch.as_deref().unwrap_or("-"),
                item.worktree_path
                    .as_ref()
                    .map_or_else(|| "-".into(), |p| p.display().to_string()),
                if item.log_exists { "yes" } else { "no" },
                if item.metadata_exists { "yes" } else { "no" },
                if item.tmp_dir_exists { "yes" } else { "no" },
                if item.active { "yes" } else { "no" },
                if item.dirty { "yes" } else { "no" },
                if item.unmerged { "yes" } else { "no" },
                if item.needs_force { "yes" } else { "no" },
            );
            for blocker in item.blockers {
                println!("  blocker: {blocker}");
            }
        }
        return Ok(());
    }
    let ids = match &selected {
        Some(ids) => worktree::clean_selected(&ctx, ids, force)?,
        None => worktree::clean_all(&ctx, force)?,
    };
    if let [id] = ids.as_slice() {
        println!("Cleaned {id}");
    } else {
        println!("Cleaned {} tasks {}", ids.len(), ids.join(", "));
    }
    Ok(())
}

pub(super) fn open_task(ctx: &RepoContext, id: &str, preferred: Option<&str>) -> Result<String> {
    worktree::validate_id(id)?;
    let path = worktree::task_path(ctx, id)?;
    let editor = open_in_editor(&path, preferred)?;
    Ok(format!("Opened {id} in {editor} ({})", path.display()))
}

pub(super) fn accept_task(
    ctx: &RepoContext,
    id: &str,
    squash: bool,
    keep: bool,
    allow_failed: bool,
) -> Result<String> {
    let report = worktree::accept_with_policy(ctx, id, squash, keep, allow_failed)?;
    let action = if report.cleaned.is_empty() {
        "kept"
    } else {
        "cleaned"
    };
    Ok(format!(
        "Merged {} -> {} (squashed={}, auto-committed={}, {action} task '{id}')",
        report.branch, report.target_branch, report.squashed, report.auto_committed
    ))
}

fn print_probe(probe: ProbeResult) {
    let path = probe
        .installed_path
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "not found".into());
    println!("  {:<20} {path}", probe.id);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeadStatus {
    HasCommit,
    Unborn,
    OtherError,
}

fn head_status(repo_root: &Path) -> HeadStatus {
    let probe = |args: &[&str]| {
        let mut cmd = std::process::Command::new("git");
        cmd.env("LC_ALL", "C").current_dir(repo_root).args(args);
        for (key, _) in std::env::vars_os() {
            if key.to_str().is_some_and(|k| {
                k.get(..9)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case("GIT_TRACE"))
            }) {
                cmd.env_remove(key);
            }
        }
        cmd.output().ok()
    };
    if probe(&["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .is_some_and(|out| out.status.success())
    {
        return HeadStatus::HasCommit;
    }
    let Some(sym) = probe(&["symbolic-ref", "--quiet", "HEAD"]).filter(|out| out.status.success())
    else {
        return HeadStatus::OtherError;
    };
    let head_ref = String::from_utf8_lossy(&sym.stdout).trim().to_owned();
    if head_ref.is_empty() {
        return HeadStatus::OtherError;
    }
    match probe(&["show-ref", "--verify", "--quiet", &head_ref]) {
        Some(out) if out.status.code() == Some(1) && out.stderr.is_empty() => HeadStatus::Unborn,
        _ => HeadStatus::OtherError,
    }
}

pub(super) fn doctor() -> Result<()> {
    let repo_ctx = git::discover(Path::new(".")).ok();
    let config = match &repo_ctx {
        Some(ctx) => CageConfig::load(&ctx.repo_root)?,
        None => CageConfig::default(),
    };
    let head = repo_ctx.as_ref().map(|ctx| head_status(&ctx.repo_root));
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
            "  No agent CLI found; raw passthrough `cage run -c --wait -- <cmd...>` works without one."
        );
    }
    if head == Some(HeadStatus::Unborn) {
        println!(
            "  Create an initial commit first (creating a task with `cage run -c` defaults to `HEAD`) before running the smoke test."
        );
    }
    println!("  Smoke test: cage run -c smoke --wait -- git status --short --branch");
    Ok(())
}

#[cfg(test)]
mod list_tests {
    use super::*;
    use crate::{
        cli::{Cli, Commands},
        git::{
            run_git,
            tests::{TempRepo, GIT_CALLS},
        },
    };
    use clap::Parser;

    #[test]
    fn list_fast_preserves_unknowns_and_default_list_rechecks_pass() -> Result<()> {
        let repo = TempRepo::new()?;
        let root = &repo.0;
        let ctx = git::discover(root)?;
        git::init_cage_dir(&ctx)?;
        run_git(
            root,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--allow-empty",
                "--no-gpg-sign",
                "-m",
                "base",
            ],
        )?;
        let mut record: worktree::WorktreeRecord = serde_json::from_value(serde_json::json!({
            "id": "example", "path": root, "branch": "cage/example/work", "port": 4000,
            "base_commit": run_git(root, &["rev-parse", "HEAD"])?,
            "hydrated_copies": ["local"]
        }))?;
        std::fs::write(root.join("local"), "ignored")?;
        std::fs::write(root.join("new file"), "one")?;
        record.last_verify = Some(VerifyOutcome::Passed {
            summary: String::new(),
        });
        record.verify_fingerprint = Some(worktree::verification_fingerprint(&record)?);
        worktree::save_metadata(&ctx, &record)?;
        GIT_CALLS.set(0);
        for args in [
            vec!["cage", "list", "--fast"],
            vec!["cage", "list", "--fast", "--json"],
        ] {
            let Commands::List { fast, json } = Cli::try_parse_from(&args)?.command else {
                anyhow::bail!("Expected list");
            };
            assert!(fast);
            assert_eq!(json, args.contains(&"--json"));
            let records = worktree::list_metadata(&ctx)?;
            let row = task_row(&ctx, &records[0], fast)?;
            assert_eq!(row.changes_text(), "?");
            let value = serde_json::to_value(row)?;
            assert_eq!(value.get("changes"), Some(&serde_json::Value::Null));
            assert_eq!(value["verify"], "PASS?");
        }
        assert_eq!(GIT_CALLS.get(), 0);
        let Commands::List { fast, .. } = Cli::try_parse_from(["cage", "list"])?.command else {
            anyhow::bail!("Expected list");
        };
        assert!(!fast);
        let row = task_row(&ctx, &record, fast)?;
        assert_eq!(GIT_CALLS.get(), 1);
        assert_eq!(row.verify, "PASS");
        assert_eq!(row.changes_text(), "1");
        assert_eq!(serde_json::to_value(row)?["changes"], 1);
        std::fs::write(root.join("new file"), "two")?;
        assert_eq!(task_row(&ctx, &record, false)?.verify, "STALE");
        assert_eq!(task_row(&ctx, &record, true)?.verify, "PASS?");
        record.verify_fingerprint = None;
        assert_eq!(task_row(&ctx, &record, true)?.verify, "STALE");
        assert_eq!(task_row(&ctx, &record, false)?.verify, "STALE");
        Ok(())
    }
}
