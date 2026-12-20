# Configuration

[git-cage](../../README.md) · [简体中文](../zh/configuration.md)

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
allow_unsafe_auto_approve = false
extra_rw_paths = []

[verify]
command = "cargo test"
timeout_secs = 300
sandbox = true
extra_rw_paths = []
```

- **Hydration is opt-in.** Both lists default to `[]`. Add repository-relative paths to `copy` for task-local copies or `symlink` for shared read-only assets. Under Landlock, external symlink targets remain read-only unless explicitly allowed. For Rust repos, keep a per-worktree build directory or point `CARGO_TARGET_DIR` to a writable task-local path.
- **Verification is optional and sandboxed by default.** Omit `[verify]` to skip automatic checks. Legacy top-level `verify = "cargo test"` is still supported (300 s timeout, `sandbox = true`). After a zero exit code, the background worker runs the command in the task directory via `sh -c` (or `cmd /C` on Windows). When `sandbox = true` and the host is at the `OS Filesystem` tier, `--verify` runs inside a write fence allowing only the worktree, private `.cage/tmp/<id>`, `[verify].extra_rw_paths`, and standard toolchain caches (`~/.cargo`, Go/npm/yarn/pnpm/pip/uv caches). Set `[verify].sandbox = false` or pass `--unsafe-verify` to disable verification sandboxing.
- **Local terminal logs** keep the newest `max_log_bytes` per task (4 MiB by default) in `.cage/logs/<id>.log` with Unix permissions `0600`, using amortized `O(N)` high-watermark compaction (shrinking to `max_log_bytes / 2` on overflow). Resumed runs append directly without synthetic separators. `cage ui` and `cage logs -f` tail logs incrementally and handle rollover cleanly.
- **Privacy** — Raw terminal output may contain sensitive text. Set `persist_logs = false` before running a task to disable new logs. Exit codes, killed state, and verification results still persist. Removing a task with `clean` or `accept` deletes its log and metadata.
- **Non-interactive auto-approve guard (`sandbox.allow_unsafe_auto_approve`):** Because workers run non-interactively in the background, built-in and custom agent adapters require auto-approval so they do not stall on permission prompts. Under `OS Filesystem` sandboxing (Linux Landlock / macOS Seatbelt), auto-approval is enabled automatically. On `Process Tree Only` hosts (such as Windows) or when sandboxing is disabled (`--no-sandbox` / `sandbox.disable = true`), Cage refuses to launch agent adapters unless you pass `--unsafe-auto-approve` or explicitly set `sandbox.allow_unsafe_auto_approve = true` in `.cage.toml`. Generic `-- <cmd...>` commands are unaffected.
- **Write allowlist extensions:** `extra_rw_paths` accepts absolute or repository-relative paths. Per-adapter `rw_config_dirs` requires absolute or `~/` paths (relative paths are rejected to prevent accidental writes inside the main checkout).
- **Task environment:** Every task receives `CAGE_TASK_ID` and `CAGE_PORT` (probed starting from `base_port`), plus `CAGE_RACE_AGENT` for multi-agent runs. Set `scrollback = 0` to disable scrollback buffering.

[Custom adapter example](adapters.md) · [Sandbox permissions](security.md)
