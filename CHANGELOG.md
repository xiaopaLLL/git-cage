# Changelog

All notable changes to `git-cage` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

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

[0.1.0]: https://github.com/xiaopaLLL/git-cage/releases/tag/v0.1.0
