# JSON and CI

[git-cage](../../README.md) · [简体中文](../zh/automation.md)

```bash
# Run the Rust test suite in a separate worktree and capture its final summary
cage run --wait --json -- cargo test > result.json

# Wait for all current tasks (snapshot at start) with a 10-minute timeout
cage wait --all --timeout 600 --json
```

`cage run --wait --json` writes only the summary JSON to stdout (no streamed log output) and exits non-zero when the result fails. Diagnostics go to stderr. Use `--require-all` to require every launched task to succeed instead of at least one. `cage wait` waits for existing tasks without stopping them: Ctrl+C/SIGTERM exits the wait command and leaves background workers running, `--timeout` exits non-zero when reached, and unrun `spawn` tasks fail immediately.

## JSON formats

| Command | Standard output |
| --- | --- |
| `cage run --json` | Array of launched tasks |
| `cage list --json` | Array of tasks, with `changes: null` in fast mode |
| `cage show <id> --json` | One task with its current status |
| `cage run --wait --json` | Final summary for this run |
| `cage wait --all --json` | Summary of tasks present when waiting started |
| `cage compare <a> <b> --json` | Files and patch differences between two tasks |
| `cage clean --dry-run --json` | Cleanup preview and blockers |

The first two commands return plain arrays. The others return objects with `schema_version: 1`.

- `WaitSummaryJson` — `schema_version`, `require_all`, `total`, `succeeded`, `failed`, `success`, `timed_out`, `tasks[]`.
- `tasks[]` (`TaskResultJson`) — `schema_version`, `id`, `agent`, `branch`, `path`, `state`, `exit_code`, `verify`, `verify_stale`, `started_at_ms`, `finished_at_ms`, `duration_ms`, `changes`, `last_error`, `success`, `failure_reason`.
- `compare` — `same_base`, `identical`, `truncated`, `task_a`, `task_b`, `only_a`, `only_b`, `both_modified` (`path`, `same_content`, `note`), `diff_text`.
- `clean --dry-run` — `force`, `items`.
