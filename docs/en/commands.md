# Command reference

[git-cage](../../README.md) · [简体中文](../zh/commands.md)

Use `cage --version` (`-V`), `cage help <command>`, or `cage <command> --help` (`-h`).

[doctor](#doctor) · [init](#init) · [spawn](#spawn) · [run](#run) · [stop](#stop) · [ui](#ui) · [list](#list) · [show](#show) · [diff](#diff) · [compare](#compare) · [logs](#logs) · [open](#open) · [verify](#verify) · [accept](#accept) · [wait](#wait) · [clean](#clean)

## doctor

`cage doctor`

Check Git, agents, editors, host sandbox tier, and print tailored `Next Steps` guidance.

## init

`cage init`

`--write-config`

Prepare `.cage/`. With `--write-config`, creates a default `.cage.toml` if absent.

## spawn

`cage spawn <name>`

`--base <ref>`

Create and hydrate a worktree on `cage/<id>/work` from `HEAD` or `<ref>` without launching a worker.

## run

```sh
cage run -a codex,claude --name ttl -p "Expire cached entries after their TTL" --verify "cargo test" --ui
cage run -a codex,codex --name parser --prompt-file task.txt --wait --json
cage run --wait --plain -- git status --short --branch
```

[Agent permissions](security.md) · [JSON formats](automation.md)

`-a, --agent <a,b>`, `-p, --prompt <text>`, `--prompt-file <PATH>`, `-r, --resume <id>`, `--name <id>`, `--base <ref>`, `--verify <cmd>`, `--verify-timeout <SECONDS>`, `--wait`, `--require-all`, `--plain`, `--raw`, `--ui`, `--json`, `--no-sandbox`, `--unsafe-verify`, `--unsafe-auto-approve`, `-- <cmd...>`

Start detached background worker(s) or continue an existing task with `-r <id>`. Pass `-` to `-p` or `--prompt-file` to read UTF-8 from stdin (conflicts with `--ui`). Default returns immediately after printing launched task IDs. `--json` without `--wait` prints a JSON array of launched metadata (`id`, `agent`, `branch`, `path`, `port`, `log_path`). `--wait` blocks and streams (or prints a multi-agent summary table), and `--wait --json` prints only `WaitSummaryJson` on stdout. `--require-all` requires `--wait` and requires every launched task to succeed (default: at least one). `--plain` strips ANSI/ConPTY control sequences from `--wait` output and `--raw` keeps raw bytes (the default). Both require `--wait` and conflict with each other and with `--json`. `--ui` opens `cage ui` focused on the first launched task.

## stop

`cage stop <id>` or `cage stop --all`

Stop one active background task or every active task in the repository via cross-platform stop sentinels.

## ui

`cage ui`

`--no-sandbox`, `--unsafe-verify`, `--unsafe-auto-approve`

Open the dashboard for all tasks. Options apply when dispatching follow-up prompts (`r`).

## list

`cage list`

`--fast`, `--json`

Show task IDs, agents, state (`ACTIVE`, `VERIFYING`, `EXITED(code)`, `ERROR`, `KILLED`, `IDLE`), branches, ports, verification results, duration, change counts, and `last_error`. `--fast` makes no Git calls per task: change counts display as `?` (JSON `changes: null`), unchecked fingerprinted passes show `PASS?`, and legacy un-fingerprinted passes show `STALE`. Normal `list` rechecks fingerprints and shows `PASS` or `STALE`. JSON rows include `started_at_ms`, `finished_at_ms`, `duration_ms`, `changes`, and `last_error`.

## show

`cage show <id>`

`--json`

Show detailed metadata and status for one task, including the real persisted `sandbox_tier` (or `unknown` in text / `null` in JSON when no tier was recorded, such as legacy records). Never exposes `verify_cmd`, prompts, environment variables, or raw command arguments.

## diff

`cage diff <id>`

`--stat`, `--include-untracked`

Show changes since the task's base commit. `--stat` shows only statistics and untracked paths. `--include-untracked` is read-only and adds untracked text previews/stats, skips sensitive files and hydrated paths, summarizes binary/symlink/non-regular files safely, and caps previews at 64 KiB per file and 256 KiB total with UTF-8-safe truncation.

## compare

`cage compare <id-a> <id-b>`

`--stat`, `--json`

Compare two tasks without changing either worktree. Their base commits may differ. The report groups paths under `only_a`, `only_b` and `both_modified`. For shared paths, `same_content` indicates whether the resulting files match. Use `--stat` to omit the size-limited patch.

## logs

`cage logs <id>`

`--tail <LINES>`, `-f, --follow`, `--plain`, `--raw`

Print saved terminal output (optionally last `N` lines), or follow a running task's log until it finishes. `--plain` strips ANSI/ConPTY control sequences into clean UTF-8 text. With `--tail`, it counts visible non-empty lines. `--raw` emits unfiltered raw bytes (the default) and is mutually exclusive with `--plain`. `--follow` handles log rollover.

## open

`cage open <id>`

`--with <editor>`

Launch the specified editor or auto-detect `cursor`, `code`, then `zed`.

## verify

`cage verify <id>` or `cage verify --all`

`--cmd <cmd>`, `--verify-timeout <seconds>`, `--unsafe-verify`

Run checks in existing task worktrees without launching agents.

## accept

`cage accept <id>`

`--squash`, `--keep`, `--prune-others`, `--allow-failed`

Merge into the current branch after checking the task result and local file conflicts. Always refreshes verification state under the task lease before accepting, rejecting stale or legacy un-fingerprinted passes until `cage verify <id>` passes again.

## wait

`cage wait <ids...>` or `cage wait --all`

`--timeout <SECONDS>`, `--json`, `--require-all`

Wait for existing tasks without stopping them. Ctrl+C/SIGTERM exits waiting without stopping background workers. `--timeout` exits non-zero when reached. `--json` prints `WaitSummaryJson` on stdout. Default requires at least one task to succeed. `--require-all` requires every target. Unrun `spawn` tasks (with no active worker) fail immediately.

## clean

`cage clean`

`--id <id>`, `--force`, `--dry-run`, `--json`

Clean one task by ID, or all tasks when omitted. `--dry-run` is a read-only preview (`--json` requires `--dry-run`). Active tasks are always blocked even with `--force`. Without `--dry-run`, `--force` discards unmerged branches, local edits, and untracked files.

## Recheck a task before merging

After editing a task, run its saved check again without calling the agent.

```sh
cage verify ttl-codex
```

| Result | Meaning | Next step |
| --- | --- | --- |
| `PASS` | The check passed and the task still matches the verified snapshot. | Review the patch before merging. |
| `PASS?` | `list --fast` skipped the snapshot comparison. | Run `cage show ttl-codex` to refresh it. |
| `STALE` | The task changed during or after verification, or an older result lacks a snapshot. | Run `cage verify ttl-codex` again. |
| `FAIL(code)` | The check failed. | Press `v` in the dashboard to inspect the log. |

Cage uses the task's saved command and timeout, falling back to repository settings. To set both for future checks and follow-ups, run `cage verify ttl-codex --cmd "cargo test" --verify-timeout 600`. The usual sandbox applies. `--unsafe-verify` affects only the current check. Use `cage stop <id>` to cancel. Manual verification preserves the agent's exit status, errors and timing.

`cage verify --all` checks tasks in sequence. It exits nonzero if no tasks exist or if any task is busy, lacks a command or fails verification.

Automatic and manual checks compare the branch, HEAD, index, modified files and non-ignored untracked files before and after the command. Paths copied or linked during environment setup are excluded. Keep build output in ignored directories. A pass covers the task worktree only. The target branch may have changed since the task started.

`accept` rechecks under the task lease. Failed checks, worker errors, stopped tasks and unsuccessful agent exits require explicit CLI approval with `--allow-failed`. This flag cannot override active tasks, stale or pending checks, or local file conflicts. Tasks without configured checks can still be accepted after a successful run or manual `spawn`. Before either merge mode, Cage checks incoming paths for ignored files and file/directory collisions. If blocked, move the local files aside and inspect the task. A task snapshot commit may already exist and require a fresh check.

## Task IDs, multi-agent runs, and `-r` resume semantics

- **Task ID naming & auto-deduplication:** IDs are lowercased and keep ASCII letters, digits, `-`, and `_` (empty IDs become `task`. Windows reserved device names get a `task-` prefix).
  - **Single task:** uses `--name <id>` (errors if `<id>` already exists and tells you to use `cage run -r <id> ...`) or `run-<Unix ms>` (auto-deduplicated on collision).
  - **Multi-agent (`-a codex,claude` or `-a claude,claude`):** uses `<prefix>-<agent>` when an agent appears once, or `<prefix>-<agent>-1`, `<prefix>-<agent>-2`, ... when repeated or colliding, where `<prefix>` is `--name` or `run-<Unix ms>`.
- **Branch naming & legacy compatibility:** New tasks are created on `cage/<id>/work` so OS sandboxes can restrict writes to `.git/refs/heads/cage/<id>/` and `.git/logs/refs/heads/cage/<id>/` without exposing sibling tasks' branches. Existing repositories with legacy `cage/<id>` branches remain fully compatible with `accept`, `clean`, `resume`, and discovery.
- **Resuming tasks (`-r <id>`):** `-r` is mutually exclusive with `--name`, `--base`, and multi-agent lists. Cage calls `adapter.resume_command` **only** when continuing the **same adapter** on a task that has already run. If you switch adapters (`-r docs -a claude`) or target an unrun `cage spawn` worktree, Cage cleanly starts with `adapter.build_command`.
- **Persisted verification config:** `verify` command and timeout are stored in `.cage/meta/<id>.json` and inherited automatically on `cage run -r <id>` and dashboard `r` unless overridden via `--verify` / `--verify-timeout`.
- **Waiting in scripts & CI (`--wait`):** For a single task, `--wait` streams the log live to stdout and exits `0` only if the task exits `0` (not stopped) and passes verification (if configured). For multi-agent runs, `--wait` prints a summary table and exits `0` if at least one contender exits `0` and passes verification.

## Review, snapshots, and multi-terminal safety

- **Repository and task locks** — `accept` holds `.cage/accept.lock` for the full duration of snapshot, merge/squash, rollback, and cleanup, while `accept` and `clean` acquire and hold sorted `TaskLease` locks (`.cage/locks/<id>.lock`) throughout the entire operation rather than releasing after a pre-check.
- **Before merging** — Requires a clean main checkout and refuses detached `HEAD`. Before merging, Cage snapshots outstanding task changes while excluding recorded hydration copies and symlinks. Snapshots refuse untracked (`??`) sensitive files and newly staged additions, renames, or copies whose sensitive paths were absent at `base_commit` (e.g., `.env`, `.env.*`, `*.pem`, `*.key`, `id_rsa`). The exact names `.env.example`, `.env.sample`, and `.env.template` are exempt. On merge or squash conflicts, Cage aborts and restores the main checkout cleanly.
- **Selective cleanup by default:** After a successful `accept`, **only the accepted worktree and branch are removed**. Pass `--keep` to retain all tasks, or `--prune-others` to discard all tasks (including unsaved edits). The two flags are mutually exclusive.
- **Safe `clean`:** Uses `git worktree remove` and `git branch -d`, refusing dirty checkouts and unmerged branches (note that a squash merge leaves the original branch unmerged in Git history). **`--force` discards unmerged branches, local edits, and untracked files**, but active tasks remain blocked even with `--force`. Use `cage clean --dry-run [--json]` to preview items and blockers without changing anything.

## Troubleshooting

- **`list --fast` shows `?` / `PASS?`:** `--fast` avoids Git work by design. Run `cage list` without `--fast` (or `cage show <id>`) for live change counts and fingerprint-verified `PASS` / `STALE`.
- **A verification shows `STALE`:** the worktree changed after the check or the record predates verification fingerprints. Run `cage verify <id>` again. `accept` always refreshes verification state and refuses stale passes.
- **A task shows `Sandbox Tier: unknown`:** no tier was persisted (for example, legacy metadata). `show --json` reports `sandbox_tier: null`.
- **Logs contain escape codes or ConPTY noise:** use `cage logs <id> --plain` (or `cage run --wait --plain`). `--plain` and `--raw` cannot be combined.
- **Untracked files are missing or truncated in `diff`:** pass `--include-untracked`. Sensitive and hydrated paths are skipped, binary/symlink files are summarized, previews cap at 64 KiB per file, and output caps at 256 KiB total.
- **`cage wait` / `run --wait` exits while tasks are still running:** a timeout or Ctrl+C/SIGTERM ends only the wait. Inspect `cage list` and stop tasks with `cage stop <id>`. Unrun `spawn` tasks count as failed immediately.
- **`clean` refuses a task:** active tasks are blocked even with `--force`. Wait for completion or run `cage stop <id>` first. Use `cage clean --dry-run [--json]` to preview items and blockers without changing anything.
