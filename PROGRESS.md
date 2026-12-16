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
- Implemented Linux Landlock trampoline + `/proc` tree guard, macOS Seatbelt profile + guard, Windows Job Object guard, `tests/sandbox_isolation.rs`.

### M5: Real-Time Conflict Radar & Automatic Post-Exit Verifier (DONE)
- Implemented `observer/conflict.rs`, `observer/verifier.rs`, TUI verify log modal & conflict indicators, `tests/observer_flow.rs`.

### M6: Race Mode, One-Click Accept/Merge & Desktop IDE Open (DONE)
- **Implemented:**
  - `src/git/worktree.rs`: `AcceptReport` and `accept_worktree` (dirty main-checkout guard, automatic worktree snapshot commit, normal merge & `--squash` merge, `--keep` option, and full cleanup of all cage worktrees & `cage/*` branches).
  - `src/adapter/probe.rs`: `open_in_editor` (auto-detects `cursor`/`code`/`zed` or `--with <editor>`, spawns non-blocking).
  - `src/ui/app.rs`, `src/ui/layout.rs`, `src/ui/mod.rs`: `ModalState::ConfirmAccept`, `DashboardAction` / `ActionOutcome` callback seam (zero business logic in `ui/`), non-blocking action worker with clean teardown & error recovery.
  - `src/cli.rs`: `cage race` (concurrent multi-agent TUI & headless summary table + rollback on setup failure), `cage accept`, `cage open`, plus `o`/`m` callbacks across `run`/`race`/`ui`.
  - `tests/race_accept_open.rs`: 7 full end-to-end tests covering local `race` (1 pass, 1 fail) -> `accept` -> clean repo, `--squash`, dirty main guard, `--keep`, rollback, and non-blocking `open`.
- **Verification:** `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings` (zero warnings), `cargo test` (27 unit + 24 integration = 51 passed, 0 failed). Zero AGENTS.md redline violations.

## Next Milestone
- **M7:** Final polish, CLI help review, bilingual `README.md` + `README_ZH.md`, cross-platform GitHub Actions CI & Release workflow (Linux/macOS/Windows), `cargo build --release`, and full zero-warning verification.
