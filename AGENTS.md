# AGENTS.md — `git-cage` 工程规范与约束

你是 `git-cage`（终端命令：`cage`）的代码实现执行者。改动任何代码前，必须严格遵守本文件所有约束；如当前任务指令与下方“严禁事项”冲突，立即停止并向指挥者汇报。

## 1. 项目定位与模块边界
- **Crate / Binary：** `name = "git-cage"`，`[[bin]] name = "cage"`。
- **核心架构：** 纯同步多线程 Rust 单二进制 CLI/TUI，聚焦**非交互流式自动化编排**，零配置复用宿主 Agent CLI，基于原生 `git worktree` + 独立后台 `__worker` 子进程 + OS 级轻量沙箱实现并发隔离。
- **目录职责（禁止跨层耦合）：**
  - `src/main.rs`：入口，优先分流隐藏子命令 `__sandbox-exec`（Linux Landlock 跳板）与 `__worker`（独立后台任务执行器），再解析正常 CLI。
  - `src/cli/`：`mod.rs` 负责 `clap` 参数定义与分发；`output.rs` 负责规范化的状态 / `verify` 文本输出、9 态 `evaluate_task_outcome`、`TaskResultJson` / `WaitSummaryJson` 及 `JSON_SCHEMA_VERSION = 1`；`inspect.rs` 负责任务检查与管理（`doctor` 含下一步引导 / `list` 含 `DURATION` 与 `last_error` 及 `--fast` / `diff` 含 `--include-untracked` / `logs` 含 `--plain`/`--raw` / `open` / `accept` / `clean` 含 `--dry-run`）；`show.rs`（`cage show`）、`compare.rs`（`cage compare`）、`wait.rs`（`cage wait`）、`verify.rs`（`cage verify`）为独立子命令；`run/{mod,prepare,dashboard,stop,wait}.rs` 负责统一 `run`（单任务 / 多 Agent / `-r` 续跑 / `--prompt-file` & stdin `-` / `--wait` 与 `--wait --json` / `--require-all` / `--ui` / `--json` / `--plain`/`--raw` / `--unsafe-verify`）、`dispatch` 之前的早期 `SignalShutdown` 处理、`stop` 与工作台启动（含 TUI `V`/`D`/`C` 动作）。由 `src/config.rs` 解析 `.cage.toml`。
  - `src/git/`：`mod.rs`（失败报错同时综合 `stderr` 与 `stdout`，单次调用主仓库 `discover()`、`--no-optional-locks` 与有界 `map_worktrees`）、`diff.rs`（`DiffOptions`、`task_diff_with_options`、`task_diff_stat`，始终无条件附加 `--no-ext-diff --no-textconv`）与 `compare.rs`（只读两任务对比与流式有界 diff）封装原生 `git` 命令与 `.git/info/exclude` 写入；`worktree/{mod,accept,locks,logs,store,fingerprint}.rs` 负责 worktree 生命周期（`worktree/mod.rs` 含 `preview_clean`）、`cage/<id>/work` 分支（向后兼容旧 `cage/<id>`）、跨进程租约锁（`TaskLease` / `accept.lock` / `.stop` 哨兵 / Windows 瞬时共享冲突重试）、`.cage/tmp/<id>` 私有临时目录与孤儿清扫、任务元数据（`worktree/store.rs` 含 `sandbox_tier: Option<SandboxTier>`，以及 `last_error` / `started_at_ms` / `finished_at_ms`）与高水位 `O(N)` 有界日志存储、合并与回滚，并在 `worktree/accept.rs` 维护扩展的 `sensitive_file` 判定与共享 `is_hydrated_path`、在 `worktree/fingerprint.rs` 提供 `inspect_worktree`。
  - `src/adapter/`：宿主 CLI 探针、`resolve.rs`（Windows `.cmd`/`.bat` npm shim 直启与 BatBadBut 防御）、内置与自定义非交互适配器、`--` 通用命令透传。
  - `src/sandbox/`：环境水合（`hydrate.rs`）与三端隔离驱动（`linux.rs` / `macos.rs` / `windows.rs`），以及 `default_verify_cache_dirs` 工具链缓存白名单。
  - `src/runner/`：独立后台 worker（`worker.rs`，含 `catch_unwind` 与 `last_error` 持久化及 `--verify` 沙箱接入）、单向只读输出 PTY（`pty_worker.rs`，保留 Windows ConPTY DSR 应答与退出后 2s 排空超时，无键盘输入转发）、有界日志追踪器（`tailer.rs`）、纯标准库有界增量纯文本过滤器（`plain.rs`，含 `PlainTextFilter`、`strip_plain`、`plain_tail_lines`）、沙箱守卫封装（`guard.rs`）与纯快照任务视图（`TaskManager`）。
  - `src/observer/`：跨 worktree 冲突雷达（`conflict.rs`，支持动态更新目标列表）与 `--verify` 自动验收（`verifier.rs`，默认施加 OS 写围栏，支持 `--unsafe-verify`）。
  - `src/ui/`：`ratatui` + `crossterm` + `tui-term` 统一全仓库实时观察与控制工作台（`mod.rs` / `app.rs` / `layout.rs` / `actions.rs` / `sync.rs` / `tailer.rs`，严禁在 UI 渲染主线程中执行磁盘或 Git 阻塞操作），提供 `V` 脱离终端重新验证、`D` diff + untracked 及 `n`/`N` 跳转、`C` 两任务对比面板，所有异步回复均绑定到对应任务。

## 2. 严禁事项（Hard Prohibitions）
1. **严禁引入异步运行时：** 禁止在 `Cargo.toml` 中添加 `tokio`、`async-std`、`smol` 或 `async/await`。并发一律使用 `std::thread` + `std::sync::mpsc` + `Arc<Mutex<T>>`。
2. **严禁引入 `libgit2` / `git2`：** 所有 Git 操作必须通过 `std::process::Command::new("git")` 调用系统原生 `git`，以继承用户完整的 SSH/GPG/全局配置。
3. **严禁修改用户仓库的 `.gitignore`：** 临时目录 `.cage/` 只能幂等追加写入主仓库的 `.git/info/exclude`。
4. **严禁阻塞主 UI 线程：** 终端日志增量 tail 与 ANSI 解析必须在独立后台线程（`src/ui/tailer.rs`）内写入 `Arc<Mutex<vt100::Parser>>` 就地解析，跨终端元数据同步（`src/ui/sync.rs`）与冲突雷达（`src/observer/conflict.rs`）亦在各自后台线程运行，仅向主循环发送轻量 `AppEvent`（`TerminalDirty` / `TasksSynced` / `ConflictSnapshot`）；禁止把原始输出字节直接通过 `mpsc` 灌给 UI 线程解析。
5. **严禁接触或持久化凭证。** 不得读取、记录、打印或上传用户的 API Key、其他凭证或 Agent 对话历史。保持零遥测。仅允许将受控的临时终端输出日志保存在本地 `.cage/logs/<id>.log`，Unix 权限为 `0600`，按 `max_log_bytes` 限制大小，可用 `persist_logs = false` 关闭。`clean` / `accept` 清理任务时须自动删除对应日志。
6. **严禁在非测试代码中使用 `.unwrap()` / `.expect()`：** 所有可恢复路径必须返回 `anyhow::Result`，并用 `.context("...")` 附加可读错误信息。
7. **严禁越界修改：** 只修改当前任务明确指定的模块与关联测试；未获许可不要引入新的第三方 crate。

## 3. 核心接口契约（修改需同步更新所有实现）
- **适配器抽象（`src/adapter/mod.rs`）：**
  - `CommandSpec { program, args, extra_env, rw_config_dirs }`（支持序列化以传递给 `__worker`）。
  - `trait AgentAdapter: Send + Sync` 提供 `id()`、`binary_name()`、`build_command(prompt, auto_approve, passthrough_args)`、`resume_command(prompt, auto_approve, passthrough_args)`、`config_rw_paths()`。
  - 内置适配器包括 `codex`、`claude`、`aider`、`dsh`、`gemini`、`opencode`，以及自定义适配器均仅支持非交互模式，**必须提供非空 prompt**；必须始终保留 `--` 通用命令透传（`GenericAdapter`，不受 prompt 与自动批准守卫限制）。
- **沙箱抽象（`src/sandbox/mod.rs`）：**
  - `enum SandboxTier { OsFilesystem, ProcessTreeOnly, Disabled }`
  - `trait SandboxGuard: Send` 实现 `terminate(&mut self) -> Result<()>`，且必须在 `Drop` 中幂等触发清场。
  - `trait SandboxDriver: Send + Sync` 拆分为启动前包装 `wrap_command(cmd, policy)` 与启动后挂载 `attach_guard(pid, policy)`，并提供默认方法 `attach_guard_for(pid, policy, wrapped_cmd)` / `discard_wrapped(wrapped_cmd, policy)` 以支持 macOS Seatbelt `.sb` 文件的精确配对与失败回收。
- **事件总线（`src/event.rs`）：**
  - `AppEvent` 仅传递轻量状态变更（`TerminalDirty`、`ConflictSnapshot`、`TasksSynced`、`Input`、`Tick`）。
- **输出与任务判定契约（`src/cli/output.rs`）：**
  - 任务结果与等待摘要分别以 `TaskResultJson` / `WaitSummaryJson` 序列化，JSON schema 版本固定为 `JSON_SCHEMA_VERSION = 1`。
  - 任务终态判定统一通过 9 态 `evaluate_task_outcome`，状态 / `verify` 文本输出必须使用同一套规范化格式。

## 4. Rust 跨平台与资源安全规范
- **路径与命令安全：** 一律使用 `std::path::{Path, PathBuf}` 拼接路径，禁止手写 `/` 或 `\` 字符串拼接；调用外部命令禁止拼接 shell 字符串，一律使用 `.arg(...)` / `.args(...)` 防注入。
- **严格条件编译：** 平台专属依赖与代码必须用 `#[cfg(target_os = "linux" | "macos" | "windows")]` 隔离，公共接口在三端保持签名完全一致，禁止导致非当前平台结构性编译失败。
  - **Linux（`linux.rs`）：** 采用自重执行跳板（`current_exe()` + `__sandbox-exec --policy-json ... -- <cmd>`），通过 `OnceLock` 缓存 Landlock 探测，施加 `landlock` 文件围栏后通过 `CommandExt::exec()` 原地替换进程；仅放行当前 worktree、任务私有 `.cage/tmp/<id>`（Unix `0700`，注入 `TMPDIR`）、`extra_rw_paths` 及主仓库 `.git/{worktrees/<id>,objects,refs/heads/cage/<id>,logs/refs/heads/cage/<id>}` 写权限，不再无条件放行全局 `/tmp` 或整个 `cage/` 分支目录，严格拒绝写入 `.git/{HEAD,config,hooks,packed-refs}` 与主仓库工作区。内核不支持时降级为 `ProcessTreeOnly`。
  - **macOS（`macos.rs`）：** 在 `.cage/tmp/` 下生成临时 `.sb` Seatbelt 策略文件（`0600`）并用 `/usr/bin/sandbox-exec` 包装，通过精确路径配对绑定到对应守卫；不再放行 `/private/tmp`，`Drop` 时删除 `.sb` 并终止进程组。
  - **Windows（`windows.rs`）：** 标注 `ProcessTreeOnly`；通过 `windows-sys` 创建匿名 Job Object 并设置 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`，绑定子进程 PID，`Drop` 时关闭句柄强杀整棵进程树，避免文件锁导致 `git worktree remove` 失败。`adapter/resolve.rs` 优先解包 npm/pnpm/yarn `.cmd` shim 直接启动真实可执行文件，对通用 `.cmd`/`.bat` 严格防御 BatBadBut 注入。
- **后台 Worker 与并发安全：**
  - `__worker` 脱离父终端运行（Unix 独立进程组并屏蔽终端信号、stdio 隔离；Windows `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP` 兼容 ConPTY），全程持有 `TaskLease`（`.cage/locks/<id>.lock`）与 `SandboxGuard`，通过跨平台哨兵文件 `.cage/locks/<id>.stop` 响应 `cage stop` / TUI `x` 停止请求。握手后发生的任何错误或 panic（`catch_unwind`）必须原子写入 `WorktreeRecord.last_error`（同时持久化 `started_at_ms` / `finished_at_ms`）；退出时清理 `.cage/tmp/<id>` 并清扫无主孤儿临时文件。
  - `--verify` 在 `verify.sandbox = true`（默认）且宿主处于 `OS Filesystem` 层级时同样施加 OS 写围栏（仅放行 worktree、私有 `.cage/tmp/<id>`、`verify.extra_rw_paths` 与标准工具链缓存目录），可用 `--unsafe-verify` 显式关闭。
  - 新建任务分支为 `cage/<id>/work`，同时向后兼容识别、续跑、合并与清理历史 `cage/<id>` 分支。
  - `accept_worktree` 全程持有仓库级 `.cage/accept.lock` 与目标任务（及 `--prune-others` 全部任务）的有序 `TaskLease`；`remove_worktree` / `clean_all` 全程持有对应 `TaskLease`，消除 TOCTOU 竞态。
- **终端安全退出：** 进入 TUI 前必须安装 `std::panic::set_hook` 与 RAII 终端守卫，保证正常退出、`Ctrl+C` 或 Panic 时都会退出 Alternate Screen、恢复 Raw Mode 与光标；退出 `cage ui` 不得终止独立后台运行的 `__worker` 进程。

## 5. 编码风格
- 保持函数短小、职责单一，优先组合与枚举状态机，避免深层嵌套和过度泛型。
- 避免无意义的 `clone()`；锁粒度尽量小（持有 `MutexGuard` 时禁止做磁盘 I/O、子进程等待或跨线程发送阻塞操作）。
- 仅在关键边界（如沙箱规则放行范围、平台差异、非直观状态流转）写简洁注释，不写复述代码字面意思的废话注释。

## 6. 测试规范与完工前强制自检
- **测试隔离：** 所有单元与集成测试必须在临时目录（如 `std::env::temp_dir()` 下带唯一后缀目录，测试结束自动清理）中初始化真实本地 Git 仓库运行；**禁止依赖外网或调用消耗真实 Token 的 LLM API**，并发/PTY/多 Agent 测试一律使用本地短脚本或标准系统命令模拟。
- **每次交付前必须按顺序执行并全部通过：**
  1. `cargo fmt --all -- --check`（若未格式化，先跑 `cargo fmt --all`）
  2. `cargo clippy --all-targets -- -D warnings`
  3. `cargo clippy --lib --bins -- -D warnings -D clippy::unwrap_used -D clippy::expect_used`
  4. `cargo test`
- 提交结果时，简明汇报：修改的文件清单、新增/更新的测试、以及上述三条命令的实际输出摘要。
