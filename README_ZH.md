[English](README.md) | [中文](README_ZH.md)

# git-cage

让多个编程助手在各自的 Git 工作树里并行工作，比较改动和验证结果，再选择一个方案合并。`cage` 是一个纯同步、多线程的 Rust 单文件程序，直接调用原生 `git worktree`，沿用本机 Git 配置，无需 `libgit2` 或容器运行时。

- 无需配置即可复用 PATH 中的 `codex`、`claude` 或 `aider`。也可以自定义适配器，或用 `--` 透传任意命令。
- 登录认证由宿主 CLI 管理。Cage 没有 API 密钥存储，也不发送遥测数据。运行前请检查下文的默认文件复制规则。
- 每个任务都有独立的工作树 `.cage/worktrees/<id>` 和分支 `cage/<id>`。Cage 只在 `.git/info/exclude` 中追加一次 `.cage/`，不会修改 `.gitignore`。

## 快速开始

安装 Git 和稳定版 Rust 后，在 git-cage 源码目录中构建并安装。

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
cage accept race-codex-1 --squash --keep
cage clean --id race-codex-1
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
| `run`、`race` | `--verify <command>`、`--no-tui`、`--no-sandbox` | 分别用于覆盖配置中的验证命令、跳过仪表盘、禁用沙箱。 |
| `ui` | — | 显示已有工作树，不恢复先前的 PTY 会话和验证结果。 |
| `open <id>` | `--with <editor>` | 启动指定的可执行文件，默认依次查找 `cursor`、`code`、`zed`。 |
| `accept <id>` | `--squash`、`--keep` | 合并到当前分支。`--squash` 将改动压成一次提交，`--keep` 保留全部任务。 |
| `clean` | `--id <id>`、`--force` | 清理所有任务的工作树和分支，或只清理指定任务。强制清理会丢弃本地改动和未跟踪文件。 |

**合并前请检查改动。** Cage 要求主工作区干净，并会在选中的任务工作树内执行 `git add -A`，提交尚未提交的改动。默认情况下，合并成功后会**强制删除所有 cage 工作树和分支**，包括其他方案中未提交的改动。使用 `--keep` 可暂缓清理。即使未指定 `--force`，`clean` 在移除工作树后也会删除尚未合并的任务分支。

Cage 会把任务 ID 转为小写，只保留 ASCII 字母、数字、`-` 和 `_`。结果为空时使用 `task`。

指定 `--no-tui` 后，`run` 打印终端最后一屏，`race` 输出结果表。只要有一个方案正常退出并通过所配置的验证，`race` 就返回成功。

## 仪表盘快捷键

| 模式 | 按键 | 操作 |
| --- | --- | --- |
| 普通 | `j` / `↓`、`k` / `↑` | 选择下一个或上一个任务。 |
| 普通 | `i` / `Enter` | 连接所选任务的活动 PTY。 |
| 已连接 | `Esc` / `Ctrl+]`（也支持 `Ctrl+5`） | 断开连接。其他输入（包括 `Ctrl+C`）会传给任务。 |
| 普通 | `v` | 打开验证日志。用 `j`/`k` 或上下键滚动，`Home` 回到顶部，`v`、`q`、`Enter` 或 `Esc` 关闭。 |
| 普通 | `o` | 在编辑器中打开所选工作树。 |
| 普通 | `m` | 打开合并确认框。按 `m` 或 `Enter` 合并，按 `s` 压缩合并。成功后都会清理全部任务。 |
| 普通 | `q` / `Ctrl+C` | 退出。仍有任务运行时，`q` 需要按 `y`、`q` 或 `Enter` 确认。`Ctrl+C` 立即退出。 |

在合并或退出确认框中按 `n` 或 `Esc` 取消。

## 配置

`.cage.toml` 放在仓库根目录。下面在默认值基础上增加了可选的验证命令和一个自定义适配器示例，可用 `cage run -a local -p "..."` 调用。顶层字段应写在各配置表之前。

```toml
base_port = 4000         # 从该值加上任务槽位偏移量开始探测本地回环端口。
verify = "cargo test"    # 可选。省略时默认不执行验证。

[hydrate]
copy = [".env", ".env.local"]                 # 从主工作区复制已存在的路径。
symlink = ["node_modules", ".venv", "target"] # 通过符号链接共享已存在的路径。

[sandbox]
disable = false
extra_rw_paths = []      # 额外可写路径，可用仓库根目录相对路径或绝对路径。

[adapters.local]         # 将 local 换成你的适配器名。
program = "my-agent"     # 必填的可执行文件名。
args = ["run"]           # 固定参数排在自动批准参数和提示词之前。
auto_approve_args = ["--yes"] # 禁用沙箱时省略。
rw_config_dirs = []      # 仅此适配器需要的额外可写路径。
```

如果环境文件含有不希望复制到任务目录的密钥，请设置 `copy = []`。符号链接共享原始目标，不会额外授予写权限。任务可读取 `CAGE_TASK_ID` 和 `CAGE_PORT`，竞赛任务还会收到 `CAGE_RACE_AGENT`。

只有任务退出码为零时才会验证。验证命令在任务目录中通过 `sh -c` 或 Windows 的 `cmd /C` 执行，**不受助手沙箱约束**。请先检查仓库中的验证命令。

## 架构

```text
CLI -> TaskManager -> SandboxDriver -> PTY worker threads
                                         |
                                         v
                         in-thread vt100::Parser -> TerminalDirty --+
ConflictRadar (git status 每 2 秒) -----------> ConflictSnapshot --+-> AppEvent (mpsc)
Verifier (任务成功退出后) ------------------------> VerifyFinished --+         |
                                                                              v
                                                                     ratatui / tui-term
```

每个 PTY 工作线程就地更新自己的共享解析器，仪表盘重绘时读取解析后的屏幕。通道只传递轻量事件。ConflictRadar 每两秒检查一次 Git 状态，标记多个工作树同时改动的路径。

## 沙箱级别

`cage doctor` 显示宿主系统支持的级别。文件系统规则限制写入，不隔离读取或网络访问。

| 平台或设置 | 级别 | 范围与清理 |
| --- | --- | --- |
| Linux | OS Filesystem | Cage 通过 `__sandbox-exec` 重新执行自身，应用内核 Landlock 规则后用目标命令替换当前进程。`/` 默认只允许读取和执行。除下列授权路径外，主工作区禁止写入。清理时通过 `/proc` 递归查找后代进程并向进程组发信号。内核不支持 Landlock 时降级为 Process Tree Only。 |
| macOS | OS Filesystem | `/usr/bin/sandbox-exec` 加载动态生成的 Seatbelt `.sb` 策略。RAII 守卫负责删除策略文件并终止进程组。工具缺失时降级为 Process Tree Only。 |
| Windows | Process Tree Only | Win32 匿名 Job Object 设置 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`，关闭时终止已绑定的进程及其后代，释放它们持有的工作树文件锁。无文件系统限制。 |
| `--no-sandbox` 或 `sandbox.disable = true` | Disabled | 跳过沙箱包装和进程树保护，同时省略助手的自动批准参数。 |

可写范围包括当前任务工作树、`/tmp` 等临时目录、适配器配置路径、`extra_rw_paths`、必要的设备路径和 `.git/{worktrees/<id>,objects,refs,logs}`。若某项授权会覆盖整个主工作区，Cage 会跳过该项。

**Process Tree Only 仍会启用自动批准。** 除非禁用沙箱，Cage 会向 Codex 传入 `--full-auto`，向 Claude 传入 `--dangerously-skip-permissions`，向 Aider 传入 `--yes-always`。请仅运行可信仓库中的可信命令。

[MIT 许可证](LICENSE)
