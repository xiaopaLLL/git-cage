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
- **Implemented:**
  - `src/sandbox/mod.rs`: `compute_rw_paths` (explicitly excluding `repo_root`), `DisabledSandboxDriver`, `create_driver`, real runtime `detect_host_tier()`, trampoline dispatch.
  - `src/sandbox/linux.rs`: Runtime Landlock probing, `__sandbox-exec --policy-json <json> -- <cmd...>` self-reexec trampoline, `AccessFs` read-only `/` + whitelisted RW paths + `CommandExt::exec()`, and `/proc` recursive descendant reaping `SandboxGuard`.
  - `src/sandbox/macos.rs`: Seatbelt `.sb` profile generator, `/usr/bin/sandbox-exec` wrapping, and RAII profile/process-group cleanup guard.
  - `src/sandbox/windows.rs`: Win32 anonymous Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) and RAII `TerminateJobObject` + `CloseHandle` guard.
  - `src/runner/mod.rs` & `src/cli.rs`: `spawn_sandboxed_task`, sandbox integration into both TUI and `--no-tui` runs, accurate `cage doctor` tier reporting.
  - `tests/sandbox_isolation.rs`: 5 real-host isolation tests verifying Landlock blocks main-checkout writes, permits worktree edits & `git commit`, honors `--no-sandbox`, and reaps nested background process trees cleanly.
- **Verification:** `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings` (zero warnings!), `cargo test` (19 unit + 14 integration = 33 passed, 0 failed). Zero AGENTS.md redline violations.

## Next Milestone
- **M5:** Real-time cross-worktree conflict radar (`observer/conflict.rs`) and automatic post-exit verifier (`observer/verifier.rs`), integrated into `ui/mod.rs` / `ui/layout.rs` / `cli.rs` (including verify failure log viewer / banner and conflict highlights) + integration tests.
