<div align="center">

# git-cage (`cage`)

**Zero-config, Docker-free Git worktree sandbox & non-interactive TUI orchestrator for running coding agents in parallel.**

Dispatch `codex`, `claude`, `aider`, `dsh`, `gemini`, `opencode`, or any custom CLI as detached background workers in isolated worktrees—watch live ANSI streams in one unified repo-wide workbench, spot cross-branch file conflicts in real time, auto-verify with your test suite, send follow-up prompts, inspect diffs, and squash-merge the winner in one keypress.

[![CI](https://github.com/xiaopaLLL/git-cage/actions/workflows/ci.yml/badge.svg)](https://github.com/xiaopaLLL/git-cage/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/xiaopaLLL/git-cage?display_name=tag&color=blue)](https://github.com/xiaopaLLL/git-cage/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)
[![Rust 1.89+](https://img.shields.io/badge/rust-1.89%2B-orange.svg)](https://www.rust-lang.org/)
[![Platforms](https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows-lightgrey.svg)](#sandbox-tiers--security-threat-model)

**[English](README.md) · [简体中文](README_ZH.md)**

<br />

![git-cage live demo: running codex and claude in parallel worktrees with Landlock sandbox, conflict radar, auto-verification, diff view, and one-key squash merge](assets/demo.gif)

<sub>Real terminal capture of parallel <code>codex</code> and <code>claude</code> runs with Landlock write fencing, Conflict Radar, <code>--verify "cargo test --lib"</code>, Diff view, and one-key squash merge (<code>cage run -a codex,claude -p "Add TTL expiration" --verify "cargo test --lib" --ui</code>).</sub>

</div>

---

## Why `git-cage`?

Running multiple coding agents on the same repository usually forces a bad trade-off: let them trample each other in one working tree, juggle manual `git worktree` shells and nested agent TUIs, or wait on heavy Docker images and re-authenticate your CLIs inside containers.

`git-cage` is a **single synchronous, multithreaded Rust binary** built directly on native `git worktree`, detached background workers, and OS-level sandboxing:

- **Zero-config host CLI reuse** — Cage probes six built-in non-interactive adapters on your `PATH` and reuses their existing logins. Cage requires no API keys and sends no telemetry. Configure other CLIs in `.cage.toml` or pass any raw command after `--`.
- **Detached background workers (no daemon)** — `cage run` creates/reuses isolated worktrees (`.cage/worktrees/<id>`, branch `cage/<id>/work`, unique `CAGE_PORT`, private `.cage/tmp/<id>`), spawns detached `__worker` processes with one-way output PTYs, and returns your shell immediately. Appends `.cage/` to `.git/info/exclude` once and **never touches `.gitignore`**.
- **OS-level filesystem write fence** — Uses Linux **Landlock** and macOS **Seatbelt** to block accidental writes to your main checkout, host paths outside the allowlist, global `/tmp`, parallel tasks' branches, and shared Git refs like `main` and tags—and sandboxes `--verify` commands by default (Windows provides Win32 Job Object process-tree cleanup plus `.cmd`/`.bat` shim unwrapping).
- **One unified `cage run` for single, multi-agent, and follow-up runs** — Run one agent, race multiple agents with `-a codex,claude` (or `-a claude,claude`) with auto-deduplicated task IDs, pass prompts via `-p`, `--prompt-file`, or stdin (`-`), continue any task with `-r <id>`, emit machine-readable JSON with `--json`, block in CI/scripts with `--wait`, or jump straight into `--ui`.
- **Unified repo-wide `cage ui` workbench** — Observes every task across all terminals in real time (`RUN` / `VER` / `OK` / `ERR` / `KILL` / `IDLE`) with live elapsed timers and error banners, tails logs incrementally at the real pane dimensions, runs live Conflict Radar, dispatches follow-up prompts (`r`), stops active tasks (`x`), previews colored diffs (`d`) and verification logs (`v`), and merges or squashes (`m`) cleanly—while `q` / `Ctrl+C` exits safely without stopping background workers.

### How it compares

| Capability | `git-cage` | Manual `git worktree` | Docker / Devcontainer |
| --- | :---: | :---: | :---: |
| Startup latency | **Instant (~ms)** | Instant | Seconds to minutes |
| Reuses host agent CLI auth | **Yes (zero config)** | Yes | Manual env/volume forwarding |
| Native Git SSH / GPG / global config | **Yes (native `git`)** | Yes | Extra host mounts |
| Filesystem write fence protecting `main` | **OS kernel (Linux/macOS)** | None | Container isolation |
| Detached background workers + unified live TUI | **Built-in** | Manual tmux panes | Manual setup |
| Real-time cross-worktree conflict radar | **Built-in** | None | None |
| Multi-agent runs + auto `--verify` + 1-key squash | **Built-in** | Manual scripts | Manual scripts |

---

## Screenshots

<table>
  <tr>
    <td width="50%">
      <img src="assets/dashboard.png" alt="Split-pane TUI dashboard with Conflict Radar and auto-verification" />
      <p align="center"><b>Unified Split-Pane TUI + Conflict Radar + Auto-Verify</b><br /><sub>Live incremental ANSI log tailing, Landlock tier status, shared-file conflict alerts, and automatic test badges.</sub></p>
    </td>
    <td width="50%">
      <img src="assets/diff-view.png" alt="Built-in colored Diff view inside git-cage TUI" />
      <p align="center"><b>Built-in Colored Diff View (<code>d</code>)</b><br /><sub>Inspect <code>--stat</code> summary, committed + uncommitted hunks, and untracked files before merging.</sub></p>
    </td>
  </tr>
</table>

---

## Installation

### Latest published release

The installers on `main` download the latest [GitHub Release](https://github.com/xiaopaLLL/git-cage/releases/latest) by default. The source version can be newer. Use the development instructions below to get unreleased changes.

**Linux / macOS:**

```sh
curl -fsSL https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.sh | sh
```

**Windows (PowerShell):**

```powershell
irm https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.ps1 | iex
```

The scripts check the release archive's SHA-256 and run the candidate before replacing the executable. Set `CAGE_VERSION=vX.Y.Z` to pin a published release that has a matching archive and checksum. The default destinations are `~/.local/bin` and `%LOCALAPPDATA%\git-cage\bin`. Override the directory with `CAGE_INSTALL_DIR`. Windows appends it to the user and process PATH unless `CAGE_NO_MODIFY_PATH=1`.

The installer reports the installed and active paths. If either the destination or the executable on PATH has a newer version, installation stops unless you explicitly set `CAGE_ALLOW_DOWNGRADE=1`. Check `type -a cage` in Bash or `Get-Command cage -All` in PowerShell for other copies. Run `cage --version` and `cage doctor` after installation.

### Development build from main (Rust 1.89+)

Set `CAGE_CHANNEL=main` to build the current branch with Cargo. Leave `CAGE_VERSION` unset. This works before a release is published.

```sh
curl -fsSL https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.sh | CAGE_CHANNEL=main sh
```

```powershell
$env:CAGE_CHANNEL = "main"
try { irm https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.ps1 | iex }
finally { Remove-Item Env:CAGE_CHANNEL }
```

If Cargo already manages your active installation, update it directly to keep a single copy.

```sh
cargo install --git https://github.com/xiaopaLLL/git-cage --branch main --locked --force
```

### `cargo-binstall`

```sh
cargo binstall git-cage
```

### Pre-built binaries

Download the archive and SHA-256 checksum for your platform from the [GitHub Releases](https://github.com/xiaopaLLL/git-cage/releases) page:

- **Linux (`x86_64-unknown-linux-gnu`)**: `cage-x86_64-unknown-linux-gnu.tar.gz`
- **Static Linux (`x86_64-unknown-linux-musl`)**: `cage-x86_64-unknown-linux-musl.tar.gz` when available
- **macOS Apple Silicon (`aarch64-apple-darwin`)**: `cage-aarch64-apple-darwin.tar.gz`
- **macOS Intel (`x86_64-apple-darwin`)**: `cage-x86_64-apple-darwin.tar.gz`
- **Windows (`x86_64-pc-windows-msvc`)**: `cage-x86_64-pc-windows-msvc.zip`

Extract `cage` (`cage.exe` on Windows) to a directory on your `PATH`. New Linux packages use Ubuntu 22.04 with a glibc 2.35 ceiling for the GNU build. Select `CAGE_LIBC=musl` for the static archive. Older releases may lack this asset or require a newer glibc. Use the development build if the release is incompatible.

### Build from source

```sh
git clone https://github.com/xiaopaLLL/git-cage.git
cd git-cage
cargo install --path . --locked
```

---

## Quick start

### 1. 30-second local smoke test (no agent account required)

In any Git repository with at least one commit:

```sh
cage doctor
cage init --write-config
cage run --name smoke --wait -- git status --short --branch
cage list --json
cage logs smoke --tail 10
cage clean --id smoke
```

> [!TIP]
> Before merging tasks later, commit the newly created `.cage.toml` (or add it to `.git/info/exclude`) so your main checkout stays clean.

### 2. Run multiple coding agents in parallel and merge the winner

In a project with `codex` and `claude` installed and authenticated:

```sh
cage run -a codex,claude --name ttl \
  -p "Add a regression test for empty input" \
  --verify "cargo test" \
  --ui
```

Inside the unified `cage ui` workbench:
1. Watch both detached workers stream live ANSI output while **Conflict Radar** flags overlapping file edits across the whole repository.
2. Wait for automatic `--verify` badges (`[PASS]` / `[FAIL]`).
3. Press `j` / `k` to switch tasks, `d` to inspect colored diffs, `v` for verification logs, `r` to send a follow-up prompt, `x` to stop an active task, or `o` to open a worktree in Cursor / VS Code / Zed.
4. Press `m` to merge or squash-merge (`s`) directly from the workbench—or press `q` to leave `cage ui` (background workers keep running!) and merge from the CLI:

```sh
cage open ttl-codex
cage accept ttl-codex --squash
```

### 3. Dispatch a detached agent, follow logs, stop, or continue with `-r`

```sh
# Dispatch detached and get your prompt back immediately
cage run --base HEAD -a codex --name docs -p "Document the public API"

# Follow live output in any terminal (Ctrl+C detaches without killing the worker)
cage logs docs -f

# Stop an active task (or all active tasks with --all)
cage stop docs

# Continue in the same worktree (inherits saved --verify settings)
cage run -r docs -p "Add an example for each public method"
```

---

## Command reference

Use `cage --version` (`-V`), `cage help <command>`, or `cage <command> --help` (`-h`).

| Command | Arguments and options | Behavior |
| --- | --- | --- |
| `doctor` | — | Check Git, agents, editors, host sandbox tier, and print tailored `Next Steps` guidance. |
| `init` | `--write-config` | Prepare `.cage/`. With `--write-config`, creates a default `.cage.toml` if absent. |
| `spawn <name>` | `--base <ref>` | Create and hydrate a worktree on `cage/<id>/work` from `HEAD` or `<ref>` without launching a worker. |
| `run` | `-a, --agent <a,b>`, `-p, --prompt <text>`, `--prompt-file <PATH>`, `-r, --resume <id>`, `--name <id>`, `--base <ref>`, `--verify <cmd>`, `--verify-timeout <SECONDS>`, `--wait`, `--require-all`, `--plain`, `--raw`, `--ui`, `--json`, `--no-sandbox`, `--unsafe-verify`, `--unsafe-auto-approve`, `-- <cmd...>` | Start detached background worker(s) or continue an existing task with `-r <id>`. Pass `-` to `-p` or `--prompt-file` to read UTF-8 from stdin (conflicts with `--ui`). Default returns immediately after printing launched task IDs; `--json` without `--wait` prints a JSON array of launched metadata (`id`, `agent`, `branch`, `path`, `port`, `log_path`); `--wait` blocks and streams (or prints a multi-agent summary table), and `--wait --json` prints only `WaitSummaryJson` on stdout. `--require-all` requires `--wait` and requires every launched task to succeed (default: at least one). `--plain` strips ANSI/ConPTY control sequences from `--wait` output and `--raw` keeps raw bytes (the default); both require `--wait` and conflict with each other and with `--json`. `--ui` opens `cage ui` focused on the first launched task. |
| `stop` | `<id>` \| `--all` | Stop one active background task or every active task in the repository via cross-platform stop sentinels. |
| `ui` | `--no-sandbox`, `--unsafe-verify`, `--unsafe-auto-approve` | Open the unified repo-wide live workbench for all tasks. Options apply when dispatching follow-up prompts (`r`). |
| `list` | `--fast`, `--json` | Show task IDs, agents, state (`ACTIVE`, `VERIFYING`, `EXITED(code)`, `ERROR`, `KILLED`, `IDLE`), branches, ports, verification results, duration, change counts, and `last_error`. `--fast` makes no Git calls per task: change counts display as `?` (JSON `changes: null`), unchecked fingerprinted passes show `PASS?`, and legacy un-fingerprinted passes show `STALE`; normal `list` rechecks fingerprints and shows `PASS` or `STALE`. JSON rows include `started_at_ms`, `finished_at_ms`, `duration_ms`, `changes`, and `last_error`. |
| `show <id>` | `--json` | Show detailed metadata and status for one task, including the real persisted `sandbox_tier` (or `unknown` in text / `null` in JSON when no tier was recorded, such as legacy records). Never exposes `verify_cmd`, prompts, environment variables, or raw command arguments. |
| `diff <id>` | `--stat`, `--include-untracked` | Show changes since the task's base commit. `--stat` shows only statistics and untracked paths. `--include-untracked` is read-only and adds untracked text previews/stats, skips sensitive files and hydrated paths, summarizes binary/symlink/non-regular files safely, and caps previews at 64 KiB per file and 256 KiB total with UTF-8-safe truncation. |
| `compare <id-a> <id-b>` | `--stat`, `--json` | Read-only comparison of two tasks: handles same or different bases, reports `only_a`, `only_b`, and `both_modified` entries with `same_content` using neutral wording (no winner), and includes a bounded diff unless `--stat` is passed. |
| `logs <id>` | `--tail <LINES>`, `-f, --follow`, `--plain`, `--raw` | Print saved terminal output (optionally last `N` lines), or follow a running task's log until it finishes. `--plain` strips ANSI/ConPTY control sequences into clean UTF-8 text; with `--tail`, it counts visible non-empty lines. `--raw` emits unfiltered raw bytes (the default) and is mutually exclusive with `--plain`. `--follow` handles log rollover. |
| `open <id>` | `--with <editor>` | Launch the specified editor or auto-detect `cursor`, `code`, then `zed`. |
| `verify <id>` or `verify --all` | `--cmd <cmd>`, `--verify-timeout <seconds>`, `--unsafe-verify` | Run checks in existing task worktrees without launching agents. |
| `accept <id>` | `--squash`, `--keep`, `--prune-others`, `--allow-failed` | Merge into the current branch after checking the task result and local file conflicts. Always refreshes verification state under the task lease before accepting, rejecting stale or legacy un-fingerprinted passes until `cage verify <id>` passes again. |
| `wait <ids...>` or `wait --all` | `--timeout <SECONDS>`, `--json`, `--require-all` | Wait for existing tasks without stopping them. Ctrl+C/SIGTERM exits waiting without stopping background workers; `--timeout` exits non-zero when reached. `--json` prints `WaitSummaryJson` on stdout. Default requires at least one task to succeed; `--require-all` requires every target. Unrun `spawn` tasks (with no active worker) fail immediately. |
| `clean` | `--id <id>`, `--force`, `--dry-run`, `--json` | Clean one task by ID, or all tasks when omitted. `--dry-run` is a read-only preview (`--json` requires `--dry-run`); active tasks are always blocked even with `--force`. Without `--dry-run`, `--force` discards unmerged branches, local edits, and untracked files. |

### Recheck a task before merging

```bash
cage verify ttl-codex --cmd "cargo test" --verify-timeout 600
cage verify ttl-codex
cage accept ttl-codex --squash
```

The command and timeout default to the saved task settings, then the repository configuration. Overrides are saved for future checks and resumes. The usual verification sandbox applies. `--unsafe-verify` affects only this invocation. Use `cage stop <id>` to cancel a check. `cage verify --all` checks tasks sequentially and exits nonzero if any task is busy, lacks a command or fails, or if no tasks exist. Manual verification preserves the agent's exit status, errors and timing.

Both automatic and manual checks compare the task branch, HEAD, index, modified files and non-ignored untracked files before and after a successful check. Hydrated paths are excluded. Keep generated artifacts in ignored directories. Changes during verification invalidate the result. Subsequent edits and older passes without a matching snapshot show `STALE` in `list`, JSON and the dashboard. Run `cage verify <id>` again. The snapshot covers the task worktree only. A later merge can include changes from the target branch. `cage list --fast` skips Git work and reports unknown change counts as `?` (JSON `changes: null`) and unchecked fingerprinted passes as `PASS?`; run `cage list` without `--fast` or `cage show <id>` to refresh.

`accept` rechecks under the task lease. Failed checks, worker errors, stopped tasks and unsuccessful agent exits require explicit CLI approval with `--allow-failed`. This flag cannot override active tasks, stale or pending checks, or local file conflicts. Tasks without configured checks can still be accepted after a successful run or manual `spawn`. Before either merge mode, Cage checks incoming paths for ignored files and file/directory collisions. If blocked, move the local files aside and inspect the task. A task snapshot commit may already exist and require a fresh check.

### Task IDs, multi-agent runs, and `-r` resume semantics

- **Task ID naming & auto-deduplication:** IDs are lowercased and keep ASCII letters, digits, `-`, and `_` (empty IDs become `task`; Windows reserved device names get a `task-` prefix).
  - **Single task:** uses `--name <id>` (errors if `<id>` already exists and tells you to use `cage run -r <id> ...`) or `run-<Unix ms>` (auto-deduplicated on collision).
  - **Multi-agent (`-a codex,claude` or `-a claude,claude`):** uses `<prefix>-<agent>` when an agent appears once, or `<prefix>-<agent>-1`, `<prefix>-<agent>-2`, ... when repeated or colliding, where `<prefix>` is `--name` or `run-<Unix ms>`.
- **Branch naming & legacy compatibility:** New tasks are created on `cage/<id>/work` so OS sandboxes can restrict writes to `.git/refs/heads/cage/<id>/` and `.git/logs/refs/heads/cage/<id>/` without exposing sibling tasks' branches. Existing repositories with legacy `cage/<id>` branches remain fully compatible with `accept`, `clean`, `resume`, and discovery.
- **Smart resume (`-r <id>`):** `-r` is mutually exclusive with `--name`, `--base`, and multi-agent lists. Cage calls `adapter.resume_command` **only** when continuing the **same adapter** on a task that has already run; if you switch adapters (`-r docs -a claude`) or target an unrun `cage spawn` worktree, Cage cleanly starts with `adapter.build_command`.
- **Persisted verification config:** `verify` command and timeout are stored in `.cage/meta/<id>.json` and inherited automatically on `cage run -r <id>` and dashboard `r` unless overridden via `--verify` / `--verify-timeout`.
- **Waiting in scripts & CI (`--wait`):** For a single task, `--wait` streams the log live to stdout and exits `0` only if the task exits `0` (not stopped) and passes verification (if configured). For multi-agent runs, `--wait` prints a summary table and exits `0` if at least one contender exits `0` and passes verification.

### Built-in non-interactive adapters

`git-cage` is strictly a **non-interactive** orchestrator—native agent TUIs are never launched inside `cage`. Every built-in and custom adapter requires a non-empty `-p / --prompt` or `--prompt-file` (pass `-` to read from stdin; raw `-- <cmd...>` passthrough is exempt). On Windows, npm/pnpm/yarn `.cmd` shims (e.g., `codex.cmd`, `claude.cmd`, `gemini.cmd`, `dsh.cmd`, `opencode.cmd`) are unwrapped to invoke `node.exe` or the target `.exe` directly, while generic `.cmd`/`.bat` scripts are validated and escaped against BatBadBut injection.

| Adapter | Run invocation | Auto-approval flag | Resume invocation (`-r` with same adapter) |
| --- | --- | --- | --- |
| `codex` | `codex exec ... <prompt>` | `--dangerously-bypass-approvals-and-sandbox` | `codex exec resume --last ... <prompt>` |
| `claude` | `claude ... -p <prompt>` | `--dangerously-skip-permissions` | `claude --continue ... -p <prompt>` |
| `aider` | `aider ... --message <prompt>` | `--yes-always` | `aider --restore-chat-history ... --message <prompt>` |
| `dsh` | `dsh headless ... <prompt>` | `--approval-policy never` | `dsh headless ... --session-id <id> <prompt>` (pass `-- --session-id <id>`) |
| `gemini` | `gemini ... --prompt <prompt>` | `--approval-mode yolo` | `gemini --resume latest ... --prompt <prompt>` |
| `opencode` | `opencode run ... <prompt>` | `--auto` | `opencode run --continue ... <prompt>` |

> [!NOTE]
> Use the CLI for `dsh` resumes (`cage run -r <id> -p "..." -- --session-id <session-id>`) because the dashboard `r` prompt modal does not pass extra CLI flags.

### Review, snapshots, and multi-terminal safety

- **Repo-wide `accept.lock` & zero-TOCTOU leases:** `accept` holds `.cage/accept.lock` for the full duration of snapshot, merge/squash, rollback, and cleanup, while `accept` and `clean` acquire and hold sorted `TaskLease` locks (`.cage/locks/<id>.lock`) throughout the entire operation rather than releasing after a pre-check.
- **`accept` safety rails:** Requires a clean main checkout and refuses detached `HEAD`. Before merging, Cage snapshots outstanding task changes while excluding recorded hydration copies and symlinks. Snapshots refuse untracked (`??`) sensitive files and newly staged additions, renames, or copies whose sensitive paths were absent at `base_commit` (e.g., `.env`, `.env.*`, `*.pem`, `*.key`, `id_rsa`). The exact names `.env.example`, `.env.sample`, and `.env.template` are exempt. On merge or squash conflicts, Cage aborts and restores the main checkout cleanly.
- **Selective cleanup by default:** After a successful `accept`, **only the accepted worktree and branch are removed**. Pass `--keep` to retain all tasks, or `--prune-others` to discard all tasks (including unsaved edits). The two flags are mutually exclusive.
- **Safe `clean`:** Uses `git worktree remove` and `git branch -d`, refusing dirty checkouts and unmerged branches (note that a squash merge leaves the original branch unmerged in Git history). **`--force` discards unmerged branches, local edits, and untracked files**, but active tasks remain blocked even with `--force`. Use `cage clean --dry-run [--json]` to preview items and blockers without changing anything.

---

## Dashboard keys (`cage ui`)

`cage ui` and `cage run ... --ui` always load **every task** in `.cage/meta/` and sync cross-terminal task creation, state transitions (`RUN` / `VER` / `OK` / `ERR` / `KILL` / `IDLE`), and cleanups automatically.

| View / Modal | Keys | Action |
| --- | --- | --- |
| Terminal | `j` / `↓`, `k` / `↑` | Select next or previous task (auto-tails `.cage/logs/<id>.log` at the real pane size). |
| Terminal | `PgUp` / `PgDn`, `Ctrl+u` / `Ctrl+d` | Scroll terminal history by 10 lines (`G` / `End` jumps back to live output; default buffer: 4,000 lines). |
| Terminal | `r` | Open the **Follow-up Prompt** modal (UTF-8 editing & bracketed paste; `Enter` dispatches a detached background worker, `Esc` cancels). |
| Terminal | `x` | Open the **Confirm Stop** modal for the selected active (`RUN`/`VER`) task (`x`/`y`/`Enter` stops via stop sentinel, `n`/`Esc` cancels). |
| Terminal | `d` | Open colored Diff view (`--stat`, committed + uncommitted changes since base, and untracked paths). |
| Terminal | `D` | Open Diff view with untracked files included (read-only; sensitive and hydrated paths skipped, safe binary/symlink summaries, 64 KiB per-file and 256 KiB total caps). |
| Diff | `j` / `k`, `↓` / `↑`, `PgUp` / `PgDn`, `Ctrl+u` / `Ctrl+d` | Scroll by 1 or 10 lines (`g` / `Home` top, `G` / `End` bottom; `n` / `]` next section, `N` / `[` previous section; `d` / `Esc` back to terminal; `D` toggles untracked files). |
| Terminal | `v` | Open verification log (`j`/`k`/arrows scroll, `Home` top, `v`/`q`/`Enter`/`Esc` close). |
| Terminal | `V` | Re-run verification asynchronously for the selected idle task (active tasks are refused with a status message); the reply stays bound to that task. |
| Terminal | `C` | Open the Compare picker for the selected task vs another task (`j`/`k`/arrows select, `Enter`/`C` confirms, `q`/`Esc` cancels; requires at least two tasks). |
| Compare | `j` / `k`, `↓` / `↑`, `PgUp` / `PgDn`, `Ctrl+u` / `Ctrl+d` | Scroll by 1 or 10 lines (`g` / `Home` top, `G` / `End` bottom; `n` / `]` next section, `N` / `[` previous section; `C` / `Esc` back to terminal). |
| Terminal | `o` | Open the selected worktree in your desktop editor. |
| Terminal | `m` | Open the Accept dialog (`m`/`Enter` merge, `s` squash, `p` toggle pruning other tasks). |
| Terminal | `c` | Clean the selected task (`f` toggles force discard of dirty/unmerged changes; `c`/`Enter` confirms). |
| Any | `q` / `Ctrl+C` | Exit `cage ui` immediately and safely **without stopping running background workers**. |

Cancel confirmation modals with `n` or `Esc`.

---

## JSON Output & CI Automation

Structured JSON payloads use schema version 1 (`"schema_version": 1`): `cage show <id> --json`, `cage compare <id-a> <id-b> --json`, `cage wait ... --json`, `cage run --wait --json`, and `cage clean --dry-run --json`. `WaitSummaryJson` contains `schema_version`, `require_all`, `total`, `succeeded`, `failed`, `success`, `timed_out`, and `tasks[]` (`TaskResultJson` entries also carry `schema_version` plus `id`, `agent`, `branch`, `path`, `state`, `exit_code`, `verify`, `verify_stale`, `started_at_ms`, `finished_at_ms`, `duration_ms`, `changes`, `last_error`, `success`, `failure_reason`). `compare --json` adds `same_base`, `identical`, `truncated`, `task_a`, `task_b`, `only_a`, `only_b`, `both_modified` (`path`, `same_content`, `note`), and `diff_text`; `clean --dry-run --json` contains `schema_version`, `force`, and `items`. `cage list --json` is a plain array of task rows (with `changes: null` under `--fast`), and `cage run --json` without `--wait` is a plain array of launched-task metadata; those two arrays do not carry a `schema_version` wrapper.

`cage run --wait --json` writes only the summary JSON to stdout (no streamed log output) and exits non-zero when the result fails; diagnostics go to stderr. Use `--require-all` to require every launched task to succeed instead of at least one. `cage wait` waits for existing tasks without stopping them: Ctrl+C/SIGTERM exits the wait command and leaves background workers running, `--timeout` exits non-zero when reached, and unrun `spawn` tasks fail immediately.

```bash
# Launch and wait in CI; require every task to pass and capture structured output
cage run --name ci-a -p "Fix parser" --verify "cargo test" --wait --json --require-all > result.json

# Wait for all current tasks (snapshot at start) with a 10-minute timeout
cage wait --all --timeout 600 --json
```

---

## Configuration

Create `.cage.toml` at the repository root (or run `cage init --write-config`). Place top-level keys before tables:

```toml
base_port = 4000
scrollback = 4000
persist_logs = true
max_log_bytes = 4194304

[hydrate]
copy = []
symlink = []

[sandbox]
disable = false
allow_unsafe_auto_approve = false
extra_rw_paths = []

[verify]
command = "cargo test"
timeout_secs = 300
sandbox = true
extra_rw_paths = []

[adapters.local]
program = "my-agent"
args = ["run"]
resume_args = ["resume", "--last"]
prompt_flag = "-p"
auto_approve_args = ["--yes"]
rw_config_dirs = []
```

- **Hydration is opt-in.** Both lists default to `[]`. Add repository-relative paths to `copy` for task-local copies or `symlink` for shared read-only assets. Under Landlock, external symlink targets remain read-only unless explicitly allowed. For Rust repos, keep a per-worktree build directory or point `CARGO_TARGET_DIR` to a writable task-local path.
- **Verification is optional and sandboxed by default.** Omit `[verify]` to skip automatic checks. Legacy top-level `verify = "cargo test"` is still supported (300 s timeout, `sandbox = true`). After a zero exit code, the background worker runs the command in the task directory via `sh -c` (or `cmd /C` on Windows). When `sandbox = true` and the host is at the `OS Filesystem` tier, `--verify` runs inside a write fence allowing only the worktree, private `.cage/tmp/<id>`, `[verify].extra_rw_paths`, and standard toolchain caches (`~/.cargo`, Go/npm/yarn/pnpm/pip/uv caches). Set `[verify].sandbox = false` or pass `--unsafe-verify` to disable verification sandboxing.
- **Local terminal logs** keep the newest `max_log_bytes` per task (4 MiB by default) in `.cage/logs/<id>.log` with Unix permissions `0600`, using amortized `O(N)` high-watermark compaction (shrinking to `max_log_bytes / 2` on overflow). Resumed runs append directly without synthetic separators. `cage ui` and `cage logs -f` tail logs incrementally and handle rollover cleanly.
- **Privacy** — Raw terminal output may contain sensitive text. Set `persist_logs = false` before running a task to disable new logs. Exit codes, killed state, and verification results still persist. Removing a task with `clean` or `accept` deletes its log and metadata.
- **Non-interactive auto-approve guard (`sandbox.allow_unsafe_auto_approve`):** Because workers run non-interactively in the background, built-in and custom agent adapters require auto-approval so they do not stall on permission prompts. Under `OS Filesystem` sandboxing (Linux Landlock / macOS Seatbelt), auto-approval is enabled automatically. On `Process Tree Only` hosts (such as Windows) or when sandboxing is disabled (`--no-sandbox` / `sandbox.disable = true`), Cage refuses to launch agent adapters unless you pass `--unsafe-auto-approve` or explicitly set `sandbox.allow_unsafe_auto_approve = true` in `.cage.toml`. Generic `-- <cmd...>` commands are unaffected.
- **Write allowlist extensions:** `extra_rw_paths` accepts absolute or repository-relative paths; per-adapter `rw_config_dirs` requires absolute or `~/` paths (relative paths are rejected to prevent accidental writes inside the main checkout).
- **Task environment:** Every task receives `CAGE_TASK_ID` and `CAGE_PORT` (probed starting from `base_port`), plus `CAGE_RACE_AGENT` for multi-agent runs. Set `scrollback = 0` to disable scrollback buffering.

### Custom adapter template

The `[adapters.local]` example above assumes a CLI named `my-agent` with `run` and `resume --last` commands. Set `program` to your CLI executable and adjust each argument array element to match your tool:

```sh
cage run -a local --name review -p "Review the parser"
cage run -r review -p "Add edge-case tests for empty input"
```

Set nonempty `resume_args` to enable resuming the same adapter (these replace `args` on resume). Prompts are always required for custom adapters and are positional by default; set `prompt_flag` to precede the prompt, or place `{prompt}` in either argument list to control its exact placement (takes priority). Cage applies the same sandbox and auto-approve guard to `auto_approve_args` as for built-in agents.

---

## Architecture

```mermaid
flowchart LR
    CLI["CLI (cage run / stop)"] -->|"spawn + OK handshake"| WK["Detached cage __worker<br/>(TaskLease + SandboxGuard)"]
    WK --> PTY["One-way Output PTY<br/>(ConPTY DSR reply)"]
    PTY --> LOG[".cage/logs/id.log<br/>(0600, bounded)"]
    WK -->|"on exit 0"| VER["Verifier (--verify)"]
    WK -->|"atomic JSON"| META[".cage/meta/id.json"]
    CLI -.->|".cage/locks/id.stop"| WK

    META --> SYNC["TaskSync<br/>(background poll)"]
    LOG --> TAIL["LogTailer<br/>(in-thread vt100::Parser)"]
    CR["ConflictRadar<br/>(dynamic Git poll)"] -->|"ConflictSnapshot"| BUS["AppEvent (mpsc)"]
    SYNC -->|"TasksSynced"| BUS
    TAIL -->|"TerminalDirty"| BUS
    BUS --> UI["Unified cage ui<br/>(ratatui + tui-term)"]
```

- **Zero async runtime, zero `libgit2`, no daemon:** Pure `std::thread` + `std::sync::mpsc` + `Arc<Mutex<T>>` with native `git` subprocesses and per-task detached `__worker` subprocesses that exit as soon as their task and verification finish.
- **Non-blocking unified TUI:** `TaskSync`, `LogTailer`, and `ConflictRadar` run on dedicated background threads. `LogTailer` parses ANSI output into an `Arc<Mutex<vt100::Parser>>` sized to the real terminal pane `(rows, cols)` and emits only lightweight `TerminalDirty` events to the UI loop.
- **Accurate Conflict Radar:** Polls committed and uncommitted changes since each task's `base_commit` (excluding recorded hydration copies and symlinks) across all live worktrees and refreshes targets automatically as tasks come and go.
- **Cross-process leases & repo-wide accept lock:** Exclusive OS file locks at `.cage/locks/<id>.lock` and `.cage/accept.lock` serialize multi-terminal `run`, `stop`, `accept`, and `clean` operations without TOCTOU races.

---

## Sandbox tiers & security threat model

> [!IMPORTANT]
> **Use trusted repositories and trusted prompts only.** The OS Filesystem tier provides a **Write Fence** against accidental agent and verification writes—it **does not isolate host filesystem reads or network egress**. Process Tree Only and Disabled provide no filesystem write fence (and `--unsafe-verify` / `[verify].sandbox = false` disables verification write fencing). Do not use `git-cage` to run untrusted/malicious code or adversarial prompts.

Run `cage doctor` to inspect your host's active tier:

| Platform or setting | Tier | Isolation & cleanup behavior |
| --- | --- | --- |
| **Linux** | OS Filesystem | Re-executes itself as `__sandbox-exec`, applies kernel Landlock rules (`/` read/execute; main checkout write-denied except narrow grants below), and `exec`s the child. Cleanup walks descendants via `/proc` and signals the process group. Falls back to Process Tree Only if Landlock is unavailable. |
| **macOS** | OS Filesystem | Runs `/usr/bin/sandbox-exec` with a dynamically generated Seatbelt `.sb` profile stored under `.cage/tmp/` (mode `0600`) and paired by exact wrapped path. The RAII guard deletes its profile and terminates the process group. Falls back to Process Tree Only if unavailable. |
| **Windows** | Process Tree Only | Spawns detached `__worker` processes (`CREATE_NO_WINDOW \| CREATE_NEW_PROCESS_GROUP`) and assigns child processes to an anonymous Win32 Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, terminating the entire process tree on close so open handles don't block `git worktree remove`. No filesystem write fence. |
| `--no-sandbox` or `sandbox.disable = true` | Disabled | Skips the OS filesystem write fence while keeping the process-tree guard for clean shutdown and `cage stop` teardown. |

**Default write allowlist (OS Filesystem tier):** the task worktree, the task's private temporary directory `.cage/tmp/<id>` (Unix `0700`, injected via `TMPDIR` / `TEMP` & `TMP`; global `/tmp` and `/private/tmp` are **not** granted), selected adapter config dirs (for agent runs only; verification gets standard toolchain caches instead), configured `extra_rw_paths`, required devices, shared Git objects, the task's Git worktree metadata, and only that task's own `refs/heads/cage/<id>` + `logs/refs/heads/cage/<id>` directories (blocking writes to `main`, tags, sibling tasks' branches, `.git/HEAD`, `.git/config`, `.git/hooks`, and `.git/packed-refs`). Any grant that would expose the entire main checkout is skipped.

**Auto-approval policy:** Enabled automatically in the OS Filesystem tier (for Codex, Cage supplies the write fence while the adapter bypasses Codex's internal sandbox and prompts). In Process Tree Only or Disabled tiers, agent launches require explicit `--unsafe-auto-approve` or `sandbox.allow_unsafe_auto_approve = true` in `.cage.toml` so non-interactive background workers never hang on interactive confirmations; generic `-- <cmd...>` commands are unaffected.

---

## Known limitations

- `git-cage` focuses exclusively on non-interactive streaming agent runs and does not host interactive native Agent TUIs or keyboard attachment.
- On Unix without cgroups, a grandchild process that calls `setsid()` to leave its process group and outlives a parent that exits normally may escape cleanup.
- On Windows, a brief window exists between process creation and Job Object assignment (fast-exiting commands during this window are handled cleanly without spurious errors).
- Narrow write grants for `.git/refs/heads/cage/<id>` target Git's standard `files` ref backend; the `reftable` ref backend is not specifically supported yet.

---

## Troubleshooting

- **`list --fast` shows `?` / `PASS?`:** `--fast` avoids Git work by design; run `cage list` without `--fast` (or `cage show <id>`) for live change counts and fingerprint-verified `PASS` / `STALE`.
- **A verification shows `STALE`:** the worktree changed after the check or the record predates verification fingerprints. Run `cage verify <id>` again; `accept` always refreshes verification state and refuses stale passes.
- **A task shows `Sandbox Tier: unknown`:** no tier was persisted (for example, legacy metadata); `show --json` reports `sandbox_tier: null`.
- **Logs contain escape codes or ConPTY noise:** use `cage logs <id> --plain` (or `cage run --wait --plain`). `--plain` and `--raw` cannot be combined.
- **Untracked files are missing or truncated in `diff`:** pass `--include-untracked`; sensitive and hydrated paths are skipped, binary/symlink files are summarized, previews cap at 64 KiB per file, and output caps at 256 KiB total.
- **`cage wait` / `run --wait` exits while tasks are still running:** a timeout or Ctrl+C/SIGTERM ends only the wait; inspect `cage list` and stop tasks with `cage stop <id>`. Unrun `spawn` tasks count as failed immediately.
- **`clean` refuses a task:** active tasks are blocked even with `--force`; wait for completion or run `cage stop <id>` first. Use `cage clean --dry-run [--json]` to preview items and blockers without changing anything.

---

## Contributing & License

Issues and pull requests are welcome! See [AGENTS.md](AGENTS.md) for architecture boundaries, engineering constraints, and required pre-commit checks (`cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo clippy --lib --bins -- -D warnings -D clippy::unwrap_used -D clippy::expect_used`, `cargo test`).

Released under the [MIT License](LICENSE).
