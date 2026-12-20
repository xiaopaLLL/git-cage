# Architecture

[git-cage](../../README.md) · [简体中文](../zh/architecture.md)

```mermaid
flowchart LR
    CLI["CLI (cage run / stop)"] -->|"spawn + OK handshake"| WK["Detached cage __worker<br/>(TaskLease + SandboxGuard)"]
    WK --> PTY["One-way Output PTY<br/>(ConPTY DSR reply)"]
    PTY --> LOG[".cage/logs/id.log<br/>(0600, bounded)"]
    WK -->|"on exit 0"| VER["Verifier (--verify)"]
    WK -->|"atomic JSON"| META[".cage/meta/id.json"]
    CLI -.->|".cage/locks/id.stop"| WK

    META --> SYNC["TaskSync<br/>(background poll)"]
    LOG --> TAIL["LogTailer<br/>(in-thread vt100::Parser)"]
    CR["ConflictRadar<br/>(dynamic Git poll)"] -->|"ConflictSnapshot"| BUS["AppEvent (mpsc)"]
    SYNC -->|"TasksSynced"| BUS
    TAIL -->|"TerminalDirty"| BUS
    BUS --> UI["Unified cage ui<br/>(ratatui + tui-term)"]
```

- Each task runs in its own `__worker` process. It uses the system Git executable, saves the result and exits after verification. Threads communicate through standard library channels and shared state.
- `TaskSync`, `LogTailer` and `ConflictRadar` run in the background. The log thread parses ANSI output at the pane’s dimensions and sends lightweight events to the UI.
- The radar tracks committed and uncommitted changes since each task’s `base_commit`, excluding recorded hydration copies and symlinks. An alert means multiple tasks touched the same path.
- `.cage/locks/<id>.lock` protects a task and `.cage/accept.lock` serializes merges. The worker receives stop requests through `.cage/locks/<id>.stop`.
