[English](README.md) | [中文](README_ZH.md)

# git-cage

Run coding agents side by side in separate Git worktrees, compare their changes and checks, then merge the result you choose. The `cage` binary is synchronous, multithreaded Rust. It uses native `git worktree` and your Git configuration, with no `libgit2` or container runtime.

- Reuse `codex`, `claude` or `aider` on your PATH with zero cage configuration. Define a custom adapter or run any command after `--`.
- The host CLI manages authentication. Cage has no API key store and sends no telemetry. Check the file-copy defaults below before running a task.
- Each task gets `.cage/worktrees/<id>` and branch `cage/<id>`. Cage adds `.cage/` to `.git/info/exclude` once and never edits `.gitignore`.

## Quick start

With Git and stable Rust installed, run these commands from the git-cage source checkout.

```sh
cargo build --release --locked
cargo install --path . --locked
```

In a project with at least one commit, try a local command first. This example needs no agent account.

```sh
cage doctor
cage init --write-config
cage run --name smoke --no-tui -- git status --short --branch
cage clean --id smoke
```

Before merging, commit or locally exclude the new `.cage.toml` so the main checkout is clean. In a Rust project with Codex and Claude installed and authenticated, compare two implementations.

```sh
cage race --agents codex,claude -p "Add a regression test for empty input" --verify "cargo test"
```

Wait for the checks, then press `q`. If you prefer the first result, inspect it in your editor and accept it. Keep the other result until you finish reviewing it.

```sh
cage open race-codex-1
cage accept race-codex-1 --squash --keep
cage clean --id race-codex-1
```

For a single agent, try `cage run -a codex --name docs -p "Document the public API"`.

## Command reference

Use `cage --version` (`-V`), `cage help <command>` or `cage <command> --help` (`-h`).

| Command | Arguments and options | Behavior |
| --- | --- | --- |
| `doctor` | — | Check Git, agents, editors and the host sandbox tier. |
| `init` | `--write-config` | Prepare `.cage/`. The flag creates a default config if absent. |
| `spawn <name>` | `--base <ref>` | Create and hydrate a worktree from `HEAD` or the given revision without launching an agent. |
| `run` | `-a, --agent <name>`, `-p, --prompt <text>`, `--name <id>`, `-- <cmd...>` | Select an adapter or supply a command. With a named agent, arguments after `--` are appended. The prompt is optional. The default ID is `run-<Unix milliseconds>`. |
| `race` | `--agents <a,b,...>`, `-p, --prompt <text>` | Requires at least one adapter and a shared prompt. IDs are `race-<agent>-<index>`, starting at 1. |
| `run`, `race` | `--verify <command>`, `--no-tui`, `--no-sandbox` | Override the configured check, skip the dashboard or disable the sandbox, respectively. |
| `ui` | — | Show saved worktrees. Previous PTY sessions and check results are not restored. |
| `open <id>` | `--with <editor>` | Launch the given executable or try `cursor`, `code`, then `zed`. |
| `accept <id>` | `--squash`, `--keep` | Merge into the current branch. Squash creates one commit. Keep preserves all tasks. |
| `clean` | `--id <id>`, `--force` | Remove all task worktrees and branches, or just the specified task. Force discards local changes and untracked files. |

**Review before accepting.** Cage requires a clean main checkout and snapshots outstanding task changes with `git add -A` and a commit. By default a successful merge **force-removes all cage worktrees and branches**, including other contenders with unsaved changes. Use `--keep` to defer cleanup. Even without `--force`, `clean` deletes unmerged task branches once their worktrees are removed.

Cage lowercases task IDs, keeps only ASCII letters, digits, `-` and `_`, and uses `task` if nothing remains.

With `--no-tui`, `run` prints the final terminal screen. `race` prints a table and succeeds if at least one contender exits successfully and passes any configured check.

## Dashboard keys

| Mode | Keys | Action |
| --- | --- | --- |
| Normal | `j` / `↓`, `k` / `↑` | Select the next or previous task. |
| Normal | `i` / `Enter` | Attach to the selected live PTY. |
| Attached | `Esc` / `Ctrl+]` (also `Ctrl+5`) | Detach. Other input, including `Ctrl+C`, goes to the task. |
| Normal | `v` | Open the verification log. Scroll with `j`/`k` or arrows, jump to the top with `Home`, close with `v`, `q`, `Enter` or `Esc`. |
| Normal | `o` | Open the selected worktree in an editor. |
| Normal | `m` | Open the accept dialog. `m` or `Enter` merges, `s` squashes. Both clean all tasks on success. |
| Normal | `q` / `Ctrl+C` | Quit. With running tasks, `q` asks for confirmation (`y`, `q` or `Enter`). `Ctrl+C` quits immediately. |

Cancel either confirmation with `n` or `Esc`.

## Configuration

`.cage.toml` lives at the repository root. The example shows the defaults plus an optional check and an example custom adapter for `cage run -a local -p "..."`. Put top-level keys before the tables.

```toml
base_port = 4000         # Start probing loopback ports at this value plus the task slot.
verify = "cargo test"    # Optional. Omit to skip verification by default.

[hydrate]
copy = [".env", ".env.local"]                 # Copy existing paths from the main checkout.
symlink = ["node_modules", ".venv", "target"] # Share existing paths by symlink.

[sandbox]
disable = false
extra_rw_paths = []      # Additional writable paths, relative to the repo root or absolute.

[adapters.local]         # Replace local with your adapter name.
program = "my-agent"     # Required executable.
args = ["run"]           # Fixed arguments precede approval flags and the prompt.
auto_approve_args = ["--yes"] # Omitted when sandboxing is disabled.
rw_config_dirs = []      # Additional writable paths for this adapter only.
```

Set `copy = []` if the environment files contain secrets you want to keep out of task copies. A symlink shares its target and grants no extra write access. Tasks receive `CAGE_TASK_ID` and `CAGE_PORT`, plus `CAGE_RACE_AGENT` in races.

Verification runs only after exit code zero, in the task directory via `sh -c` or Windows `cmd /C` **outside the agent sandbox**. Review repository checks before running them.

## Architecture

```text
CLI -> TaskManager -> SandboxDriver -> PTY worker threads
                                         |
                                         v
                         in-thread vt100::Parser -> TerminalDirty --+
ConflictRadar (git status every 2 s) -----------> ConflictSnapshot --+-> AppEvent (mpsc)
Verifier (after success) ------------------------> VerifyFinished --+         |
                                                                              v
                                                                     ratatui / tui-term
```

Workers update a shared parser per PTY. The dashboard reads the parsed screen on redraw. Only lightweight events cross the channel. ConflictRadar flags paths changed in multiple worktrees.

## Sandbox tiers

`cage doctor` reports host capability. Filesystem rules restrict writes. They do not isolate reads or network access.

| Platform or setting | Tier | Scope and cleanup |
| --- | --- | --- |
| Linux | OS Filesystem | Cage re-executes itself as `__sandbox-exec`, applies kernel Landlock and execs the command. `/` is read/execute by default. The main checkout is write-denied except for grants below. Cleanup recursively finds descendants via `/proc` and signals the process group. Without Landlock, falls back to Process Tree Only. |
| macOS | OS Filesystem | `/usr/bin/sandbox-exec` applies a generated Seatbelt `.sb` profile. The RAII guard removes the profile and terminates the process group. Falls back to Process Tree Only if the tool is unavailable. |
| Windows | Process Tree Only | An anonymous Win32 Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` terminates assigned processes and their descendants on close, releasing their worktree locks. No filesystem restrictions. |
| `--no-sandbox` or `sandbox.disable = true` | Disabled | Skips sandbox wrapping and process-tree guards. Omits agent auto-approval flags. |

Filesystem grants cover the task worktree, temporary directories including `/tmp`, adapter config paths, `extra_rw_paths`, required device paths and `.git/{worktrees/<id>,objects,refs,logs}`. Cage skips broad grants that would cover the entire main checkout.

**Process Tree Only still enables auto-approval.** Unless disabled, cage passes `--full-auto` to Codex, `--dangerously-skip-permissions` to Claude and `--yes-always` to Aider. Use trusted commands and repositories.

[MIT License](LICENSE)
