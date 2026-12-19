<div align="center">

# git-cage (`cage`)

**零配置、免 Docker 的 Git Worktree 沙箱与非交互多编程助手并发编排 TUI。**

在各自独立的 Git 工作树中以独立后台 Worker 并行派发 `codex`、`claude`、`aider`、`dsh`、`gemini`、`opencode` 或任意自定义 CLI——在统一的全仓库实时工作台中查看 ANSI 流式日志、自动探测跨分支文件冲突、任务结束后自动跑测试验收、弹窗追问续跑、内置彩色 Diff 审查，并一键合并或压缩合并最优方案。

[![CI](https://github.com/xiaopaLLL/git-cage/actions/workflows/ci.yml/badge.svg)](https://github.com/xiaopaLLL/git-cage/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/xiaopaLLL/git-cage?display_name=tag&color=blue)](https://github.com/xiaopaLLL/git-cage/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)
[![Rust 1.89+](https://img.shields.io/badge/rust-1.89%2B-orange.svg)](https://www.rust-lang.org/)
[![Platforms](https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows-lightgrey.svg)](#沙箱级别与安全威胁模型)

**[English](README.md) · [简体中文](README_ZH.md)**

<br />

![git-cage 实机演示：在 Linux Landlock 沙箱下并行运行 codex 与 claude、触发冲突雷达、自动跑测试验收、查看 Diff 并一键压缩合并](assets/demo.gif)

<sub>Linux Landlock 环境下并行运行 <code>codex</code> 与 <code>claude</code>、触发冲突雷达、执行 <code>--verify "cargo test --lib"</code>、审查 Diff 并一键压缩合并的实机录制（<code>cage run -a codex,claude -p "Add TTL expiration" --verify "cargo test --lib" --ui</code>）。</sub>

</div>

---

## 为什么选择 `git-cage`？

想在同一个仓库里让多个 AI 编程助手并行干活，通常面临尴尬的取舍：放同一个目录容易互相覆盖文件；手动折腾多个 `git worktree`、终端窗口和原生 Agent TUI 套娃又极其繁琐；上 Docker 容器不仅启动慢，还要重新配置 SSH、GPG 和各家 Agent 的登录凭据。

`git-cage` 是一个**纯同步、多线程的 Rust 单文件程序**，直接基于原生 `git worktree`、独立后台 Worker 和操作系统级轻量沙箱构建：

- **零配置复用宿主 CLI** — Cage 自动发现 `PATH` 中的六种内置非交互助手并沿用本机登录态，无需向 Cage 提供 API 密钥，零遥测。也可在 `.cage.toml` 中自定义适配器，或通过 `--` 透传任意命令。
- **独立后台 Worker（免常驻 Daemon）** — `cage run` 创建或复用隔离工作树（`.cage/worktrees/<id>`、独立分支 `cage/<id>/work`、不冲突的 `CAGE_PORT`、私有临时目录 `.cage/tmp/<id>`），拉起脱离父终端的 `__worker` 子进程（使用单向只读输出 PTY 实时刷盘日志）后立即归还命令行。Cage 只向 `.git/info/exclude` 幂等追加一次 `.cage/`，**绝不污染 `.gitignore`**。
- **OS 级文件系统写入围栏** — 在 Linux 使用内核 **Landlock**、在 macOS 使用 **Seatbelt** 阻止助手误改主工作区、白名单外宿主路径、全局 `/tmp`、其他并行任务的分支以及 `main`/标签等共享 Git 引用——并默认对 `--verify` 同样施加写围栏（Windows 通过 Win32 Job Object 保证进程树完整回收，并自动解包 `.cmd`/`.bat` npm shim）。
- **统一 `cage run` 覆盖单任务、多助手并发与 `-r` 续跑** — 单任务运行、逗号分隔 `-a codex,claude`（或 `-a claude,claude`）并发对比并自动去重命名、支持 `-p` / `--prompt-file` / stdin（`-`）传入提示词、`-r <id>` 原地续跑、`--json` 输出机器可读元数据、脚本/CI 使用 `--wait` 阻塞等待、交互观察直达 `--ui`。
- **全仓库统一 `cage ui` 实时工作台** — 跨终端实时同步仓库内全部任务状态（`RUN` / `VER` / `OK` / `ERR` / `KILL` / `IDLE`），实时跳秒显示耗时并醒目展示 `last_error`，按真实窗格尺寸增量 Tail 日志，实时刷新冲突雷达，支持按 `r` 弹窗追问、按 `x` 停止任务、按 `d` 看彩色 Diff、按 `v` 看验证日志、按 `m` 一键合并/压缩合并；按 `q` / `Ctrl+C` 随时安全退出工作台，绝不中断后台正在运行的任务。

### 方案对比

| 能力 | `git-cage` | 手动 `git worktree` | Docker / Devcontainer |
| --- | :---: | :---: | :---: |
| 启动耗时 | **毫秒级** | 毫秒级 | 数秒至数分钟 |
| 直接复用本机助手 CLI 登录态 | **零配置直通** | 支持 | 需手动挂载凭据/环境变量 |
| 继承原生 Git SSH / GPG / 全局配置 | **原生 `git`** | 原生 `git` | 需额外宿主机映射 |
| 保护 `main` 与主工作区的文件写入围栏 | **OS 内核级（Linux/macOS）** | 无 | 容器隔离 |
| 独立后台 Worker + 统一实时监控 TUI 工作台 | **开箱即用** | 手动拼 tmux | 需自行搭建 |
| 跨工作树实时文件冲突雷达 | **内置** | 无 | 无 |
| 多 Agent 并发对比 + 自动 `--verify` + 一键压缩合并 | **内置** | 手写脚本 | 手写脚本 |

---

## 界面预览

<table>
  <tr>
    <td width="50%">
      <img src="assets/dashboard.png" alt="分屏 TUI 仪表盘、冲突雷达与自动验证标记" />
      <p align="center"><b>统一分屏 TUI + 冲突雷达 + 自动验收</b><br /><sub>按真实窗格尺寸实时增量 Tail ANSI 日志、Landlock 沙箱状态、跨工作树冲突提示与测试通过徽章。</sub></p>
    </td>
    <td width="50%">
      <img src="assets/diff-view.png" alt="git-cage 内置彩色 Diff 视图" />
      <p align="center"><b>内置彩色 Diff 视图（<code>d</code>）</b><br /><sub>合并前直接查看 <code>--stat</code> 摘要、相对基线的已提交/未提交补丁及未跟踪文件。</sub></p>
    </td>
  </tr>
</table>

---

## 安装

### 安装最新正式版

即使安装脚本来自 `main`，默认下载的也是 [GitHub 最新正式版](https://github.com/xiaopaLLL/git-cage/releases/latest)。仓库源码可能更新。要使用尚未发布的功能，请按下方开发版说明安装。

**Linux / macOS：**

```sh
curl -fsSL https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.sh | sh
```

**Windows（PowerShell）：**

```powershell
irm https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.ps1 | iex
```

脚本会校验正式版压缩包的 SHA-256，并在替换前启动候选程序。可用 `CAGE_VERSION=vX.Y.Z` 指定已发布且有对应安装包和校验文件的版本。默认目录为 `~/.local/bin` 或 `%LOCALAPPDATA%\git-cage\bin`，可通过 `CAGE_INSTALL_DIR` 覆盖。Windows 默认将目录追加到用户和进程 PATH，设置 `CAGE_NO_MODIFY_PATH=1` 可跳过此操作。

安装后会显示安装位置和实际生效的命令路径。如果目标文件或 PATH 中生效的程序版本更高，脚本默认中止。确认需要降级时再设置 `CAGE_ALLOW_DOWNGRADE=1`。可用 Bash 的 `type -a cage` 或 PowerShell 的 `Get-Command cage -All` 排查重复安装。安装后请运行 `cage --version` 和 `cage doctor`。

### 安装 main 开发版（Rust 1.89+）

设置 `CAGE_CHANNEL=main` 后，脚本会用 Cargo 从主分支编译，尚未创建 Release 时也可安装。此模式下请取消设置 `CAGE_VERSION`。

```sh
curl -fsSL https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.sh | CAGE_CHANNEL=main sh
```

```powershell
$env:CAGE_CHANNEL = "main"
try { irm https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.ps1 | iex }
finally { Remove-Item Env:CAGE_CHANNEL }
```

如果当前生效的命令已经由 Cargo 管理，建议直接更新，避免重复安装。

```sh
cargo install --git https://github.com/xiaopaLLL/git-cage --branch main --locked --force
```

### 通过 `cargo-binstall` 安装

```sh
cargo binstall git-cage
```

### 下载预编译二进制

前往 [GitHub Releases](https://github.com/xiaopaLLL/git-cage/releases) 下载对应平台的压缩包与 SHA-256 校验文件：

- **Linux（`x86_64-unknown-linux-gnu`）**：`cage-x86_64-unknown-linux-gnu.tar.gz`
- **Linux 静态版（`x86_64-unknown-linux-musl`）**：`cage-x86_64-unknown-linux-musl.tar.gz`，以对应 Release 的附件为准
- **macOS Apple Silicon（`aarch64-apple-darwin`）**：`cage-aarch64-apple-darwin.tar.gz`
- **macOS Intel（`x86_64-apple-darwin`）**：`cage-x86_64-apple-darwin.tar.gz`
- **Windows（`x86_64-pc-windows-msvc`）**：`cage-x86_64-pc-windows-msvc.zip`

解压后将 `cage`（Windows 为 `cage.exe`）放入 `PATH` 目录即可使用。新的 Linux 构建使用 Ubuntu 22.04，GNU 版要求的 glibc 版本不高于 2.35。可用 `CAGE_LIBC=musl` 选择静态版。旧 Release 可能没有静态版或对 glibc 要求较高，遇到兼容性问题可改用开发版在本机编译。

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
cage run --name smoke --wait -- git status --short --branch
cage list --json
cage logs smoke --tail 10
cage clean --id smoke
```

> [!TIP]
> 后续执行合并前，请先提交新生成的 `.cage.toml`（或将其加入 `.git/info/exclude`），保持主工作区干净。

### 2. 多助手并行对比并合并优胜方案

如果本机已安装并登录 `codex` 和 `claude`：

```sh
cage run -a codex,claude --name ttl \
  -p "Add a regression test for empty input" \
  --verify "cargo test" \
  --ui
```

进入统一 `cage ui` 工作台后：
1. 实时观察两个独立后台 Worker 的流式输出，**冲突雷达**会自动提示全仓库各工作树同时改动的文件；
2. 等待退出后的 `--verify` 自动测试结果（`[PASS]` / `[FAIL]`）；
3. 用 `j` / `k` 切换任务，按 `d` 审查彩色 Diff，按 `v` 查看验证日志，按 `r` 弹窗发送追问指令，按 `x` 停止运行中的任务，或按 `o` 直接用 Cursor / VS Code / Zed 打开对应工作树；
4. 按 `m` 在面板内直接合并或压缩合并（`s`），也可以随时按 `q` 退出面板（后台任务继续运行）并用命令行审查合并：

```sh
cage open ttl-codex
cage accept ttl-codex --squash
```

### 3. 后台派发单任务、实时跟日志、停止或 `-r` 续跑

```sh
# 后台派发并立刻归还终端
cage run --base HEAD -a codex --name docs -p "为公共 API 编写文档"

# 在任意终端实时跟踪日志（Ctrl+C 仅退出跟随，不会终止任务）
cage logs docs -f

# 停止运行中或验证中的任务（加 --all 可停止全部活动任务）
cage stop docs

# 在同一工作树继续追问（自动沿用已保存的 --verify 配置）
cage run -r docs -p "为每个公共方法添加示例"
```

---

## 命令参考

用 `cage --version`（`-V`）查看版本，用 `cage help <command>` 或 `cage <command> --help`（`-h`）查看详细帮助。

| 命令 | 参数与选项 | 行为 |
| --- | --- | --- |
| `doctor` | — | 检测 Git、宿主助手、桌面编辑器、宿主沙箱级别，并输出针对当前平台的 `Next Steps` 引导。 |
| `init` | `--write-config` | 准备 `.cage/`；传入 `--write-config` 时仅在 `.cage.toml` 不存在时写入默认配置。 |
| `spawn <name>` | `--base <ref>` | 在 `cage/<id>/work` 分支上从 `HEAD` 或指定提交创建工作树并准备环境，不启动后台 Worker。 |
| `run` | `-a, --agent <a,b>`、`-p, --prompt <text>`、`--prompt-file <PATH>`、`-r, --resume <id>`、`--name <id>`、`--base <ref>`、`--verify <cmd>`、`--verify-timeout <SECONDS>`、`--wait`、`--require-all`、`--plain`、`--raw`、`--ui`、`--json`、`--no-sandbox`、`--unsafe-verify`、`--unsafe-auto-approve`、`-- <cmd...>` | 启动独立后台 Worker，或通过 `-r <id>` 续跑已有任务。给 `-p` 或 `--prompt-file` 传入 `-` 可从 stdin 读取 UTF-8 提示词（与 `--ui` 互斥）。默认打印启动的任务 ID 后立即返回终端；单独使用 `--json`（不带 `--wait`）输出已启动任务元数据的 JSON 数组（`id`、`agent`、`branch`、`path`、`port`、`log_path`）；`--wait` 阻塞等待并流式输出（多任务打印汇总表），`--wait --json` 仅在 stdout 输出 `WaitSummaryJson`。`--require-all` 必须与 `--wait` 同用，要求所有启动的任务均成功（默认至少一个成功）。`--plain` 从 `--wait` 输出中剥离 ANSI/ConPTY 控制序列，`--raw` 保留原始字节（默认）；两者都要求配合 `--wait`，且彼此互斥、也与 `--json` 互斥。`--ui` 打开 `cage ui` 并聚焦首个启动的任务。 |
| `stop` | `<id>` \| `--all` | 通过跨平台停止哨兵安全停止指定活动任务或仓库内全部活动任务。 |
| `ui` | `--no-sandbox`、`--unsafe-verify`、`--unsafe-auto-approve` | 打开全仓库统一实时工作台；选项用于工作台内按 `r` 派发追问任务。 |
| `list` | `--fast`、`--json` | 以表格或 JSON 显示任务 ID、助手、状态（`ACTIVE`、`VERIFYING`、`EXITED(code)`、`ERROR`、`KILLED`、`IDLE`）、分支、端口、验证结果、耗时（`DURATION`）、改动文件数及 `last_error`。`--fast` 不对每个任务调用 Git：改动数显示为 `?`（JSON 为 `changes: null`），尚未重新核验指纹的通过结果显示 `PASS?`，旧版缺少指纹的通过结果显示 `STALE`；不带 `--fast` 的普通 `list` 会重新校验指纹并显示 `PASS` 或 `STALE`。JSON 行包含 `started_at_ms`、`finished_at_ms`、`duration_ms`、`changes` 与 `last_error`。 |
| `show <id>` | `--json` | 显示单个任务的详细元数据与状态，包括实际持久化的 `sandbox_tier`（未记录沙箱级别时，例如旧版元数据，文本显示 `unknown`、JSON 返回 `null`）。绝不暴露 `verify_cmd`、提示词、环境变量或原始命令参数。 |
| `diff <id>` | `--stat`、`--include-untracked` | 查看相对任务起始提交的改动。`--stat` 仅显示统计和未跟踪路径。`--include-untracked` 为只读操作，额外提供未跟踪文本预览与统计，跳过敏感文件和已水合路径，对二进制/符号链接/非常规文件做安全摘要，且单文件预览上限 64 KiB、总输出上限 256 KiB，并按 UTF-8 安全截断。 |
| `compare <id-a> <id-b>` | `--stat`、`--json` | 只读比较两个任务：支持相同或不同基线，使用中性措辞（不判定胜者）报告带 `same_content` 的 `only_a`、`only_b` 与 `both_modified` 条目；未传 `--stat` 时附带受大小上限约束的 diff。 |
| `logs <id>` | `--tail <LINES>`、`-f, --follow`、`--plain`、`--raw` | 输出已保存的终端日志（可只取最后 N 行），或持续跟随运行中任务的日志直至结束。`--plain` 将 ANSI/ConPTY 控制序列剥离为干净的 UTF-8 文本；与 `--tail` 同用时按可见非空行计数。`--raw` 输出未经过滤的原始字节（默认），与 `--plain` 互斥。`--follow` 可正确处理日志回卷。 |
| `open <id>` | `--with <editor>` | 启动指定编辑器，默认依次检测 `cursor`、`code`、`zed`。 |
| `verify <id>` 或 `verify --all` | `--cmd <cmd>`、`--verify-timeout <秒>`、`--unsafe-verify` | 在现有任务工作树中重新验收，无需运行 Agent。 |
| `accept <id>` | `--squash`、`--keep`、`--prune-others`、`--allow-failed` | 检查任务结果与本地文件冲突后合并到当前分支。合并前始终在任务租约下刷新验证状态，拒绝过期或旧版无指纹的通过结果，直到 `cage verify <id>` 重新通过。 |
| `wait <ids...>` 或 `wait --all` | `--timeout <SECONDS>`、`--json`、`--require-all` | 等待已有任务完成，但不会停止它们。Ctrl+C/SIGTERM 只退出等待命令，不会停止后台 Worker；达到 `--timeout` 时以非零状态退出。`--json` 在 stdout 输出 `WaitSummaryJson`。默认要求至少一个任务成功，`--require-all` 要求全部目标任务成功。尚未运行的 `spawn` 任务会立即判定失败。 |
| `clean` | `--id <id>`、`--force`、`--dry-run`、`--json` | 按 ID 清理单个任务，省略 `--id` 时清理全部任务。`--dry-run` 为只读预览（`--json` 必须配合 `--dry-run`）；即使指定 `--force`，活动任务也始终会被阻止清理。未使用 `--dry-run` 时，`--force` 会丢弃未合并分支、本地改动与未跟踪文件。 |

### 合并前重新验收

```bash
cage verify ttl-codex --cmd "cargo test" --verify-timeout 600
cage verify ttl-codex
cage accept ttl-codex --squash
```

验收命令和超时默认沿用任务保存值，其次使用仓库配置。显式覆盖会保存，供后续验收和续跑使用。验收沿用常规沙箱策略，`--unsafe-verify` 仅对本次调用生效。使用 `cage stop <id>` 可取消验收。`cage verify --all` 依次检查任务，若任一任务忙碌、缺少命令或验收失败，或不存在任何任务，则以非零状态退出。手动验收保留 Agent 的退出状态、错误及执行时间。

自动验收和手动验收都会比对命令执行前后的任务分支、HEAD、暂存区、工作区修改及未被忽略的未跟踪文件，排除环境准备时复制或链接的路径。建议将生成物放在 Git 已忽略的目录。验收时发生改动、通过后又修改代码，或旧版 PASS 缺少匹配快照时，`list`、JSON 和工作台会显示 `STALE`。请执行 `cage verify <id>` 重新验收。快照仅覆盖任务工作树，最终合并还可能包含目标分支的新改动。`cage list --fast` 会跳过 Git 检查，将未知改动数显示为 `?`（JSON 为 `changes: null`），并将尚未核验指纹的通过结果显示为 `PASS?`；运行不带 `--fast` 的 `cage list` 或 `cage show <id>` 可刷新。

`accept` 持有任务锁时会再次检查结果。验收失败、Worker 出错、任务被停止或 Agent 退出失败时，需要在 CLI 显式传入 `--allow-failed` 批准合并。这个选项无法跳过活动任务锁、过期或进行中的验收以及本地文件保护。未配置验收的任务在成功运行或手动 `spawn` 后仍可正常合并。普通合并和压缩合并都会预检主工作区中的忽略文件及文件与目录冲突。被拦截后请先移开冲突文件，再检查任务分支。此时任务分支可能已经生成快照提交，需要重新验收。

### 任务 ID、多助手并发与 `-r` 续跑规则

- **任务 ID 命名与自动去重：** ID 转小写后仅保留 ASCII 字母、数字、`-` 和 `_`（为空时使用 `task`，Windows 保留设备名自动加 `task-` 前缀）。
  - **单任务：** 传 `--name <id>` 时直接使用该 ID（若已存在则报错并提示改用 `cage run -r <id> ...`）；省略 `--name` 时为 `run-<Unix 毫秒>`（撞名自动去重）。
  - **多助手并发（`-a codex,claude` 或 `-a claude,claude`）：** 列表中只出现一次的助手命名为 `<前缀>-<助手名>`，重复或撞名时自动追加 `-1`、`-2` 等后缀；`<前缀>` 优先取 `--name`，否则取 `run-<Unix 毫秒>`。
- **分支命名与旧版本兼容：** 新建任务默认使用 `cage/<id>/work` 分支，使 OS 沙箱能够将写权限精确收口到 `.git/refs/heads/cage/<id>/` 与 `.git/logs/refs/heads/cage/<id>/`，彻底阻断跨任务篡改分支引用。已有仓库中的旧 `cage/<id>` 分支仍完全兼容 `accept`、`clean`、`resume` 与自动发现。
- **智能续跑（`-r <id>`）：** `-r` 与 `--name`、`--base` 及多助手列表互斥。仅当**沿用同一适配器且该任务已有运行记录**时才调用 `adapter.resume_command`；若切换了不同适配器（如 `-r docs -a claude`）或对 `cage spawn` 创建的空工作树首次执行，则调用 `adapter.build_command`。
- **持久化验证配置：** `verify` 命令与超时时间会持久化在 `.cage/meta/<id>.json` 中，`cage run -r <id>` 与仪表盘 `r` 追问默认自动沿用，传入 `--verify` / `--verify-timeout` 时覆盖并更新。
- **脚本与 CI 等待模式（`--wait`）：** 单任务实时向 stdout 流式输出日志，并在任务退出码为 0（未被停止）且验证通过（若已配置）时返回 0；多任务等待全部完成后打印汇总表，至少有一个方案退出码为 0 且通过验证即返回 0。

### 内置非交互适配器

`git-cage` 彻底聚焦**非交互流式自动化编排**，绝不在 `cage` 内嵌任何原生 Agent TUI。使用内置或自定义适配器时**必须传入非空 `-p / --prompt` 或 `--prompt-file`**（传入 `-` 可从 stdin 读取；通用 `-- <cmd...>` 命令透传不受此限）。在 Windows 上，npm/pnpm/yarn 生成的 `.cmd` shim（如 `codex.cmd`、`claude.cmd`、`gemini.cmd`、`dsh.cmd`、`opencode.cmd`）会被自动解包并直接启动 `node.exe` 或真实 `.exe`，通用 `.cmd`/`.bat` 脚本则经严格校验与转义防御 BatBadBut 注入。

| 适配器 | 首次运行命令 | 自动批准参数 | 续跑方式（同适配器 `-r`） |
| --- | --- | --- | --- |
| `codex` | `codex exec ... <prompt>` | `--dangerously-bypass-approvals-and-sandbox` | `codex exec resume --last ... <prompt>` |
| `claude` | `claude ... -p <prompt>` | `--dangerously-skip-permissions` | `claude --continue ... -p <prompt>` |
| `aider` | `aider ... --message <prompt>` | `--yes-always` | `aider --restore-chat-history ... --message <prompt>` |
| `dsh` | `dsh headless ... <prompt>` | `--approval-policy never` | `dsh headless ... --session-id <id> <prompt>`（需透传 `-- --session-id <id>`） |
| `gemini` | `gemini ... --prompt <prompt>` | `--approval-mode yolo` | `gemini --resume latest ... --prompt <prompt>` |
| `opencode` | `opencode run ... <prompt>` | `--auto` | `opencode run --continue ... <prompt>` |

> [!NOTE]
> `dsh` 续跑需要显式会话 ID，请使用命令行 `cage run -r <id> -p "..." -- --session-id <session-id>`（仪表盘 `r` 追问框不透传额外 CLI 参数）。

### 审查、快照与多终端并发安全机制

- **仓库级 `accept.lock` 与零 TOCTOU 租约锁：** `accept` 全程持有 `.cage/accept.lock`，防止多终端并发合并破坏主工作区状态；`accept` 与 `clean` 全程按序持有对应任务（以及 `--prune-others` 涉及的全部任务）的 `TaskLease`（`.cage/locks/<id>.lock`），彻底消除检查后释放导致的 TOCTOU 竞态。
- **`accept` 安全护栏：** 要求主工作区干净，并拒绝在分离 `HEAD` 状态下合并。合并前会自动为任务未提交改动打快照（自动排除环境准备时记录的复制文件和符号链接），并拒绝自动提交未跟踪（`??`）敏感文件以及在 `base_commit` 中不存在的新增/重命名/复制暂存敏感路径（如 `.env`、`.env.*`、`*.pem`、`*.key`、`id_rsa`）。文件名恰好为 `.env.example`、`.env.sample`、`.env.template` 的模板可通过检查。合并或压缩合并发生冲突时会自动中止并还原主工作区。
- **默认仅清理胜出任务：** `accept` 成功后默认**只删除被采纳任务的工作树与分支**；使用 `--keep` 保留全部任务，使用 `--prune-others` 一并丢弃其余任务（含未保存改动），两选项互斥。
- **安全清理 `clean`：** 使用 `git worktree remove` 和 `git branch -d`，默认拒绝清理脏工作树与未合并分支（注意压缩合并后 Git 仍可能视原分支为未合并）。**`--force` 会丢弃未合并分支、本地改动和未跟踪文件**，但即使使用 `--force`，活动任务仍会被阻止清理。可使用 `cage clean --dry-run [--json]` 只读预览将清理的项目与阻塞原因，不修改任何内容。

---

## 工作台快捷键（`cage ui`）

无论是直接执行 `cage ui` 还是 `cage run ... --ui`，始终加载 `.cage/meta/` 下的**全仓库全部任务**，跨终端自动发现新建/清理的任务并实时更新状态（`RUN` / `VER` / `OK` / `ERR` / `KILL` / `IDLE`）。

| 视图 / 弹窗 | 按键 | 操作 |
| --- | --- | --- |
| 终端视图 | `j` / `↓`、`k` / `↑` | 选择下一个或上一个任务（自动按真实窗格尺寸增量 Tail `.cage/logs/<id>.log`）。 |
| 终端视图 | `PgUp` / `PgDn`、`Ctrl+u` / `Ctrl+d` | 每次滚动 10 行终端历史（`G` / `End` 回到底部，单任务默认缓存 4,000 行）。 |
| 终端视图 | `r` | 打开 **Follow-up Prompt** 追问输入框（支持 UTF-8 编辑与括号粘贴；`Enter` 派发独立后台 Worker 续跑，`Esc` 取消）。 |
| 终端视图 | `x` | 对运行中/验证中（`RUN`/`VER`）的任务打开**停止确认框**（`x`/`y`/`Enter` 写入停止哨兵终止任务，`n`/`Esc` 取消）。 |
| 终端视图 | `d` | 打开彩色 Diff 视图（显示 `--stat` 摘要、相对基线的已提交/未提交改动及未跟踪路径）。 |
| 终端视图 | `D` | 打开包含未跟踪文件的 Diff 视图（只读；跳过敏感文件和已水合路径，对二进制/符号链接做安全摘要，单文件上限 64 KiB、总计上限 256 KiB）。 |
| Diff 视图 | `j` / `k`、`↓` / `↑`、`PgUp` / `PgDn`、`Ctrl+u` / `Ctrl+d` | 滚动 1 行或 10 行（`g` / `Home` 回顶部，`G` / `End` 到底部；`n` / `]` 跳到下一段，`N` / `[` 跳到上一段；`d` / `Esc` 返回终端；`D` 切换是否包含未跟踪文件）。 |
| 终端视图 | `v` | 打开验证日志（`j`/`k`/上下键滚动，`Home` 回顶部，`v`/`q`/`Enter`/`Esc` 关闭）。 |
| 终端视图 | `V` | 对所选空闲任务异步重新执行验收（活动任务会被拒绝并显示状态提示）；结果始终绑定到该任务。 |
| 终端视图 | `C` | 打开比较选择器，将所选任务与另一任务对比（`j`/`k`/方向键选择，`Enter`/`C` 确认，`q`/`Esc` 取消；至少需要两个任务）。 |
| Compare 视图 | `j` / `k`、`↓` / `↑`、`PgUp` / `PgDn`、`Ctrl+u` / `Ctrl+d` | 滚动 1 行或 10 行（`g` / `Home` 回顶部，`G` / `End` 到底部；`n` / `]` 跳到下一段，`N` / `[` 跳到上一段；`C` / `Esc` 返回终端）。 |
| 终端视图 | `o` | 用桌面编辑器打开所选工作树。 |
| 终端视图 | `m` | 打开合并确认框（`m`/`Enter` 普通合并，`s` 压缩合并，`p` 切换是否清理其他任务）。 |
| 终端视图 | `c` | 清理所选任务（`f` 切换强制清理以丢弃脏工作树或未合并改动，`c`/`Enter` 确认）。 |
| 任意视图 | `q` / `Ctrl+C` | 立即安全退出 `cage ui`，**绝不终止后台正在运行的 Worker**。 |

确认框中按 `n` 或 `Esc` 取消。

---

## JSON 输出与 CI 自动化

结构化 JSON 负载统一使用 Schema 版本 1（`"schema_version": 1`）：`cage show <id> --json`、`cage compare <id-a> <id-b> --json`、`cage wait ... --json`、`cage run --wait --json` 与 `cage clean --dry-run --json`。`WaitSummaryJson` 包含 `schema_version`、`require_all`、`total`、`succeeded`、`failed`、`success`、`timed_out` 与 `tasks[]`（其中 `TaskResultJson` 条目同样携带 `schema_version`，以及 `id`、`agent`、`branch`、`path`、`state`、`exit_code`、`verify`、`verify_stale`、`started_at_ms`、`finished_at_ms`、`duration_ms`、`changes`、`last_error`、`success`、`failure_reason`）。`compare --json` 额外包含 `same_base`、`identical`、`truncated`、`task_a`、`task_b`、`only_a`、`only_b`、`both_modified`（`path`、`same_content`、`note`）与 `diff_text`；`clean --dry-run --json` 包含 `schema_version`、`force` 与 `items`。`cage list --json` 是任务行的普通数组（`--fast` 下 `changes: null`），不带 `--wait` 的 `cage run --json` 是已启动任务元数据的普通数组；这两个数组不带 `schema_version` 包装。

`cage run --wait --json` 仅在 stdout 输出汇总 JSON（不流式输出日志），失败时以非零状态退出；诊断信息输出到 stderr。使用 `--require-all` 可要求所有启动的任务都成功，而非默认的至少一个成功。`cage wait` 等待已有任务完成但不会停止它们：Ctrl+C/SIGTERM 只退出等待命令并保留后台 Worker 继续运行，达到 `--timeout` 时以非零状态退出，尚未运行的 `spawn` 任务会立即失败。

```bash
# 在 CI 中启动并等待；要求所有任务通过并捕获结构化输出
cage run --name ci-a -p "Fix parser" --verify "cargo test" --wait --json --require-all > result.json

# 等待当前全部任务（以启动时快照为准），超时 10 分钟
cage wait --all --timeout 600 --json
```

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
allow_unsafe_auto_approve = false
extra_rw_paths = []

[verify]
command = "cargo test"
timeout_secs = 300
sandbox = true
extra_rw_paths = []

[adapters.local]
program = "my-agent"
args = ["run"]
resume_args = ["resume", "--last"]
prompt_flag = "-p"
auto_approve_args = ["--yes"]
rw_config_dirs = []
```

- **环境准备默认关闭（需主动启用）：** `copy` 和 `symlink` 默认均为 `[]`。`copy` 填写仓库相对路径用于复制到各任务，`symlink` 用于共享只读资源。Landlock 下指向工作树外部的符号链接目标默认只读；Rust 项目建议保留独立构建目录，或将 `CARGO_TARGET_DIR` 指向任务内的可写目录。
- **验证可选且默认沙箱隔离：** 省略 `[verify]` 默认跳过验证；兼容旧版顶层写法 `verify = "cargo test"`（超时 300 秒，`sandbox = true`）。任务以退出码 0 结束后，后台 Worker 在任务目录中通过 `sh -c`（Windows 为 `cmd /C`）执行验证。当 `sandbox = true` 且宿主处于 `OS Filesystem` 级别时，`--verify` 同样运行在写围栏内，仅放行当前 worktree、私有 `.cage/tmp/<id>`、`[verify].extra_rw_paths` 与标准工具链缓存目录（`~/.cargo`、Go/npm/yarn/pnpm/pip/uv 缓存）。可通过 `[verify].sandbox = false` 或 `--unsafe-verify` 显式关闭验证沙箱。
- **本地终端日志：** 保存在 `.cage/logs/<id>.log`，每个任务保留最新的 `max_log_bytes` 字节（默认 4 MiB），Unix 权限为 `0600`；采用均摊 `O(N)` 的高水位批量截断策略（超出上限时一次性收缩至 `max_log_bytes / 2`）。续跑任务直接追加原始输出，不再注入人工分隔符。`cage ui` 与 `cage logs -f` 均支持实时增量 Tail 并正确处理截断回卷。
- **隐私：** 原始终端输出可能包含敏感文本。运行任务前设置 `persist_logs = false` 可关闭新日志写入。退出码、停止状态与验证结果仍会保存。`clean` 或 `accept` 移除任务时会自动删除对应的日志和元数据。
- **非交互自动批准防卡死守卫（`sandbox.allow_unsafe_auto_approve`）：** 由于任务在后台非交互运行，内置与自定义助手适配器必须启用自动批准，否则会卡死在权限确认提示上。在 `OS Filesystem` 沙箱（Linux Landlock / macOS Seatbelt）下默认自动开启；在 `Process Tree Only` 宿主（如 Windows）或禁用沙箱（`--no-sandbox` / `sandbox.disable = true`）时，若既未传 `--unsafe-auto-approve` 又未配置 `sandbox.allow_unsafe_auto_approve = true`，Cage 会在启动前直接报错并提示配置方法。通用 `-- <cmd...>` 透传不受此限。
- **写入白名单扩展：** `extra_rw_paths` 支持绝对路径或仓库相对路径；按适配器配置的 `rw_config_dirs` 仅允许绝对路径或 `~/` 路径（拒绝相对路径以防污染主工作区）。
- **任务环境变量：** 注入 `CAGE_TASK_ID`、`CAGE_PORT`（从 `base_port` 探测可用端口），多助手并发时额外注入 `CAGE_RACE_AGENT`。设 `scrollback = 0` 可关闭终端历史缓存。

### 自定义适配器模板

上面的 `[adapters.local]` 示例假设本地程序名为 `my-agent`，支持 `run` 和 `resume --last`。接入其他 CLI 或内部工具时，将 `program` 改为实际可执行文件名，并按该 CLI 支持的参数修改数组（每个元素代表一个参数）：

```sh
cage run -a local --name review -p "审查解析器"
cage run -r review -p "补充空输入的边界测试"
```

配置非空的 `resume_args` 即可启用同适配器续跑（续跑时替代 `args`）。自定义适配器同样要求非空提示词，默认作为位置参数传递；可用 `prompt_flag` 指定前置参数名，或在任一参数数组内用 `{prompt}` 指定插入位置（优先级最高）。`auto_approve_args` 与内置助手遵循相同的沙箱与自动批准防卡死策略。

---

## 架构设计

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

- **零异步运行时、零 `libgit2`、免常驻 Daemon：** 纯 `std::thread` + `std::sync::mpsc` + `Arc<Mutex<T>>`，所有 Git 操作调用原生 `git`；每个任务由独立的 `__worker` 子进程承载，任务与验收完成后自行落盘并退出。
- **主 UI 线程零阻塞：** `TaskSync`、`LogTailer` 与 `ConflictRadar` 各自运行在后台线程中。`LogTailer` 按真实窗格 `(rows, cols)` 就地解析 ANSI 日志到 `Arc<Mutex<vt100::Parser>>`，仅向 UI 主循环发送轻量 `TerminalDirty` 事件。
- **精准动态冲突雷达：** 合并统计相对 `base_commit` 的已提交与未提交变更（排除环境准备复制文件与符号链接），并随跨终端任务增删自动更新监控目标。
- **跨进程租约锁与仓库级合并锁：** 通过 `.cage/locks/<id>.lock` 与 `.cage/accept.lock` 排他文件锁保证多终端并发 `run`、`stop`、`accept`、`clean` 全程无 TOCTOU 竞态。

---

## 沙箱级别与安全威胁模型

> [!IMPORTANT]
> **请仅用于可信仓库与可信提示词。** OS Filesystem 级别提供的是**写入围栏（Write Fence）**，用于防止助手及验证命令意外修改主工作区与宿主文件——**它不隔离宿主文件系统读取，也不限制对外网络访问**。Process Tree Only 和 Disabled 不具备文件系统写入围栏（且 `--unsafe-verify` / `[verify].sandbox = false` 会关闭验证写围栏）。请勿用 `git-cage` 运行不可信代码、恶意代码或对抗性提示词。

运行 `cage doctor` 可查看当前宿主的沙箱能力：

| 平台或设置 | 级别 | 隔离范围与清理机制 |
| --- | --- | --- |
| **Linux** | OS Filesystem | 通过 `__sandbox-exec` 自重执行施加内核 Landlock 规则（`/` 默认只读/可执行，除下方窄白名单外禁止写主工作区）后原地 `exec`。清理时经 `/proc` 递归回收后代进程并通知进程组；内核不支持时降级为 Process Tree Only。 |
| **macOS** | OS Filesystem | 调用 `/usr/bin/sandbox-exec` 加载在 `.cage/tmp/` 下动态生成的 Seatbelt `.sb` 策略（`0600`），并通过精确路径配对绑定守卫，RAII 守卫退出时删除对应策略文件并终止进程组；工具缺失时降级为 Process Tree Only。 |
| **Windows** | Process Tree Only | 以 `CREATE_NO_WINDOW \| CREATE_NEW_PROCESS_GROUP` 拉起独立 `__worker`，并通过匿名 Win32 Job Object（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`）托管子进程树，关闭句柄时强杀整棵进程树，避免文件锁阻塞 `git worktree remove`。无文件系统写入限制。 |
| `--no-sandbox` 或 `sandbox.disable = true` | Disabled | 跳过 OS 文件系统写入围栏，仍保留进程树清理守卫以确保正常退出与 `cage stop` 清理。 |

**默认写入白名单（OS Filesystem 级别）：** 当前任务工作树、任务私有临时目录 `.cage/tmp/<id>`（Unix 权限 `0700`，注入 `TMPDIR` / `TEMP` & `TMP`；**不再**放行全局 `/tmp` 或 `/private/tmp`）、所选适配器配置目录（仅助手进程；验证进程改放行标准工具链缓存目录）、`extra_rw_paths`、必要设备、共享 Git 对象、任务 Git 元数据，以及仅属于当前任务的 `refs/heads/cage/<id>` 与 `logs/refs/heads/cage/<id>` 子目录（严禁写入 `main`、标签、并行任务分支、`.git/HEAD`、`.git/config`、`.git/hooks` 与 `.git/packed-refs`）。凡会暴露整个主工作区的宽泛授权都会被自动跳过。

**自动批准策略：** 仅在 OS Filesystem 级别下默认自动开启（使用 Codex 时，由 Cage 提供写入围栏并跳过 Codex 自带的沙箱与确认提示）。在 Process Tree Only 或 Disabled 级别下，启动内置或自定义助手适配器必须显式传入 `--unsafe-auto-approve` 或在 `.cage.toml` 中设置 `sandbox.allow_unsafe_auto_approve = true`，以避免后台非交互任务卡死在权限确认提示；通用 `-- <cmd...>` 透传不受限制。

---

## 已知限制

- `git-cage` 专注非交互流式自动化编排，不承载交互式原生 Agent TUI 或键盘附着转发。
- 在未使用 cgroups 的 Unix 系统上，若孙进程调用 `setsid()` 脱离进程组且在其父进程自然退出后仍存活，可能逃逸清理。
- 在 Windows 上，进程创建与绑定 Job Object 之间存在极短暂窗口（此期间快速退出的命令已做兼容处理，不会误报错误）。
- `.git/refs/heads/cage/<id>` 的精细写入授权面向 Git 标准 `files` 引用后端，暂未专门适配 `reftable`。

---

## 故障排查

- **`list --fast` 显示 `?` / `PASS?`：** `--fast` 按设计跳过 Git 检查；请运行不带 `--fast` 的 `cage list`（或 `cage show <id>`）获取实时改动数与经指纹核验的 `PASS` / `STALE`。
- **验收显示 `STALE`：** 验收后工作树发生了改动，或记录早于验证指纹机制。请重新运行 `cage verify <id>`；`accept` 始终会刷新验证状态并拒绝过期的通过结果。
- **任务显示 `Sandbox Tier: unknown`：** 未持久化沙箱级别（例如旧版元数据）；`show --json` 报告 `sandbox_tier: null`。
- **日志包含转义码或 ConPTY 噪声：** 使用 `cage logs <id> --plain`（或 `cage run --wait --plain`）。`--plain` 与 `--raw` 不能同时使用。
- **`diff` 中缺少未跟踪文件或内容被截断：** 传入 `--include-untracked`；敏感文件和已水合路径会被跳过，二进制/符号链接文件仅做摘要，单文件预览上限 64 KiB，总输出上限 256 KiB。
- **`cage wait` / `run --wait` 在任务仍在运行时退出：** 超时或 Ctrl+C/SIGTERM 只会结束本次等待；请用 `cage list` 查看状态，并用 `cage stop <id>` 停止任务。尚未运行的 `spawn` 任务会立即计为失败。
- **`clean` 拒绝清理任务：** 即使使用 `--force`，活动任务也会被阻止；请等待其完成或先运行 `cage stop <id>`。可使用 `cage clean --dry-run [--json]` 只读预览将清理的项目与阻塞原因。

---

## 参与贡献与许可证

欢迎提交 Issue 和 Pull Request！工程模块边界、约束规范与提交前必检门禁（`cargo fmt`、`cargo clippy --all-targets -- -D warnings`、`cargo clippy --lib --bins -- -D warnings -D clippy::unwrap_used -D clippy::expect_used`、`cargo test`）详见 [AGENTS.md](AGENTS.md)。

本项目基于 [MIT 许可证](LICENSE) 开源。
