# 沙箱与已知限制

[git-cage](../../README_ZH.md) · [English](../en/security.md)

> [!IMPORTANT]
> **请仅用于可信仓库与可信提示词。** OS Filesystem 级别提供的是**写入围栏（Write Fence）**，用于防止助手及验证命令意外修改主工作区与宿主文件——**它不隔离宿主文件系统读取，也不限制对外网络访问**。Process Tree Only 和 Disabled 不具备文件系统写入围栏（且 `--unsafe-verify` / `[verify].sandbox = false` 会关闭验证写围栏）。请勿用 `git-cage` 运行不可信代码、恶意代码或对抗性提示词。

运行 `cage doctor` 可查看当前宿主的沙箱能力：

| 平台或设置 | 级别 | 隔离范围与清理机制 |
| --- | --- | --- |
| **Linux** | OS Filesystem | 通过 `__sandbox-exec` 自重执行施加内核 Landlock 规则（`/` 默认只读/可执行，除下方窄白名单外禁止写主工作区）后原地 `exec`。清理时经 `/proc` 递归回收后代进程并通知进程组。内核不支持时降级为 Process Tree Only。 |
| **macOS** | OS Filesystem | 调用 `/usr/bin/sandbox-exec` 加载在 `.cage/tmp/` 下动态生成的 Seatbelt `.sb` 策略（`0600`），并通过精确路径配对绑定守卫，RAII 守卫退出时删除对应策略文件并终止进程组。工具缺失时降级为 Process Tree Only。 |
| **Windows** | Process Tree Only | 以 `CREATE_NO_WINDOW \| CREATE_NEW_PROCESS_GROUP` 拉起独立 `__worker`，并通过匿名 Win32 Job Object（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`）托管子进程树，关闭句柄时强杀整棵进程树，避免文件锁阻塞 `git worktree remove`。无文件系统写入限制。 |
| `--no-sandbox` 或 `sandbox.disable = true` | Disabled | 跳过 OS 文件系统写入围栏，仍保留进程树清理守卫以确保正常退出与 `cage stop` 清理。 |

**默认写入白名单（OS Filesystem 级别）：** 当前任务工作树、任务私有临时目录 `.cage/tmp/<id>`（Unix 权限 `0700`，注入 `TMPDIR` / `TEMP` & `TMP`。**不再**放行全局 `/tmp` 或 `/private/tmp`）、所选适配器配置目录（仅助手进程。验证进程改放行标准工具链缓存目录）、`extra_rw_paths`、必要设备、共享 Git 对象、任务 Git 元数据，以及仅属于当前任务的 `refs/heads/cage/<id>` 与 `logs/refs/heads/cage/<id>` 子目录（严禁写入 `main`、标签、并行任务分支、`.git/HEAD`、`.git/config`、`.git/hooks` 与 `.git/packed-refs`）。凡会暴露整个主工作区的宽泛授权都会被自动跳过。

**自动批准策略：** 仅在 OS Filesystem 级别下默认自动开启（使用 Codex 时，由 Cage 提供写入围栏并跳过 Codex 自带的沙箱与确认提示）。在 Process Tree Only 或 Disabled 级别下，启动内置或自定义助手适配器必须显式传入 `--unsafe-auto-approve` 或在 `.cage.toml` 中设置 `sandbox.allow_unsafe_auto_approve = true`，以避免后台非交互任务卡死在权限确认提示。通用 `-- <cmd...>` 透传不受限制。

## 已知限制

- `git-cage` 专注非交互流式自动化编排，不承载交互式原生 Agent TUI 或键盘附着转发。
- 在未使用 cgroups 的 Unix 系统上，若孙进程调用 `setsid()` 脱离进程组且在其父进程自然退出后仍存活，可能逃逸清理。
- 在 Windows 上，进程创建与绑定 Job Object 之间存在极短暂窗口（此期间快速退出的命令已做兼容处理，不会误报错误）。
- `.git/refs/heads/cage/<id>` 的精细写入授权面向 Git 标准 `files` 引用后端，暂未专门适配 `reftable`。
