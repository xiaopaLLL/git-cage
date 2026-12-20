<div align="center">

# git-cage (`cage`)

**Run several coding agents on one repository without them touching each other's files.**

Each agent gets its own Git worktree and runs as a detached background process. You review the results, check them with your own tests, and merge the one you want.

[![CI](https://github.com/xiaopaLLL/git-cage/actions/workflows/ci.yml/badge.svg)](https://github.com/xiaopaLLL/git-cage/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/xiaopaLLL/git-cage?display_name=tag&color=blue)](https://github.com/xiaopaLLL/git-cage/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)
[![Rust 1.89+](https://img.shields.io/badge/rust-1.89%2B-orange.svg)](https://www.rust-lang.org/)

**[English](README.md) · [简体中文](README_ZH.md)**

</div>

---

## What it does

```text
$ cage run -a alice,bob -p "demo" --name demo --verify "test -f NOTES.md" --wait
ID                       AGENT            BRANCH                         STATE        VERIFY
demo-alice               alice            cage/demo-alice/work           EXITED(0)    PASS
demo-bob                 bob              cage/demo-bob/work             EXITED(0)    FAIL(1)
  failure: Verification failed with exit code 1

$ cage compare demo-alice demo-bob --stat
           demo-alice                                demo-bob
Agent      alice                                     bob
Verify     PASS                                      FAIL(1)
Changes    0 files (+0/-0)                           1 file (+1/-1)
Untracked  1                                         0

Same base: yes
Only in demo-alice:   NOTES.md
Only in demo-bob:     src/lib.rs
Modified in both:     (none)

$ cage accept demo-alice --squash
```

*Abridged output from `cage 0.3.2` with two scripted stand-in agents (columns trimmed for width). `--unsafe-auto-approve` was passed because the demo ran on a host without OS-level sandboxing; it is not needed on the OS Filesystem tier.*

- One `git worktree` per task, on its own branch, with a private temp directory and a free `CAGE_PORT`.
- `cage run` starts a detached worker and returns immediately. Logs are kept locally and you can follow them from any terminal.
- A verification command (`--verify "cargo test"`) runs after a successful exit. If the worktree changes afterwards, the result becomes `STALE` and `accept` refuses it.
- On Linux and macOS the worker runs with a kernel write fence (Landlock / Seatbelt) so it cannot write to your main checkout.
- `cage ui` is an optional terminal dashboard showing all tasks, live logs, and files edited by more than one task.

`cage` is one Rust binary built on the system `git`. It has no daemon, no async runtime, no telemetry, and never asks for API keys: it launches the agent CLIs you already have logged in.

### Good fit / poor fit

Good fit: trying the same prompt on several agents, running independent tasks in parallel, and keeping agent edits away from your working copy until you accept them.

Poor fit: interactive agent sessions (cage only runs non-interactive commands), and running untrusted code. See [Security model](#security-model).

---

## Installation

### Latest release

**Linux / macOS**

```sh
curl -fsSL https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.sh | sh
```

**Windows (PowerShell)**

```powershell
irm https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.ps1 | iex
```

The installers download the newest published GitHub Release, verify its SHA-256, run the candidate binary, and only then replace the existing one. They refuse to downgrade unless `CAGE_ALLOW_DOWNGRADE=1` is set. Useful variables: `CAGE_VERSION=vX.Y.Z`, `CAGE_INSTALL_DIR`, `CAGE_NO_MODIFY_PATH=1` (Windows), `CAGE_LIBC=musl` (static Linux build).

### From source (Rust 1.89+)

```sh
cargo install --git https://github.com/xiaopaLLL/git-cage --locked
# or from a clone
cargo install --path . --locked
```

To build the unreleased `main` branch with the installer, set `CAGE_CHANNEL=main`. `cargo binstall git-cage` and archives on the [Releases](https://github.com/xiaopaLLL/git-cage/releases) page also work. Check the result with `cage --version` and `cage doctor`.

---

## Quick start

### 1. Try it without any agent

In any Git repository with at least one commit:

```sh
cage doctor
cage run --name smoke --wait -- git status --short --branch
cage list
cage logs smoke --tail 10
cage clean --id smoke
```

Anything after `--` is run as a plain command inside a fresh worktree.

### 2. Compare several agents

```sh
cage run -a codex,claude --name ttl \
  -p "Add a regression test for empty input" \
  --verify "cargo test" --ui
```

Built-in adapters: `codex`, `claude`, `aider`, `dsh`, `gemini`, `opencode`. Custom ones go in `.cage.toml` ([Configuration](#configuration)). Then review and merge:

```sh
cage diff ttl-codex --include-untracked
cage compare ttl-codex ttl-claude
cage accept ttl-codex --squash
```

### 3. Detached run, follow, resume

```sh
cage run -a codex --name docs -p "Document the public API"   # returns immediately
cage logs docs -f                                            # Ctrl+C stops following only
cage stop docs
cage run -r docs -p "Add an example for each public method"  # same worktree
```

### 4. In scripts and CI

```sh
cage run --name ci -p "Fix the parser" --verify "cargo test" \
  --wait --json --require-all > result.json
cage wait --all --timeout 600 --json
```

`--wait --json` prints one JSON document on stdout and sends diagnostics to stderr. The exit code is non-zero when the result is a failure. See [JSON output](#json-output).

---

## Commands

Run `cage <command> --help` for the complete option list.

| Command | Purpose |
| --- | --- |
| `doctor` | Check Git, installed agents, editors and the sandbox tier of this host. |
| `init [--write-config]` | Prepare `.cage/` (added to `.git/info/exclude`, never `.gitignore`). |
| `spawn <name> [--base <ref>]` | Create a worktree without starting a worker. |
| `run` | Start one or more tasks, or continue one with `-r <id>`. Key options: `-a`, `-p` / `--prompt-file`, `--name`, `--base`, `--verify`, `--wait`, `--require-all`, `--plain`, `--json`, `--ui`, `-- <cmd...>`. |
| `wait <ids...>` / `--all` | Wait for existing tasks. Ctrl+C leaves them running. `--timeout`, `--json`, `--require-all`. |
| `stop <id>` / `--all` | Stop a running task and its process tree. |
| `list [--fast] [--json]` | Task table. `--fast` skips Git work: change counts show `?`, unchecked passes show `PASS?`. |
| `show <id> [--json]` | Details for one task. |
| `logs <id>` | `--tail N`, `-f`, `--plain` (strip terminal escapes), `--raw`. |
| `diff <id>` | Changes since the base commit. `--stat`, `--include-untracked`. |
| `compare <a> <b>` | Read-only side-by-side comparison. `--stat`, `--json`. |
| `verify <id>` / `--all` | Re-run the check without running the agent. |
| `accept <id>` | Merge into the current branch. `--squash`, `--keep`, `--prune-others`, `--allow-failed`. |
| `clean` | Remove tasks. `--id`, `--force`, `--dry-run [--json]`. |
| `open <id>` | Open the worktree in `cursor`, `code` or `zed`. |
| `ui` | Terminal dashboard. |

### Task state, verification and `STALE`

`list`, `show`, `wait`, and `run --wait` share one set of states: `ACTIVE`, `VERIFYING`, `EXITED(code)`, `ERROR`, `KILLED`, `IDLE`.

The verification command comes from `--verify`, then the saved task setting, then `[verify]` in `.cage.toml`. After a successful check, cage compares the branch, `HEAD`, index, modified files and untracked files against a snapshot taken before the check. A change in between invalidates the result. Later edits, and old `PASS` records without a snapshot, show as `STALE`. Run `cage verify <id>` to refresh. Manual verification keeps the agent's exit code, error and timing.

`accept` re-checks under the task lease. It refuses active tasks, `STALE`/pending checks, and paths that would overwrite ignored or local files. A failed run, worker error, or stopped task can only be accepted with `--allow-failed`, and that flag does not bypass the other checks.

### Task IDs, multi-agent runs and `-r`

- IDs are lowercased and limited to ASCII letters, digits, `-` and `_`. Without `--name`, the ID is `run-<unix-ms>`.
- `-a codex,claude` creates `<name>-codex` and `<name>-claude`. Repeated agents get `-1`, `-2` suffixes.
- New tasks use branch `cage/<id>/work`. Older `cage/<id>` branches still work with `accept`, `clean` and resume.
- `-r <id>` reuses the worktree. It calls the adapter's resume command only when the same adapter already ran; otherwise it starts a fresh invocation. Saved verification settings carry over unless overridden.
- With `--wait`, a single task streams its log and exits `0` only if the task exited `0`, was not stopped, and passed verification when configured. With several tasks it prints a summary and exits `0` if at least one succeeded, or all of them with `--require-all`.

### Diff and compare

`diff --include-untracked` and `compare` never modify the index or worktree. They skip sensitive files (`.env`, keys, `.netrc`, `.aws/credentials`, …) and hydrated paths, do not follow symlinks that leave the worktree, summarize binary files, and cap output at 64 KiB per file and 256 KiB in total.

`compare` reports `only_a`, `only_b` and `both_modified` with a `same_content` flag. Changing the same path is not the same as a merge conflict, so it does not call anything a conflict or pick a winner.

### Built-in adapters

Every adapter needs a non-empty prompt (`-p`, `--prompt-file`, or `-` for stdin). Raw `-- <cmd...>` passthrough does not.

| Adapter | Run | Auto-approve flag | Resume (same adapter) |
| --- | --- | --- | --- |
| `codex` | `codex exec ... <prompt>` | `--dangerously-bypass-approvals-and-sandbox` | `codex exec resume --last ...` |
| `claude` | `claude ... -p <prompt>` | `--dangerously-skip-permissions` | `claude --continue ...` |
| `aider` | `aider ... --message <prompt>` | `--yes-always` | `aider --restore-chat-history ...` |
| `dsh` | `dsh headless ... <prompt>` | `--approval-policy never` | `... --session-id <id>` (pass `-- --session-id <id>`) |
| `gemini` | `gemini ... --prompt <prompt>` | `--approval-mode yolo` | `gemini --resume latest ...` |
| `opencode` | `opencode run ... <prompt>` | `--auto` | `opencode run --continue ...` |

Background workers cannot answer permission prompts, so agent adapters need auto-approval. It is enabled automatically on the OS Filesystem tier. On other tiers cage refuses to start an agent unless you pass `--unsafe-auto-approve` or set `sandbox.allow_unsafe_auto_approve = true`. On Windows, npm `.cmd` shims are unwrapped and run directly, and generic `.cmd`/`.bat` files are escaped against BatBadBut-style injection.

---

## Dashboard (`cage ui`)

Shows every task in `.cage/meta/`, including ones created from other terminals. `q` or `Ctrl+C` leaves the dashboard and never stops workers.

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑` | Select task |
| `PgUp` / `PgDn`, `Ctrl+u` / `Ctrl+d` | Scroll log history; `G` / `End` returns to live output |
| `d` / `D` | Diff / diff including untracked files. In diff: `n` `]` next file, `N` `[` previous file, `d` or `Esc` back |
| `v` | Verification log |
| `V` | Re-run verification in the background (refused while the task is active) |
| `C` | Compare the selected task with another |
| `r` | Follow-up prompt (resume with the same adapter) |
| `x` | Stop the task (confirmation) |
| `m` | Accept: `m` merge, `s` squash, `p` toggle pruning other tasks |
| `c` | Clean: `f` toggles force |
| `o` | Open worktree in your editor |
| `q` | Quit the dashboard |

Cancel any confirmation with `n` or `Esc`. The header counts files edited by more than one task (the "conflict radar"); it compares changed paths only.

---

## JSON output

| Command | Shape |
| --- | --- |
| `run --wait --json`, `wait --json` | `WaitSummaryJson` object |
| `show --json` | task detail object |
| `compare --json` | comparison object |
| `clean --dry-run --json` | `{ schema_version, force, items[] }` |
| `list --json`, `run --json` (no `--wait`) | plain arrays, no wrapper |

Objects carry `"schema_version": 1`. `WaitSummaryJson`: `require_all`, `total`, `succeeded`, `failed`, `success`, `timed_out`, `tasks[]`. Each task entry has `id`, `agent`, `branch`, `path`, `state`, `exit_code`, `verify`, `verify_stale`, `started_at_ms`, `finished_at_ms`, `duration_ms`, `changes`, `last_error`, `success`, `failure_reason`.

JSON output never contains the verification command, prompts, environment variables, or raw command arguments. Fields cage cannot determine are `null` rather than guessed; for example `sandbox_tier` is `null` for tasks recorded before cage stored it.

---

## Configuration

`.cage.toml` in the repository root (or `cage init --write-config`). Top-level keys go before tables.

```toml
base_port = 4000
scrollback = 4000
persist_logs = true
max_log_bytes = 4194304

[hydrate]
copy = []        # repo-relative paths copied into each worktree
symlink = []     # repo-relative paths linked (read-only under Landlock)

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

- Hydration is opt-in. For Rust projects, give each worktree its own target directory or point `CARGO_TARGET_DIR` somewhere task-local.
- Verification runs through `sh -c` (`cmd /C` on Windows) in the task directory. On the OS Filesystem tier it runs inside a write fence limited to the worktree, `.cage/tmp/<id>`, `[verify].extra_rw_paths` and common toolchain caches. Disable with `[verify].sandbox = false` or `--unsafe-verify`. A bare `verify = "cargo test"` is still accepted.
- Custom adapters: the prompt is positional unless `prompt_flag` is set or `{prompt}` appears in `args`. A non-empty `resume_args` enables resume. `rw_config_dirs` must be absolute or start with `~/`.
- Every task gets `CAGE_TASK_ID` and `CAGE_PORT`; multi-agent runs also get `CAGE_RACE_AGENT`.
- Logs live in `.cage/logs/<id>.log` (mode `0600` on Unix), capped at `max_log_bytes`. They are raw terminal output and may contain sensitive text. Set `persist_logs = false` to stop writing them. `clean` and `accept` delete a task's log and metadata.

---

## Security model

> [!IMPORTANT]
> Use trusted repositories and trusted prompts. The sandbox is a **write fence** against accidental writes. It does not restrict reads or network access. Do not run untrusted or adversarial code with cage.

Check your host with `cage doctor`.

| Platform | Tier | What you get |
| --- | --- | --- |
| Linux | OS Filesystem | Landlock rules via a re-exec trampoline: read/execute everywhere, writes only to the allowlist below. Falls back to Process Tree Only if Landlock is unavailable. |
| macOS | OS Filesystem | `sandbox-exec` with a generated Seatbelt profile in `.cage/tmp/` (mode `0600`), deleted with the task process. Falls back if unavailable. |
| Windows | Process Tree Only | A Win32 Job Object kills the whole process tree on exit. **No filesystem write fence.** |
| `--no-sandbox` | Disabled | No write fence; process-tree cleanup stays. |

Write allowlist on the OS Filesystem tier: the task worktree, its private `.cage/tmp/<id>`, `extra_rw_paths`, selected adapter config directories (agents only), required devices, shared Git objects, that task's Git worktree metadata, and only that task's own `refs/heads/cage/<id>` and `logs/refs/heads/cage/<id>`. `main`, tags, other tasks' branches, `.git/HEAD`, `.git/config`, `.git/hooks` and `.git/packed-refs` are not writable. Global `/tmp` is not granted.

`accept` also requires a clean main checkout and an attached `HEAD`, refuses to auto-commit sensitive files (`.env*`, `*.pem`, `*.key`, `id_rsa`, …; `.env.example`, `.env.sample` and `.env.template` are allowed), takes the repository-wide `accept.lock`, and restores the checkout if a merge fails. After a successful accept only that task's worktree and branch are removed, unless `--keep` or `--prune-others` is given. `clean` refuses dirty or unmerged tasks without `--force` and never touches active tasks.

---

## Known limitations

- Only non-interactive runs. Agent TUIs are not hosted.
- On Unix without cgroups, a descendant that calls `setsid()` and outlives its parent can escape cleanup.
- Windows has no filesystem write fence (see above).
- The narrow ref grants assume Git's `files` ref backend; `reftable` is not supported yet.
- `compare` and `diff --include-untracked` preview at most 64 KiB per file. Files that only differ after that point are reported as "equality unchecked", not as identical.

## Troubleshooting

- **`?` or `PASS?` in `list --fast`:** by design it skips Git work. Use `cage list` or `cage show <id>` for live values.
- **`STALE`:** the worktree changed after the check, or the record predates snapshots. Run `cage verify <id>`.
- **Escape codes in logs:** use `cage logs <id> --plain` or `cage run --wait --plain`.
- **A new file is missing from `diff`:** add `--include-untracked`. Sensitive and hydrated paths are skipped on purpose.
- **`wait` returned but tasks are still running:** timeouts and Ctrl+C end only the wait. Check `cage list`, stop with `cage stop <id>`.
- **`clean` refuses a task:** it is active, dirty or unmerged. Preview with `cage clean --dry-run`.

---

## Contributing

Issues and pull requests are welcome. [AGENTS.md](AGENTS.md) describes module boundaries and engineering constraints (no async runtime, no `libgit2`, no `.unwrap()` / `.expect()` outside tests). Before sending a change, run:

```sh
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo clippy --lib --bins -- -D warnings -D clippy::unwrap_used -D clippy::expect_used
cargo test
```

Tests use temporary Git repositories and local stand-in commands; none call a real agent API. See [CHANGELOG.md](CHANGELOG.md) for release history.

Released under the [MIT License](LICENSE).
