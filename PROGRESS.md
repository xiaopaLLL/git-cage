# git-cage Development Progress

## Completed Milestones

### M0: Environment Check & Project Scaffold (DONE)
- Verified Linux WSL2 (`6.18.58.1`), `rustc 1.100.1`, `cargo 1.100.1`, `git 2.34.1`, `codex-cli 0.177.4`.
- Initialized Git repository, `Cargo.toml` (`name = "git-cage"`, `[[bin]] name = "cage"`), and module skeleton.

### M1: CLI Skeleton, Git Worktree Management & Hydration (DONE)
- Implemented `config.rs`, `git/*`, `sandbox/hydrate.rs`, `cli.rs` (`init`/`spawn`/`clean`), and `tests/worktree_flow.rs`.
- Verification: 10 tests passed, zero clippy warnings.

### M2: Host CLI Probe, Adapter Layer & Single-Task PTY Worker (DONE)
- **Implemented:**
  - `src/sandbox/mod.rs`: Core `SandboxTier`, `SandboxPolicy`, `SandboxGuard`, `SandboxDriver`, and `detect_host_tier()`.
  - `src/adapter/mod.rs` & `src/adapter/presets.rs`: `CommandSpec`, `AgentAdapter` trait, `resolve_adapter`, built-in `CodexAdapter` / `ClaudeAdapter` / `AiderAdapter`, `GenericAdapter` (`--` passthrough), and `CustomAdapter`.
  - `src/adapter/probe.rs`: `ProbeResult`, `probe_adapters`, `probe_editors` via `which`.
  - `src/runner/pty_worker.rs`: Synchronous multi-threaded `PtyWorker` (`portable-pty` + in-thread `vt100::Parser`, minimal lock granularity, `write_input`, `resize`, `wait`, `kill`, RAII `Drop` cleanup).
  - `src/cli.rs`: `cage doctor` (works inside/outside git repo) and `cage run --no-tui`.
  - `tests/pty_and_doctor.rs`: End-to-end tests for `cage doctor` and `cage run --no-tui`.
- **Verification:** `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` all passed (12 unit tests + 7 integration tests = 19 passed, 0 failed). Zero AGENTS.md redline violations.

## Next Milestone
- **M3:** Event bus (`event.rs`), concurrent `TaskManager` (`runner/mod.rs`), `ratatui` + `crossterm` + `tui-term` split-pane TUI dashboard (`ui/*`) with Normal/Attach modes, panic/RAII terminal restoration, PTY resize sync, wiring `cage run` (TUI default) & `cage ui`, plus concurrent script tests.
