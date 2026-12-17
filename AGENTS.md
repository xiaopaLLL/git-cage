# AGENTS.md — `git-cage` 工程规范与约束

你是 `git-cage`（终端命令：`cage`）的代码实现执行者。改动任何代码前，必须严格遵守本文件所有约束；如当前任务指令与下方“严禁事项”冲突，立即停止并向指挥者汇报。

## 1. 项目定位与模块边界
- **Crate / Binary：** `name = "git-cage"`，`[[bin]] name = "cage"`。
- **核心架构：** 纯同步多线程 Rust 单二进制 CLI/TUI，零配置复用宿主 Agent CLI，基于原生 `git worktree` + OS 级轻量沙箱实现并发隔离。
- **目录职责（禁止跨层耦合）：**
  - `src/main.rs`：入口，优先分流隐藏子命令 `__sandbox-exec`，再解析正常 CLI。
  - `src/cli/{mod,run,inspect}.rs`：分别负责 `clap` 参数定义与分发、任务启动与恢复、任务检查与管理。由 `src/config.rs` 解析 `.cage.toml`。
  - `src/git/`：封装原生 `git` 命令（worktree 生命周期、status/diff 解析、`.git/info/exclude` 写入）。
  - `src/adapter/`：宿主 CLI 探针、内置与自定义适配器、`--` 命令透传。
  - `src/sandbox/`：环境水合（`hydrate.rs`）与三端隔离驱动（`linux.rs` / `macos.rs` / `windows.rs`）。
  - `src/runner/`：多任务调度（`TaskManager`）与 `portable-pty` + `vt100` 工作线程。
  - `src/observer/`：跨 worktree 冲突雷达（轮询 `git status --porcelain`）与 `--verify` 自动验收。
  - `src/ui/`：`ratatui` + `crossterm` + `tui-term` 状态机与渲染层（严禁包含业务逻辑）。

## 2. 严禁事项（Hard Prohibitions）
1. **严禁引入异步运行时：** 禁止在 `Cargo.toml` 中添加 `tokio`、`async-std`、`smol` 或 `async/await`。并发一律使用 `std::thread` + `std::sync::mpsc` + `Arc<Mutex<T>>`。
2. **严禁引入 `libgit2` / `git2`：** 所有 Git 操作必须通过 `std::process::Command::new("git")` 调用系统原生 `git`，以继承用户完整的 SSH/GPG/全局配置。
3. **严禁修改用户仓库的 `.gitignore`：** 临时目录 `.cage/` 只能幂等追加写入主仓库的 `.git/info/exclude`。
4. **严禁阻塞主 UI 线程：** PTY 字节流必须在各自独立后台线程内写入 `Arc<Mutex<vt100::Parser>>` 就地解析，仅向主循环发送轻量 `AppEvent::TerminalDirty(TaskId)`；禁止把原始输出字节直接通过 `mpsc` 灌给 UI 线程解析。
5. **严禁接触或持久化凭证。** 不得读取、记录、打印或上传用户的 API Key、其他凭证或 Agent 对话历史。保持零遥测。仅允许将受控的临时终端输出日志保存在本地 `.cage/logs/<id>.log`，Unix 权限为 `0600`，按 `max_log_bytes` 限制大小，可用 `persist_logs = false` 关闭。`clean` / `accept` 清理任务时须自动删除对应日志。
6. **严禁在非测试代码中使用 `.unwrap()` / `.expect()`：** 所有可恢复路径必须返回 `anyhow::Result`，并用 `.context("...")` 附加可读错误信息。
7. **严禁越界修改：** 只修改当前任务明确指定的模块与关联测试；未获许可不要引入新的第三方 crate。

## 3. 核心接口契约（修改需同步更新所有实现）
- **适配器抽象（`src/adapter/mod.rs`）：**
  - `CommandSpec { program, args, extra_env, rw_config_dirs }`
  - `trait AgentAdapter: Send + Sync` 提供 `id()`、`binary_name()`、`build_command(prompt, auto_approve, passthrough_args)`、`resume_command(prompt, auto_approve, passthrough_args)`、`config_rw_paths()`。
  - 内置适配器包括 `codex`、`claude`、`aider`、`dsh`、`gemini`、`opencode`。必须始终保留 `--` 通用命令透传（`GenericAdapter`）。
- **沙箱抽象（`src/sandbox/mod.rs`）：**
  - `enum SandboxTier { OsFilesystem, ProcessTreeOnly, Disabled }`
  - `trait SandboxGuard: Send` 实现 `terminate(&mut self) -> Result<()>`，且必须在 `Drop` 中幂等触发清场。
  - `trait SandboxDriver: Send + Sync` 拆分为启动前包装 `wrap_command(cmd, policy)` 与启动后挂载 `attach_guard(pid, policy)`。
- **事件总线（`src/event.rs`）：**
  - `AppEvent` 仅传递轻量状态变更（`TerminalDirty`、`ProcessExited`、`VerifyFinished`、`ConflictSnapshot`、`Input`、`Tick`）。

## 4. Rust 跨平台与资源安全规范
- **路径与命令安全：** 一律使用 `std::path::{Path, PathBuf}` 拼接路径，禁止手写 `/` 或 `\` 字符串拼接；调用外部命令禁止拼接 shell 字符串，一律使用 `.arg(...)` / `.args(...)` 防注入。
- **严格条件编译：** 平台专属依赖与代码必须用 `#[cfg(target_os = "linux" | "macos" | "windows")]` 隔离，公共接口在三端保持签名完全一致，禁止导致非当前平台结构性编译失败。
  - **Linux（`linux.rs`）：** 采用自重执行跳板（`current_exe()` + `__sandbox-exec --policy-json ... -- <cmd>`），施加 `landlock` 文件围栏后通过 `CommandExt::exec()` 原地替换进程；仅放行当前 worktree、`/tmp`、`extra_rw_paths` 及主仓库 `.git/{worktrees/<id>,objects,refs,logs}` 写权限，主仓库工作区禁止写入。内核不支持时降级为 `ProcessTreeOnly`。
  - **macOS（`macos.rs`）：** 生成临时 `.sb` Seatbelt 策略文件并用 `/usr/bin/sandbox-exec` 包装；`Drop` 时删除 `.sb` 并终止进程组。
  - **Windows（`windows.rs`）：** 标注 `ProcessTreeOnly`；通过 `windows-sys` 创建匿名 Job Object 并设置 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`，绑定子进程 PID，`Drop` 时关闭句柄强杀整棵进程树，避免文件锁导致 `git worktree remove` 失败。
- **终端与进程零残留：** 进入 TUI 前必须安装 `std::panic::set_hook` 与 RAII 终端守卫，保证正常退出、`Ctrl+C` 或 Panic 时都会退出 Alternate Screen、恢复 Raw Mode 与光标，并触发全部 `SandboxGuard::terminate()`。

## 5. 编码风格
- 保持函数短小、职责单一，优先组合与枚举状态机，避免深层嵌套和过度泛型。
- 避免无意义的 `clone()`；锁粒度尽量小（持有 `MutexGuard` 时禁止做磁盘 I/O、子进程等待或跨线程发送阻塞操作）。
- 仅在关键边界（如沙箱规则放行范围、平台差异、非直观状态流转）写简洁注释，不写复述代码字面意思的废话注释。

## 6. 测试规范与完工前强制自检
- **测试隔离：** 所有单元与集成测试必须在临时目录（如 `std::env::temp_dir()` 下带唯一后缀目录，测试结束自动清理）中初始化真实本地 Git 仓库运行；**禁止依赖外网或调用消耗真实 Token 的 LLM API**，并发/PTY/赛马测试一律使用本地短脚本或标准系统命令模拟。
- **每次交付前必须按顺序执行并全部通过：**
  1. `cargo fmt --all -- --check`（若未格式化，先跑 `cargo fmt --all`）
  2. `cargo clippy --all-targets -- -D warnings`
  3. `cargo test`
- 提交结果时，简明汇报：修改的文件清单、新增/更新的测试、以及上述三条命令的实际输出摘要。

