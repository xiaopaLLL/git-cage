# git-cage Development Progress

## Completed Milestones

### M0: Environment Check & Project Scaffold (DONE)
- **Environment verified:**
  - OS: Linux WSL2 (`6.18.58.1-microsoft-standard-WSL2`)
  - Rust: `rustc 1.100.1`, `cargo 1.100.1`, `clippy`, `rustfmt`
  - Git: `git 2.34.1`
  - Codex CLI: `codex-cli 0.177.4` (via nvm, model `gpt-6.3-astra`)
- **Project setup:**
  - Initialized Git repository on `main` branch.
  - Configured `Cargo.toml` (`name = "git-cage"`, `[[bin]] name = "cage"`, `[lib] name = "git_cage"`).
  - Locked compatible TUI/PTY crates: `tui-term 0.3.4`, `vt100 0.16.2`, `ratatui 0.30`, `crossterm 0.29`, `portable-pty 0.9`, plus `clap 4.6`, `anyhow`, `serde`, `serde_json`, `toml 1.2`, `which 8.0`, and target-gated `landlock 0.4` (Linux) / `windows-sys 0.101` (Windows).
  - Created full module skeleton (`cli`, `config`, `event`, `git/*`, `adapter/*`, `sandbox/*`, `runner/*`, `observer/*`, `ui/*`).
  - Verified zero forbidden dependencies (`tokio`, `async-std`, `smol`, `git2`, `libgit2`).
- **Verification:** `cargo check --all-targets`, `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` all passed.

## Next Milestone
- **M1:** CLI skeleton (`cli.rs`), `.cage.toml` config parsing (`config.rs`), native Git worktree lifecycle + `.git/info/exclude` injection (`git/*`), worktree hydration (`sandbox/hydrate.rs`), CLI commands `init` / `spawn` / `clean`, and end-to-end integration test `tests/worktree_flow.rs`.
