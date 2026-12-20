# Dashboard shortcuts

[git-cage](../../README.md) · [简体中文](../zh/dashboard.md)

`cage ui` and `cage run ... --ui` always load **every task** in `.cage/meta/` and sync cross-terminal task creation, state transitions (`RUN` / `VER` / `OK` / `ERR` / `KILL` / `IDLE`), and cleanups automatically.

| View / Modal | Keys | Action |
| --- | --- | --- |
| Terminal | `j` / `↓`, `k` / `↑` | Select next or previous task (auto-tails `.cage/logs/<id>.log` at the real pane size). |
| Terminal | `PgUp` / `PgDn`, `Ctrl+u` / `Ctrl+d` | Scroll terminal history by 10 lines. Use `G` or `End` to jump to live output. The default buffer holds 4,000 lines. |
| Terminal | `r` | Open the **Follow-up Prompt** modal (UTF-8 editing & bracketed paste. `Enter` dispatches a detached background worker, `Esc` cancels). |
| Terminal | `x` | Open the **Confirm Stop** modal for the selected active (`RUN`/`VER`) task (`x`/`y`/`Enter` stops via stop sentinel, `n`/`Esc` cancels). |
| Terminal | `d` | Open colored Diff view (`--stat`, committed + uncommitted changes since base, and untracked paths). |
| Terminal | `D` | Open Diff view with untracked files included. Read-only preview (sensitive and hydrated paths skipped, safe binary/symlink summaries, 64 KiB per-file and 256 KiB total caps). |
| Diff | `j` / `k`, `↓` / `↑`, `PgUp` / `PgDn`, `Ctrl+u` / `Ctrl+d` | Scroll by 1 or 10 lines (`g` / `Home` top, `G` / `End` bottom. `n` / `]` next section, `N` / `[` previous section. `d` / `Esc` back to terminal. `D` toggles untracked files). |
| Terminal | `v` | Open verification log (`j`/`k`/arrows scroll, `Home` top, `v`/`q`/`Enter`/`Esc` close). |
| Terminal | `V` | Re-run verification asynchronously for the selected idle task (active tasks are refused with a status message). The reply stays bound to that task. |
| Terminal | `C` | Open the Compare picker for the selected task vs another task (`j`/`k`/arrows select, `Enter`/`C` confirms, `q`/`Esc` cancels. Requires at least two tasks). |
| Compare | `j` / `k`, `↓` / `↑`, `PgUp` / `PgDn`, `Ctrl+u` / `Ctrl+d` | Scroll by 1 or 10 lines (`g` / `Home` top, `G` / `End` bottom. `n` / `]` next section, `N` / `[` previous section. `C` / `Esc` back to terminal). |
| Terminal | `o` | Open the selected worktree in your desktop editor. |
| Terminal | `m` | Open the Accept dialog (`m`/`Enter` merge, `s` squash, `p` toggle pruning other tasks). |
| Terminal | `c` | Clean the selected task (`f` toggles force discard of dirty/unmerged changes. `c`/`Enter` confirms). |
| Main view | `q` / `Ctrl+C` | Leave the dashboard and keep background tasks running. |

Cancel confirmation modals with `n` or `Esc`.
