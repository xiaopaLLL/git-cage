[English](README.md) | [中文](README_ZH.md)

# git-cage

Run coding agents side by side in separate Git worktrees, compare their changes and checks, then merge the result you choose. The `cage` binary is synchronous, multithreaded Rust. It uses native `git worktree` and your Git configuration, with no `libgit2` or container runtime.

- Reuse `codex`, `claude` or `aider` on your PATH with zero cage configuration. Define a custom adapter or run any command after `--`.
- The host CLI manages authentication. Cage has no API key store and sends no telemetry.
- Each task gets `.cage/worktrees/<id>` and branch `cage/<id>`. Cage adds `.cage/` to `.git/info/exclude` once and never edits `.gitignore`.

## Security threat model

**Use trusted repositories and trusted prompts only.** The OS Filesystem tier provides a **Write Fence** against accidental agent writes. By default it protects the main checkout, host paths outside the write allowlist, and shared Git refs and reflogs outside the cage namespace, including `main` and tags. Tasks can write to `refs/heads/cage/` and `logs/refs/heads/cage/`, including other tasks’ branches.

Cage **does not isolate host filesystem reads or network egress**. Process Tree Only and Disabled provide no filesystem write fence. Verification commands run outside the agent sandbox. Do not use Cage to run untrusted or malicious code or adversarial prompts.

## Quick start

With Git and Rust 1.89+ installed, run these commands from the git-cage source checkout.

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
cage accept race-codex-1 --squash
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
| `run`, `race` | `--verify <command>`, `--verify-timeout <SECONDS>` | Override the check and its timeout independently. The default timeout is 300 seconds. |
| `run`, `race` | `--no-tui`, `--no-sandbox`, `--unsafe-auto-approve` | Skip the dashboard, skip the filesystem write fence, or enable agent auto-approval even without a write fence. |
| `ui` | — | Show saved worktrees with a neutral `IDLE` badge. Previous PTYs and check results are not restored. |
| `open <id>` | `--with <editor>` | Launch the given executable or try `cursor`, `code`, then `zed`. |
| `accept <id>` | `--squash`, `--keep`, `--prune-others` | Merge into the current branch. Use `--squash` for a single commit. |
| `clean` | `--id <id>`, `--force` | Clean one task by ID or all tasks if omitted. |

### Review and cleanup

`accept` requires a clean main checkout and refuses detached HEAD. It snapshots outstanding task changes, excluding recorded hydration copies and symlinks. The snapshot rejects untracked (`??`) sensitive files and newly staged additions, renames or copies whose sensitive paths were absent at `base_commit`. Examples include `.env`, `.env.*`, `*.pem`, `*.key` and `id_rsa`. On merge or squash conflicts Cage automatically aborts the operation and restores the main checkout.

After success, **only the accepted worktree and branch are removed**. Use `--keep` to retain all tasks or `--prune-others` to discard all tasks, including unsaved changes. These options are mutually exclusive.

`clean` uses `git worktree remove` and `git branch -d`, refusing dirty checkouts and unmerged branches. A squash can leave the original branch unmerged in Git’s history. **`--force` discards unmerged branches, local edits and untracked files.**

Task IDs retain lowercase ASCII letters, digits, `-` and `_` after lowercasing. Empty IDs become `task`. Reserved device names get a `task-` prefix.

With `--no-tui`, `run` streams PTY output. `race` prints a table and succeeds if at least one contender exits successfully and passes any configured check.

## Dashboard keys

| Mode | Keys | Action |
| --- | --- | --- |
| Normal | `j` / `↓`, `k` / `↑` | Select the next or previous task. |
| Normal | `i` / `Enter` | Attach to the selected live PTY. |
| Attached | `Ctrl+]` (also `Ctrl+5`) | Detach. The child receives `Esc`, `Ctrl+C`, Alt characters, F1–F12, navigation keys and paste (bracketed when requested by the child). |
| Normal | `PgUp` / `PgDn`, `Ctrl+u` / `Ctrl+d` | Scroll terminal history by 10 lines. `G` or `End` returns to live output. The default buffer holds 4,000 lines per task. |
| Normal | `d` | Open the colored Diff view with a `--stat` summary, committed and uncommitted changes since the task base, and a list of untracked paths. |
| Diff | `j` / `k`, ↓ / ↑, `PgUp` / `PgDn`, `Ctrl+u` / `Ctrl+d` | Scroll by line or by 10 lines. `g` or `Home` jumps to the top. `d` or `Esc` returns to the terminal. |
| Normal | `v` | Open the verification log. Scroll with `j`/`k` or arrows, jump to the top with `Home`, close with `v`, `q`, `Enter` or `Esc`. |
| Normal | `o` | Open the selected worktree in an editor. |
| Normal | `m` | Open the accept dialog. `m` or `Enter` merges, `s` squashes. In ConfirmAccept, `p` toggles pruning other tasks (off by default). |
| Normal | `q` / `Ctrl+C` | Quit. While tasks or verifications are running, `q` asks for confirmation (`y`, `q` or `Enter`). `Ctrl+C` quits immediately. |

Cancel either confirmation with `n` or `Esc`.

The attach footer reads `[ATTACH | Ctrl+] to detach]`. On Unix, `run`, `race` and `ui` start graceful shutdown on `SIGTERM`, `SIGHUP` or `SIGINT`. Cage restores the terminal when the dashboard is open and tears down guarded process trees. A second signal from this set terminates Cage immediately, which can interrupt cleanup.

## Configuration

`.cage.toml` lives at the repository root. The example shows the defaults plus an optional check and an example custom adapter for `cage run -a local -p "..."`. Put top-level keys before the tables.

```toml
base_port = 4000
scrollback = 4000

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
prompt_flag = "-p"
# args = ["run", "--input={prompt}"]
auto_approve_args = ["--yes"]
rw_config_dirs = []
```

- **Hydration is opt-in.** Both lists default to `[]`. Add repository-relative paths to `copy` for local copies or `symlink` for shared assets. Landlock keeps external symlink targets read-only unless separately granted write access. For Rust, use a per-worktree build directory or set `CARGO_TARGET_DIR` to a writable task-local path.
- **Verification is optional.** Omit `[verify]` to skip checks by default. The legacy top-level `verify = "cargo test"` replaces the entire table and uses 300 seconds. After a zero exit code, Cage runs the check in the task directory via `sh -c` or Windows `cmd /C` outside the agent sandbox.
- **Custom adapters** use `[adapters.<name>]` with a required `program`. Prompts are positional by default. `prompt_flag` precedes a supplied prompt. To control placement, replace `args` with the commented alternative. The `{prompt}` placeholder requires a prompt and takes precedence over `prompt_flag`. `auto_approve_args` follows the same tier rules as built-in flags.
- **Write access** can be extended globally with `extra_rw_paths` or per adapter with `rw_config_dirs`. Use absolute or repository-relative paths.
- **Task environment** includes `CAGE_TASK_ID` and `CAGE_PORT` (probed from `base_port`), plus `CAGE_RACE_AGENT` in races. Set `scrollback = 0` to disable terminal history.

## Architecture

```text
CLI -> TaskManager -> SandboxDriver -> PTY worker threads
                                         |
                                         v
                         in-thread vt100::Parser -> TerminalDirty --+
ConflictRadar (Git every 2 s) -----------> ConflictSnapshot --+-> AppEvent (mpsc)
Verifier (after success) ------------------------> VerifyFinished --+         |
                                                                              v
                                                                     ratatui / tui-term
```

Workers update a shared parser per PTY. The dashboard reads the parsed screen on redraw. Only lightweight events cross the channel. Every two seconds, ConflictRadar checks committed and uncommitted changes since each task’s base and flags paths changed in multiple worktrees. It excludes recorded hydration copies and symlinks.

Cross-process task leases at `.cage/locks/<id>.lock` prevent concurrent `accept` or `clean` operations on active tasks.

## Sandbox tiers

`cage doctor` reports host capability. Filesystem rules restrict writes. They do not isolate reads or network access.

| Platform or setting | Tier | Scope and cleanup |
| --- | --- | --- |
| Linux | OS Filesystem | Cage re-executes itself as `__sandbox-exec`, applies kernel Landlock and execs the command. `/` is read/execute by default. The main checkout is write-denied except for grants below. Cleanup recursively finds descendants via `/proc` and signals the process group. Without Landlock, falls back to Process Tree Only. |
| macOS | OS Filesystem | `/usr/bin/sandbox-exec` applies a generated Seatbelt `.sb` profile. The RAII guard removes the profile and terminates the process group. Falls back to Process Tree Only if the tool is unavailable. |
| Windows | Process Tree Only | An anonymous Win32 Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` terminates assigned processes and their descendants on close, releasing their worktree locks. No filesystem restrictions. |
| `--no-sandbox` or `sandbox.disable = true` | Disabled | Skips the OS filesystem write fence and keeps the process-tree guard for normal teardown and signal cleanup. |

The write allowlist includes the task worktree, temporary directories such as `/tmp`, adapter configuration paths, `extra_rw_paths`, required devices, Git objects, the task’s Git metadata and the cage refs and reflogs described above. Cage skips broad grants that would expose the entire main checkout.

**Auto-approval defaults to on only at the active OS Filesystem tier.** Cage passes `--full-auto` to Codex, `--dangerously-skip-permissions` to Claude and `--yes-always` to Aider. Process Tree Only and Disabled omit these flags by default. Use `--unsafe-auto-approve` on `run` or `race` to override this protection without adding a write fence.

## Known limitations

- On Unix without cgroups, a grandchild that calls `setsid()` to leave the process group and outlives a parent that exits naturally may escape cleanup.
- On Windows, a brief gap separates process creation from Job Object assignment. Cage handles fast exits during this gap without reporting a spurious failure.
- The narrow write grant for `.git/refs/heads/cage` targets Git’s standard `files` ref backend. Cage has no specific support for `reftable` yet.

[MIT License](LICENSE)
