# git-cage Development Progress

## Completed Milestones

### M0: Environment Check & Project Scaffold (DONE)
- Verified Linux WSL2 (`6.18.58.1`), `rustc 1.100.1`, `cargo 1.100.1`, `git 2.34.1`, `codex-cli 0.177.4`.
- Initialized Git repository, `Cargo.toml` (`name = "git-cage"`, `[[bin]] name = "cage"`), and module skeleton.
- Verified zero forbidden dependencies (`tokio`, `async-std`, `smol`, `git2`, `libgit2`).

### M1: CLI Skeleton, Git Worktree Management & Hydration (DONE)
- **Implemented:**
  - `src/config.rs`: `.cage.toml` deserialization, defaults, and idempotent `write_default_template`.
  - `src/git/mod.rs`: `RepoContext` discovery via `git rev-parse`, `run_git` wrapper, `current_branch`, idempotent `.git/info/exclude` injection (`.cage/`), `init_cage_dir`.
  - `src/git/worktree.rs`: `WorktreeMetadata`, `WorktreeEntry`, `create_worktree`, `list_worktrees`, `remove_worktree`, `clean_all`, metadata JSON persistence under `.cage/meta/`.
  - `src/git/diff.rs`: `status_porcelain`, `changed_files`, `diff_summary` (`git diff --shortstat`).
  - `src/sandbox/hydrate.rs`: recursive file/dir copy, cross-platform symlinks, loopback TCP `allocate_port`, `hydrate_worktree`.
  - `src/cli.rs`: Full `clap` command hierarchy (`doctor`, `init`, `spawn`, `run`, `race`, `ui`, `open`, `accept`, `clean`) with `init`, `spawn` (with rollback on error), and `clean` implemented.
  - `tests/worktree_flow.rs`: 5 end-to-end integration tests against real temp Git repos (including compiled `cage` binary checks).
- **Verification:** `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` all passed (5 unit tests + 5 integration tests = 10 passed, 0 failed). Zero AGENTS.md redline violations.

## Next Milestone
- **M2:** Host CLI probe (`adapter/probe.rs`), adapter abstraction & presets (`adapter/mod.rs`, `adapter/presets.rs`), minimal `SandboxTier` reporting in `sandbox/mod.rs` (for `doctor`), single-task PTY worker (`runner/pty_worker.rs`), `cage doctor`, and `--no-tui` single-task `cage run` + PTY ANSI/input/exit-code unit & integration tests.
