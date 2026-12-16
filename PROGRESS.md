# git-cage Development Progress

## Completed Milestones

### M0: Environment Check & Project Scaffold (DONE)
- Initialized Git repo, `Cargo.toml`, and module skeleton.

### M1: CLI Skeleton, Git Worktree Management & Hydration (DONE)
- Implemented `config.rs`, `git/*`, `sandbox/hydrate.rs`, `cli.rs` (`init`/`spawn`/`clean`), `tests/worktree_flow.rs`.

### M2: Host CLI Probe, Adapter Layer & Single-Task PTY Worker (DONE)
- Implemented `adapter/*`, `sandbox/mod.rs` core traits, `runner/pty_worker.rs`, `cage doctor`, `cage run --no-tui`, `tests/pty_and_doctor.rs`.

### M3: Concurrent Runner & `ratatui` + `tui-term` Split-Pane TUI Dashboard (DONE)
- Implemented `event.rs`, `runner/mod.rs`, `ui/*`, interactive `cage run` / `cage ui`, `tests/concurrent_runner.rs`.

### M4: Cross-Platform OS Sandbox Layer (DONE)
- Implemented Linux Landlock trampoline + `/proc` tree guard, macOS Seatbelt profile + guard, Windows Job Object guard, integrated into `runner` and `cli`, `tests/sandbox_isolation.rs`.

### M5: Real-Time Conflict Radar & Automatic Post-Exit Verifier (DONE)
- **Implemented:**
  - `src/observer/conflict.rs`: `scan_worktrees` + `ConflictRadar` background thread polling every 2s (deduplicated sorted task IDs, instant shutdown via `Drop`).
  - `src/observer/verifier.rs`: `run_verify` (combined stdout/stderr capped at 16 KiB, inherits task env) + `spawn_verify`.
  - `src/runner/mod.rs`: `TaskManager::apply_process_exited` triggers `spawn_verify` on exit 0; `worktree_targets()` helper for radar.
  - `src/ui/app.rs` & `src/ui/layout.rs`: `ModalState::VerifyLog` toggled by `v`, bottom border verify/conflict indicators, cleaned up top-bar `Sandbox: {}` badge.
  - `src/cli.rs`: `--verify` / `.cage.toml` verify integration in both headless and TUI runs, `ConflictRadar` started for `cage run` and `cage ui`.
  - `tests/observer_flow.rs`: End-to-end conflict radar, auto-verifier pass/fail/skip, and CLI headless verify tests.
- **Verification:** `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings` (zero warnings), `cargo test` (25 unit + 17 integration = 42 passed, 0 failed). Zero AGENTS.md redline violations.

## Next Milestone
- **M6:** Race mode (`cage race`), one-click merge/squash & cleanup (`cage accept` + TUI `m`), and desktop IDE launch (`cage open` + TUI `o`), plus full end-to-end local race -> verify (1 pass, 1 fail) -> accept -> clean repo integration test.
