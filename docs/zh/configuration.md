# 仓库配置

[git-cage](../../README_ZH.md) · [English](../en/configuration.md)

在仓库根目录创建 `.cage.toml`（或运行 `cage init --write-config`）。顶层字段需放在各配置表之前：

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

- **环境准备默认关闭（需主动启用）：** `copy` 和 `symlink` 默认均为 `[]`。`copy` 填写仓库相对路径用于复制到各任务，`symlink` 用于共享只读资源。Landlock 下指向工作树外部的符号链接目标默认只读。Rust 项目建议保留独立构建目录，或将 `CARGO_TARGET_DIR` 指向任务内的可写目录。
- **验证可选且默认沙箱隔离：** 省略 `[verify]` 默认跳过验证。兼容旧版顶层写法 `verify = "cargo test"`（超时 300 秒，`sandbox = true`）。任务以退出码 0 结束后，后台 Worker 在任务目录中通过 `sh -c`（Windows 为 `cmd /C`）执行验证。当 `sandbox = true` 且宿主处于 `OS Filesystem` 级别时，`--verify` 同样运行在写围栏内，仅放行当前 worktree、私有 `.cage/tmp/<id>`、`[verify].extra_rw_paths` 与标准工具链缓存目录（`~/.cargo`、Go/npm/yarn/pnpm/pip/uv 缓存）。可通过 `[verify].sandbox = false` 或 `--unsafe-verify` 显式关闭验证沙箱。
- **本地终端日志：** 保存在 `.cage/logs/<id>.log`，每个任务保留最新的 `max_log_bytes` 字节（默认 4 MiB），Unix 权限为 `0600`。采用均摊 `O(N)` 的高水位批量截断策略（超出上限时一次性收缩至 `max_log_bytes / 2`）。续跑任务直接追加原始输出，不再注入人工分隔符。`cage ui` 与 `cage logs -f` 均支持实时增量 Tail 并正确处理截断回卷。
- **隐私：** 原始终端输出可能包含敏感文本。运行任务前设置 `persist_logs = false` 可关闭新日志写入。退出码、停止状态与验证结果仍会保存。`clean` 或 `accept` 移除任务时会自动删除对应的日志和元数据。
- **非交互自动批准防卡死守卫（`sandbox.allow_unsafe_auto_approve`）：** 由于任务在后台非交互运行，内置与自定义助手适配器必须启用自动批准，否则会卡死在权限确认提示上。在 `OS Filesystem` 沙箱（Linux Landlock / macOS Seatbelt）下默认自动开启。在 `Process Tree Only` 宿主（如 Windows）或禁用沙箱（`--no-sandbox` / `sandbox.disable = true`）时，若既未传 `--unsafe-auto-approve` 又未配置 `sandbox.allow_unsafe_auto_approve = true`，Cage 会在启动前直接报错并提示配置方法。通用 `-- <cmd...>` 透传不受此限。
- **写入白名单扩展：** `extra_rw_paths` 支持绝对路径或仓库相对路径。按适配器配置的 `rw_config_dirs` 仅允许绝对路径或 `~/` 路径（拒绝相对路径以防污染主工作区）。
- **任务环境变量：** 注入 `CAGE_TASK_ID`、`CAGE_PORT`（从 `base_port` 探测可用端口），多助手并发时额外注入 `CAGE_RACE_AGENT`。设 `scrollback = 0` 可关闭终端历史缓存。

[自定义助手配置示例](adapters.md) · [沙箱和权限](security.md)
