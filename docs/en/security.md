# Sandbox and limitations

[git-cage](../../README.md) · [简体中文](../zh/security.md)

> [!IMPORTANT]
> **Use trusted repositories and trusted prompts only.** The OS Filesystem tier provides a **Write Fence** against accidental agent and verification writes—it **does not isolate host filesystem reads or network egress**. Process Tree Only and Disabled provide no filesystem write fence (and `--unsafe-verify` / `[verify].sandbox = false` disables verification write fencing). Do not use `git-cage` to run untrusted/malicious code or adversarial prompts.

Run `cage doctor` to inspect your host’s capabilities.

| Platform or setting | Tier | Isolation & cleanup behavior |
| --- | --- | --- |
| **Linux** | OS Filesystem | Re-executes itself as `__sandbox-exec`, applies kernel Landlock rules (read and execute access to `/`, with write permissions listed below), and `exec`s the child. Cleanup walks descendants via `/proc` and signals the process group. Falls back to Process Tree Only if Landlock is unavailable. |
| **macOS** | OS Filesystem | Runs `/usr/bin/sandbox-exec` with a dynamically generated Seatbelt `.sb` profile stored under `.cage/tmp/` (mode `0600`) and paired by exact wrapped path. The RAII guard deletes its profile and terminates the process group. Falls back to Process Tree Only if unavailable. |
| **Windows** | Process Tree Only | Spawns detached `__worker` processes (`CREATE_NO_WINDOW \| CREATE_NEW_PROCESS_GROUP`) and assigns child processes to an anonymous Win32 Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, terminating the entire process tree on close so open handles don't block `git worktree remove`. No filesystem write fence. |
| `--no-sandbox` or `sandbox.disable = true` | Disabled | Skips the OS filesystem write fence while keeping the process-tree guard for clean shutdown and `cage stop` teardown. |

## Default write permissions

At the OS Filesystem tier, writable paths include the task worktree, the task's private temporary directory `.cage/tmp/<id>` (Unix `0700`, injected via `TMPDIR` / `TEMP` & `TMP`, excluding global `/tmp` and `/private/tmp`), selected adapter config dirs (for agent runs only, with standard toolchain caches for verification), configured `extra_rw_paths`, required devices, shared Git objects, the task's Git worktree metadata, and only that task's own `refs/heads/cage/<id>` + `logs/refs/heads/cage/<id>` directories (blocking writes to `main`, tags, sibling tasks' branches, `.git/HEAD`, `.git/config`, `.git/hooks`, and `.git/packed-refs`). Any grant that would expose the entire main checkout is skipped.

## Automatic approval

Cage enables automatic approval in the OS Filesystem tier (for Codex, Cage supplies the write fence while the adapter bypasses Codex's internal sandbox and prompts). In Process Tree Only or Disabled tiers, agent launches require explicit `--unsafe-auto-approve` or `sandbox.allow_unsafe_auto_approve = true` in `.cage.toml` so non-interactive background workers never hang on interactive confirmations. Generic `-- <cmd...>` commands are unaffected.

## Known limitations

- `git-cage` focuses exclusively on non-interactive streaming agent runs and does not host interactive native Agent TUIs or keyboard attachment.
- On Unix without cgroups, a grandchild process that calls `setsid()` to leave its process group and outlives a parent that exits normally may escape cleanup.
- On Windows, a brief window exists between process creation and Job Object assignment (fast-exiting commands during this window are handled cleanly without spurious errors).
- Narrow write grants for `.git/refs/heads/cage/<id>` target Git's standard `files` ref backend. The `reftable` ref backend is not specifically supported yet.
