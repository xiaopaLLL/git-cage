# JSON and CI

[git-cage](../../README.md) · [简体中文](../zh/automation.md)

```bash
# Run the Rust test suite in a separate worktree and capture its final summary
cage run -c --wait --json -- cargo test > result.json

# Wait for all current tasks (snapshot at start) with a 10-minute timeout
cage wait --all --timeout 600 --json
```

`run -c --wait --json` writes only the summary to stdout. Diagnostics go to stderr. A failed result sets a nonzero exit code. One successful task suffices by default. Use `--require-all` to require every launched task to succeed.

`cage wait` waits for existing tasks. Ctrl+C or SIGTERM leaves background workers running. Reaching `--timeout` returns a nonzero exit code. Tasks that have never run count as failed. When no tasks exist, `cage wait --all --json` returns an empty summary with `success: false` and exits nonzero.

The `agent` field reports the current or last execution, including an independent review or a generic command. Follow-ups still use the primary agent. Cage's `--json` is separate from host arguments passed after `--`. For example, `cage run -c cache -a dsh -p "Implement the cache" --wait --json -- --json` requests both the final Cage summary and DSH events for [session binding](adapters.md).

## JSON formats

| Command | Standard output |
| --- | --- |
| `cage run -c --json -- git status` | Array of launched tasks |
| `cage list --json` | Array of tasks, with `changes: null` in fast mode |
| `cage show <id> --json` | One task with its current status, `primary_agent`, and `primary_session` |
| `cage run -c --wait --json -- git status` | Final summary for this run |
| `cage wait --all --json` | Summary of tasks present when waiting started |
| `cage compare <a> <b> --json` | Files and patch differences between two tasks |
| `cage clean --all --dry-run --json` | Cleanup preview and blockers |

The first two commands return plain arrays. The others return objects with `schema_version: 1`.

- `WaitSummaryJson` — `schema_version`, `require_all`, `total`, `succeeded`, `failed`, `success`, `timed_out`, `tasks[]`.
- `tasks[]` (`TaskResultJson`) — `schema_version`, `id`, `agent`, `branch`, `path`, `state`, `exit_code`, `verify`, `verify_stale`, `started_at_ms`, `finished_at_ms`, `duration_ms`, `changes`, `last_error`, `success`, `failure_reason`.
- `compare` — `same_base`, `identical`, `truncated`, `task_a`, `task_b`, `only_a`, `only_b`, `both_modified` (`path`, `same_content`, `note`), `diff_text`.
- `clean --all --dry-run` — `force`, `items`.

## Handling failed runs in Python

A failed task from `cage run -c <id> --wait --json` exits nonzero while still writing a `schema_version: 1` summary to stdout. A pre-launch failure (such as a missing `--base` revision) exits nonzero with diagnostics on stderr and nothing on stdout, so check stdout before decoding JSON to avoid hiding the original error behind a `JSONDecodeError`.

```python
import json
from pathlib import Path
import subprocess
import sys
import tempfile


def run_wait_json(repo, args):
    proc = subprocess.run(
        ["cage", *args],
        cwd=repo,
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    summary = None
    raw = proc.stdout.strip()
    if raw:
        try:
            data = json.loads(raw)
        except json.JSONDecodeError:
            pass
        else:
            if isinstance(data, dict) and data.get("schema_version") == 1:
                summary = data
    return proc.returncode, summary, proc.stderr.strip() or raw


def init_repo(repo):
    for cmd in (
        ["git", "init"],
        ["git", "config", "user.name", "Example"],
        ["git", "config", "user.email", "example@local"],
    ):
        subprocess.run(cmd, cwd=repo, check=True, capture_output=True)
    (repo / "README.md").write_text("hello\n", encoding="utf-8")
    subprocess.run(["git", "add", "README.md"], cwd=repo, check=True)
    subprocess.run(["git", "commit", "-m", "init"], cwd=repo, check=True, capture_output=True)


# (task_id, expected_outcome, extra_cage_args, command)
cases = [
    ("py-ok", "ok", [], ["git", "status", "--short"]),
    ("py-fail", "task_failed", [], ["git", "rev-parse", "--verify", "refs/heads/missing"]),
    ("py-launch-err", "launch_error", ["--base", "refs/heads/missing"], ["git", "status", "--short"]),
]

unexpected = False
with tempfile.TemporaryDirectory() as tmp:
    repo = Path(tmp)
    init_repo(repo)
    created = []
    try:
        for task_id, expected, extra, cmd in cases:
            args = ["run", "-c", task_id, *extra, "--wait", "--json", "--", *cmd]
            code, summary, err = run_wait_json(repo, args)
            if summary is not None:
                created.extend(task["id"] for task in summary["tasks"])
                if code == 0 and summary["success"]:
                    outcome = "ok"
                    print(f"{task_id}: ok (exit={code}, summary=yes)")
                else:
                    outcome = "task_failed"
                    reason = summary["tasks"][0]["failure_reason"] if summary["tasks"] else "no tasks"
                    print(f"{task_id}: task failed (exit={code}, summary=yes, reason={reason})")
            else:
                outcome = "launch_error"
                detail = err.splitlines()[0] if err else "<empty>"
                print(f"{task_id}: launch error (exit={code}, summary=no, stderr={detail})")
            if outcome != expected:
                unexpected = True
    finally:
        if created:
            subprocess.run(
                ["cage", "clean", "--force", *created],
                cwd=repo,
                check=True,
                capture_output=True,
            )

if unexpected:
    sys.exit(1)
```

Detached `cage run -c <id> --json -- git ...` (without `--wait`) returns a JSON array of launched tasks rather than a `WaitSummaryJson` object because one `run` call can start multiple tasks (for example with multiple adapters such as `-a codex,claude`) and exits immediately with their launch metadata before any task finishes. Pass only the task IDs your script created to `cage clean --force <id...>` so cleanup does not remove unrelated tasks.
