use crate::event::VerifyOutcome;
use crate::git::worktree::WorktreeRecord;
use serde::Serialize;
use std::path::PathBuf;

pub(crate) const JSON_SCHEMA_VERSION: u32 = 1;

pub(crate) fn format_task_state(record: &WorktreeRecord, active: bool) -> String {
    if active && matches!(record.last_verify, Some(VerifyOutcome::Running)) {
        "VERIFYING".to_owned()
    } else if active {
        "ACTIVE".to_owned()
    } else if record.killed {
        "KILLED".to_owned()
    } else if record.last_error.is_some() {
        "ERROR".to_owned()
    } else if let Some(code) = record.last_exit_code {
        format!("EXITED({code})")
    } else {
        "IDLE".to_owned()
    }
}

pub(crate) fn format_verify_state(outcome: Option<&VerifyOutcome>, active: bool) -> String {
    match outcome {
        Some(VerifyOutcome::Passed { .. }) => "PASS".to_owned(),
        Some(VerifyOutcome::Stale) => "STALE".to_owned(),
        Some(VerifyOutcome::Failed { exit_code, .. }) => format!("FAIL({exit_code})"),
        Some(VerifyOutcome::Running) if !active => "INTERRUPTED".to_owned(),
        Some(VerifyOutcome::Running) => "RUNNING".to_owned(),
        Some(VerifyOutcome::Pending) => "PENDING".to_owned(),
        None => "-".to_owned(),
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn verify_state_short(outcome: Option<&VerifyOutcome>, active: bool) -> &'static str {
    match outcome {
        Some(VerifyOutcome::Passed { .. }) => "PASS",
        Some(VerifyOutcome::Failed { .. }) => "FAIL",
        Some(VerifyOutcome::Stale) => "STALE",
        Some(VerifyOutcome::Running) if !active => "INTERRUPTED",
        Some(VerifyOutcome::Running) => "RUNNING",
        Some(VerifyOutcome::Pending) => "PENDING",
        None => "-",
    }
}

pub(crate) fn is_verify_stale(outcome: Option<&VerifyOutcome>) -> bool {
    matches!(outcome, Some(VerifyOutcome::Stale))
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TaskEvaluation {
    pub success: bool,
    pub reason: Option<String>,
}

#[cfg_attr(not(test), allow(dead_code))]
fn succeeded() -> TaskEvaluation {
    TaskEvaluation {
        success: true,
        reason: None,
    }
}

#[cfg_attr(not(test), allow(dead_code))]
fn failed(reason: impl Into<String>) -> TaskEvaluation {
    TaskEvaluation {
        success: false,
        reason: Some(reason.into()),
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn evaluate_task_outcome(record: &WorktreeRecord, active: bool) -> TaskEvaluation {
    if active {
        return failed("Task is still running or verifying");
    }
    if record.killed {
        return failed("Task was stopped (killed)");
    }
    if let Some(err) = &record.last_error {
        return failed(format!("Worker error: {err}"));
    }
    match record.last_exit_code {
        Some(0) => {}
        Some(code) => return failed(format!("Exited with code {code}")),
        None => {
            return if record.has_run {
                failed("Task did not report an exit code")
            } else {
                failed("Task has not run")
            };
        }
    }
    let outcome = record.last_verify.as_ref();
    if record.verify_cmd.is_some() {
        match outcome {
            Some(VerifyOutcome::Passed { .. }) => succeeded(),
            Some(VerifyOutcome::Failed { exit_code, .. }) => {
                failed(format!("Verification failed with exit code {exit_code}"))
            }
            Some(VerifyOutcome::Stale) => failed("Verification is STALE"),
            Some(VerifyOutcome::Running) => failed("Verification was interrupted"),
            Some(VerifyOutcome::Pending) | None => failed("Verification did not finish"),
        }
    } else {
        match outcome {
            Some(VerifyOutcome::Failed { exit_code, .. }) => {
                failed(format!("Verification failed with exit code {exit_code}"))
            }
            Some(VerifyOutcome::Stale) => failed("Verification is STALE"),
            Some(VerifyOutcome::Running) => failed("Verification was interrupted"),
            _ => succeeded(),
        }
    }
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Serialize)]
pub(crate) struct TaskResultJson {
    pub(crate) schema_version: u32,
    pub(crate) id: String,
    pub(crate) agent: Option<String>,
    pub(crate) branch: String,
    pub(crate) path: PathBuf,
    pub(crate) state: String,
    pub(crate) exit_code: Option<i32>,
    pub(crate) verify: String,
    pub(crate) verify_stale: bool,
    pub(crate) started_at_ms: Option<u64>,
    pub(crate) finished_at_ms: Option<u64>,
    pub(crate) duration_ms: Option<u64>,
    pub(crate) changes: Option<usize>,
    pub(crate) last_error: Option<String>,
    pub(crate) success: bool,
    pub(crate) failure_reason: Option<String>,
}

#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Serialize)]
pub(crate) struct WaitSummaryJson {
    pub(crate) schema_version: u32,
    pub(crate) require_all: bool,
    pub(crate) total: usize,
    pub(crate) succeeded: usize,
    pub(crate) failed: usize,
    pub(crate) success: bool,
    pub(crate) timed_out: bool,
    pub(crate) tasks: Vec<TaskResultJson>,
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn aggregate_success(results: &[TaskResultJson], require_all: bool) -> bool {
    if results.is_empty() {
        false
    } else if require_all {
        results.iter().all(|result| result.success)
    } else {
        results.iter().any(|result| result.success)
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn build_task_result(
    record: &WorktreeRecord,
    active: bool,
    changes: Option<usize>,
    now_ms: u64,
) -> TaskResultJson {
    let evaluation = evaluate_task_outcome(record, active);
    TaskResultJson {
        schema_version: JSON_SCHEMA_VERSION,
        id: record.id.clone(),
        agent: record.agent.clone(),
        branch: record.branch.clone(),
        path: record.path.clone(),
        state: format_task_state(record, active),
        exit_code: record.last_exit_code,
        verify: format_verify_state(record.last_verify.as_ref(), active),
        verify_stale: is_verify_stale(record.last_verify.as_ref()),
        started_at_ms: record.started_at_ms,
        finished_at_ms: record.finished_at_ms,
        duration_ms: record.duration_ms(active, now_ms),
        changes,
        last_error: record.last_error.clone(),
        success: evaluation.success,
        failure_reason: evaluation.reason,
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn build_wait_summary(
    tasks: Vec<TaskResultJson>,
    require_all: bool,
    timed_out: bool,
) -> WaitSummaryJson {
    let succeeded = tasks.iter().filter(|task| task.success).count();
    let total = tasks.len();
    let success = !timed_out && aggregate_success(&tasks, require_all);
    WaitSummaryJson {
        schema_version: JSON_SCHEMA_VERSION,
        require_all,
        total,
        succeeded,
        failed: total - succeeded,
        success,
        timed_out,
        tasks,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::worktree::WorktreeMetadata;

    fn record() -> WorktreeRecord {
        WorktreeRecord {
            task: WorktreeMetadata {
                id: "task-1".to_owned(),
                branch: "cage/task-1/work".to_owned(),
                path: PathBuf::from("worktrees/task-1"),
                port: 0,
                agent: Some("mock".to_owned()),
                base_commit: None,
                hydrated_copies: Vec::new(),
            },
            hydrated_symlinks: Vec::new(),
            last_exit_code: None,
            last_verify: None,
            verify_fingerprint: None,
            race: false,
            killed: false,
            has_run: false,
            verify_cmd: None,
            verify_timeout_secs: None,
            last_error: None,
            started_at_ms: None,
            finished_at_ms: None,
            sandbox_tier: None,
        }
    }

    fn passed() -> VerifyOutcome {
        VerifyOutcome::Passed {
            summary: "ok".to_owned(),
        }
    }

    fn failed_verify(exit_code: i32) -> VerifyOutcome {
        VerifyOutcome::Failed {
            exit_code,
            output: "failure".to_owned(),
        }
    }

    #[test]
    fn task_state_formats_every_state() {
        let mut rec = record();
        rec.last_verify = Some(VerifyOutcome::Running);
        assert_eq!(format_task_state(&rec, true), "VERIFYING");

        rec.last_verify = Some(VerifyOutcome::Pending);
        assert_eq!(format_task_state(&rec, true), "ACTIVE");

        let mut rec = record();
        assert_eq!(format_task_state(&rec, false), "IDLE");

        rec.killed = true;
        assert_eq!(format_task_state(&rec, false), "KILLED");

        rec.killed = false;
        rec.last_error = Some("boom".to_owned());
        assert_eq!(format_task_state(&rec, false), "ERROR");

        rec.last_error = None;
        rec.last_exit_code = Some(0);
        assert_eq!(format_task_state(&rec, false), "EXITED(0)");

        rec.last_exit_code = Some(7);
        assert_eq!(format_task_state(&rec, false), "EXITED(7)");
    }

    #[test]
    fn verify_state_formats_every_state() {
        let passed_outcome = passed();
        let failed_outcome = failed_verify(2);
        assert_eq!(format_verify_state(Some(&passed_outcome), false), "PASS");
        assert_eq!(verify_state_short(Some(&passed_outcome), false), "PASS");

        assert_eq!(
            format_verify_state(Some(&VerifyOutcome::Stale), false),
            "STALE"
        );
        assert_eq!(
            verify_state_short(Some(&VerifyOutcome::Stale), false),
            "STALE"
        );

        assert_eq!(format_verify_state(Some(&failed_outcome), false), "FAIL(2)");
        assert_eq!(verify_state_short(Some(&failed_outcome), false), "FAIL");

        assert_eq!(
            format_verify_state(Some(&VerifyOutcome::Running), false),
            "INTERRUPTED"
        );
        assert_eq!(
            verify_state_short(Some(&VerifyOutcome::Running), false),
            "INTERRUPTED"
        );
        assert_eq!(
            format_verify_state(Some(&VerifyOutcome::Running), true),
            "RUNNING"
        );
        assert_eq!(
            verify_state_short(Some(&VerifyOutcome::Running), true),
            "RUNNING"
        );

        assert_eq!(
            format_verify_state(Some(&VerifyOutcome::Pending), false),
            "PENDING"
        );
        assert_eq!(
            verify_state_short(Some(&VerifyOutcome::Pending), false),
            "PENDING"
        );

        assert_eq!(format_verify_state(None, false), "-");
        assert_eq!(verify_state_short(None, false), "-");
    }

    #[test]
    fn stale_detection_only_matches_stale() {
        assert!(is_verify_stale(Some(&VerifyOutcome::Stale)));
        assert!(!is_verify_stale(Some(&passed())));
        assert!(!is_verify_stale(Some(&VerifyOutcome::Pending)));
        assert!(!is_verify_stale(Some(&VerifyOutcome::Running)));
        assert!(!is_verify_stale(None));
    }

    #[test]
    fn evaluate_covers_lifecycle_states() {
        let rec = record();
        assert_eq!(
            evaluate_task_outcome(&rec, true),
            failed("Task is still running or verifying")
        );

        let mut killed = record();
        killed.killed = true;
        assert_eq!(
            evaluate_task_outcome(&killed, false),
            failed("Task was stopped (killed)")
        );

        let mut errored = record();
        errored.last_error = Some("worker panic".to_owned());
        assert_eq!(
            evaluate_task_outcome(&errored, false),
            failed("Worker error: worker panic")
        );

        let mut exited = record();
        exited.has_run = true;
        exited.last_exit_code = Some(3);
        assert_eq!(
            evaluate_task_outcome(&exited, false),
            failed("Exited with code 3")
        );

        let mut no_code = record();
        no_code.has_run = true;
        assert_eq!(
            evaluate_task_outcome(&no_code, false),
            failed("Task did not report an exit code")
        );

        let mut ok = record();
        ok.has_run = true;
        ok.last_exit_code = Some(0);
        assert_eq!(evaluate_task_outcome(&ok, false), succeeded());
    }

    #[test]
    fn unrun_spawn_task_is_not_successful() {
        let rec = record();
        assert!(!rec.has_run);
        assert_eq!(format_task_state(&rec, false), "IDLE");
        assert_eq!(
            evaluate_task_outcome(&rec, false),
            failed("Task has not run")
        );
        let json = build_task_result(&rec, false, None, 10_000);
        assert!(!json.success);
        assert_eq!(json.failure_reason.as_deref(), Some("Task has not run"));
    }

    #[test]
    fn evaluate_with_verify_command() {
        let mut rec = record();
        rec.has_run = true;
        rec.last_exit_code = Some(0);
        rec.verify_cmd = Some("true".to_owned());

        rec.last_verify = Some(passed());
        assert_eq!(evaluate_task_outcome(&rec, false), succeeded());

        rec.last_verify = Some(failed_verify(5));
        assert_eq!(
            evaluate_task_outcome(&rec, false),
            failed("Verification failed with exit code 5")
        );

        rec.last_verify = Some(VerifyOutcome::Stale);
        assert_eq!(
            evaluate_task_outcome(&rec, false),
            failed("Verification is STALE")
        );

        rec.last_verify = Some(VerifyOutcome::Running);
        assert_eq!(
            evaluate_task_outcome(&rec, false),
            failed("Verification was interrupted")
        );

        rec.last_verify = Some(VerifyOutcome::Pending);
        assert_eq!(
            evaluate_task_outcome(&rec, false),
            failed("Verification did not finish")
        );

        rec.last_verify = None;
        assert_eq!(
            evaluate_task_outcome(&rec, false),
            failed("Verification did not finish")
        );
    }

    #[test]
    fn evaluate_without_verify_command() {
        let mut rec = record();
        rec.has_run = true;
        rec.last_exit_code = Some(0);

        rec.last_verify = Some(passed());
        assert_eq!(evaluate_task_outcome(&rec, false), succeeded());

        rec.last_verify = Some(VerifyOutcome::Pending);
        assert_eq!(evaluate_task_outcome(&rec, false), succeeded());

        rec.last_verify = None;
        assert_eq!(evaluate_task_outcome(&rec, false), succeeded());

        rec.last_verify = Some(failed_verify(9));
        assert_eq!(
            evaluate_task_outcome(&rec, false),
            failed("Verification failed with exit code 9")
        );

        rec.last_verify = Some(VerifyOutcome::Stale);
        assert_eq!(
            evaluate_task_outcome(&rec, false),
            failed("Verification is STALE")
        );

        rec.last_verify = Some(VerifyOutcome::Running);
        assert_eq!(
            evaluate_task_outcome(&rec, false),
            failed("Verification was interrupted")
        );
    }

    fn task_result(success: bool) -> TaskResultJson {
        let mut rec = record();
        rec.has_run = success;
        rec.last_exit_code = Some(if success { 0 } else { 1 });
        build_task_result(&rec, false, None, 0)
    }

    #[test]
    fn aggregate_success_handles_empty_all_any() {
        assert!(!aggregate_success(&[], true));
        assert!(!aggregate_success(&[], false));

        let ok = task_result(true);
        let bad = task_result(false);

        assert!(aggregate_success(std::slice::from_ref(&ok), true));
        assert!(!aggregate_success(std::slice::from_ref(&bad), true));
        assert!(!aggregate_success(&[ok.clone(), bad.clone()], true));
        assert!(aggregate_success(&[ok.clone(), bad.clone()], false));
        assert!(!aggregate_success(&[bad.clone(), bad], false));
        assert!(aggregate_success(&[ok], false));
    }

    #[test]
    fn wait_summary_counts_and_timeout() {
        let ok = task_result(true);
        let bad = task_result(false);
        let summary = build_wait_summary(vec![ok.clone(), bad.clone()], false, false);
        assert_eq!(summary.schema_version, JSON_SCHEMA_VERSION);
        assert_eq!(summary.total, 2);
        assert_eq!(summary.succeeded, 1);
        assert_eq!(summary.failed, 1);
        assert!(summary.success);
        assert!(!summary.timed_out);

        let timed_out = build_wait_summary(vec![ok], false, true);
        assert!(timed_out.timed_out);
        assert!(!timed_out.success);
        assert_eq!(timed_out.succeeded, 1);
        assert_eq!(timed_out.failed, 0);

        let require_all = build_wait_summary(vec![task_result(true), bad], true, false);
        assert!(!require_all.success);
    }

    #[test]
    fn json_serialization_exposes_expected_fields() {
        let mut rec = record();
        rec.has_run = true;
        rec.last_exit_code = Some(0);
        rec.last_verify = Some(VerifyOutcome::Stale);
        rec.verify_cmd = Some("cargo test".to_owned());
        rec.started_at_ms = Some(1_000);
        rec.finished_at_ms = Some(1_500);

        let result = build_task_result(&rec, false, Some(3), 2_000);
        let value = serde_json::to_value(&result).expect("serialize task result");
        assert_eq!(value["schema_version"], JSON_SCHEMA_VERSION);
        assert_eq!(value["id"], "task-1");
        assert_eq!(value["agent"], "mock");
        assert_eq!(value["branch"], "cage/task-1/work");
        assert_eq!(value["path"], "worktrees/task-1");
        assert_eq!(value["state"], "EXITED(0)");
        assert_eq!(value["exit_code"], 0);
        assert_eq!(value["verify"], "STALE");
        assert_eq!(value["verify_stale"], true);
        assert_eq!(value["started_at_ms"], 1_000);
        assert_eq!(value["finished_at_ms"], 1_500);
        assert_eq!(value["duration_ms"], 500);
        assert_eq!(value["changes"], 3);
        assert_eq!(value["last_error"], serde_json::Value::Null);
        assert_eq!(value["success"], false);
        assert_eq!(value["failure_reason"], "Verification is STALE");

        let summary = build_wait_summary(vec![result], false, false);
        let value = serde_json::to_value(&summary).expect("serialize wait summary");
        assert_eq!(value["schema_version"], JSON_SCHEMA_VERSION);
        assert_eq!(value["require_all"], false);
        assert_eq!(value["total"], 1);
        assert_eq!(value["succeeded"], 0);
        assert_eq!(value["failed"], 1);
        assert_eq!(value["success"], false);
        assert_eq!(value["timed_out"], false);
        assert_eq!(value["tasks"][0]["id"], "task-1");
    }
}
