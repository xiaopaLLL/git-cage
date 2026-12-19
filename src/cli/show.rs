use crate::{
    cli::output::{format_task_state, format_verify_state, is_verify_stale, JSON_SCHEMA_VERSION},
    git::{self, worktree},
};
use anyhow::{Context, Result};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize)]
pub(crate) struct TaskDetailJson {
    pub(crate) schema_version: u32,
    pub(crate) id: String,
    pub(crate) agent: Option<String>,
    pub(crate) state: String,
    pub(crate) active: bool,
    pub(crate) exit_code: Option<i32>,
    pub(crate) started_at_ms: Option<u64>,
    pub(crate) finished_at_ms: Option<u64>,
    pub(crate) duration_ms: Option<u64>,
    pub(crate) branch: String,
    pub(crate) base_commit: Option<String>,
    pub(crate) head_commit: Option<String>,
    pub(crate) worktree_path: PathBuf,
    pub(crate) worktree_exists: bool,
    pub(crate) port: u16,
    pub(crate) sandbox_tier: Option<String>,
    pub(crate) verify_configured: bool,
    pub(crate) verify_timeout_secs: Option<u64>,
    pub(crate) verify: String,
    pub(crate) verify_stale: bool,
    pub(crate) files_changed: Option<usize>,
    pub(crate) insertions: Option<usize>,
    pub(crate) deletions: Option<usize>,
    pub(crate) untracked_files: Option<usize>,
    pub(crate) log_exists: bool,
    pub(crate) last_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ChangeStats {
    files_changed: usize,
    insertions: usize,
    deletions: usize,
    untracked_files: usize,
}

fn count_untracked(record: &worktree::WorktreeRecord, untracked: &[PathBuf]) -> usize {
    untracked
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
        .count()
}

fn collect_change_stats(record: &worktree::WorktreeRecord) -> Result<ChangeStats> {
    let view = git::diff::task_diff_stat(&record.path, record.base_commit.as_deref())
        .with_context(|| format!("Inspecting changes in {}", record.path.display()))?;
    Ok(ChangeStats {
        files_changed: view.summary.files_changed,
        insertions: view.summary.insertions,
        deletions: view.summary.deletions,
        untracked_files: count_untracked(record, &view.untracked),
    })
}

fn build_detail(
    record: &worktree::WorktreeRecord,
    active: bool,
    worktree_exists: bool,
    current_head: Option<String>,
    stats: Option<ChangeStats>,
    log_exists: bool,
    now_ms: u64,
) -> TaskDetailJson {
    TaskDetailJson {
        schema_version: JSON_SCHEMA_VERSION,
        id: record.id.clone(),
        agent: record.agent.clone(),
        state: format_task_state(record, active),
        active,
        exit_code: record.last_exit_code,
        started_at_ms: record.started_at_ms,
        finished_at_ms: record.finished_at_ms,
        duration_ms: record.duration_ms(active, now_ms),
        branch: record.branch.clone(),
        base_commit: record.base_commit.clone(),
        head_commit: current_head,
        worktree_path: record.path.clone(),
        worktree_exists,
        port: record.port,
        sandbox_tier: record.sandbox_tier.map(|tier| tier.to_string()),
        verify_configured: record.verify_cmd.is_some(),
        verify_timeout_secs: record.verify_timeout_secs,
        verify: format_verify_state(record.last_verify.as_ref(), active),
        verify_stale: is_verify_stale(record.last_verify.as_ref()),
        files_changed: stats.map(|stats| stats.files_changed),
        insertions: stats.map(|stats| stats.insertions),
        deletions: stats.map(|stats| stats.deletions),
        untracked_files: stats.map(|stats| stats.untracked_files),
        log_exists,
        last_error: record.last_error.clone(),
    }
}

fn yes_no(value: bool) -> &'static str {
    if value {
        "yes"
    } else {
        "no"
    }
}

fn optional_text<T: std::fmt::Display>(value: Option<T>) -> String {
    value.map_or_else(|| "-".to_owned(), |value| value.to_string())
}

fn format_detail(detail: &TaskDetailJson) -> String {
    let duration = detail
        .duration_ms
        .map_or_else(|| "-".to_owned(), worktree::format_duration_ms);
    let verify_timeout = detail
        .verify_timeout_secs
        .map_or_else(|| "-".to_owned(), |secs| format!("{secs}s"));
    let rows = [
        ("ID", detail.id.clone()),
        ("Agent", optional_text(detail.agent.as_deref())),
        ("State", detail.state.clone()),
        ("Active", yes_no(detail.active).to_owned()),
        ("Exit Code", optional_text(detail.exit_code)),
        ("Started At (ms)", optional_text(detail.started_at_ms)),
        ("Finished At (ms)", optional_text(detail.finished_at_ms)),
        ("Duration", duration),
        ("Branch", detail.branch.clone()),
        ("Base Commit", optional_text(detail.base_commit.as_deref())),
        (
            "HEAD Commit",
            detail
                .head_commit
                .clone()
                .unwrap_or_else(|| "unknown".to_owned()),
        ),
        ("Worktree Path", detail.worktree_path.display().to_string()),
        ("Worktree Exists", yes_no(detail.worktree_exists).to_owned()),
        ("Port", detail.port.to_string()),
        (
            "Sandbox Tier",
            detail
                .sandbox_tier
                .clone()
                .unwrap_or_else(|| "unknown".to_owned()),
        ),
        (
            "Verify Configured",
            yes_no(detail.verify_configured).to_owned(),
        ),
        ("Verify Timeout", verify_timeout),
        ("Verify", detail.verify.clone()),
        ("Verify Stale", yes_no(detail.verify_stale).to_owned()),
        ("Files Changed", optional_text(detail.files_changed)),
        ("Insertions", optional_text(detail.insertions)),
        ("Deletions", optional_text(detail.deletions)),
        ("Untracked Files", optional_text(detail.untracked_files)),
        ("Log Exists", yes_no(detail.log_exists).to_owned()),
        ("Last Error", optional_text(detail.last_error.as_deref())),
    ];
    let width = rows.iter().map(|(label, _)| label.len()).max().unwrap_or(0);
    let lines: Vec<String> = rows
        .into_iter()
        .map(|(label, value)| format!("{label:<width$}  {value}"))
        .collect();
    lines.join("\n")
}

pub(super) fn show(id: &str, json: bool) -> Result<()> {
    let ctx = git::discover(Path::new("."))?;
    let id = worktree::sanitize_id(id);
    let mut record =
        worktree::load_metadata(&ctx, &id)?.with_context(|| format!("Unknown task '{id}'"))?;
    record.refresh_verification();
    let active = worktree::is_task_active(&ctx, &id)?;
    let worktree_exists = record.path.try_exists().context("Checking task worktree")?;
    let current_head = if worktree_exists {
        git::run_git(&record.path, &["rev-parse", "HEAD"]).ok()
    } else {
        None
    };
    let stats = if worktree_exists {
        Some(collect_change_stats(&record)?)
    } else {
        None
    };
    let log_exists = worktree::log_path(&ctx, &id)
        .ok()
        .is_some_and(|path| path.is_file());
    let detail = build_detail(
        &record,
        active,
        worktree_exists,
        current_head,
        stats,
        log_exists,
        worktree::now_unix_ms(),
    );
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&detail).context("Encoding task detail")?
        );
    } else {
        println!("{}", format_detail(&detail));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::VerifyOutcome;
    use serde_json::{json, Value};

    fn record_from(value: Value) -> Result<worktree::WorktreeRecord> {
        serde_json::from_value(value).context("Building test record")
    }

    fn base_record() -> Result<worktree::WorktreeRecord> {
        record_from(json!({
            "id": "task-1",
            "branch": "cage/task-1/work",
            "path": "worktrees/task-1",
            "port": 4000,
            "agent": "mock",
            "base_commit": "base123",
            "hydrated_copies": [],
        }))
    }

    #[test]
    fn detail_exposes_expected_fields_and_no_verify_cmd_secret() -> Result<()> {
        let record = record_from(json!({
            "id": "task-1",
            "branch": "cage/task-1/work",
            "path": "worktrees/task-1",
            "port": 4000,
            "agent": "mock",
            "base_commit": "base123",
            "last_exit_code": 0,
            "verify_cmd": "SECRET_VERIFY_COMMAND --token=abc",
            "verify_timeout_secs": 30,
            "sandbox_tier": "OsFilesystem",
            "started_at_ms": 1_000,
            "finished_at_ms": 2_500,
            "last_verify": {"Passed": {"summary": "ok"}},
        }))?;
        let stats = ChangeStats {
            files_changed: 3,
            insertions: 10,
            deletions: 2,
            untracked_files: 1,
        };
        let detail = build_detail(
            &record,
            false,
            true,
            Some("head456".to_owned()),
            Some(stats),
            true,
            3_000,
        );
        let value = serde_json::to_value(&detail)?;
        assert_eq!(value["schema_version"], JSON_SCHEMA_VERSION);
        assert_eq!(value["id"], "task-1");
        assert_eq!(value["agent"], "mock");
        assert_eq!(value["state"], "EXITED(0)");
        assert_eq!(value["active"], false);
        assert_eq!(value["exit_code"], 0);
        assert_eq!(value["started_at_ms"], 1_000);
        assert_eq!(value["finished_at_ms"], 2_500);
        assert_eq!(value["duration_ms"], 1_500);
        assert_eq!(value["branch"], "cage/task-1/work");
        assert_eq!(value["base_commit"], "base123");
        assert_eq!(value["head_commit"], "head456");
        assert_eq!(value["worktree_path"], "worktrees/task-1");
        assert_eq!(value["worktree_exists"], true);
        assert_eq!(value["port"], 4000);
        assert_eq!(value["sandbox_tier"], "OS Filesystem");
        assert_eq!(value["verify_configured"], true);
        assert_eq!(value["verify_timeout_secs"], 30);
        assert_eq!(value["verify"], "PASS");
        assert_eq!(value["verify_stale"], false);
        assert_eq!(value["files_changed"], 3);
        assert_eq!(value["insertions"], 10);
        assert_eq!(value["deletions"], 2);
        assert_eq!(value["untracked_files"], 1);
        assert_eq!(value["log_exists"], true);
        assert_eq!(value["last_error"], Value::Null);

        let encoded = serde_json::to_string(&detail)?;
        assert!(!encoded.contains("SECRET_VERIFY_COMMAND"));
        assert!(!encoded.contains("verify_cmd"));
        assert!(value.get("verify_cmd").is_none());
        assert_eq!(detail.sandbox_tier.as_deref(), Some("OS Filesystem"));
        Ok(())
    }

    #[test]
    fn legacy_record_reports_unknown_sandbox_tier() -> Result<()> {
        let record = base_record()?;
        assert!(record.sandbox_tier.is_none());
        let detail = build_detail(&record, false, false, None, None, false, 5_000);
        let value = serde_json::to_value(&detail)?;
        assert_eq!(value["sandbox_tier"], Value::Null);
        assert!(detail.sandbox_tier.is_none());
        let human = format_detail(&detail);
        let tier_line = human
            .lines()
            .find(|line| line.starts_with("Sandbox Tier"))
            .context("Missing Sandbox Tier line")?;
        assert!(tier_line.ends_with("unknown"), "{tier_line}");
        Ok(())
    }

    #[test]
    fn missing_worktree_reports_none_stats_and_unknown_head() -> Result<()> {
        let record = base_record()?;
        let detail = build_detail(&record, false, false, None, None, false, 5_000);
        let value = serde_json::to_value(&detail)?;
        assert_eq!(value["worktree_exists"], false);
        for field in [
            "head_commit",
            "files_changed",
            "insertions",
            "deletions",
            "untracked_files",
        ] {
            assert_eq!(value[field], Value::Null, "{field}");
        }
        let human = format_detail(&detail);
        let head_line = human
            .lines()
            .find(|line| line.starts_with("HEAD Commit"))
            .context("Missing HEAD Commit line")?;
        assert!(head_line.ends_with("unknown"), "{head_line}");
        for label in [
            "Files Changed",
            "Insertions",
            "Deletions",
            "Untracked Files",
        ] {
            let line = human
                .lines()
                .find(|line| line.starts_with(label))
                .with_context(|| format!("Missing {label} line"))?;
            assert!(line.ends_with('-'), "{line}");
            assert!(!line.ends_with('0'), "{line}");
        }
        Ok(())
    }

    #[test]
    fn legacy_unfingerprinted_pass_is_reported_stale() -> Result<()> {
        let mut record = base_record()?;
        record.last_verify = Some(VerifyOutcome::Passed {
            summary: "ok".to_owned(),
        });
        record.verify_fingerprint = None;
        record.verify_cmd = Some("cargo test".to_owned());
        record.refresh_verification();
        assert_eq!(record.last_verify, Some(VerifyOutcome::Stale));
        let detail = build_detail(&record, false, false, None, None, false, 1_000);
        assert_eq!(detail.verify, "STALE");
        assert!(detail.verify_stale);
        assert!(detail.verify_configured);
        let value = serde_json::to_value(&detail)?;
        assert_eq!(value["verify"], "STALE");
        assert_eq!(value["verify_stale"], true);
        assert_eq!(value["verify_configured"], true);
        assert_eq!(value["verify_timeout_secs"], Value::Null);
        Ok(())
    }

    #[test]
    fn hydrated_copies_and_symlinks_are_excluded_from_untracked_count() -> Result<()> {
        let record = record_from(json!({
            "id": "task-1",
            "branch": "cage/task-1/work",
            "path": "worktrees/task-1",
            "port": 4000,
            "hydrated_copies": ["local"],
            "hydrated_symlinks": ["./link"],
        }))?;
        let untracked = [
            PathBuf::from("local"),
            PathBuf::from("link"),
            PathBuf::from("link").join("nested"),
            PathBuf::from("src").join("new.rs"),
        ];
        assert_eq!(count_untracked(&record, &untracked), 1);
        Ok(())
    }
}
