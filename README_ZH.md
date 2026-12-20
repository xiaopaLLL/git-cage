<div align="center">

# git-cage (`cage`)

**让多个编程助手同时处理同一个仓库，而不会互相改坏对方的文件。**

每个助手拥有独立的 Git 工作树，并以后台进程运行。你可以查看结果、用自己的测试验收，再合并想要的那一个。

[![CI](https://github.com/xiaopaLLL/git-cage/actions/workflows/ci.yml/badge.svg)](https://github.com/xiaopaLLL/git-cage/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/xiaopaLLL/git-cage?display_name=tag&color=blue)](https://github.com/xiaopaLLL/git-cage/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-green.svg)](LICENSE)
[![Rust 1.89+](https://img.shields.io/badge/rust-1.89%2B-orange.svg)](https://www.rust-lang.org/)

**[English](README.md) · [简体中文](README_ZH.md)**

</div>

---

## 它做什么

```text
$ cage run -a alice,bob -p "demo" --name demo --verify "test -f NOTES.md" --wait
ID                       AGENT            BRANCH                         STATE        VERIFY
demo-alice               alice            cage/demo-alice/work           EXITED(0)    PASS
demo-bob                 bob              cage/demo-bob/work             EXITED(0)    FAIL(1)
  failure: Verification failed with exit code 1

$ cage compare demo-alice demo-bob --stat
           demo-alice                                demo-bob
Agent      alice                                     bob
Verify     PASS                                      FAIL(1)
Changes    0 files (+0/-0)                           1 file (+1/-1)
Untracked  1                                         0

Same base: yes
Only in demo-alice:   NOTES.md
Only in demo-bob:     src/lib.rs
Modified in both:     (none)

$ cage accept demo-alice --squash
```

*以上为 `cage 0.3.2` 配合两个脚本化的模拟助手得到的输出节选（为适应宽度已裁剪列）。演示所在主机没有系统级沙箱，所以加了 `--unsafe-auto-approve`；在 OS Filesystem 级别下不需要。*

- 每个任务一个 `git worktree`、独立分支、私有临时目录和不冲突的 `CAGE_PORT`。
- `cage run` 启动后台 Worker 后立即返回。日志保存在本地，可在任意终端跟踪。
- 任务成功退出后运行验收命令（`--verify "cargo test"`）。之后工作树再被修改，结果会变成 `STALE`，`accept` 会拒绝。
- Linux 和 macOS 上，Worker 在内核级写入围栏（Landlock / Seatbelt）内运行，无法写入你的主工作区。
- `cage ui` 是可选的终端面板，显示所有任务、实时日志，以及被多个任务同时修改的文件。

`cage` 是基于系统 `git` 的单个 Rust 二进制：没有常驻进程、没有异步运行时、没有遥测，也不需要 API Key，只会启动你本机已登录的助手 CLI。

### 适用与不适用

适用：用同一个提示词对比多个助手；并行跑互不相干的任务；在你确认合并之前，让助手的改动远离你的工作区。

不适用：交互式助手会话（cage 只运行非交互命令）；运行不可信代码。见[安全模型](#安全模型)。

---

## 安装

### 最新正式版

**Linux / macOS**

```sh
curl -fsSL https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.sh | sh
```

**Windows（PowerShell）**

```powershell
irm https://raw.githubusercontent.com/xiaopaLLL/git-cage/main/install.ps1 | iex
```

脚本会下载最新已发布的 GitHub Release，校验 SHA-256，先运行候选程序，再替换现有文件。除非设置 `CAGE_ALLOW_DOWNGRADE=1`，否则不会降级。常用变量：`CAGE_VERSION=vX.Y.Z`、`CAGE_INSTALL_DIR`、`CAGE_NO_MODIFY_PATH=1`（Windows）、`CAGE_LIBC=musl`（静态 Linux 版）。

### 从源码安装（Rust 1.89+）

```sh
cargo install --git https://github.com/xiaopaLLL/git-cage --locked
# 或在克隆的仓库里
cargo install --path . --locked
```

要用安装脚本编译尚未发布的 `main` 分支，设置 `CAGE_CHANNEL=main`。也可以使用 `cargo binstall git-cage` 或 [Releases](https://github.com/xiaopaLLL/git-cage/releases) 页面的压缩包。安装后运行 `cage --version` 和 `cage doctor` 检查。

---

## 快速开始

### 1. 不需要任何助手的本地体验

在任意至少有一次提交的 Git 仓库中：

```sh
cage doctor
cage run --name smoke --wait -- git status --short --branch
cage list
cage logs smoke --tail 10
cage clean --id smoke
```

`--` 之后的内容会作为普通命令在新建的工作树里运行。

### 2. 对比多个助手

```sh
cage run -a codex,claude --name ttl \
  -p "Add a regression test for empty input" \
  --verify "cargo test" --ui
```

内置适配器：`codex`、`claude`、`aider`、`dsh`、`gemini`、`opencode`。自定义适配器写在 `.cage.toml` 中（见[配置](#配置)）。之后审查并合并：

```sh
cage diff ttl-codex --include-untracked
cage compare ttl-codex ttl-claude
cage accept ttl-codex --squash
```

### 3. 后台运行、跟日志、续跑

```sh
cage run -a codex --name docs -p "Document the public API"   # 立即返回
cage logs docs -f                                            # Ctrl+C 只退出跟随
cage stop docs
cage run -r docs -p "Add an example for each public method"  # 沿用同一工作树
```

### 4. 脚本与 CI

```sh
cage run --name ci -p "Fix the parser" --verify "cargo test" \
  --wait --json --require-all > result.json
cage wait --all --timeout 600 --json
```

`--wait --json` 只在 stdout 输出一份 JSON，诊断信息写到 stderr；结果为失败时退出码非零。见 [JSON 输出](#json-输出)。

---

## 命令

完整选项请运行 `cage <command> --help`。

| 命令 | 用途 |
| --- | --- |
| `doctor` | 检查 Git、已安装的助手、编辑器和本机沙箱级别。 |
| `init [--write-config]` | 准备 `.cage/`（写入 `.git/info/exclude`，从不修改 `.gitignore`）。 |
| `spawn <name> [--base <ref>]` | 只创建工作树，不启动 Worker。 |
| `run` | 启动一个或多个任务，或用 `-r <id>` 续跑。常用选项：`-a`、`-p` / `--prompt-file`、`--name`、`--base`、`--verify`、`--wait`、`--require-all`、`--plain`、`--json`、`--ui`、`-- <cmd...>`。 |
| `wait <ids...>` / `--all` | 等待已有任务。Ctrl+C 不会停止任务。支持 `--timeout`、`--json`、`--require-all`。 |
| `stop <id>` / `--all` | 停止运行中的任务及其进程树。 |
| `list [--fast] [--json]` | 任务表。`--fast` 不做 Git 查询：改动数显示 `?`，未重新核对的通过显示 `PASS?`。 |
| `show <id> [--json]` | 单个任务的详情。 |
| `logs <id>` | `--tail N`、`-f`、`--plain`（去除终端转义序列）、`--raw`。 |
| `diff <id>` | 相对基线提交的改动。`--stat`、`--include-untracked`。 |
| `compare <a> <b>` | 只读的并排对比。`--stat`、`--json`。 |
| `verify <id>` / `--all` | 不运行助手，仅重新验收。 |
| `accept <id>` | 合并到当前分支。`--squash`、`--keep`、`--prune-others`、`--allow-failed`。 |
| `clean` | 清理任务。`--id`、`--force`、`--dry-run [--json]`。 |
| `open <id>` | 用 `cursor`、`code` 或 `zed` 打开工作树。 |
| `ui` | 终端面板。 |

### 任务状态、验收与 `STALE`

`list`、`show`、`wait`、`run --wait` 使用同一套状态：`ACTIVE`、`VERIFYING`、`EXITED(code)`、`ERROR`、`KILLED`、`IDLE`。

验收命令的来源依次为 `--verify`、任务已保存的设置、`.cage.toml` 的 `[verify]`。验收成功后，cage 会把任务分支、`HEAD`、暂存区、已修改文件和未跟踪文件与验收前的快照对比，期间发生变化则结果无效。之后再改动，以及没有快照的旧版 `PASS` 记录，都会显示 `STALE`，用 `cage verify <id>` 刷新。手动验收会保留助手原有的退出码、错误和耗时。

`accept` 会在持有任务锁时重新检查。它拒绝活动任务、`STALE` 或未完成的验收，以及会覆盖被忽略文件或本地文件的路径。运行失败、Worker 出错或被停止的任务只能用 `--allow-failed` 合并，该选项不会跳过其他检查。

### 任务 ID、多助手运行与 `-r`

- ID 会转为小写，只保留 ASCII 字母、数字、`-` 和 `_`。不传 `--name` 时为 `run-<unix 毫秒>`。
- `-a codex,claude` 生成 `<name>-codex` 和 `<name>-claude`，重复的助手追加 `-1`、`-2`。
- 新任务使用分支 `cage/<id>/work`。旧的 `cage/<id>` 分支仍可用于 `accept`、`clean` 和续跑。
- `-r <id>` 沿用工作树。只有同一适配器且任务已运行过时才调用适配器的续跑命令，否则重新开始。已保存的验收设置会沿用，除非被覆盖。
- 使用 `--wait` 时，单任务会流式输出日志，仅当任务退出码为 0、未被停止、且（如已配置）验收通过时返回 0。多任务会打印汇总表，至少一个成功即返回 0，加 `--require-all` 则要求全部成功。

### Diff 与 Compare

`diff --include-untracked` 和 `compare` 不会修改暂存区或工作树。它们跳过敏感文件（`.env`、密钥、`.netrc`、`.aws/credentials` 等）和环境准备时复制/链接的路径，不会跟随指向工作树外的符号链接，对二进制文件只给摘要，并将输出限制为单文件 64 KiB、总计 256 KiB。

`compare` 输出 `only_a`、`only_b` 和 `both_modified`（带 `same_content` 标记）。改了同一路径不等于合并冲突，因此它不使用"冲突"一词，也不判定优胜者。

### 内置适配器

所有适配器都需要非空提示词（`-p`、`--prompt-file`，或用 `-` 从 stdin 读取）。`-- <cmd...>` 透传不受此限。

| 适配器 | 运行 | 自动批准参数 | 续跑（同一适配器） |
| --- | --- | --- | --- |
| `codex` | `codex exec ... <prompt>` | `--dangerously-bypass-approvals-and-sandbox` | `codex exec resume --last ...` |
| `claude` | `claude ... -p <prompt>` | `--dangerously-skip-permissions` | `claude --continue ...` |
| `aider` | `aider ... --message <prompt>` | `--yes-always` | `aider --restore-chat-history ...` |
| `dsh` | `dsh headless ... <prompt>` | `--approval-policy never` | `... --session-id <id>`（传 `-- --session-id <id>`） |
| `gemini` | `gemini ... --prompt <prompt>` | `--approval-mode yolo` | `gemini --resume latest ...` |
| `opencode` | `opencode run ... <prompt>` | `--auto` | `opencode run --continue ...` |

后台 Worker 无法回答权限确认，所以助手适配器必须自动批准。在 OS Filesystem 级别下会自动启用；其他级别下，除非传入 `--unsafe-auto-approve` 或设置 `sandbox.allow_unsafe_auto_approve = true`，否则 cage 拒绝启动助手。Windows 上 npm 的 `.cmd` shim 会被解包后直接启动，通用 `.cmd`/`.bat` 脚本会做转义以防御 BatBadBut 类注入。

---

## 面板（`cage ui`）

显示 `.cage/meta/` 中的全部任务，包括在其他终端创建的。按 `q` 或 `Ctrl+C` 退出面板，不会停止 Worker。

| 按键 | 作用 |
| --- | --- |
| `j` / `k`、`↓` / `↑` | 选择任务 |
| `PgUp` / `PgDn`、`Ctrl+u` / `Ctrl+d` | 滚动日志历史；`G` / `End` 回到实时输出 |
| `d` / `D` | Diff / 包含未跟踪文件的 Diff。Diff 内：`n` `]` 下一个文件，`N` `[` 上一个文件，`d` 或 `Esc` 返回 |
| `v` | 查看验收日志 |
| `V` | 在后台重新验收（任务活动时会被拒绝） |
| `C` | 将所选任务与另一个任务对比 |
| `r` | 追问（同一适配器续跑） |
| `x` | 停止任务（需确认） |
| `m` | 合并：`m` 普通合并，`s` 压缩合并，`p` 切换是否清理其他任务 |
| `c` | 清理：`f` 切换强制 |
| `o` | 在编辑器中打开工作树 |
| `q` | 退出面板 |

任何确认框都可用 `n` 或 `Esc` 取消。顶部栏统计被多个任务同时修改的文件数（"冲突雷达"），只比较改动路径。

---

## JSON 输出

| 命令 | 形态 |
| --- | --- |
| `run --wait --json`、`wait --json` | `WaitSummaryJson` 对象 |
| `show --json` | 任务详情对象 |
| `compare --json` | 对比对象 |
| `clean --dry-run --json` | `{ schema_version, force, items[] }` |
| `list --json`、`run --json`（不带 `--wait`） | 普通数组，无外层包装 |

对象包含 `"schema_version": 1`。`WaitSummaryJson`：`require_all`、`total`、`succeeded`、`failed`、`success`、`timed_out`、`tasks[]`。每个任务条目有 `id`、`agent`、`branch`、`path`、`state`、`exit_code`、`verify`、`verify_stale`、`started_at_ms`、`finished_at_ms`、`duration_ms`、`changes`、`last_error`、`success`、`failure_reason`。

JSON 输出不包含验收命令、提示词、环境变量或原始命令参数。cage 无法确定的字段为 `null`，不会猜测；例如在 cage 开始记录之前创建的任务，`sandbox_tier` 为 `null`。

---

## 配置

仓库根目录的 `.cage.toml`（或运行 `cage init --write-config`）。顶层键必须写在表之前。

```toml
base_port = 4000
scrollback = 4000
persist_logs = true
max_log_bytes = 4194304

[hydrate]
copy = []        # 复制到每个工作树的仓库相对路径
symlink = []     # 链接到每个工作树的仓库相对路径（Landlock 下只读）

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

- 环境准备（hydrate）默认关闭。Rust 项目建议为每个工作树使用独立的 target 目录，或把 `CARGO_TARGET_DIR` 指向任务本地路径。
- 验收命令在任务目录中通过 `sh -c`（Windows 为 `cmd /C`）运行。在 OS Filesystem 级别下，它运行在写入围栏内，仅允许写入工作树、`.cage/tmp/<id>`、`[verify].extra_rw_paths` 和常见工具链缓存。用 `[verify].sandbox = false` 或 `--unsafe-verify` 可关闭。顶层的 `verify = "cargo test"` 写法仍然兼容。
- 自定义适配器：提示词默认作为位置参数；设置 `prompt_flag` 或在 `args` 中使用 `{prompt}` 可改变位置。`resume_args` 非空才支持续跑。`rw_config_dirs` 必须是绝对路径或以 `~/` 开头。
- 每个任务都有 `CAGE_TASK_ID` 和 `CAGE_PORT`；多助手运行还有 `CAGE_RACE_AGENT`。
- 日志保存在 `.cage/logs/<id>.log`（Unix 权限 `0600`），大小受 `max_log_bytes` 限制。内容是原始终端输出，可能包含敏感文本。设置 `persist_logs = false` 可不再写入。`clean` 和 `accept` 会删除对应任务的日志与元数据。

---

## 安全模型

> [!IMPORTANT]
> 请只在可信的仓库中使用可信的提示词。沙箱是针对误写入的**写入围栏**，不限制读取，也不限制网络访问。不要用 cage 运行不可信或恶意代码。

用 `cage doctor` 查看本机级别。

| 平台 | 级别 | 提供的能力 |
| --- | --- | --- |
| Linux | OS Filesystem | 通过自重执行的跳板施加 Landlock 规则：全局可读可执行，写入仅限下方白名单。Landlock 不可用时降级为 Process Tree Only。 |
| macOS | OS Filesystem | 使用 `sandbox-exec` 和生成于 `.cage/tmp/` 的 Seatbelt 配置（权限 `0600`），随任务进程一同删除。不可用时降级。 |
| Windows | Process Tree Only | 使用 Win32 Job Object，退出时终止整个进程树。**没有文件系统写入围栏。** |
| `--no-sandbox` | Disabled | 无写入围栏，仍保留进程树清理。 |

OS Filesystem 级别的写入白名单：任务工作树、其私有的 `.cage/tmp/<id>`、`extra_rw_paths`、所选适配器的配置目录（仅助手运行）、必要的设备、共享的 Git 对象、该任务的 Git worktree 元数据，以及仅该任务自己的 `refs/heads/cage/<id>` 与 `logs/refs/heads/cage/<id>`。`main`、标签、其他任务的分支、`.git/HEAD`、`.git/config`、`.git/hooks` 和 `.git/packed-refs` 均不可写。全局 `/tmp` 不在白名单内。

`accept` 还要求主工作区干净且 `HEAD` 指向分支，拒绝自动提交敏感文件（`.env*`、`*.pem`、`*.key`、`id_rsa` 等；`.env.example`、`.env.sample`、`.env.template` 除外），持有仓库级 `accept.lock`，并在合并失败时恢复主工作区。成功合并后默认只清理该任务的工作树和分支，除非指定 `--keep` 或 `--prune-others`。`clean` 在没有 `--force` 时拒绝有改动或未合并的任务，并且永远不会清理活动任务。

---

## 已知限制

- 仅支持非交互运行，不承载助手的交互式 TUI。
- 在没有 cgroup 的 Unix 上，调用 `setsid()` 脱离进程组且比父进程活得更久的后代进程可能逃过清理。
- Windows 没有文件系统写入围栏（见上）。
- 精确的 ref 写入授权依赖 Git 的 `files` ref 后端，暂不支持 `reftable`。
- `compare` 与 `diff --include-untracked` 单文件最多预览 64 KiB。仅在此之后才有差异的文件会被标为"未能确认相等"，而不是相同。

## 常见问题

- **`list --fast` 里出现 `?` 或 `PASS?`：** 这是有意为之，因为它跳过了 Git 查询。用 `cage list` 或 `cage show <id>` 获取实时数据。
- **`STALE`：** 验收之后工作树又被修改，或记录早于快照功能。运行 `cage verify <id>`。
- **日志里有转义序列：** 使用 `cage logs <id> --plain` 或 `cage run --wait --plain`。
- **`diff` 看不到新文件：** 加 `--include-untracked`。敏感文件和环境准备路径会被有意跳过。
- **`wait` 返回了但任务仍在运行：** 超时和 Ctrl+C 只会结束等待。用 `cage list` 查看，用 `cage stop <id>` 停止。
- **`clean` 拒绝清理：** 任务仍在运行、有改动或未合并。先用 `cage clean --dry-run` 预览。

---

## 参与贡献

欢迎提交 Issue 和 Pull Request。[AGENTS.md](AGENTS.md) 说明了模块边界和工程约束（不使用异步运行时、不使用 `libgit2`、非测试代码不使用 `.unwrap()` / `.expect()`）。提交前请运行：

```sh
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo clippy --lib --bins -- -D warnings -D clippy::unwrap_used -D clippy::expect_used
cargo test
```

测试使用临时 Git 仓库和本地模拟命令，不会调用任何真实的助手 API。版本历史见 [CHANGELOG.md](CHANGELOG.md)。

基于 [MIT 许可证](LICENSE) 发布。
