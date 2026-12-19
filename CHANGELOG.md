# Changelog

All notable changes to `git-cage` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.3.2] - 2026-12-19

### Added

- Install from `main` with `CAGE_CHANNEL=main`. Both installers check versions before replacement, guard against downgrades and report which executable is active on PATH.
- Build and smoke-test Linux GNU and static musl archives in Ubuntu 22.04. The GNU package checks its glibc requirements before publication.
- Run `cage verify <id>` or `cage verify --all` to recheck existing tasks with saved commands, timeouts, task leases and verification sandbox settings.
- CLI and dashboard show `STALE` when successful verification no longer matches the task checkout. Recheck legacy passes after upgrading.
- **Plain-text terminal log output**: `cage logs <id> --plain` / `--raw` (mutually exclusive; `--plain --tail N` counts visible lines and `--plain --follow` handles log rollover), plus `cage run --wait --plain` / `--raw` via the bounded pure-stdlib `PlainTextFilter` (`src/runner/plain.rs`).
- **Fast task listing**: `cage list --fast` / `--fast --json` performs 0 Git calls per task, reports `changes: null` / `?`, distinguishes unchecked fingerprinted passes as `PASS?` and legacy un-fingerprinted passes as `STALE`.
- **Safe untracked file diffs**: `cage diff <id> --include-untracked` (and `--stat --include-untracked`) is read-only, excludes hydrated paths and sensitive files, emits safe binary/symlink summaries, and enforces 64 KiB per-file and 256 KiB total UTF-8-safe caps.
- **Detailed task inspection**: `cage show <id>` / `--json` (`schema_version = 1`) reports the real persisted `sandbox_tier` (or `unknown` / `null` for legacy records) and never exposes `verify_cmd`, prompts, env vars, or raw command args.
- **Two-task comparison**: `cage compare <id-a> <id-b>` / `--json` / `--stat` is read-only, handles same/different bases, committed/unstaged/untracked/deleted/binary/sensitive/symlink/missing worktrees, uses neutral `only_a` / `only_b` / `both_modified` with `same_content`, and streams a bounded diff.
- **Standalone waiting & structured run results**: `cage wait <id...>` / `--all` / `--timeout <seconds>` / `--json` / `--require-all` (Ctrl+C/SIGTERM exits waiting without stopping background workers), `cage run --wait --json` (pure `WaitSummaryJson` on stdout, diagnostics on stderr), and the `--require-all` policy unifying all 9 exit/verify states via `src/cli/output.rs`.
- **Safe cleanup preview**: `cage clean --dry-run` (`--id`, `--force`, `--json`) is a 100% read-only preview that includes legacy `cage/<id>` branches and blocks active tasks even with `--force`.
- **TUI enhancements**: `V` for detached non-blocking re-verification, `D` for an extended diff with untracked files plus `n` / `N` (`]` / `[`) file section jumps, `C` for a two-task compare picker & pane, and task-bound async diff/compare replies.

### Changed

- **Reduced redundant Git calls**: `discover()` now makes 3→1 calls in main repos (3→2 in linked worktrees), read-only `status`/`diff` use `--no-optional-locks`, `diff` always passes `--no-ext-diff --no-textconv`, `--stat` skips the full patch, single-status fingerprint+change reuse is used, and bounded `thread::scope` parallelism (max 6 workers) is used in `list` and `ConflictRadar`.
- **Unified state labels**: Task/verify state labels (`EXITED(code)`, `FAIL(code)`, etc.) are consistent across `list`, `show`, `compare`, `wait`, and `run --wait` via `src/cli/output.rs`.
- **Broadened `sensitive_file` denylist**: Added coverage for `.netrc`, `.git-credentials`, `*.jks`, `*.keystore`, `.aws/credentials`, and `.docker/config.json`.

### Fixed

- Check ignored file and directory collisions before merging or squashing into the main checkout.
- Reject failed, stopped or incomplete tasks by default. Explicit `accept --allow-failed` can override a failed run or check. Stale checks require re-verification.
- Closed Unix SIGTERM/SIGINT/SIGHUP races during `run --wait` prompt reading, worktree creation, multi-agent partial launch, worker handoff, resume, and auto-verification (registering `SignalShutdown` before `dispatch()`).
- Streamed `compare` file diffs inline to avoid buffering all file entries in memory; rejected overflowing `--timeout` values in `cage wait`; passed the real `active` state in `run --wait --json`.

## [0.3.1] - 2026-12-19

Cross-platform stability (especially Windows), deepened OS sandbox fencing, `O(N)` log compaction, Skill-friendly JSON/prompt/timing ergonomics, and one-line installers.

### Added

- **Sandboxed `--verify` by default**: Extended `[verify]` in `.cage.toml` with `sandbox = true` and `extra_rw_paths = []`, plus `--unsafe-verify` on `cage run` and `cage ui`. On `OS Filesystem` hosts (Linux Landlock / macOS Seatbelt), verification commands run inside a write fence allowing only the worktree, private `.cage/tmp/<id>`, `verify.extra_rw_paths`, and standard toolchain cache dirs (with actionable hints on permission errors).
- **Per-task private temp dirs (`.cage/tmp/<id>`)**: Created with mode `0700` on Unix and injected via `TMPDIR` (Unix) / `TEMP` & `TMP` (Windows). Consolidated macOS Seatbelt `.sb` profiles inside `.cage/tmp/` with exit cleanup and orphan sweeping.
- **Worker `last_error` observability**: Added `last_error: Option<String>` (`#[serde(default)]`) to `WorktreeRecord`. Post-handshake `__worker` errors and panics (`catch_unwind`) are sanitized and persisted atomically, taking precedence over exit code 0 and surfaced in `cage run --wait`, `cage list [--json]`, and `cage ui` (`ERR` badge and bottom error banner).
- **Prompt file & stdin input**: Added `--prompt-file <PATH>` and `-` support for `-p -` / `--prompt-file -` (rejects empty/whitespace-only, NUL bytes, and stdin combined with `--ui`).
- **Cross-process task timing & `cage run --json`**: Persisted `started_at_ms` / `finished_at_ms` in `WorktreeRecord`; added live ticking durations in `cage ui`, a `DURATION` column in `cage list`, `started_at_ms` / `finished_at_ms` / `duration_ms` / `last_error` in `cage list --json`, and `cage run --json` (mutually exclusive with `--wait` / `--ui`).
- **Windows `.cmd`/`.bat` shim unwrapping & BatBadBut defense (`src/adapter/resolve.rs`)**: Resolves npm/pnpm/yarn `.cmd` shims to direct `node.exe` / `.exe` execution bypassing `cmd.exe`, and safely escapes/validates generic `.cmd`/`.bat` scripts under `cmd.exe /d /s /c if 1==1`.
- **One-line installers, `cargo-binstall` metadata & `cage doctor` guidance**: Added `install.sh` (POSIX `sh` + SHA-256 verification), `install.ps1` (PowerShell + SHA-256 verification + idempotent User `PATH` update), `[package.metadata.binstall]` in `Cargo.toml`, and tailored `Next Steps` guidance in `cage doctor`.

### Changed

- **Task branch namespace upgraded to `cage/<id>/work` (backward compatible)**: Landlock and Seatbelt now allow writes only to `.git/refs/heads/cage/<id>` and `.git/logs/refs/heads/cage/<id>` instead of the entire `cage/` directory, blocking cross-task branch tampering while keeping `accept`, `clean`, `resume`, and discovery backward compatible with legacy `cage/<id>` branches.
- **Amortized `O(N)` log compaction**: `TaskLogWriter` now uses single-file high-watermark compaction (shrinking to `max_log_bytes / 2` on overflow) instead of shifting the full file on every write.
- **Slimmed crate library surface & event bus**: Marked CLI and internal subprocess entrypoints `#[doc(hidden)]`, narrowed internal module visibility, unified `prepare_adapter_command`, reused `worktree::lock_path` in `cage stop`, and lifted file-level `#![cfg(unix)]` from `tests/v030_flows.rs` using shared `tests/common/` helpers.

### Fixed

- **Empty merge-conflict errors**: `git_output` now includes both `stderr` and `stdout` on failure so `git merge` / `--squash` conflicts report `CONFLICT` and affected filenames clearly.
- **Windows PTY & lock stability**: Suppressed Windows stdio handle inheritance (`HANDLE_FLAG_INHERIT`) around detached `__worker` spawning and inside `__worker` so callers capturing `cage run` stdout/stderr pipes never block until worker exit; added a 2 s bounded post-exit reader-drain timeout in `PtyWorker`, terminated `SandboxGuard` immediately on child exit before draining, added bounded retries for transient Windows sharing/access errors on metadata rename, lock probes, and cleanup, tightened `WindowsJobGuard` fast-exit detection (`ERROR_INVALID_PARAMETER` only at `OpenProcess`), and added ConPTY DSR responses and cross-platform shells to `Dashboard` tests.
- **macOS Seatbelt isolation & cleanup**: Removed `/private/tmp`, moved `.sb` files from `.git/` into `.cage/tmp/`, and keyed profile names/validation on `effective_task_id`.
- **Sandbox & compatibility hardening**: Blocked implicit verification cache grants inside the main checkout, refused symlinked `.cage/` dirs and metadata referencing another task's branch, fixed repetitive-output rollover detection in `LogTracker`, bounded verifier output draining, stopped `scroll_parser` from dropping keypresses under `try_lock()`, and fixed single-entry `PATH` concatenation in `install.ps1`.

### Removed

- Removed dead in-process `TaskManager` execution path (`TaskSpec`, `spawn_task`, `spawn_sandboxed_task`, `apply_process_exited`, `apply_verify_finished`, `resize_all`, `terminate_all`, `VerifyHandle`, `spawn_verify`).
- Removed unused `AppEvent::ProcessExited` and `AppEvent::VerifyFinished` variants.
- Removed unconditional global `/tmp` and `/private/tmp` write grants from OS sandboxes.

## [0.3.0] - 2026-12-18

Architectural convergence toward non-interactive streaming automation, detached background workers, unified `cage run` / `cage ui` workflows, and multi-terminal concurrency hardening.

### Added

- **Detached background worker execution (`__worker`)**: `cage run` validates configuration, adapters, executables, and worktrees synchronously, spawns a detached background `__worker` process (with startup handshake, `TaskLease`, `SandboxGuard`, one-way PTY streaming to `.cage/logs/<id>.log`, and post-exit `--verify`), prints started task IDs, and returns your shell immediately.
- **Cross-platform task cancellation (`cage stop`)**: Stop one running or verifying task with `cage stop <id>`, stop all active tasks with `cage stop --all`, or press `x` in `cage ui`. Uses a cross-platform stop sentinel (`.cage/locks/<id>.stop`) so workers tear down their own `SandboxGuard` process trees cleanly without PID-reuse hazards.
- **`cage run --wait` and `cage run --ui`**: Mutually exclusive execution modes on `cage run` — `--wait` blocks for completion (streaming single-task output or printing a multi-agent summary table with exit code), while `--ui` opens the unified dashboard focused on the first launched task.
- **Live log following (`cage logs <id> -f / --follow`)**: Stream a running task's log in real time (optionally starting from `--tail N`) until the background worker finishes.
- **Non-interactive auto-approve guard & `sandbox.allow_unsafe_auto_approve`**: Added `sandbox.allow_unsafe_auto_approve = false` in `.cage.toml`. Built-in and custom agent adapters fail fast before launch when OS filesystem sandboxing is unavailable or disabled unless `--unsafe-auto-approve` or `sandbox.allow_unsafe_auto_approve = true` is explicitly configured (preventing background workers from hanging on interactive permission prompts). Generic `-- <cmd...>` passthrough is exempt.
- **Follow-up Prompt modal (`r`) in `cage ui`**: Press `r` on a finished or idle task to enter a follow-up prompt (with UTF-8 editing and bracketed paste support) and dispatch a detached background worker without nesting an interactive TUI.
- **Cross-terminal live dashboard sync & real-pane incremental log tailing**: `cage ui` polls `.cage/meta/` and task locks in the background to auto-discover tasks created or cleaned in other terminals (`RUN` / `VER` / `OK` / `ERR` / `KILL` / `IDLE`), dynamically updates Conflict Radar targets, and incrementally tails `.cage/logs/<id>.log` into a `vt100::Parser` sized to the real terminal pane `(rows, cols)` with `max_log_bytes` rollover handling.
- **Persisted verification config & killed state**: `WorktreeRecord` persists `verify_cmd`, `verify_timeout_secs`, `has_run`, and `killed`. `cage run -r <id>` and dashboard `r` inherit saved verification settings by default (overridable via `--verify` / `--verify-timeout`).

### Changed

- **Unified `cage run` entry point**: Merged `race` and `resume` into `cage run`:
  - Multi-agent runs use comma-separated `-a, --agent a,b` with `--name <prefix>` and `--base <ref>`, generating auto-deduplicated task IDs (no `race-<agent>-1` collisions).
  - Resuming an existing task uses `-r, --resume <id>` (mutually exclusive with `--name`, `--base`, and multi-agent lists). Colliding `--name <existing>` on a single-task run now reports an error pointing to `cage run -r <id>`.
- **Strict non-interactive adapters**: All built-in and custom adapters require a non-empty `-p / --prompt` (`-- <cmd...>` passthrough unaffected).
- **Safe `cage ui` exit**: Pressing `q` or `Ctrl+C` exits `cage ui` immediately and safely without terminating background workers.
- **Modularized core layout**: Split `src/git/worktree` (`mod`, `accept`, `locks`, `logs`, `store`), `src/cli/run` (`mod`, `prepare`, `dashboard`, `stop`, `wait`), `src/runner` (`worker`, `tailer`, `guard`), and `src/ui` (`actions`, `sync`, `tailer`).

### Fixed

- **Agent-switch resume bug**: `cage run -r <id>` now invokes `adapter.resume_command` only when continuing the same adapter on a task that has already run; switching adapters or running on a fresh `cage spawn` worktree uses `adapter.build_command`.
- **Multi-terminal concurrency & TOCTOU races**: Added repository-wide `.cage/accept.lock` serialization around `accept_worktree`, and held ordered `TaskLease` locks throughout `accept_worktree`, `remove_worktree`, and `clean_all` instead of check-then-release probing.
- **macOS Seatbelt profile pairing**: Replaced FIFO profile popping with exact wrapped-command profile matching (`attach_guard_for` / `discard_wrapped`) to prevent profile mismatch on error paths.
- **Linux Landlock probe caching**: Cached `probe_landlock_supported()` via `OnceLock` and made `attach_process_tree` construct platform process-tree guards directly without redundant kernel probes.
- **Log replay alignment & separator cleanliness**: Removed synthetic `--- cage resume ---` log separators and fixed hardcoded `24x80` replay wrapping in favor of real-pane incremental tailing.

### Removed

- Removed top-level `cage race` and `cage resume` subcommands (replaced by `cage run -a a,b` and `cage run -r <id>`).
- Removed `--no-tui` flag (replaced by `--wait`).
- Removed native Agent TUI / fullscreen passthrough branches (e.g., `codex resume --last --include-non-interactive`, `dsh tui`, promptless interactive launches).
- Removed dashboard `Attach` mode (`i` / `Enter`), `Ctrl+]` detach, `ConfirmQuit` modal, `key_event_to_bytes`, `paste_to_bytes`, and PTY user-input forwarding channels.

## [0.2.0] - 2026-12-18

### Added

- Start a task at a specific revision with `cage run --base <ref>`. Built-in adapters now include `dsh`, `gemini`, and `opencode`.
- Inspect saved tasks with `cage list [--json]`, `cage diff <id> [--stat]`, and `cage logs <id> [--tail N]`. Cage saves exit codes, verification results, and size-limited local terminal logs. `cage ui` replays ANSI output and restores result badges.
- Continue work in the same checkout with `cage resume <id>` or dashboard `r`. Custom adapters can supply `resume_args`.
- Press `c` to clean a finished task without leaving the dashboard. Press `f` to opt into discarding dirty or unmerged work. Conflict Radar refreshes its targets and clears obsolete badges immediately.

### Changed

- Split the CLI into argument dispatch, execution, and inspection modules.

### Fixed

- `accept --prune-others` checks task leases before taking a snapshot or merging. The sensitive-file check allows the exact template names `.env.example`, `.env.sample`, and `.env.template`.
- Dashboard actions use request IDs so late diff replies cannot overwrite newer selections or unblock pending operations.
- Codex auto-approval now uses `--dangerously-bypass-approvals-and-sandbox` under Cage's existing sandbox-tier policy.

## [0.1.0] - 2026-12-17

Initial open-source release of `git-cage` (`cage`) — a zero-config, Docker-free Git worktree sandbox and TUI orchestrator for running coding agents in parallel.

### Added

- **Native Git Worktree Orchestration (`init`, `spawn`, `run`, `race`, `accept`, `clean`, `open`, `ui`, `doctor`)**
  - Creates isolated task worktrees at `.cage/worktrees/<id>` on `cage/<id>` branches with unique `CAGE_PORT` allocation.
  - Idempotently appends `.cage/` to `.git/info/exclude` without modifying `.gitignore`.
  - Cross-process task leases (`.cage/locks/<id>.lock`) preventing concurrent `accept` or `clean` on active tasks.
  - Safe `accept` (merge & `--squash`) with automatic rollback on conflicts, winner-only default cleanup (`--keep` / `--prune-others`), and sensitive-file snapshot guards (`.env*`, `*.pem`, `*.key`, `id_rsa`, etc.).
  - Safe `clean` refusing dirty checkouts and unmerged branches unless `--force` is passed.
- **Zero-Config Agent Adapters & Race Mode**
  - Built-in probes and adapters for `codex`, `claude` (honoring `CLAUDE_CONFIG_DIR`), and `aider`, plus configurable `[adapters.<name>]` in `.cage.toml` (`prompt_flag`, `{prompt}`, `auto_approve_args`, `rw_config_dirs`) and `-- <cmd...>` raw command passthrough.
  - `cage race --agents a,b -p "..." --verify "..."` for side-by-side multi-agent comparison with upfront executable prechecks.
- **Cross-Platform OS Sandboxing & Process-Tree Cleanup**
  - **Linux (`OS Filesystem`)**: Self-re-exec `__sandbox-exec` trampoline applying kernel Landlock write fences (protecting main checkout, host paths outside allowlist, `main`, and tags) + `/proc` descendant reaping.
  - **macOS (`OS Filesystem`)**: Generated Seatbelt `.sb` profiles via `/usr/bin/sandbox-exec` with RAII profile cleanup and recursive process-group termination.
  - **Windows (`Process Tree Only`)**: Anonymous Win32 Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` and fast-exit race handling.
  - Tier-gated auto-approval (enabled by default only at `OS Filesystem`; `--unsafe-auto-approve` opt-in otherwise).
- **Split-Pane TUI Dashboard & Observers**
  - Pure synchronous multithreaded `ratatui` + `tui-term` + `portable-pty` + in-thread `vt100::Parser` dashboard with 4,000-line configurable scrollback and full `Attach` mode (`Ctrl+]` detach, `Esc`/Alt/F-keys/bracketed paste passthrough).
  - Real-time **Conflict Radar** polling committed and uncommitted changes every 2 seconds across active worktrees (excluding recorded hydration copies/symlinks).
  - Automatic post-exit **Verifier** (`--verify` / `[verify]` with configurable timeout, cancellation, and scrollable `v` log modal).
  - Built-in colored **Diff view** (`d`), desktop editor launch (`o`), and one-key **Accept / Squash** modal (`m`).
  - Graceful Unix signal handling (`SIGINT`, `SIGTERM`, `SIGHUP`) restoring terminal state and tearing down guarded process trees.
- **Release Infrastructure & Docs**
  - Cross-platform CI (Linux, macOS, Windows + MSRV Rust 1.89) and 4-target GitHub Release workflow with SHA-256 checksums.
  - Bilingual documentation (`README.md` / `README_ZH.md`) with live TUI demo assets.

[0.3.2]: https://github.com/xiaopaLLL/git-cage/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/xiaopaLLL/git-cage/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/xiaopaLLL/git-cage/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/xiaopaLLL/git-cage/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/xiaopaLLL/git-cage/releases/tag/v0.1.0
