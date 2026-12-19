use crate::{
    cli::output::{format_task_state, format_verify_state, is_verify_stale, JSON_SCHEMA_VERSION},
    git::{
        self,
        compare::{CompareReport, CompareTaskSide, SharedFileComparison},
        worktree::{self, WorktreeRecord},
    },
};
use anyhow::{Context, Result};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Serialize)]
pub(crate) struct CompareTaskJson {
    pub(crate) id: String,
    pub(crate) agent: Option<String>,
    pub(crate) state: String,
    pub(crate) active: bool,
    pub(crate) verify: String,
    pub(crate) verify_stale: bool,
    pub(crate) duration_ms: Option<u64>,
    pub(crate) base_commit: Option<String>,
    pub(crate) head_commit: Option<String>,
    pub(crate) worktree_exists: bool,
    pub(crate) files_changed: usize,
    pub(crate) insertions: usize,
    pub(crate) deletions: usize,
    pub(crate) untracked_files: usize,
}

#[derive(Debug, Serialize)]
pub(crate) struct CompareJson {
    pub(crate) schema_version: u32,
    pub(crate) same_base: bool,
    pub(crate) identical: bool,
    pub(crate) truncated: bool,
    pub(crate) task_a: CompareTaskJson,
    pub(crate) task_b: CompareTaskJson,
    pub(crate) only_a: Vec<String>,
    pub(crate) only_b: Vec<String>,
    pub(crate) both_modified: Vec<SharedFileComparison>,
    pub(crate) diff_text: String,
}

fn task_json(
    record: &WorktreeRecord,
    active: bool,
    side: &CompareTaskSide,
    now_ms: u64,
) -> CompareTaskJson {
    CompareTaskJson {
        id: record.id.clone(),
        agent: record.agent.clone(),
        state: format_task_state(record, active),
        active,
        verify: format_verify_state(record.last_verify.as_ref(), active),
        verify_stale: is_verify_stale(record.last_verify.as_ref()),
        duration_ms: record.duration_ms(active, now_ms),
        base_commit: side.base_commit.clone(),
        head_commit: side.head_commit.clone(),
        worktree_exists: side.worktree_exists,
        files_changed: side.files_changed,
        insertions: side.insertions,
        deletions: side.deletions,
        untracked_files: side.untracked_files,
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

fn format_duration(duration_ms: Option<u64>) -> String {
    duration_ms.map_or_else(|| "-".to_owned(), worktree::format_duration_ms)
}

fn format_changes(task: &CompareTaskJson) -> String {
    let unit = if task.files_changed == 1 {
        "file"
    } else {
        "files"
    };
    format!(
        "{} {unit} (+{}/-{})",
        task.files_changed, task.insertions, task.deletions
    )
}

fn push_path_list(out: &mut String, header: &str, paths: &[String]) {
    out.push_str(header);
    out.push('\n');
    if paths.is_empty() {
        out.push_str("  (none)\n");
        return;
    }
    for path in paths {
        out.push_str("  ");
        out.push_str(path);
        out.push('\n');
    }
}

fn format_human(id_a: &str, id_b: &str, compare: &CompareJson, stat: bool) -> String {
    let rows = [
        (
            "Agent",
            optional_text(compare.task_a.agent.as_deref()),
            optional_text(compare.task_b.agent.as_deref()),
        ),
        (
            "State",
            compare.task_a.state.clone(),
            compare.task_b.state.clone(),
        ),
        (
            "Verify",
            compare.task_a.verify.clone(),
            compare.task_b.verify.clone(),
        ),
        (
            "Duration",
            format_duration(compare.task_a.duration_ms),
            format_duration(compare.task_b.duration_ms),
        ),
        (
            "Base",
            optional_text(compare.task_a.base_commit.as_deref()),
            optional_text(compare.task_b.base_commit.as_deref()),
        ),
        (
            "HEAD",
            optional_text(compare.task_a.head_commit.as_deref()),
            optional_text(compare.task_b.head_commit.as_deref()),
        ),
        (
            "Changes",
            format_changes(&compare.task_a),
            format_changes(&compare.task_b),
        ),
        (
            "Untracked",
            compare.task_a.untracked_files.to_string(),
            compare.task_b.untracked_files.to_string(),
        ),
    ];
    let label_width = rows
        .iter()
        .map(|(label, _, _)| label.chars().count())
        .max()
        .unwrap_or(0);
    let first_width = rows
        .iter()
        .map(|(_, first, _)| first.chars().count())
        .max()
        .unwrap_or(0)
        .max(id_a.chars().count());
    let mut out = String::new();
    out.push_str("Task A: ");
    out.push_str(id_a);
    out.push('\n');
    out.push_str("Task B: ");
    out.push_str(id_b);
    out.push_str("\n\n");
    out.push_str(&format!(
        "{:<label_width$}  {:<first_width$}  {}\n",
        "", id_a, id_b
    ));
    for (label, first, second) in &rows {
        out.push_str(&format!(
            "{label:<label_width$}  {first:<first_width$}  {second}\n"
        ));
    }
    out.push('\n');
    out.push_str(&format!("Same base: {}\n", yes_no(compare.same_base)));
    out.push_str(&format!("Identical: {}\n", yes_no(compare.identical)));
    if compare.truncated {
        out.push_str("Diff truncated at 256 KiB.\n");
    }
    out.push('\n');
    push_path_list(&mut out, &format!("Only in {id_a}:"), &compare.only_a);
    out.push('\n');
    push_path_list(&mut out, &format!("Only in {id_b}:"), &compare.only_b);
    out.push('\n');
    out.push_str("Modified in both:\n");
    if compare.both_modified.is_empty() {
        out.push_str("  (none)\n");
    } else {
        for shared in &compare.both_modified {
            let status = if shared.same_content {
                "[same content]"
            } else {
                "[different]"
            };
            out.push_str("  ");
            out.push_str(&shared.path);
            out.push(' ');
            out.push_str(status);
            if let Some(note) = shared.note.as_deref() {
                out.push_str(" (");
                out.push_str(note);
                out.push(')');
            }
            out.push('\n');
        }
    }
    if !stat && !compare.diff_text.is_empty() {
        out.push('\n');
        out.push_str(&compare.diff_text);
        if !compare.diff_text.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

pub(super) fn compare(id_a: &str, id_b: &str, json: bool, stat: bool) -> Result<()> {
    let ctx = git::discover(Path::new("."))?;
    let id_a = worktree::sanitize_id(id_a);
    let id_b = worktree::sanitize_id(id_b);

    let mut rec_a =
        worktree::load_metadata(&ctx, &id_a)?.with_context(|| format!("Unknown task '{id_a}'"))?;
    let mut rec_b =
        worktree::load_metadata(&ctx, &id_b)?.with_context(|| format!("Unknown task '{id_b}'"))?;
    rec_a.refresh_verification();
    rec_b.refresh_verification();
    let active_a = worktree::is_task_active(&ctx, &id_a)?;
    let active_b = worktree::is_task_active(&ctx, &id_b)?;

    let (side_a, side_b, report) = git::compare::compare_worktrees(&rec_a, &rec_b, stat)?;
    let now_ms = worktree::now_unix_ms();
    let CompareReport {
        same_base,
        identical,
        only_a,
        only_b,
        both_modified,
        diff_text,
        truncated,
    } = report;
    let output = CompareJson {
        schema_version: JSON_SCHEMA_VERSION,
        same_base,
        identical,
        truncated,
        task_a: task_json(&rec_a, active_a, &side_a, now_ms),
        task_b: task_json(&rec_b, active_b, &side_b, now_ms),
        only_a,
        only_b,
        both_modified,
        diff_text: if stat { String::new() } else { diff_text },
    };

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&output).context("Encoding comparison report")?
        );
    } else {
        print!("{}", format_human(&id_a, &id_b, &output, stat));
    }
    Ok(())
}
