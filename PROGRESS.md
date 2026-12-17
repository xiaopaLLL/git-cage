# git-cage Development Progress

## All Milestones Completed (M0 → M15)

### M0: Environment Check & Project Scaffold (DONE)
- Verified Linux WSL2 (`6.18.58.1`), `rustc 1.100.1`, `cargo 1.100.1`, `git 2.34.1`, `codex-cli 0.177.4`.
- Initialized Git repository, `Cargo.toml` (`name = "git-cage"`, `[[bin]] name = "cage"`), and clean module skeleton.

### M1: CLI Skeleton, Git Worktree Management & Hydration (DONE)
- Implemented `src/config.rs`, `src/git/{mod,worktree,diff}.rs`, `src/sandbox/hydrate.rs`, `src/cli.rs` (`init`/`spawn`/`clean`), and `tests/worktree_flow.rs`.

### M2: Host CLI Probe, Adapter Layer & Single-Task PTY Worker (DONE)
- Implemented `src/adapter/{mod,presets,probe}.rs`, core `src/sandbox/mod.rs` traits, `src/runner/pty_worker.rs`, `cage doctor`, `cage run --no-tui`, and `tests/pty_and_doctor.rs`.

### M3: Concurrent Runner & `ratatui` + `tui-term` Split-Pane TUI Dashboard (DONE)
- Implemented `src/event.rs`, `src/runner/mod.rs`, `src/ui/{mod,app,layout}.rs`, interactive `cage run` & `cage ui`, and `tests/concurrent_runner.rs`.

### M4: Cross-Platform OS Sandbox Layer (DONE)
- Implemented Linux Landlock `__sandbox-exec` trampoline & `/proc` process-tree guard (`src/sandbox/linux.rs`), macOS Seatbelt profile & guard (`src/sandbox/macos.rs`), Windows Win32 Job Object guard (`src/sandbox/windows.rs`), and `tests/sandbox_isolation.rs`.

### M5: Real-Time Conflict Radar & Automatic Post-Exit Verifier (DONE)
- Implemented `src/observer/conflict.rs`, `src/observer/verifier.rs`, TUI verify log modal (`v`) & conflict indicators, and `tests/observer_flow.rs`.

### M6: Race Mode, One-Click Accept/Merge & Desktop IDE Open (DONE)
- Implemented `cage race`, `cage accept` (merge & `--squash` & `--keep` + dirty main guard), `cage open`, TUI `o`/`m` action callbacks, and `tests/race_accept_open.rs`.

### M7: Polish, Clippy Zero Warnings, Bilingual Docs & CI/Release (DONE)
- Polished `cage --help` and subcommand option docs in `src/cli.rs`.
- Authored cross-linked `README.md` and `README_ZH.md` + `LICENSE` (MIT).
- Added `.github/workflows/ci.yml` (Linux/macOS/Windows) and `.github/workflows/release.yml` (4-target release packaging + SHA256 checksums + GitHub Releases).
- Verified `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings` (zero warnings), `cargo test` (51/51 passed), and `cargo build --release --locked` (`target/release/cage`, 3.3 MB).

### M8: Git Workspace Safety, Failure Rollback & Safe Defaults (DONE)
- **Implemented:**
  - `src/git/mod.rs`: Added `attached_branch()` rejecting detached HEAD; anchored `discover()` to the main worktree root for linked worktrees while rejecting nested invocations inside `.cage/worktrees/`.
  - `src/git/worktree.rs`: Refused `accept` on detached HEAD; auto-aborted/reset failed merge & squash conflicts to clean pre-merge state; changed `accept` default cleanup to winner-only (`--prune-others` to clear remaining tasks, `--keep` to preserve all); changed `clean` default to safe worktree/branch removal (`git branch -d` + pre-check before removing checkout, `--force` for destructive cleanup); tracked `hydrated_copies` in `WorktreeMetadata`, excluded hydrated copies from snapshots, and blocked auto-commit of untracked sensitive files (`.env*`, `*.pem`, `*.key`, `id_rsa`, etc.).
  - `src/config.rs`: Safe empty defaults for `hydrate.copy` and `hydrate.symlink` with commented `.cage.toml` template warnings.
  - `src/cli.rs` & `src/ui/*`: Added `--prune-others` CLI flag and TUI `p` toggle in `ConfirmAccept`; added startup failure rollback for `cage run` (while keeping failed runs/verifications for inspection).
  - Updated & expanded `tests/worktree_flow.rs` (12 tests) and `tests/race_accept_open.rs` (15 tests).
- **Verification:** `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings` (zero warnings), `cargo test` (66 passed, 0 failed).

### M9: Sandbox Boundary Tightening, Auto-Approve Policy & Cross-Platform/Adapter Fixes (DONE)
- **Implemented:**
  - `src/sandbox/mod.rs`: Narrowed shared `.git` write permissions from `refs`/`logs` to `refs/heads/cage` and `logs/refs/heads/cage`; added host-side `prepare_sandbox_paths()` pre-creating only controlled Git namespaces and selected adapter config dirs (never `$HOME`); added `should_auto_approve()` requiring `SandboxTier::OsFilesystem` or explicit `--unsafe-auto-approve`; added cross-platform `seatbelt_profile_filename()`.
  - `src/sandbox/linux.rs`: Byte-safe `WirePolicy` serialization/deserialization preserving non-UTF-8 Unix paths; `/proc/self/exe` fallback for non-UTF-8 trampoline paths; raw `OsString` program/args dispatch.
  - `src/sandbox/macos.rs`: Atomic sequence-numbered unique Seatbelt profile paths with driver-side queue/Drop cleanup and recursive `ps`-based descendant PID collection for `setsid()` children.
  - `src/git/worktree.rs`: Defended `sanitize_id()` against Windows reserved device names and dotted stems (`CON`, `nul`, `com1.txt`, etc.).
  - `src/config.rs` & `src/adapter/presets.rs`: Added `CLAUDE_CONFIG_DIR` default in `ClaudeAdapter`; added `{prompt}` placeholder and `prompt_flag` support in `CustomAdapter`.
  - `src/cli.rs`: Added `--unsafe-auto-approve` to `run` and `race` with stderr warning outside `OsFilesystem`.
  - Expanded unit tests & `tests/sandbox_isolation.rs` (including real Landlock enforcement verifying `cage/` commits pass while `main`/tags fail with permission denied).
- **Verification:** `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings` (zero warnings), `cargo test` (76 passed, 0 failed).

### M10: Committed+Uncommitted Conflict Radar, Managed Verify Lifecycle, Unix Signals & Atomic Persistence (DONE)
- **Implemented:**
  - `Cargo.toml`: Added authorized Unix-only `signal-hook = "0.3"` dependency.
  - `src/git/diff.rs`, `src/git/worktree.rs`, `src/observer/conflict.rs`: Recorded `base_commit` in `WorktreeMetadata`; added `changed_files_since()` combining `git diff --name-only -z <base>...HEAD` + `git status --porcelain`; upgraded `ConflictRadar` to `ConflictTarget` so conflicts & `Δ` counts stay accurate after agents commit.
  - `src/config.rs`, `src/observer/verifier.rs`, `src/runner/mod.rs`, `src/cli.rs`, `src/ui/mod.rs`: Added `[verify]` table (`command`, `timeout_secs = 300`) with legacy string compat + `--verify-timeout`; added process-group/Job-Object isolated verify runner with timeout, cancellation, and managed `VerifyHandle` joined in `TaskManager::terminate_all()`; rejected TUI `accept` immediately without blocking when target task is still running or verifying.
  - `src/runner/pty_worker.rs`, `src/runner/mod.rs`, `src/ui/mod.rs`, `src/cli.rs`: Added RAII `SignalShutdown` (`SIGTERM`/`SIGHUP`/`SIGINT`) across TUI and headless modes ensuring terminal restoration and full grandchild reaping.
  - `src/git/worktree.rs` & `src/sandbox/hydrate.rs`: Atomic temp-file + `fs::rename` metadata writes; `allocate_port_excluding()` skipping all active metadata ports and in-process reservations.
  - Expanded unit tests, `tests/observer_flow.rs` (9 tests), and `tests/worktree_flow.rs` (14 tests).
- **Verification:** `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings` (zero warnings), `cargo test` (88 passed, 0 failed).

### M11: TUI Practical Experience — Idle Status, Scrollback, Attach Keys/Paste & Diff View (DONE)
- **Implemented:**
  - `src/runner/mod.rs` & `src/ui/layout.rs`: Added neutral gray `TaskStatus::Idle` for dormant/existing worktrees loaded in `cage ui`.
  - `src/config.rs`, `src/runner/pty_worker.rs`, `src/cli.rs`: Configurable `scrollback` (default `4000` lines), non-blocking streaming sink for `--no-tui` preserving 100% of output lines & ANSI sequences beyond viewport height, and Normal-mode scrollback navigation (`PgUp`/`PgDn`/`Ctrl+u`/`Ctrl+d`/`G`/`End`) with live scroll offset indicator.
  - `src/ui/app.rs` & `src/ui/mod.rs`: Refactored Attach mode to detach exclusively on `Ctrl+]` (and legacy `Ctrl+5`), forwarding `Esc` (`0x1b`), `Alt+<char>`, `PageUp`/`PageDown`, `Home`/`End`, `Insert`/`Delete`, `F1`–`F12`, and `Event::Paste` with bracketed paste enable/disable in `TerminalGuard` (and panic hook) + prominent `[ATTACH | Ctrl+] to detach]` footer.
  - `src/git/diff.rs`, `src/ui/*`, `src/cli.rs`: Built-in `d` Diff comparison view powered by `git::diff::task_diff()` (committed + uncommitted + untracked, `--stat` + colored scrollable patch up to 256 KiB) loaded off the UI thread via `DashboardAction::LoadDiff`.
  - Added 12 new unit & integration tests (scrollback, 120-line headless streaming, large paste, key/paste encoding, Idle/Diff/Attach `TestBackend` rendering, stale-diff guard).
- **Verification:** `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings` (zero warnings), `cargo test` (100 passed, 0 failed).

### M12: Dead-Code Cleanup, MSRV Declaration, Bilingual Docs Alignment & Release Verification (DONE)
- **Implemented:**
  - `src/main.rs`, `src/ui/mod.rs`, `src/git/diff.rs`, `src/git/worktree.rs`: Replaced stale M4 trampoline comment, wired `AppEvent::Tick` heartbeat redraws, unified `diff_summary` with `task_diff`, removed unused `WorktreeEntry.head`, and replaced a Rust 1.91-only API for MSRV compatibility.
  - `Cargo.toml` & `.github/workflows/ci.yml`: Declared `rust-version = "1.89"` (aligned with `std::io::pipe()` + `ratatui 0.30.2` + `uuid 1.29.3`) and added an `msrv` CI job on `ubuntu-latest` (`toolchain: "1.89"`).
  - `README.md` & `README_ZH.md`: Synchronized explicit security threat model (Write Fence; no read/network isolation; trusted repos/prompts only), safe defaults (`hydrate.* = []`, `accept` winner-only + `--prune-others`, safe `clean` + `--force`, tier-gated auto-approval + `--unsafe-auto-approve`), `[verify]` table, `scrollback = 4000`, `CustomAdapter` `{prompt}`/`prompt_flag`, `IDLE` status, `d` Diff view, and `Ctrl+]` Attach detach / `Esc` passthrough.
- **Final Verification:**
  - `cargo fmt --all -- --check`: passed
  - `cargo clippy --all-targets -- -D warnings`: passed (0 warnings)
  - `cargo test`: **101 passed, 0 failed** (50 unit + 51 integration)
  - `cargo build --release --locked`: passed (`target/release/cage`, 3.5 MB)
  - `./target/release/cage --help` & `./target/release/cage doctor`: verified live

### M13: Cross-Process Task Lease Locks, Snapshot Leak Fixes & Windows Fast-Exit Race Fix (DONE)
- **Implemented:**
  - `src/git/worktree.rs`, `src/runner/mod.rs`, `src/cli.rs`: Added OS-level exclusive file lock `TaskLease` (`.cage/locks/<id>.lock` via Rust 1.89 `File::try_lock()`), held across PTY execution and `--verify` in `TaskManager`, `run_headless`, and `race`; enforced `ensure_task_idle()` before `accept`, `clean`, and `clean --force`; scoped `clean_all()` metadata/lock deletion strictly to snapshot-cleaned IDs to prevent concurrent spawn races.
  - `src/git/worktree.rs`: Persisted `hydrated_symlinks` alongside `hydrated_copies` in task metadata JSON (backward-compatible) and excluded both from auto-snapshot staging/commits; expanded sensitive-file guard to block newly introduced untracked, staged, added, renamed, and copied sensitive paths (not tracked in `base_commit`).
  - `src/sandbox/mod.rs`, `src/sandbox/windows.rs`, `src/runner/mod.rs`, `src/observer/verifier.rs`: Added cross-platform `is_windows_process_gone()` classification (`ERROR_INVALID_PARAMETER` / exited `GetExitCodeProcess`) and graceful no-op guard fallback on Windows fast-exit races without masking live permission/handle errors.
  - Added 12 new unit & integration tests across `src/` and `tests/{worktree_flow,race_accept_open}.rs`.
- **Verification:** `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings` (zero warnings), `cargo test` (113 passed, 0 failed).

### M14: Practical TUI, Race, Claude & Sandbox Config Bug Fixes (DONE)
- **Implemented:**
  - `src/ui/app.rs`: Required `ManagedTask::is_running()` before entering `InputMode::Attach` so exited tasks retaining PTY scrollback stay in `Normal` mode with a clear status hint.
  - `src/cli.rs`: Prechecked every race contender executable via `check_executable()` before creating any worktree, branch, or metadata.
  - `src/adapter/presets.rs`: Honored custom `CLAUDE_CONFIG_DIR` in `ClaudeAdapter::config_rw_paths()` without overwriting it in `extra_env`.
  - `src/sandbox/mod.rs`, `src/config.rs`, `src/cli.rs`: Added `resolve_config_rw_dir()` requiring absolute or `~/` paths and rejecting relative `rw_config_dirs` at both config load and sandbox preparation (preventing main-checkout pollution).
  - Added 6 new unit & integration tests across `src/` and `tests/race_accept_open.rs`.
- **Verification:** `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings` (zero warnings), `cargo test` (119 passed, 0 failed).

### M15: UX Consistency Polish, Docs Alignment & v0.1.0 Release Gates (DONE)
- **Implemented:**
  - `src/cli.rs`: Reused `config.scrollback` in `cage ui`.
  - `src/observer/conflict.rs` & `src/runner/mod.rs`: Filtered `hydrated_copies` and `hydrated_symlinks` out of `ConflictRadar` scans to prevent false cross-worktree conflicts.
  - `src/ui/layout.rs`, `src/ui/app.rs`, `src/ui/mod.rs`: Clamped `diff_scroll` and `verify_scroll` to rendered content bounds; expanded `q` quit confirmation to cover `Verifying` tasks; aligned `ConfirmAccept` popup wording with actual merge/prune behavior.
  - `src/runner/mod.rs`: Registered `signal_hook::flag::register_conditional_default` ahead of `register` so a second `SIGINT`/`SIGTERM`/`SIGHUP` immediately terminates if cleanup/git blocks.
  - `README.md` & `README_ZH.md`: Aligned `Disabled` tier wording (process-tree guard retained), snapshot/conflict/lease/signal docs, and explicit Known Limitations section.
  - Updated `PROGRESS.md` header and milestone log to M0 → M15.
- **Final v0.1.0 Release Verification:**
  - `cargo fmt --all -- --check`: passed
  - `cargo clippy --all-targets -- -D warnings`: passed (0 warnings)
  - `cargo test`: **122 passed, 0 failed** (62 unit + 60 integration)
  - `cargo build --release --locked`: passed (`target/release/cage`, 3.5 MB)
  - `./target/release/cage --help` & `./target/release/cage doctor`: verified live
