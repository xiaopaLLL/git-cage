# Changelog

All notable changes to `git-cage` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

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

[0.3.0]: https://github.com/xiaopaLLL/git-cage/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/xiaopaLLL/git-cage/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/xiaopaLLL/git-cage/releases/tag/v0.1.0
