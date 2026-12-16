# git-cage Development Progress

## Completed Milestones

### M0: Environment Check & Project Scaffold (DONE)
- Verified Linux WSL2 (`6.18.58.1`), `rustc 1.100.1`, `cargo 1.100.1`, `git 2.34.1`, `codex-cli 0.177.4`.
- Initialized Git repository, `Cargo.toml`, and module skeleton.

### M1: CLI Skeleton, Git Worktree Management & Hydration (DONE)
- Implemented `config.rs`, `git/*`, `sandbox/hydrate.rs`, `cli.rs` (`init`/`spawn`/`clean`), and `tests/worktree_flow.rs`.

### M2: Host CLI Probe, Adapter Layer & Single-Task PTY Worker (DONE)
- Implemented `adapter/*`, core `sandbox/mod.rs` traits, `runner/pty_worker.rs`, `cage doctor`, `cage run --no-tui`, and `tests/pty_and_doctor.rs`.

### M3: Concurrent Runner & `ratatui` + `tui-term` Split-Pane TUI Dashboard (DONE)
- **Implemented:**
  - `src/event.rs`: Lightweight `AppEvent`, `TaskId`, `VerifyOutcome`, `ConflictSnapshot`.
  - `src/runner/mod.rs`: `TaskManager`, `ManagedTask`, `TaskSpec`, `TaskStatus`, concurrent PTY routing, `resize_all`, `terminate_all` + RAII `Drop`.
  - `src/ui/app.rs`: Pure UI state machine (`Normal`/`Attach` modes, keybinding & terminal byte sequence encoder, `ConfirmQuit` modal).
  - `src/ui/layout.rs`: Split-pane layout (top status bar with `SandboxTier` + conflict badge, left task list, right `tui-term` `PseudoTerminal` pane, footer, confirm modal) + headless `TestBackend` tests.
  - `src/ui/mod.rs`: Panic hook + RAII `TerminalGuard`, dedicated crossterm input thread, ~30fps event loop, resize sync.
  - `src/cli.rs`: Interactive `cage run` (default TUI) and `cage ui`.
  - `tests/concurrent_runner.rs`: Concurrent 2-task PTY routing, interactive input, resize, and prompt `terminate_all` verification.
- **Verification:** `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` all passed (17 unit + 9 integration = 26 passed, 0 failed). Zero AGENTS.md redline violations.

## Next Milestone
- **M4:** Cross-platform OS sandbox layer (`sandbox/mod.rs`, `sandbox/linux.rs`, `sandbox/macos.rs`, `sandbox/windows.rs`, `main.rs` `__sandbox-exec` trampoline), integrating `SandboxDriver` into `TaskManager`/`cli.rs` and TUI top bar, plus real host sandbox enforcement & process-tree teardown tests.
