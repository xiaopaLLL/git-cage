<div align="center">

# git-cage (`cage`)

**基于 Git Worktree 的终端工具，用于并行运行多个 AI 编程助手，无需 Docker。**

支持本机的 `codex`、`claude`、`aider`、`dsh`、`gemini`、`opencode` 及自定义 CLI。<br />
无需手动创建工作树或切换终端，即可在同一个工作台里查看进度、对比补丁并合并改动。

[![CI](https://github.com/xiaopaLLL/git-cage/actions/workflows/ci.yml/badge.svg)](https://github.com/xiaopaLLL/git-cage/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/xiaopaLLL/git-cage?display_name=tag&color=blue)](https://github.com/xiaopaLLL/git-cage/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)
[![Rust 1.89+](https://img.shields.io/badge/rust-1.89%2B-orange.svg)](https://www.rust-lang.org/)
[![Platforms](https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows-lightgrey.svg)](docs/zh/security.md)

**[English](README.md) · [简体中文](README_ZH.md)**

<br />

![三个任务分别运行测试，随后在工作台对比补丁并压缩合并](assets/demo.gif)

<sub>在 Linux 上使用 <code>cage 0.3.2</code> 实机录制。助手由<a href="scripts/demo/README.md">本地脚本模拟</a>，测试和合并由 Cage 实际执行。</sub>

</div>

---

## 功能概览

`git-cage` 是一个用 Rust 编写的多线程单文件程序。它通过原生 `git worktree` 管理工作树，为每个任务启动独立的后台进程，无需常驻服务。

- **本机助手** — 沿用 `PATH` 中助手的登录状态，也可用 `--` 直接运行命令。Cage 不发送遥测数据。
- **并行运行** — `-a codex,claude` 同时运行两个助手，`-a codex,codex` 启动同一助手的两个实例。
- **后台任务** — 退出工作台后任务继续运行。用 `cage ui` 查看实时日志，用 `cage run -r <id>` 在原工作树中追问。
- **审查合并** — 工作台会标出被多个任务修改的文件。用 `--verify` 自动验收，对比补丁后再合并。
- **沙箱支持** — Linux 和 macOS 可分别通过 Landlock 和 Seatbelt 限制写入。Windows 仅管理进程树。

## 界面预览

<p align="center">
  <a href="assets/dashboard.png"><img width="49%" src="assets/dashboard.png" alt="任务工作台" /></a>
  <a href="assets/compare.png"><img width="49%" src="assets/compare.png" alt="补丁对比" /></a>
</p>

---

## 安装

### 安装最新正式版

即使安装脚本来自 `main`，默认下载的也是 [GitHub 最新正式版](https://github.com/xiaopaLLL/git-cage/releases/latest)。要使用尚未发布的功能，请按下方开发版说明安装。

**Linux / macOS**

```sh
curl -fsSL https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.sh | sh
```

**Windows（PowerShell）**

```powershell
irm https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.ps1 | iex
```

安装脚本会校验压缩包的 SHA-256，并显示安装位置和当前生效的命令路径。用 `cage --version` 确认版本。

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

指定版本、下载预编译二进制、通过 Cargo 更新或排查重复安装，详见[安装与升级](docs/zh/installation.md)。

---

## 快速开始

### 1. 30 秒本地体验（无需任何 AI 助手账号）

进入一个你信任且至少有一次提交的 Git 仓库，先在独立工作树里运行一条本地命令。

```sh
cage doctor
cage run --name smoke --wait --plain --verify "git diff --check" -- git status --short --branch
cage show smoke
cage logs smoke --plain --tail 10
```

输出中的 `## cage/smoke/work` 是命令实际运行的分支，`Verify` 一行应显示 `PASS`。主工作区仍在原来的分支上。先预览清理范围，再删除这个示例任务。

```sh
cage clean --id smoke --dry-run
cage clean --id smoke
```

> [!TIP]
> 默认无需配置文件。要为仓库设置默认值，可以运行 `cage init --write-config` 生成 [`.cage.toml`](docs/zh/configuration.md)。

### 2. 多助手并行运行、对比和合并

以动图中的 Rust 项目为例，让三个助手分别给缓存加上过期机制，再跑同一套测试。用逗号分隔本机已安装并登录的[助手 CLI](docs/zh/adapters.md)，每个实例都会单独消耗对应服务的调用额度。

> [!IMPORTANT]
> 助手以非交互模式运行，操作会自动批准。请先用 `cage doctor` 检查[沙箱级别](docs/zh/security.md)。在 Windows 等显示 `Process Tree Only` 的环境中，或关闭沙箱后，Cage 无法限制工作树外的文件写入。仅在信任仓库和提示词且接受这一风险时使用 `--unsafe-auto-approve`。

**Linux / macOS（已启用文件系统沙箱）**

```sh
cage run -a codex,claude,gemini --name ttl \
  -p "Expire cached entries after their TTL" \
  --verify "cargo test" \
  --ui
```

**Windows（PowerShell）**

```powershell
cage run -a codex,claude,gemini --name ttl -p "Expire cached entries after their TTL" --verify "cargo test" --ui --unsafe-auto-approve
```

首次使用 `ttl` 前缀时，Cage 会从同一个提交启动 `ttl-codex`、`ttl-claude` 和 `ttl-gemini`。进入 `cage ui` 工作台后，可以按以下步骤审查改动。

1. 用 `j` / `k` 切换任务，查看各自的实时输出。多个任务同时修改 `src/lib.rs` 时，**冲突雷达**会标出这个文件。
2. 助手正常退出后，Cage 在对应工作树中自动运行 `cargo test`。按 `v` 查看验收日志。动图中有一份实现未通过测试，因为缓存刚好到期时仍然返回了旧值。
3. 按 `D` 审查彩色补丁及未跟踪文件预览，按 `Esc` 返回，再按 `C` 对比两份通过测试的实现。
4. 确认主工作区干净且当前分支是合并目标，按 `m` 打开合并确认框，按 `Enter` 普通合并，或按 `s` 压缩合并。

也可以在合并前按 `q` 退出工作台，改用命令行审查。退出工作台不会中断后台任务。

```sh
cage compare ttl-codex ttl-claude --stat
cage diff ttl-codex --include-untracked
cage logs ttl-gemini --plain --tail 20
```

需要继续修改时，用 `-r` 在原工作树中追问。助手正常退出后会自动重新验收。

```sh
cage run -r ttl-codex -p "补充 TTL 为零时的测试" --wait
```

如果手动修改了代码，原来的验收结果会变为 `STALE`。用 `cage verify ttl-codex` 重新验收，无需再次调用助手。确认改动和目标分支后，在干净的主工作区执行压缩合并。

```sh
cage accept ttl-codex --squash
```

合并成功后，Cage 默认移除已采纳的任务，保留另外两份方案。用 `cage clean --dry-run` 可以预览哪些任务能够清理。

**同一个助手也可以并行尝试多次。** 在 `-a` 中重复填写助手名即可启动多个独立实例。

```sh
cage run -a codex,codex,codex --name parser -p "减少解析器中的内存分配" --verify "cargo test" --ui
```

三个任务依次命名为 `parser-codex-1`、`parser-codex-2` 和 `parser-codex-3`。如果之前用过这个前缀，以 `cage list` 显示的任务名为准。

### 3. 后台派发任务、跟踪日志、停止或用 `-r` 续跑

如果两个助手要做不同的事，可以分别执行 `cage run`。每个任务启动后立即归还终端，用 `cage ui` 可以一起查看。

```sh
cage run -a codex --name tests -p "给解析器补充空输入测试"
cage run -a claude --name docs -p "为解析器的公共 API 编写文档"
cage ui
```

在主界面按 `q` 退出工作台后，任务仍在后台运行。可以在仓库的任意终端中跟踪日志、停止任务，或等任务结束后续跑。

```sh
# 在任意终端实时跟踪日志（Ctrl+C 仅退出跟随，不会终止任务）
cage logs docs -f

# 如需提前停止，在另一个终端运行，或先按 Ctrl+C 退出日志跟踪
cage stop docs

# 任务停止或结束后，在同一工作树继续追问，沿用已保存的验收配置
cage run -r docs -p "为每个公共方法添加示例"
```

---

## 命令参考

用 `cage --version`（`-V`）查看版本，用 `cage help <command>` 或 `cage <command> --help`（`-h`）查看详细帮助。

各命令的参数、任务命名、验收状态、合并检查和故障排查详见[命令参考](docs/zh/commands.md)。六种内置助手的调用方式和自定义 CLI 模板见[助手适配器](docs/zh/adapters.md)。

---

## 工作台快捷键（`cage ui`）

| 按键 | 操作 |
| --- | --- |
| `j` / `k` | 切换任务 |
| `d` / `D` | 查看补丁 / 同时预览未跟踪文件 |
| `C` | 选择另一个任务进行对比 |
| `v` / `V` | 查看验收日志 / 重新验收 |
| `r` / `x` | 追问 / 停止任务 |
| `m` | 打开合并选项，再按 `s` 压缩合并 |

滚动日志、跳转补丁和确认弹窗等操作详见[完整快捷键表](docs/zh/dashboard.md)。

---

## JSON 输出与 CI 自动化

用 `--wait --json` 获取最终结果。默认只要有一个任务成功，命令就会返回成功。需要所有任务都通过时，加上 `--require-all`。

```sh
cage run -a codex,claude -p "修复解析器测试" --verify "cargo test" --wait --require-all --json
```

输出格式和退出码详见 [JSON 与 CI](docs/zh/automation.md)。

---

## 配置

仓库配置是可选的。要为当前仓库设置默认验收命令，可以在根目录的 `.cage.toml` 中加入以下内容。

```toml
[verify]
command = "cargo test"
timeout_secs = 300
```

任务环境、日志保留和可写路径等设置详见[仓库配置](docs/zh/configuration.md)。

---

## 架构设计

每个任务使用独立的 `git worktree` 和后台 `__worker` 进程，工作台从 `.cage/` 读取任务状态和日志。进程关系图见[架构设计](docs/zh/architecture.md)，各平台的写入权限与进程清理机制见[沙箱与已知限制](docs/zh/security.md)。

---

## 参与贡献与许可证

欢迎提交 Issue 和 Pull Request！工程规范和提交前检查详见 [AGENTS.md](AGENTS.md)，版本变更见[更新日志](CHANGELOG.md)。

本项目基于 [MIT 许可证](LICENSE) 开源。
