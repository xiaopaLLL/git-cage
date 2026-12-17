<div align="center">

# git-cage (`cage`)

**Zero-config, Docker-free Git worktree sandbox & TUI orchestrator for running coding agents in parallel.**

Run `codex`, `claude`, `aider`, `dsh`, `gemini`, `opencode`, or any custom CLI side by side in isolated worktrees—watch live PTYs, spot cross-branch file conflicts in real time, auto-verify with your test suite, inspect diffs, and squash-merge the winner in one keypress.

[![CI](https://github.com/xiaopaLLL/git-cage/actions/workflows/ci.yml/badge.svg)](https://github.com/xiaopaLLL/git-cage/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/xiaopaLLL/git-cage?display_name=tag&color=blue)](https://github.com/xiaopaLLL/git-cage/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)
[![Rust 1.89+](https://img.shields.io/badge/rust-1.89%2B-orange.svg)](https://www.rust-lang.org/)
[![Platforms](https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows-lightgrey.svg)](#sandbox-tiers--security-threat-model)

**[English](README.md) · [简体中文](README_ZH.md)**

<br />

![git-cage live demo: racing codex and claude in parallel worktrees with Landlock sandbox, conflict radar, auto-verification, diff view, and one-key squash merge](assets/demo.gif)

<sub>Real terminal capture of <code>cage race --agents codex,claude -p "Add TTL expiration" --verify "cargo test --lib"</code> under Linux Landlock.</sub>

</div>

---

## Why `git-cage`?

Running multiple coding agents on the same repository usually forces a bad trade-off: let them trample each other in one working tree, juggle manual `git worktree` shells, or wait on heavy Docker images and re-authenticate your CLIs inside containers.

`git-cage` is a **single synchronous, multithreaded Rust binary** built directly on native `git worktree` and OS-level sandboxing:

- **Zero-config host CLI reuse** — Cage finds six built-in agents on your `PATH` and reuses their existing logins. Cage requires no API keys and sends no telemetry. Configure other CLIs in `.cage.toml` or pass a command after `--`.
- **Instant worktree isolation** — Each task gets `.cage/worktrees/<id>`, branch `cage/<id>`, and a unique `CAGE_PORT`. Cage appends `.cage/` to `.git/info/exclude` once and **never touches `.gitignore`**.
- **OS-level filesystem write fence** — Uses Linux **Landlock** and macOS **Seatbelt** to block accidental writes to your main checkout, host paths outside the allowlist, and shared Git refs like `main` and tags (Windows provides Win32 Job Object process-tree cleanup).
- **Agent racing & auto-verification** — Launch `cage race --agents codex,claude` on the same prompt, run `--verify "cargo test"` automatically after exit, and compare winners side by side.
- **Real-time Conflict Radar & built-in Diff view** — Spots files modified across multiple worktrees every 2 seconds, previews colored diffs (`d`) and verification logs (`v`) inside the TUI, and merges or squashes (`m`) cleanly with automatic rollback on conflict.

### How it compares

| Capability | `git-cage` | Manual `git worktree` | Docker / Devcontainer |
| --- | :---: | :---: | :---: |
| Startup latency | **Instant (~ms)** | Instant | Seconds to minutes |
| Reuses host agent CLI auth | **Yes (zero config)** | Yes | Manual env/volume forwarding |
| Native Git SSH / GPG / global config | **Yes (native `git`)** | Yes | Extra host mounts |
| Filesystem write fence protecting `main` | **OS kernel (Linux/macOS)** | None | Container isolation |
| Live multi-agent TUI + scrollback + attach | **Built-in** | Manual tmux panes | Manual setup |
| Real-time cross-worktree conflict radar | **Built-in** | None | None |
| Agent racing + auto `--verify` + 1-key squash | **Built-in** | Manual scripts | Manual scripts |

---

## Screenshots

<table>
  <tr>
    <td width="50%">
      <img src="assets/dashboard.png" alt="Split-pane TUI dashboard with Conflict Radar and auto-verification" />
      <p align="center"><b>Split-Pane TUI + Conflict Radar + Auto-Verify</b><br /><sub>Live PTY streaming, Landlock tier status, shared-file conflict alerts, and automatic test badges.</sub></p>
    </td>
    <td width="50%">
      <img src="assets/diff-view.png" alt="Built-in colored Diff view inside git-cage TUI" />
      <p align="center"><b>Built-in Colored Diff View (<code>d</code>)</b><br /><sub>Inspect <code>--stat</code> summary, committed + uncommitted hunks, and untracked files before merging.</sub></p>
    </td>
  </tr>
</table>

---

## Installation

### Pre-built binaries (recommended)

Download the archive and SHA-256 checksum for your platform from the [GitHub Releases](https://github.com/xiaopaLLL/git-cage/releases) page:

- **Linux (`x86_64-unknown-linux-gnu`)**: `cage-x86_64-unknown-linux-gnu.tar.gz`
- **macOS Apple Silicon (`aarch64-apple-darwin`)**: `cage-aarch64-apple-darwin.tar.gz`
- **macOS Intel (`x86_64-apple-darwin`)**: `cage-x86_64-apple-darwin.tar.gz`
- **Windows (`x86_64-pc-windows-msvc`)**: `cage-x86_64-pc-windows-msvc.zip`

Extract `cage` (`cage.exe` on Windows) to a directory on your `PATH`.

### Install with Cargo (Rust 1.89+)

```sh
cargo install --git https://github.com/xiaopaLLL/git-cage --tag v0.2.0 --locked
```

### Build from source

```sh
git clone https://github.com/xiaopaLLL/git-cage.git
cd git-cage
cargo install --path . --locked
```

---

## Quick start

### 1. 30-second local smoke test (no agent account required)

In any Git repository with at least one commit:

```sh
cage doctor
cage init --write-config
cage run --name smoke --no-tui -- git status --short --branch
cage list --json
cage logs smoke --tail 10
cage clean --id smoke
```

> [!TIP]
> Before merging tasks later, commit the newly created `.cage.toml` (or add it to `.git/info/exclude`) so your main checkout stays clean.

### 2. Race two coding agents and merge the winner

In a project with `codex` and `claude` installed and authenticated:

```sh
cage race --agents codex,claude \
  -p "Add a regression test for empty input" \
  --verify "cargo test"
```

Inside the TUI dashboard:
1. Watch both agents stream live output while **Conflict Radar** flags overlapping file edits.
2. Wait for automatic `--verify` badges (`[PASS]` / `[FAIL]`).
3. Press `j` / `k` to compare contenders, `d` to inspect colored diffs, `v` for verification logs, or `o` to open a worktree in Cursor / VS Code / Zed.
4. Press `m` to merge or squash-merge (`s`) directly from the dashboard—or press `q` and merge from the CLI:

```sh
cage open race-codex-1
cage accept race-codex-1 --squash
```

### 3. Run a single agent in an isolated worktree

```sh
cage run --base HEAD -a codex --name docs -p "Document the public API"
```

---

## Command reference

Use `cage --version` (`-V`), `cage help <command>`, or `cage <command> --help` (`-h`).

| Command | Arguments and options | Behavior |
| --- | --- | --- |
| `doctor` | — | Check Git, agents, editors, and the host sandbox tier. |
| `init` | `--write-config` | Prepare `.cage/`. With `--write-config`, creates a default `.cage.toml` if absent. |
| `spawn <name>` | `--base <ref>` | Create and hydrate a worktree from `HEAD` or `<ref>` without launching an agent. |
| `run` | `-a, --agent <name>`, `-p, --prompt <text>`, `--name <id>`, `--base <ref>`, `-- <cmd...>` | Create a task from `HEAD` or a chosen revision. Pass extra agent arguments after `--` or supply a raw command without an agent. The default ID is `run-<Unix ms>`. |
| `resume <id>` | `-a, --agent <name>`, `-p, --prompt <text>`, `-- <args...>` | Reuse the task's worktree, branch, port and local edits. Use the saved adapter or override it with `-a`. |
| `race` | `--agents <a,b,...>`, `-p, --prompt <text>` | Requires at least one adapter and a shared prompt. IDs are `race-<agent>-<index>` starting at 1. |
| `run`, `resume`, `race` | `--verify <command>`, `--verify-timeout <SECONDS>` | Override verification command and timeout independently (default: 300 s). |
| `run`, `resume`, `race` | `--no-tui`, `--no-sandbox`, `--unsafe-auto-approve` | Stream headless output, skip the OS filesystem write fence, or enable agent auto-approval without a write fence. |
| `list` | `--json` | Show task IDs, agents, state, branches, ports, verification results and change counts as a table or JSON. |
| `diff <id>` | `--stat` | Show changes since the task's base commit. Use `--stat` for just statistics and untracked paths. |
| `logs <id>` | `--tail N` | Print saved terminal output, optionally limited to the last N lines. |
| `ui` | — | Reopen saved tasks with ANSI terminal history, exit status and verification results. Press `r` to resume a session. |
| `open <id>` | `--with <editor>` | Launch the specified editor or auto-detect `cursor`, `code`, then `zed`. |
| `accept <id>` | `--squash`, `--keep`, `--prune-others` | Merge into the current branch (`--squash` creates a single commit). |
| `clean` | `--id <id>`, `--force` | Clean one task by ID, or all tasks when omitted. |

### Inspect and resume a task

After the `docs` task exits, inspect its changes and continue in the same worktree.

```sh
cage list
cage diff docs --stat
cage logs docs --tail 30
cage resume docs -p "Add an example for each public method"
```

`cage run --base <ref>` accepts a branch, tag or commit. Resume uses the existing checkout and asks the agent CLI to restore its own session. For tasks created with `spawn` or raw passthrough, supply an adapter or run another command, such as `cage resume <id> -- git status`.

### Built-in adapters

| Adapter | Auto-approval flag | Resume behavior |
| --- | --- | --- |
| `codex` | `--dangerously-bypass-approvals-and-sandbox` | `resume --last --include-non-interactive` or `exec resume --last` with a prompt |
| `claude` | `--dangerously-skip-permissions` | `--continue` |
| `aider` | `--yes-always` | `--restore-chat-history` |
| `dsh` | `--approval-policy never` for headless prompts | Pass `-- --resume <session-id>` interactively or `-p <text> -- --session-id <session-id>` |
| `gemini` | `--approval-mode yolo` | `--resume latest` |
| `opencode` | `--auto` | `--continue` |

Cage enables these flags by default only under its OS Filesystem sandbox. Use the CLI for `dsh` resumes because the dashboard shortcut cannot supply a session ID.

### Review, snapshots, and cleanup safety

- **`accept` safety rails:** Requires a clean main checkout and refuses detached `HEAD`. Before merging, Cage snapshots outstanding task changes while excluding recorded hydration copies and symlinks. Snapshots automatically refuse untracked (`??`) sensitive files and newly staged additions, renames, or copies whose sensitive paths were absent at `base_commit` (e.g., `.env`, `.env.*`, `*.pem`, `*.key`, `id_rsa`). The exact names `.env.example`, `.env.sample` and `.env.template` are exempt. On merge or squash conflicts, Cage aborts and restores the main checkout cleanly.
- **Selective cleanup by default:** After a successful `accept`, **only the accepted worktree and branch are removed**. Pass `--keep` to retain all tasks, or `--prune-others` to discard all tasks (including unsaved edits). The two flags are mutually exclusive. With `--prune-others`, Cage checks all task leases before taking a snapshot or merging.
- **Safe `clean`:** Uses `git worktree remove` and `git branch -d`, refusing dirty checkouts and unmerged branches (note that a squash merge leaves the original branch unmerged in Git history). **`--force` discards unmerged branches, local edits, and untracked files.**
- **Task IDs & headless mode:** IDs are lowercased and keep ASCII letters, digits, `-`, and `_` (empty IDs become `task`; Windows reserved device names get a `task-` prefix). With `--no-tui`, `run` streams PTY output live, and `race` prints a summary table (exiting 0 if at least one contender exits 0 and passes verification).

---

## Dashboard keys

| Mode | Keys | Action |
| --- | --- | --- |
| Normal | `j` / `↓`, `k` / `↑` | Select next or previous task. |
| Normal | `r` | Resume the selected idle or exited task in place. Press `i` to attach once running. |
| Normal | `c` | Clean the selected task. Toggle force with `f` to discard dirty or unmerged changes. Confirm with `c` or `Enter`. The dashboard stays open and refreshes conflicts. |
| Normal | `i` / `Enter` | Attach to the selected live PTY. |
| Attached | `Ctrl+]` (also `Ctrl+5`) | Detach. Forwards `Esc`, `Ctrl+C`, Alt chars, F1–F12, navigation keys, and bracketed paste to the child. |
| Normal | `PgUp` / `PgDn`, `Ctrl+u` / `Ctrl+d` | Scroll terminal history by 10 lines (`G` / `End` jumps back to live output; default buffer: 4,000 lines). |
| Normal | `d` | Open colored Diff view (`--stat`, committed + uncommitted changes since base, and untracked paths). |
| Diff | `j` / `k`, `↓` / `↑`, `PgUp` / `PgDn`, `Ctrl+u` / `Ctrl+d` | Scroll by 1 or 10 lines (`g` / `Home` top; `d` / `Esc` back to terminal). |
| Normal | `v` | Open verification log (`j`/`k`/arrows scroll, `Home` top, `v`/`q`/`Enter`/`Esc` close). |
| Normal | `o` | Open the selected worktree in your desktop editor. |
| Normal | `m` | Open the Accept dialog (`m`/`Enter` merge, `s` squash, `p` toggle pruning other tasks). |
| Normal | `q` / `Ctrl+C` | Quit (`q` asks for confirmation while tasks or verifications are running; `Ctrl+C` exits immediately). |

Cancel confirmation modals with `n` or `Esc`. While attached, the footer displays `[ATTACH | Ctrl+] to detach]`. On Unix, `run`, `resume`, `race`, and `ui` handle `SIGTERM`, `SIGHUP`, and `SIGINT` gracefully—restoring the terminal and reaping guarded process trees (a second signal terminates immediately).

---

## Configuration

Create `.cage.toml` at the repository root (or run `cage init --write-config`). Place top-level keys before tables:

```toml
base_port = 4000
scrollback = 4000
persist_logs = true
max_log_bytes = 4194304

[hydrate]
copy = []
symlink = []

[sandbox]
disable = false
extra_rw_paths = []

[verify]
command = "cargo test"
timeout_secs = 300

[adapters.local]
program = "my-agent"
args = ["run"]
resume_args = ["resume", "--last"]
prompt_flag = "-p"
auto_approve_args = ["--yes"]
rw_config_dirs = []
```

- **Hydration is opt-in.** Both lists default to `[]`. Add repository-relative paths to `copy` for task-local copies or `symlink` for shared read-only assets. Under Landlock, external symlink targets remain read-only unless explicitly allowed. For Rust repos, keep a per-worktree build directory or point `CARGO_TARGET_DIR` to a writable task-local path.
- **Verification is optional.** Omit `[verify]` to skip automatic checks. Legacy top-level `verify = "cargo test"` is still supported (300 s timeout). After a zero exit code, Cage runs the command in the task directory via `sh -c` (or `cmd /C` on Windows) outside the agent sandbox.
- **Local terminal logs** keep the newest `max_log_bytes` per task (4 MiB by default) in `.cage/logs/<id>.log` with Unix permissions `0600`. Resume appends output. `cage ui` replays ANSI history in a scrollable view. Only a live PTY accepts input.
- **Privacy** — Raw terminal output may contain sensitive text. Set `persist_logs = false` before running a task to disable new logs. Exit codes and verification results still persist. Removing a task with `clean` or `accept` deletes its log and metadata.
- **Write allowlist extensions:** `extra_rw_paths` accepts absolute or repository-relative paths; per-adapter `rw_config_dirs` requires absolute or `~/` paths (relative paths are rejected to prevent accidental writes inside the main checkout).
- **Task environment:** Every task receives `CAGE_TASK_ID` and `CAGE_PORT` (probed starting from `base_port`), plus `CAGE_RACE_AGENT` during `race`. Set `scrollback = 0` to disable scrollback buffering.

### Custom adapter template

The `[adapters.local]` example above assumes a CLI named `my-agent` with `run` and `resume --last` commands. For `zcode`, `pi`, `agy` or an internal tool, set `program` to its executable and replace the example arguments with those supported by that CLI. Each array element is one argument.

```sh
cage run -a local --name review -p "Review the parser"
cage resume review
```

Set nonempty `resume_args` to enable resume. These replace `args` on resume. Prompts are positional by default. Set `prompt_flag` to precede the prompt, or place `{prompt}` in either argument list to require a prompt at that position. For dashboard `r`, use `resume_args` that work without a prompt. Cage applies the same sandbox policy to `auto_approve_args` as for built-in agents.

---

## Architecture

```mermaid
flowchart LR
    CLI["CLI (clap)"] --> TM["TaskManager"]
    TM --> SD["SandboxDriver<br/>(Landlock / Seatbelt / Job Object)"]
    SD --> PTY["PTY Worker Threads<br/>(in-thread vt100::Parser)"]
    PTY -->|"TerminalDirty / ProcessExited"| BUS["AppEvent (mpsc)"]
    CR["ConflictRadar<br/>(Git poll every 2s)"] -->|"ConflictSnapshot"| BUS
    VER["Verifier<br/>(post-exit test runner)"] -->|"VerifyFinished"| BUS
    BUS --> UI["TUI Dashboard<br/>(ratatui + tui-term)"]
```

- **Zero async runtime, zero `libgit2`:** Pure `std::thread` + `std::sync::mpsc` + `Arc<Mutex<T>>` with native `git` subprocesses.
- **Non-blocking TUI:** Each PTY worker thread parses ANSI bytes into its own `vt100::Parser` in place and sends only a lightweight `TerminalDirty` notification to the UI thread.
- **Accurate Conflict Radar:** Polls committed and uncommitted changes since each task's `base_commit` (excluding recorded hydration copies and symlinks) and flags overlapping paths across active worktrees.
- **Cross-process task leases:** Exclusive OS file locks at `.cage/locks/<id>.lock` prevent concurrent `accept` or `clean` operations while a task or verification is active.

---

## Sandbox tiers & security threat model

> [!IMPORTANT]
> **Use trusted repositories and trusted prompts only.** The OS Filesystem tier provides a **Write Fence** against accidental agent writes—it **does not isolate host filesystem reads or network egress**. Process Tree Only and Disabled provide no filesystem write fence, and `--verify` commands run outside the agent sandbox. Do not use `git-cage` to run untrusted/malicious code or adversarial prompts.

Run `cage doctor` to inspect your host's active tier:

| Platform or setting | Tier | Isolation & cleanup behavior |
| --- | --- | --- |
| **Linux** | OS Filesystem | Re-executes itself as `__sandbox-exec`, applies kernel Landlock rules (`/` read/execute; main checkout write-denied except narrow grants below), and `exec`s the child. Cleanup walks descendants via `/proc` and signals the process group. Falls back to Process Tree Only if Landlock is unavailable. |
| **macOS** | OS Filesystem | Runs `/usr/bin/sandbox-exec` with a dynamically generated Seatbelt `.sb` profile. The RAII guard deletes the profile and terminates the process group. Falls back to Process Tree Only if unavailable. |
| **Windows** | Process Tree Only | Assigns child processes to an anonymous Win32 Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, terminating the entire process tree on close so open handles don't block `git worktree remove`. No filesystem write fence. |
| `--no-sandbox` or `sandbox.disable = true` | Disabled | Skips the OS filesystem write fence while keeping the process-tree guard for clean shutdown and signal teardown. |

**Default write allowlist (OS Filesystem tier):** the task worktree, temporary directories (e.g., `/tmp`), selected adapter config dirs, configured `extra_rw_paths`, required devices, shared Git objects, the task's Git worktree metadata, and the `refs/heads/cage/` + `logs/refs/heads/cage/` namespaces (protecting `main` and tags; tasks can still write within the `cage/` ref namespace). Any grant that would expose the entire main checkout is skipped.

**Auto-approval** is enabled by default only in the OS Filesystem tier. For Codex, Cage supplies the write fence while the adapter bypasses Codex’s own sandbox and approval prompts. With Process Tree Only or Disabled, `--unsafe-auto-approve` explicitly enables approval flags without adding a write fence.

---

## Known limitations

- On Unix without cgroups, a grandchild process that calls `setsid()` to leave its process group and outlives a parent that exits normally may escape cleanup.
- On Windows, a brief window exists between process creation and Job Object assignment (fast-exiting commands during this window are handled cleanly without spurious errors).
- Narrow write grants for `.git/refs/heads/cage` target Git's standard `files` ref backend; the `reftable` ref backend is not specifically supported yet.

---

## Contributing & License

Issues and pull requests are welcome! See [AGENTS.md](AGENTS.md) for architecture boundaries, engineering constraints, and required pre-commit checks (`cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test`).

Released under the [MIT License](LICENSE).
