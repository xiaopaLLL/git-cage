[English](README.md) | [中文](README_ZH.md)

# git-cage

让多个编程助手在各自的 Git 工作树里并行工作，比较改动和验证结果，再选择一个方案合并。`cage` 是一个纯同步、多线程的 Rust 单文件程序，直接调用原生 `git worktree`，沿用本机 Git 配置，无需 `libgit2` 或容器运行时。

- 无需配置即可复用 PATH 中的 `codex`、`claude` 或 `aider`。也可以自定义适配器，或用 `--` 透传任意命令。
- 登录认证由宿主 CLI 管理。Cage 没有 API 密钥存储，也不发送遥测数据。
- 每个任务都有独立的工作树 `.cage/worktrees/<id>` 和分支 `cage/<id>`。Cage 只在 `.git/info/exclude` 中追加一次 `.cage/`，不会修改 `.gitignore`。

## 安全威胁模型

**仅使用可信仓库和可信提示词。** OS Filesystem 级别提供**写入围栏（Write Fence）**，防止助手意外写入。默认保护范围包括主工作区、写入白名单之外的宿主路径，以及 cage 命名空间之外的共享 Git 引用和 reflog（包括 `main` 和标签）。任务可写入 `refs/heads/cage/` 和 `logs/refs/heads/cage/`，其中也包括其他任务的分支。

Cage **不隔离宿主文件系统读取，也不限制对外网络访问**。Process Tree Only 和 Disabled 均无文件系统写入围栏。验证命令在助手沙箱外执行。请勿用 Cage 运行不可信代码、恶意代码或对抗性提示词。

## 快速开始

安装 Git 和Rust 1.89+ 后，在 git-cage 源码目录中构建并安装。

```sh
cargo build --release --locked
cargo install --path . --locked
```

进入至少有一次提交的项目，先运行一条本地命令。这个例子无需助手账号。

```sh
cage doctor
cage init --write-config
cage run --name smoke --no-tui -- git status --short --branch
cage clean --id smoke
```

合并前，请提交新生成的 `.cage.toml` 或将其加入本地排除规则，确保主工作区干净。如果已安装并登录 Codex 和 Claude，可以在 Rust 项目中比较两种实现。

```sh
cage race --agents codex,claude -p "Add a regression test for empty input" --verify "cargo test"
```

等待验证完成，按 `q` 退出。假设你倾向于第一个方案，先用编辑器检查，再合并。保留另一个方案，方便后续对照。

```sh
cage open race-codex-1
cage accept race-codex-1 --squash
```

只运行一个助手时，可以用 `cage run -a codex --name docs -p "为公共 API 编写文档"`。

## 命令参考

用 `cage --version`（`-V`）查看版本。用 `cage help <command>` 或 `cage <command> --help`（`-h`）查看帮助。

| 命令 | 参数与选项 | 行为 |
| --- | --- | --- |
| `doctor` | — | 检测 Git、助手、编辑器和宿主系统的沙箱级别。 |
| `init` | `--write-config` | 准备 `.cage/`。指定选项后仅在配置文件不存在时写入默认值。 |
| `spawn <name>` | `--base <ref>` | 从 `HEAD` 或指定版本创建工作树并准备环境，不启动助手。 |
| `run` | `-a, --agent <name>`、`-p, --prompt <text>`、`--name <id>`、`-- <cmd...>` | 指定适配器或透传命令。指定助手时，`--` 后的参数追加到助手命令末尾。提示词可省略。默认 ID 为 `run-<Unix 毫秒时间戳>`。 |
| `race` | `--agents <a,b,...>`、`-p, --prompt <text>` | 必须提供至少一个适配器和一条共用提示词。任务 ID 为 `race-<助手名>-<序号>`，从 1 开始。 |
| `run`、`race` | `--verify <command>`、`--verify-timeout <SECONDS>` | 分别覆盖验证命令和超时时间，默认超时为 300 秒。 |
| `run`、`race` | `--no-tui`、`--no-sandbox`、`--unsafe-auto-approve` | 分别用于跳过仪表盘、跳过文件系统写入围栏、在没有写入围栏时也启用助手自动批准。 |
| `ui` | — | 已有工作树显示中性的 `IDLE` 标记，不恢复先前的 PTY 会话和验证结果。 |
| `open <id>` | `--with <editor>` | 启动指定的可执行文件，默认依次查找 `cursor`、`code`、`zed`。 |
| `accept <id>` | `--squash`、`--keep`、`--prune-others` | 合并到当前分支。用 `--squash` 将改动压成一次提交。 |
| `clean` | `--id <id>`、`--force` | 按 ID 清理单个任务，省略 ID 时清理全部任务。 |

### 审查与清理

`accept` 要求主工作区干净，并拒绝在 HEAD 分离时合并。它会为任务中尚未提交的改动创建快照，排除环境准备时记录的复制文件和符号链接。快照会拒绝自动提交未跟踪的敏感文件（`??`），也会拒绝通过暂存新增、重命名或复制引入且在 `base_commit` 中未被跟踪的敏感路径，例如 `.env`、`.env.*`、`*.pem`、`*.key` 和 `id_rsa`。普通合并或压缩合并发生冲突时，Cage 会自动中止操作并恢复主工作区。

合并成功后，默认**只删除所选任务的工作树和分支**。用 `--keep` 保留全部任务，或用 `--prune-others` 丢弃全部任务，包括尚未保存的改动。两者互斥。

`clean` 使用 `git worktree remove` 和 `git branch -d`，拒绝清理有未提交改动的工作树和未合并的分支。压缩合并后，Git 仍可能将原分支视为未合并。**`--force` 会丢弃未合并分支、本地改动和未跟踪文件。**

任务 ID 转为小写后只保留 ASCII 字母、数字、`-` 和 `_`。结果为空时使用 `task`，保留设备名会加上 `task-` 前缀。

指定 `--no-tui` 后，`run` 实时输出 PTY 内容，`race` 输出结果表。只要有一个方案正常退出并通过所配置的验证，`race` 就返回成功。

## 仪表盘快捷键

| 模式 | 按键 | 操作 |
| --- | --- | --- |
| 普通 | `j` / `↓`、`k` / `↑` | 选择下一个或上一个任务。 |
| 普通 | `i` / `Enter` | 连接所选任务的活动 PTY。 |
| 已连接 | `Ctrl+]`（也支持 `Ctrl+5`） | 断开连接。`Esc`、`Ctrl+C`、Alt 组合字符、F1–F12、导航键和粘贴内容均传给子进程，子进程启用括号粘贴时保留相应标记。 |
| 普通 | `PgUp` / `PgDn`、`Ctrl+u` / `Ctrl+d` | 每次滚动 10 行终端历史。`G` 或 `End` 回到底部。每个任务默认缓存 4,000 行。 |
| 普通 | `d` | 打开彩色 Diff 视图，显示 `--stat` 摘要、相对任务基线的已提交和未提交改动，以及未跟踪路径列表。 |
| Diff | `j` / `k`、↓ / ↑、`PgUp` / `PgDn`、`Ctrl+u` / `Ctrl+d` | 每次滚动 1 行或 10 行。`g` 或 `Home` 回到顶部，`d` 或 `Esc` 返回终端。 |
| 普通 | `v` | 打开验证日志。用 `j`/`k` 或上下键滚动，`Home` 回到顶部，`v`、`q`、`Enter` 或 `Esc` 关闭。 |
| 普通 | `o` | 在编辑器中打开所选工作树。 |
| 普通 | `m` | 打开合并确认框。按 `m` 或 `Enter` 合并，按 `s` 压缩合并。在合并确认框（ConfirmAccept）中按 `p` 切换是否清理其他任务，默认关闭。 |
| 普通 | `q` / `Ctrl+C` | 退出。仍有任务运行或正在验证时，`q` 需要按 `y`、`q` 或 `Enter` 确认。`Ctrl+C` 立即退出。 |

在合并或退出确认框中按 `n` 或 `Esc` 取消。

连接时底栏显示 `[ATTACH | Ctrl+] to detach]`。在 Unix 上，`run`、`race` 和 `ui` 收到 `SIGTERM`、`SIGHUP` 或 `SIGINT` 后会开始正常退出，恢复仪表盘终端（如已打开）并清理受保护的进程树。再次收到上述任一信号时，Cage 会立即终止，清理可能中断。

## 配置

`.cage.toml` 放在仓库根目录。下面在默认值基础上增加了可选的验证命令和一个自定义适配器示例，可用 `cage run -a local -p "..."` 调用。顶层字段应写在各配置表之前。

```toml
base_port = 4000
scrollback = 4000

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
prompt_flag = "-p"
# args = ["run", "--input={prompt}"]
auto_approve_args = ["--yes"]
rw_config_dirs = []
```

- **环境准备需要主动启用。** 两个列表默认为 `[]`。在 `copy` 中填写仓库相对路径以复制文件，在 `symlink` 中填写路径以共享资源。除非另行授权写入，Landlock 下指向工作树外部的符号链接目标只读。Rust 项目建议每个工作树独立构建，或将 `CARGO_TARGET_DIR` 设为任务内的可写目录。
- **验证可选。** 省略 `[verify]` 时默认跳过验证。旧版顶层写法 `verify = "cargo test"` 可替代整个表，超时为 300 秒。任务退出码为零后，Cage 在任务目录中通过 `sh -c` 或 Windows 的 `cmd /C` 执行验证，验证不受助手沙箱约束。
- **自定义适配器** 使用 `[adapters.<name>]`，必填 `program`。提示词默认为位置参数。设置 `prompt_flag` 后，提供提示词时会在其前面加上该参数。需要指定位置时，用注释中的示例替换 `args`。`{prompt}` 占位符要求提供提示词，优先于 `prompt_flag`。`auto_approve_args` 与内置助手的自动批准参数遵循相同的级别规则。
- **写入权限** 可通过 `extra_rw_paths` 全局扩展，或通过 `rw_config_dirs` 仅为指定适配器扩展。可使用绝对路径或仓库相对路径。
- **任务环境** 包含 `CAGE_TASK_ID` 和 `CAGE_PORT`（从 `base_port` 开始探测），竞赛任务还会收到 `CAGE_RACE_AGENT`。设置 `scrollback = 0` 可禁用终端历史。

## 架构

```text
CLI -> TaskManager -> SandboxDriver -> PTY worker threads
                                         |
                                         v
                         in-thread vt100::Parser -> TerminalDirty --+
ConflictRadar (Git 每 2 秒) -----------> ConflictSnapshot --+-> AppEvent (mpsc)
Verifier (任务成功退出后) ------------------------> VerifyFinished --+         |
                                                                              v
                                                                     ratatui / tui-term
```

每个 PTY 工作线程就地更新自己的共享解析器，仪表盘重绘时读取解析后的屏幕。通道只传递轻量事件。ConflictRadar 每两秒检查一次各任务相对基线的已提交和未提交改动，排除环境准备时记录的复制文件和符号链接，并标记多个工作树共同改动的路径。

跨进程任务租约锁 `.cage/locks/<id>.lock` 可防止其他进程对活动任务并发执行 `accept` 或 `clean`。

## 沙箱级别

`cage doctor` 显示宿主系统支持的级别。文件系统规则限制写入，不隔离读取或网络访问。

| 平台或设置 | 级别 | 范围与清理 |
| --- | --- | --- |
| Linux | OS Filesystem | Cage 通过 `__sandbox-exec` 重新执行自身，应用内核 Landlock 规则后用目标命令替换当前进程。`/` 默认只允许读取和执行。除下列授权路径外，主工作区禁止写入。清理时通过 `/proc` 递归查找后代进程并向进程组发信号。内核不支持 Landlock 时降级为 Process Tree Only。 |
| macOS | OS Filesystem | `/usr/bin/sandbox-exec` 加载动态生成的 Seatbelt `.sb` 策略。RAII 守卫负责删除策略文件并终止进程组。工具缺失时降级为 Process Tree Only。 |
| Windows | Process Tree Only | Win32 匿名 Job Object 设置 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`，关闭时终止已绑定的进程及其后代，释放它们持有的工作树文件锁。无文件系统限制。 |
| `--no-sandbox` 或 `sandbox.disable = true` | Disabled | 跳过操作系统的文件系统写入围栏，保留进程树保护，以便在正常退出或收到信号时清理进程。 |

可写白名单包括任务工作树、`/tmp` 等临时目录、适配器配置路径、`extra_rw_paths`、必要的设备、Git 对象、任务的 Git 元数据，以及上文所述的 cage 引用和 reflog。若某项授权会覆盖整个主工作区，Cage 会跳过该项。

**仅当实际启用 OS Filesystem 级别时，才默认开启自动批准。** Cage 向 Codex 传入 `--full-auto`，向 Claude 传入 `--dangerously-skip-permissions`，向 Aider 传入 `--yes-always`。Process Tree Only 和 Disabled 默认省略这些参数。可在 `run` 或 `race` 中使用 `--unsafe-auto-approve` 强制开启自动批准，该选项不会增加写入围栏。

## 已知限制

- 在未使用 cgroups 的 Unix 系统上，如果孙进程调用 `setsid()` 脱离进程组，且父进程自然退出后它仍在运行，Cage 可能无法回收它。
- 在 Windows 上，进程启动到加入 Job Object 之间有短暂间隔。命令在此期间快速退出时，Cage 不会误报失败。
- 对 `.git/refs/heads/cage` 的有限写入授权面向 Git 标准的 `files` 引用后端，尚未专门适配 `reftable`。

[MIT 许可证](LICENSE)
