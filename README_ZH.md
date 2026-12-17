<div align="center">

# git-cage (`cage`)

**零配置、免 Docker 的 Git Worktree 沙箱与多编程助手并发编排 TUI。**

在各自独立的 Git 工作树中并行运行 `codex`、`claude`、`aider`、`dsh`、`gemini`、`opencode` 或任意自定义 CLI——实时分屏监控 PTY、自动探测跨分支文件冲突、任务结束后自动跑测试验收、内置彩色 Diff 审查，一键合并或压缩合并最优方案。

[![CI](https://github.com/xiaopaLLL/git-cage/actions/workflows/ci.yml/badge.svg)](https://github.com/xiaopaLLL/git-cage/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/xiaopaLLL/git-cage?display_name=tag&color=blue)](https://github.com/xiaopaLLL/git-cage/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)
[![Rust 1.89+](https://img.shields.io/badge/rust-1.89%2B-orange.svg)](https://www.rust-lang.org/)
[![Platforms](https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows-lightgrey.svg)](#沙箱级别与安全威胁模型)

**[English](README.md) · [简体中文](README_ZH.md)**

<br />

![git-cage 实机演示：在 Linux Landlock 沙箱下并发赛马 codex 与 claude、触发冲突雷达、自动跑测试验收、查看 Diff 并一键压缩合并](assets/demo.gif)

<sub>Linux Landlock 环境下 <code>cage race --agents codex,claude -p "Add TTL expiration" --verify "cargo test --lib"</code> 实机录制。</sub>

</div>

---

## 为什么选择 `git-cage`？

想在同一个仓库里让多个 AI 编程助手并行干活，通常面临尴尬的取舍：放同一个目录容易互相覆盖文件；手动折腾多个 `git worktree` 和终端窗口又极其繁琐；上 Docker 容器不仅启动慢，还要重新配置 SSH、GPG 和各家 Agent 的登录凭据。

`git-cage` 是一个**纯同步、多线程的 Rust 单文件程序**，直接基于原生 `git worktree` 和操作系统级轻量沙箱构建：

- **零配置复用宿主 CLI** — Cage 自动发现 `PATH` 中的六种内置助手并沿用本机登录态，无需向 Cage 提供 API 密钥，零遥测。也可在 `.cage.toml` 中自定义适配器，或通过 `--` 透传任意命令。
- **毫秒级工作树隔离** — 每个任务自动分配 `.cage/worktrees/<id>`、独立分支 `cage/<id>` 和不冲突的 `CAGE_PORT`。Cage 只向 `.git/info/exclude` 幂等追加一次 `.cage/`，**绝不污染 `.gitignore`**。
- **OS 级文件系统写入围栏** — 在 Linux 使用内核 **Landlock**、在 macOS 使用 **Seatbelt** 阻止助手误改主工作区、白名单外宿主路径以及 `main`/标签等共享 Git 引用（Windows 通过 Win32 Job Object 保证进程树完整回收）。
- **多助手赛马 + 自动测试验收** — 一条 `cage race --agents codex,claude` 用同一提示词并发跑多个助手，任务结束后自动执行 `--verify "cargo test"`，优劣一目了然。
- **实时冲突雷达 + 内置 Diff 视图** — 每 2 秒扫描所有工作树的已提交与未提交改动，跨分支撞文件即时高亮告警；按 `d` 审查彩色 Diff、按 `v` 看验证日志、按 `m` 一键合并/压缩合并，遇冲突自动回滚主工作区。

### 方案对比

| 能力 | `git-cage` | 手动 `git worktree` | Docker / Devcontainer |
| --- | :---: | :---: | :---: |
| 启动耗时 | **毫秒级** | 毫秒级 | 数秒至数分钟 |
| 直接复用本机 助手 CLI 登录态 | **零配置直通** | 支持 | 需手动挂载凭据/环境变量 |
| 继承原生 Git SSH / GPG / 全局配置 | **原生 `git`** | 原生 `git` | 需额外宿主机映射 |
| 保护 `main` 与主工作区的文件写入围栏 | **OS 内核级（Linux/macOS）** | 无 | 容器隔离 |
| 多任务分屏 TUI + 历史回滚 + 交互附着 | **开箱即用** | 手动拼 tmux | 需自行搭建 |
| 跨工作树实时文件冲突雷达 | **内置** | 无 | 无 |
| 多 Agent 赛马 + 自动 `--verify` + 一键压缩合并 | **内置** | 手写脚本 | 手写脚本 |

---

## 界面预览

<table>
  <tr>
    <td width="50%">
      <img src="assets/dashboard.png" alt="分屏 TUI 仪表盘、冲突雷达与自动验证标记" />
      <p align="center"><b>分屏 TUI + 冲突雷达 + 自动验收</b><br /><sub>实时 PTY 流式输出、Landlock 沙箱状态、跨工作树冲突提示与测试通过徽章。</sub></p>
    </td>
    <td width="50%">
      <img src="assets/diff-view.png" alt="git-cage 内置彩色 Diff 视图" />
      <p align="center"><b>内置彩色 Diff 视图（<code>d</code>）</b><br /><sub>合并前直接查看 <code>--stat</code> 摘要、相对基线的已提交/未提交补丁及未跟踪文件。</sub></p>
    </td>
  </tr>
</table>

---

## 安装

### 下载预编译二进制（推荐）

前往 [GitHub Releases](https://github.com/xiaopaLLL/git-cage/releases) 下载对应平台的压缩包与 SHA-256 校验文件：

- **Linux（`x86_64-unknown-linux-gnu`）**：`cage-x86_64-unknown-linux-gnu.tar.gz`
- **macOS Apple Silicon（`aarch64-apple-darwin`）**：`cage-aarch64-apple-darwin.tar.gz`
- **macOS Intel（`x86_64-apple-darwin`）**：`cage-x86_64-apple-darwin.tar.gz`
- **Windows（`x86_64-pc-windows-msvc`）**：`cage-x86_64-pc-windows-msvc.zip`

解压后将 `cage`（Windows 为 `cage.exe`）放入 `PATH` 目录即可使用。

### 通过 Cargo 安装（需 Rust 1.89+）

```sh
cargo install --git https://github.com/xiaopaLLL/git-cage --tag v0.2.0 --locked
```

### 从源码构建

```sh
git clone https://github.com/xiaopaLLL/git-cage.git
cd git-cage
cargo install --path . --locked
```

---

## 快速开始

### 1. 30 秒本地体验（无需任何 AI 助手账号）

进入任意至少有一次提交的 Git 仓库：

```sh
cage doctor
cage init --write-config
cage run --name smoke --no-tui -- git status --short --branch
cage list --json
cage logs smoke --tail 10
cage clean --id smoke
```

> [!TIP]
> 后续执行合并前，请先提交新生成的 `.cage.toml`（或将其加入 `.git/info/exclude`），保持主工作区干净。

### 2. 双助手并行赛马并合并优胜方案

如果本机已安装并登录 `codex` 和 `claude`：

```sh
cage race --agents codex,claude \
  -p "Add a regression test for empty input" \
  --verify "cargo test"
```

进入 TUI 仪表盘后：
1. 实时观察两个助手在不同工作树中的输出，**冲突雷达**会自动提示两边同时改动的文件；
2. 等待退出后的 `--verify` 自动测试结果（`[PASS]` / `[FAIL]`）；
3. 用 `j` / `k` 切换方案，按 `d` 审查彩色 Diff，按 `v` 查看验证日志，或按 `o` 直接用 Cursor / VS Code / Zed 打开对应工作树；
4. 按 `m` 在面板内直接合并或压缩合并（`s`），也可以按 `q` 退出后用命令行审查合并：

```sh
cage open race-codex-1
cage accept race-codex-1 --squash
```

### 3. 在隔离工作树中运行单个助手

```sh
cage run --base HEAD -a codex --name docs -p "为公共 API 编写文档"
```

---

## 命令参考

用 `cage --version`（`-V`）查看版本，用 `cage help <command>` 或 `cage <command> --help`（`-h`）查看详细帮助。

| 命令 | 参数与选项 | 行为 |
| --- | --- | --- |
| `doctor` | — | 检测 Git、宿主助手、桌面编辑器与当前系统的沙箱级别。 |
| `init` | `--write-config` | 准备 `.cage/`；传入 `--write-config` 时仅在 `.cage.toml` 不存在时写入默认配置。 |
| `spawn <name>` | `--base <ref>` | 从 `HEAD` 或指定提交创建工作树并准备环境，不启动助手。 |
| `run` | `-a, --agent <name>`、`-p, --prompt <text>`、`--name <id>`、`--base <ref>`、`-- <cmd...>` | 从 `HEAD` 或指定版本创建任务。指定助手时可在 `--` 后追加参数，未指定时可直接透传命令。默认 ID 为 `run-<Unix 毫秒>`。 |
| `resume <id>` | `-a, --agent <name>`、`-p, --prompt <text>`、`-- <args...>` | 复用原工作树、分支、端口和本地改动。默认沿用已记录的助手，可用 `-a` 覆盖。 |
| `race` | `--agents <a,b,...>`、`-p, --prompt <text>` | 至少提供一个适配器与共用提示词；任务 ID 为 `race-<助手名>-<序号>`（从 1 开始）。 |
| `run`、`resume`、`race` | `--verify <command>`、`--verify-timeout <SECONDS>` | 独立覆盖验证命令与超时时间（默认 300 秒）。 |
| `run`、`resume`、`race` | `--no-tui`、`--no-sandbox`、`--unsafe-auto-approve` | 无界面流式输出、跳过文件系统写入围栏、或在无写入围栏时强制开启助手自动批准。 |
| `list` | `--json` | 以表格或 JSON 显示任务 ID、助手、状态、分支、端口、验证结果和改动文件数。 |
| `diff <id>` | `--stat` | 查看相对任务起始提交的改动。加 `--stat` 仅显示统计和未跟踪路径。 |
| `logs <id>` | `--tail N` | 输出已保存的终端日志，可只取最后 N 行。 |
| `ui` | — | 重新打开仪表盘，回放 ANSI 终端历史并恢复退出状态与验证结果。按 `r` 继续会话。 |
| `open <id>` | `--with <editor>` | 启动指定编辑器，默认依次检测 `cursor`、`code`、`zed`。 |
| `accept <id>` | `--squash`、`--keep`、`--prune-others` | 合并到当前分支；`--squash` 将全部改动压成一次提交。 |
| `clean` | `--id <id>`、`--force` | 按 ID 清理单个任务，省略时清理全部任务。 |

### 检查并恢复任务

`docs` 任务退出后，可先检查改动，再回到同一工作树继续。

```sh
cage list
cage diff docs --stat
cage logs docs --tail 30
cage resume docs -p "为每个公共方法添加示例"
```

`cage run --base <ref>` 支持分支、标签或提交。恢复任务时，Cage 复用已有工作树，由助手 CLI 自行恢复会话。通过 `spawn` 或命令透传创建的任务可指定助手，也可传入新命令，例如 `cage resume <id> -- git status`。

### 内置适配器

| 适配器 | 自动批准参数 | 恢复方式 |
| --- | --- | --- |
| `codex` | `--dangerously-bypass-approvals-and-sandbox` | 默认使用 `resume --last --include-non-interactive`，提供提示词时使用 `exec resume --last` |
| `claude` | `--dangerously-skip-permissions` | `--continue` |
| `aider` | `--yes-always` | `--restore-chat-history` |
| `dsh` | 带提示词的无界面模式使用 `--approval-policy never` | 交互模式传入 `-- --resume <session-id>`，带提示词时传入 `-p <text> -- --session-id <session-id>` |
| `gemini` | `--approval-mode yolo` | `--resume latest` |
| `opencode` | `--auto` | `--continue` |

Cage 仅在启用自身的 OS Filesystem 沙箱时默认添加自动批准参数。仪表盘快捷键无法传入会话 ID，恢复 `dsh` 会话请使用命令行。

### 审查、快照与清理安全机制

- **`accept` 安全护栏**：要求主工作区干净，并拒绝在分离 `HEAD` 状态下合并。合并前会自动为任务未提交改动打快照（自动排除环境准备时记录的复制文件和符号链接），并拒绝自动提交未跟踪（`??`）敏感文件以及在 `base_commit` 中不存在的新增/重命名/复制暂存敏感路径（如 `.env`、`.env.*`、`*.pem`、`*.key`、`id_rsa`）。文件名恰好为 `.env.example`、`.env.sample`、`.env.template` 的模板可通过检查。合并或压缩合并发生冲突时会自动中止并还原主工作区。
- **默认仅清理胜出任务**：`accept` 成功后默认**只删除被采纳任务的工作树与分支**；使用 `--keep` 保留全部任务，使用 `--prune-others` 一并丢弃其余任务（含未保存改动），两选项互斥。使用 `--prune-others` 时，Cage 会在生成快照或合并之前检查所有任务的租约锁。
- **安全清理 `clean`**：使用 `git worktree remove` 和 `git branch -d`，默认拒绝清理脏工作树与未合并分支（注意压缩合并后 Git 仍可能视原分支为未合并）。**`--force` 会丢弃未合并分支、本地改动和未跟踪文件。**
- **任务 ID 与无界面模式**：ID 转小写后仅保留 ASCII 字母、数字、`-` 和 `_`（为空时使用 `task`，Windows 保留设备名自动加 `task-` 前缀）。`--no-tui` 下 `run` 实时流式输出 PTY，`race` 输出汇总表（至少有一个方案退出码为 0 且通过验证即返回成功）。

---

## 仪表盘快捷键

| 模式 | 按键 | 操作 |
| --- | --- | --- |
| 普通 | `j` / `↓`、`k` / `↑` | 选择下一个或上一个任务。 |
| 普通 | `r` | 原地恢复所选的空闲或已退出任务。启动后按 `i` 附着。 |
| 普通 | `c` | 清理所选任务。按 `f` 切换强制清理以丢弃未提交或未合并的改动，按 `c` 或 `Enter` 确认。仪表盘保持打开并刷新冲突信息。 |
| 普通 | `i` / `Enter` | 附着到所选任务的活动 PTY。 |
| 已附着 | `Ctrl+]`（兼容 `Ctrl+5`） | 断开附着。`Esc`、`Ctrl+C`、Alt 组合字符、F1–F12、导航键与粘贴内容（支持括号粘贴）均透传给子进程。 |
| 普通 | `PgUp` / `PgDn`、`Ctrl+u` / `Ctrl+d` | 每次滚动 10 行终端历史（`G` / `End` 回到底部，单任务默认缓存 4,000 行）。 |
| 普通 | `d` | 打开彩色 Diff 视图（显示 `--stat` 摘要、相对基线的已提交/未提交改动及未跟踪路径）。 |
| Diff | `j` / `k`、`↓` / `↑`、`PgUp` / `PgDn`、`Ctrl+u` / `Ctrl+d` | 滚动 1 行或 10 行（`g` / `Home` 回顶部，`d` / `Esc` 返回终端）。 |
| 普通 | `v` | 打开验证日志（`j`/`k`/上下键滚动，`Home` 回顶部，`v`/`q`/`Enter`/`Esc` 关闭）。 |
| 普通 | `o` | 用桌面编辑器打开所选工作树。 |
| 普通 | `m` | 打开合并确认框（`m`/`Enter` 普通合并，`s` 压缩合并，`p` 切换是否清理其他任务）。 |
| 普通 | `q` / `Ctrl+C` | 退出（有任务或验证运行中时 `q` 弹出确认框；`Ctrl+C` 立即退出）。 |

确认框中按 `n` 或 `Esc` 取消。附着时底栏高亮显示 `[ATTACH | Ctrl+] to detach]`。在 Unix 系统上，`run`、`resume`、`race`、`ui` 收到 `SIGTERM`、`SIGHUP`、`SIGINT` 后会执行优雅退出，恢复终端并清理受保护的进程树（再次收到信号则立即终止）。

---

## 配置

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
extra_rw_paths = []

[verify]
command = "cargo test"
timeout_secs = 300

[adapters.local]
program = "my-agent"
args = ["run"]
resume_args = ["resume", "--last"]
prompt_flag = "-p"
auto_approve_args = ["--yes"]
rw_config_dirs = []
```

- **环境准备默认关闭（需主动启用）**：`copy` 和 `symlink` 默认均为 `[]`。`copy` 填写仓库相对路径用于复制到各任务，`symlink` 用于共享只读资源。Landlock 下指向工作树外部的符号链接目标默认只读；Rust 项目建议保留独立构建目录，或将 `CARGO_TARGET_DIR` 指向任务内的可写目录。
- **验证可选**：省略 `[verify]` 默认跳过验证；兼容旧版顶层写法 `verify = "cargo test"`（超时 300 秒）。任务以退出码 0 结束后，Cage 在任务目录中通过 `sh -c`（Windows 为 `cmd /C`）执行验证，验证过程不受助手沙箱限制。
- **本地终端日志**保存在 `.cage/logs/<id>.log`，每个任务保留最新的 `max_log_bytes` 字节（默认 4 MiB），Unix 权限为 `0600`。恢复任务会追加输出。`cage ui` 支持滚动查看回放的 ANSI 历史，只有活动 PTY 能接收输入。
- **隐私** — 原始终端输出可能包含敏感文本。运行任务前设置 `persist_logs = false` 可关闭新日志写入。退出码与验证结果仍会保存。`clean` 或 `accept` 移除任务时会自动删除对应的日志和元数据。
- **写入白名单扩展**：`extra_rw_paths` 支持绝对路径或仓库相对路径；按适配器配置的 `rw_config_dirs` 仅允许绝对路径或 `~/` 路径（拒绝相对路径以防污染主工作区）。
- **任务环境变量**：注入 `CAGE_TASK_ID`、`CAGE_PORT`（从 `base_port` 探测可用端口），竞赛模式额外注入 `CAGE_RACE_AGENT`。设 `scrollback = 0` 可关闭终端历史缓存。

### 自定义适配器模板

上面的 `[adapters.local]` 示例假设本地程序名为 `my-agent`，支持 `run` 和 `resume --last`。接入 `zcode`、`pi`、`agy` 或内部工具时，将 `program` 改为实际可执行文件名，并按该 CLI 支持的参数修改数组，每个元素代表一个参数。

```sh
cage run -a local --name review -p "审查解析器"
cage resume review
```

配置非空的 `resume_args` 即可启用恢复功能，恢复时它会替代 `args`。提示词默认作为位置参数，可用 `prompt_flag` 指定前置参数名，也可在任一参数数组内用 `{prompt}` 指定插入位置，此时必须提供提示词。使用仪表盘 `r` 时，请确保 `resume_args` 无需提示词即可运行。`auto_approve_args` 与内置助手遵循相同的沙箱策略。

---

## 架构设计

```mermaid
flowchart LR
    CLI["CLI (clap)"] --> TM["TaskManager"]
    TM --> SD["SandboxDriver<br/>(Landlock / Seatbelt / Job Object)"]
    SD --> PTY["PTY 工作线程<br/>(线程内就地解析 vt100::Parser)"]
    PTY -->|"TerminalDirty / ProcessExited"| BUS["AppEvent (mpsc)"]
    CR["ConflictRadar<br/>(每 2 秒 Git 轮询)"] -->|"ConflictSnapshot"| BUS
    VER["Verifier<br/>(退出后自动验收)"] -->|"VerifyFinished"| BUS
    BUS --> UI["TUI 仪表盘<br/>(ratatui + tui-term)"]
```

- **零异步运行时、零 `libgit2`**：纯 `std::thread` + `std::sync::mpsc` + `Arc<Mutex<T>>`，所有 Git 操作调用原生 `git`。
- **主 UI 线程零阻塞**：每个 PTY 后台线程独立解析终端字节流写入共享 `vt100::Parser`，仅向 UI 线程发送轻量 `TerminalDirty` 事件。
- **精准冲突雷达**：合并统计相对 `base_commit` 的已提交与未提交变更（排除环境准备复制文件与符号链接），实时标记多工作树共同改动路径。
- **跨进程任务租约锁**：通过 `.cage/locks/<id>.lock` 排他文件锁防止其他终端对运行中或验证中的任务并发执行 `accept` / `clean`。

---

## 沙箱级别与安全威胁模型

> [!IMPORTANT]
> **请仅用于可信仓库与可信提示词。** OS Filesystem 级别提供的是**写入围栏（Write Fence）**，用于防止助手意外修改主工作区与宿主文件——**它不隔离宿主文件系统读取，也不限制对外网络访问**。Process Tree Only 和 Disabled 不具备文件系统写入围栏，且 `--verify` 验证命令在助手沙箱外执行。请勿用 `git-cage` 运行不可信代码、恶意代码或对抗性提示词。

运行 `cage doctor` 可查看当前宿主的沙箱能力：

| 平台或设置 | 级别 | 隔离范围与清理机制 |
| --- | --- | --- |
| **Linux** | OS Filesystem | 通过 `__sandbox-exec` 自重执行施加内核 Landlock 规则（`/` 默认只读/可执行，除下方窄白名单外禁止写主工作区）后原地 `exec`。清理时经 `/proc` 递归回收后代进程并通知进程组；内核不支持时降级为 Process Tree Only。 |
| **macOS** | OS Filesystem | 调用 `/usr/bin/sandbox-exec` 加载动态生成的 Seatbelt `.sb` 策略，RAII 守卫退出时删除策略文件并终止进程组；工具缺失时降级为 Process Tree Only。 |
| **Windows** | Process Tree Only | 使用匿名 Win32 Job Object（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`），关闭句柄时强杀整棵进程树，避免文件锁阻塞 `git worktree remove`。无文件系统写入限制。 |
| `--no-sandbox` 或 `sandbox.disable = true` | Disabled | 跳过 OS 文件系统写入围栏，仍保留进程树清理守卫以确保正常退出与信号清理。 |

**默认写入白名单（OS Filesystem 级别）**：当前任务工作树、临时目录（如 `/tmp`）、所选适配器配置目录、`extra_rw_paths`、必要设备、共享 Git 对象、任务 Git 元数据，以及 `refs/heads/cage/` 与 `logs/refs/heads/cage/` 命名空间（保护 `main` 和标签；任务仍可写入 `cage/` 命名空间下的分支引用）。凡会暴露整个主工作区的宽泛授权都会被自动跳过。

**自动批准**仅在 OS Filesystem 级别下默认启用。使用 Codex 时，适配器会跳过 Codex 自带的沙箱与批准提示，由 Cage 提供写入围栏。在 Process Tree Only 或 Disabled 级别，显式传入 `--unsafe-auto-approve` 可启用自动批准，但不会增加写入围栏。

---

## 已知限制

- 在未使用 cgroups 的 Unix 系统上，若孙进程调用 `setsid()` 脱离进程组且在其父进程自然退出后仍存活，可能逃逸清理。
- 在 Windows 上，进程创建与绑定 Job Object 之间存在极短暂窗口（此期间快速退出的命令已做兼容处理，不会误报错误）。
- `.git/refs/heads/cage` 的精细写入授权面向 Git 标准 `files` 引用后端，暂未专门适配 `reftable`。

---

## 参与贡献与许可证

欢迎提交 Issue 和 Pull Request！工程模块边界、约束规范与提交前必检门禁（`cargo fmt`、`cargo clippy --all-targets -- -D warnings`、`cargo test`）详见 [AGENTS.md](AGENTS.md)。

本项目基于 [MIT 许可证](LICENSE) 开源。
