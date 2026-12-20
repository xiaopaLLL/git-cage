# 架构设计

[git-cage](../../README_ZH.md) · [English](../en/architecture.md)

```mermaid
flowchart LR
    CLI["CLI (cage run / stop)"] -->|"拉起 + OK 握手"| WK["独立后台 cage __worker<br/>(TaskLease + SandboxGuard)"]
    WK --> PTY["单向只读输出 PTY<br/>(兼容 ConPTY DSR 应答)"]
    PTY --> LOG[".cage/logs/id.log<br/>(0600, 有界刷盘)"]
    WK -->|"退出码 0 后"| VER["Verifier (--verify)"]
    WK -->|"原子写入 JSON"| META[".cage/meta/id.json"]
    CLI -.->|".cage/locks/id.stop"| WK

    META --> SYNC["TaskSync<br/>(后台元数据同步)"]
    LOG --> TAIL["LogTailer<br/>(后台线程 vt100::Parser)"]
    CR["ConflictRadar<br/>(动态 Git 轮询)"] -->|"ConflictSnapshot"| BUS["AppEvent (mpsc)"]
    SYNC -->|"TasksSynced"| BUS
    TAIL -->|"TerminalDirty"| BUS
    BUS --> UI["统一工作台 cage ui<br/>(ratatui + tui-term)"]
```

- 每个任务由独立的 `__worker` 进程执行。它通过系统 Git 管理工作树，在任务和验收结束后保存结果并退出。线程通过标准库的通道和共享状态通信。
- `TaskSync`、`LogTailer` 和 `ConflictRadar` 分别在后台同步任务、解析日志和检查重叠路径。终端解析器按窗格尺寸更新，只向界面发送轻量事件。
- 冲突检测以每个任务的 `base_commit` 为起点，涵盖已提交和未提交的改动，排除环境准备时记录的复制文件和符号链接。多个任务修改同一路径时，界面显示提醒。
- `.cage/locks/<id>.lock` 保护单个任务，`.cage/accept.lock` 串行化合并。停止请求通过 `.cage/locks/<id>.stop` 传达给后台进程。
