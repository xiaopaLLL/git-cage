<div align="center">

# git-cage (`cage`)

**Run coding agents in parallel with Git worktrees and a terminal dashboard. No Docker required.**

Cage works with your local `codex`, `claude`, `aider`, `dsh`, `gemini`, `opencode` or a custom CLI.<br />
Follow each run, compare patches and merge from one dashboard without managing worktrees or switching terminals.

[![CI](https://github.com/xiaopaLLL/git-cage/actions/workflows/ci.yml/badge.svg)](https://github.com/xiaopaLLL/git-cage/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/xiaopaLLL/git-cage?display_name=tag&color=blue)](https://github.com/xiaopaLLL/git-cage/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)
[![Rust 1.89+](https://img.shields.io/badge/rust-1.89%2B-orange.svg)](https://www.rust-lang.org/)
[![Platforms](https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows-lightgrey.svg)](docs/en/security.md)

**[English](README.md) · [简体中文](README_ZH.md)**

<br />

![Three tasks run the same test suite in cage, followed by a patch comparison and a squash merge](assets/demo.gif)

<sub>Recorded with <code>cage 0.3.2</code> on Linux. The <a href="scripts/demo/README.md">agents are simulated locally</a>. Cage runs the tests and merges the selected patch.</sub>

</div>

---

## Overview

`git-cage` ships as a single multithreaded Rust binary. It manages worktrees with native `git worktree` and starts a background worker for each task. No persistent daemon is required.

- **Local CLIs** — Cage uses existing logins for agents on your `PATH`. Pass any command after `--`. Cage sends no telemetry.
- **Parallel runs** — Use `-a codex,claude` for two agents or `-a codex,codex` for two instances of the same agent.
- **Background tasks** — Tasks keep running when you close the dashboard. Use `cage ui` for live logs and `cage run -r <id>` for follow-ups.
- **Review and merge** — Cage flags files changed by multiple tasks. Run checks with `--verify` and compare patches before merging.
- **Sandboxing** — Linux and macOS can restrict writes with Landlock and Seatbelt. Windows manages the process tree only.

## Screenshots

<p align="center">
  <a href="assets/dashboard.png"><img width="49%" src="assets/dashboard.png" alt="Task dashboard" /></a>
  <a href="assets/compare.png"><img width="49%" src="assets/compare.png" alt="Patch comparison" /></a>
</p>

---

## Installation

### Latest published release

The installers on `main` download the latest [GitHub Release](https://github.com/xiaopaLLL/git-cage/releases/latest) by default. The source version can be newer. Use the development instructions below to get unreleased changes.

**Linux / macOS**

```sh
curl -fsSL https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.sh | sh
```

**Windows (PowerShell)**

```powershell
irm https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.ps1 | iex
```

The installer checks the SHA-256 checksum and reports the installed and active paths. Run `cage --version` to confirm which copy your shell uses.

### Development build from main (Rust 1.89+)

Set `CAGE_CHANNEL=main` to build the remote `main` branch with Cargo. Leave `CAGE_VERSION` unset. This works before a release is published.

```sh
curl -fsSL https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.sh | CAGE_CHANNEL=main sh
```

```powershell
$env:CAGE_CHANNEL = "main"
try { irm https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.ps1 | iex }
finally { Remove-Item Env:CAGE_CHANNEL }
```

See [Installation](docs/en/installation.md) for version pins, pre-built binaries, Cargo updates and troubleshooting multiple installations.

---

## Quick start

### 1. 30-second local smoke test (no agent account required)

In a trusted Git repository with at least one commit, try a local command in its own worktree.

```sh
cage doctor
cage run --name smoke --wait --plain --verify "git diff --check" -- git status --short --branch
cage show smoke
cage logs smoke --plain --tail 10
```

Look for `## cage/smoke/work` in the output and `PASS` in the `Verify` row. Your original checkout stays on its current branch. Preview the cleanup, then remove the example task.

```sh
cage clean --id smoke --dry-run
cage clean --id smoke
```

> [!TIP]
> You can run Cage without a configuration file. To customize the repository defaults, use `cage init --write-config` and review the generated [`.cage.toml`](docs/en/configuration.md).

### 2. Run multiple agents in parallel, compare their patches and merge

In the Rust project from the demo, give three agents the same task and test command. Use the comma-separated names of the [agent CLIs](docs/en/adapters.md) you have installed and signed in to. Each instance counts toward your provider’s usage limits.

> [!IMPORTANT]
> Agents run non-interactively with automatic approval. Check `cage doctor` first. On Windows and other `Process Tree Only` hosts, or with sandboxing disabled, Cage cannot restrict writes outside the worktree. Only use `--unsafe-auto-approve` if you trust the repository and prompt and accept this risk. [Sandbox details](docs/en/security.md)

**Linux / macOS with filesystem sandboxing**

```sh
cage run -a codex,claude,gemini --name ttl \
  -p "Expire cached entries after their TTL" \
  --verify "cargo test" \
  --ui
```

**Windows (PowerShell)**

```powershell
cage run -a codex,claude,gemini --name ttl -p "Expire cached entries after their TTL" --verify "cargo test" --ui --unsafe-auto-approve
```

With a fresh `ttl` prefix, Cage starts `ttl-codex`, `ttl-claude` and `ttl-gemini` from the same commit. In the `cage ui` dashboard, follow the three tasks through review and merge.

1. Switch tasks with `j` / `k` to follow each worker’s output. **Conflict Radar** flags `src/lib.rs` when several tasks edit it.
2. When an agent exits successfully, Cage runs `cargo test` in its worktree. Press `v` to inspect the result. In the demo, one patch still returns the cached value at the expiration deadline.
3. Press `D` to inspect a patch with untracked file previews, then `Esc` and `C` to compare the two passing tasks.
4. With a clean checkout on the target branch, press `m` to open the merge dialog. Press `Enter` to merge or `s` to squash.

You can also press `q` from the main view before merging and review from the shell. The workers keep running.

```sh
cage compare ttl-codex ttl-claude --stat
cage diff ttl-codex --include-untracked
cage logs ttl-gemini --plain --tail 20
```

If you need a follow-up, resume the task in its worktree. After a successful exit Cage reruns the saved check.

```sh
cage run -r ttl-codex -p "Add a test for a zero TTL" --wait
```

For manual edits, use `cage verify ttl-codex` to refresh a `STALE` result without invoking the agent. Once you have reviewed the patch and checked the target branch, squash-merge it from a clean checkout.

```sh
cage accept ttl-codex --squash
```

Cage removes the accepted task by default. The other two stay available. Run `cage clean --dry-run` to see what can be removed.

**Run the same agent three times.** Repeat the adapter name in `-a` to start independent instances.

```sh
cage run -a codex,codex,codex --name parser -p "Reduce allocations in the parser" --verify "cargo test" --ui
```

Cage numbers the tasks `parser-codex-1`, `parser-codex-2` and `parser-codex-3`. Use `cage list` to check the IDs if you have reused a prefix.

### 3. Run tasks in the background, follow logs, stop or resume with `-r`

For different prompts, run `cage run` once per task. Each command returns as soon as its worker starts. Open `cage ui` to watch both tasks together.

```sh
cage run -a codex --name tests -p "Cover empty inputs in the parser tests"
cage run -a claude --name docs -p "Document the public parser API"
cage ui
```

Press `q` in the main view to leave the dashboard. From any terminal in the repository you can follow the log, stop an active task or resume it once it has stopped.

```sh
# Follow live output in any terminal (Ctrl+C detaches without killing the worker)
cage logs docs -f

# To stop early, use another terminal or press Ctrl+C to leave the log first
cage stop docs

# Once idle, continue in the same worktree with the saved verification settings
cage run -r docs -p "Add an example for each public method"
```

---

## Command reference

Use `cage --version` (`-V`), `cage help <command>`, or `cage <command> --help` (`-h`).

See the [command reference](docs/en/commands.md) for options, task IDs, verification states, merge checks and troubleshooting. The [adapter guide](docs/en/adapters.md) covers the six built-in CLIs and custom commands.

---

## Dashboard keys (`cage ui`)

| Key | Action |
| --- | --- |
| `j` / `k` | Select a task |
| `d` / `D` | Inspect a patch / include untracked file previews |
| `C` | Choose another task to compare |
| `v` / `V` | View verification output / run the check again |
| `r` / `x` | Send a follow-up / stop a task |
| `m` | Open merge options, then `s` to squash |

See [all dashboard shortcuts](docs/en/dashboard.md) for log scrolling, patch navigation and confirmation dialogs.

---

## JSON Output & CI Automation

Use `--wait --json` to capture the final result. By default the command succeeds if at least one task succeeds. Add `--require-all` when every task must pass.

```sh
cage run -a codex,claude -p "Fix the parser tests" --verify "cargo test" --wait --require-all --json
```

See [JSON and CI](docs/en/automation.md) for output formats and exit codes.

---

## Configuration

Configuration is optional. To set a default check for this repository, add the following to `.cage.toml` at its root.

```toml
[verify]
command = "cargo test"
timeout_secs = 300
```

See [Configuration](docs/en/configuration.md) for task environments, log retention and writable paths.

---

## Architecture

Each task has its own `git worktree` and detached `__worker` process. The dashboard reads task metadata and logs from `.cage/`. See [Architecture](docs/en/architecture.md) for the process diagram and [Sandbox and limitations](docs/en/security.md) for platform-specific write permissions and process cleanup.

---

## Contributing & License

Issues and pull requests are welcome. See [AGENTS.md](AGENTS.md) for development guidelines and required checks, and the [changelog](CHANGELOG.md) for release history.

Released under the [MIT License](LICENSE).
