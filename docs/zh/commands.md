# 命令参考

[git-cage](../../README_ZH.md) · [English](../en/commands.md)

用 `cage --version`（`-V`）查看版本，用 `cage help <command>` 或 `cage <command> --help`（`-h`）查看详细帮助。

[doctor](#doctor) · [init](#init) · [spawn](#spawn) · [run](#run) · [stop](#stop) · [ui](#ui) · [list](#list) · [show](#show) · [diff](#diff) · [compare](#compare) · [logs](#logs) · [open](#open) · [verify](#verify) · [accept](#accept) · [wait](#wait) · [clean](#clean)

## doctor

`cage doctor`

检测 Git、宿主助手、桌面编辑器、宿主沙箱级别，并输出针对当前平台的 `Next Steps` 引导。

## init

`cage init`

`--write-config`

准备 `.cage/`。传入 `--write-config` 时仅在 `.cage.toml` 不存在时写入默认配置。

## spawn

`cage spawn <name>`

`--base <ref>`

在 `cage/<id>/work` 分支上从 `HEAD` 或指定提交创建工作树并准备环境，不启动后台 Worker。

## run

```sh
cage run -a codex,claude --name ttl -p "Expire cached entries after their TTL" --verify "cargo test" --ui
cage run -a codex,codex --name parser --prompt-file task.txt --wait --json
cage run --wait --plain -- git status --short --branch
```

[助手权限](security.md) · [JSON 格式](automation.md)

`-a, --agent <a,b>`、`-p, --prompt <text>`、`--prompt-file <PATH>`、`-r, --resume <id>`、`--name <id>`、`--base <ref>`、`--verify <cmd>`、`--verify-timeout <SECONDS>`、`--wait`、`--require-all`、`--plain`、`--raw`、`--ui`、`--json`、`--no-sandbox`、`--unsafe-verify`、`--unsafe-auto-approve`、`-- <cmd...>`

启动独立后台 Worker，或通过 `-r <id>` 续跑已有任务。给 `-p` 或 `--prompt-file` 传入 `-` 可从 stdin 读取 UTF-8 提示词（与 `--ui` 互斥）。默认打印启动的任务 ID 后立即返回终端。单独使用 `--json`（不带 `--wait`）输出已启动任务元数据的 JSON 数组（`id`、`agent`、`branch`、`path`、`port`、`log_path`）。`--wait` 阻塞等待并流式输出（多任务打印汇总表），`--wait --json` 仅在 stdout 输出 `WaitSummaryJson`。`--require-all` 必须与 `--wait` 同用，要求所有启动的任务均成功（默认至少一个成功）。`--plain` 从 `--wait` 输出中剥离 ANSI/ConPTY 控制序列，`--raw` 保留原始字节（默认）。两者都要求配合 `--wait`，且彼此互斥、也与 `--json` 互斥。`--ui` 打开 `cage ui` 并聚焦首个启动的任务。

## stop

`cage stop <id>` 或 `cage stop --all`

通过跨平台停止哨兵安全停止指定活动任务或仓库内全部活动任务。

## ui

`cage ui`

`--no-sandbox`、`--unsafe-verify`、`--unsafe-auto-approve`

打开全仓库统一实时工作台。选项用于工作台内按 `r` 派发追问任务。

## list

`cage list`

`--fast`、`--json`

以表格或 JSON 显示任务 ID、助手、状态（`ACTIVE`、`VERIFYING`、`EXITED(code)`、`ERROR`、`KILLED`、`IDLE`）、分支、端口、验证结果、耗时（`DURATION`）、改动文件数及 `last_error`。`--fast` 不对每个任务调用 Git：改动数显示为 `?`（JSON 为 `changes: null`），尚未重新核验指纹的通过结果显示 `PASS?`，旧版缺少指纹的通过结果显示 `STALE`。不带 `--fast` 的普通 `list` 会重新校验指纹并显示 `PASS` 或 `STALE`。JSON 行包含 `started_at_ms`、`finished_at_ms`、`duration_ms`、`changes` 与 `last_error`。

## show

`cage show <id>`

`--json`

显示单个任务的详细元数据与状态，包括实际持久化的 `sandbox_tier`（未记录沙箱级别时，例如旧版元数据，文本显示 `unknown`、JSON 返回 `null`）。绝不暴露 `verify_cmd`、提示词、环境变量或原始命令参数。

## diff

`cage diff <id>`

`--stat`、`--include-untracked`

查看相对任务起始提交的改动。`--stat` 仅显示统计和未跟踪路径。`--include-untracked` 为只读操作，额外提供未跟踪文本预览与统计，跳过敏感文件和已水合路径，对二进制/符号链接/非常规文件做安全摘要，且单文件预览上限 64 KiB、总输出上限 256 KiB，并按 UTF-8 安全截断。

## compare

`cage compare <id-a> <id-b>`

`--stat`、`--json`

只读比较两个任务，允许它们从不同提交开始。按路径将改动分为 `only_a`、`only_b` 和 `both_modified` 三组。两边都改过的文件用 `same_content` 表示最终内容是否相同。默认附带有大小上限的补丁，用 `--stat` 可以省略补丁。

## logs

`cage logs <id>`

`--tail <LINES>`、`-f, --follow`、`--plain`、`--raw`

输出已保存的终端日志（可只取最后 N 行），或持续跟随运行中任务的日志直至结束。`--plain` 将 ANSI/ConPTY 控制序列剥离为干净的 UTF-8 文本。与 `--tail` 同用时按可见非空行计数。`--raw` 输出未经过滤的原始字节（默认），与 `--plain` 互斥。`--follow` 可正确处理日志回卷。

## open

`cage open <id>`

`--with <editor>`

启动指定编辑器，默认依次检测 `cursor`、`code`、`zed`。

## verify

`cage verify <id>` 或 `cage verify --all`

`--cmd <cmd>`、`--verify-timeout <秒>`、`--unsafe-verify`

在现有任务工作树中重新验收，无需运行 Agent。

## accept

`cage accept <id>`

`--squash`、`--keep`、`--prune-others`、`--allow-failed`

检查任务结果与本地文件冲突后合并到当前分支。合并前始终在任务租约下刷新验证状态，拒绝过期或旧版无指纹的通过结果，直到 `cage verify <id>` 重新通过。

## wait

`cage wait <ids...>` 或 `cage wait --all`

`--timeout <SECONDS>`、`--json`、`--require-all`

等待已有任务完成，但不会停止它们。Ctrl+C/SIGTERM 只退出等待命令，不会停止后台 Worker。达到 `--timeout` 时以非零状态退出。`--json` 在 stdout 输出 `WaitSummaryJson`。默认要求至少一个任务成功，`--require-all` 要求全部目标任务成功。尚未运行的 `spawn` 任务会立即判定失败。

## clean

`cage clean`

`--id <id>`、`--force`、`--dry-run`、`--json`

按 ID 清理单个任务，省略 `--id` 时清理全部任务。`--dry-run` 为只读预览（`--json` 必须配合 `--dry-run`）。即使指定 `--force`，活动任务也始终会被阻止清理。未使用 `--dry-run` 时，`--force` 会丢弃未合并分支、本地改动与未跟踪文件。

## 合并前重新验收

手动修改任务里的代码后，可以直接重跑保存的验收命令，无需再次调用助手。

```sh
cage verify ttl-codex
```

| 结果 | 含义 | 下一步 |
| --- | --- | --- |
| `PASS` | 验收通过，任务内容和验收时的快照一致。 | 审查改动后再合并。 |
| `PASS?` | `list --fast` 跳过了快照比对。 | 用 `cage show ttl-codex` 刷新结果。 |
| `STALE` | 验收期间或通过后代码有变动，或旧版记录缺少快照。 | 重新运行 `cage verify ttl-codex`。 |
| `FAIL(code)` | 验收未通过。 | 在工作台按 `v` 查看验收日志。 |

验收命令和超时优先沿用任务保存的值，其次使用仓库配置。运行 `cage verify ttl-codex --cmd "cargo test" --verify-timeout 600` 可同时更新两项设置，后续验收和续跑都会沿用。验收默认遵循常规沙箱策略，`--unsafe-verify` 仅对本次生效。用 `cage stop <id>` 可以取消验收。手动验收保留助手的退出状态、错误和执行时间。

`cage verify --all` 依次检查所有任务。如果没有任务，或任一任务忙碌、缺少命令或验收失败，命令会以非零状态退出。

自动和手动验收都会比对命令执行前后的分支、HEAD、暂存区、工作区修改及未被忽略的未跟踪文件，排除环境准备时复制或链接的路径。建议将构建产物放在 Git 已忽略的目录。验收结果只覆盖任务工作树，目标分支在此期间可能已有新改动。

`accept` 持有任务锁时会再次检查结果。验收失败、Worker 出错、任务被停止或 Agent 退出失败时，需要在 CLI 显式传入 `--allow-failed` 批准合并。这个选项无法跳过活动任务锁、过期或进行中的验收以及本地文件保护。未配置验收的任务在成功运行或手动 `spawn` 后仍可正常合并。普通合并和压缩合并都会预检主工作区中的忽略文件及文件与目录冲突。被拦截后请先移开冲突文件，再检查任务分支。此时任务分支可能已经生成快照提交，需要重新验收。

## 任务 ID、多助手并发与 `-r` 续跑规则

- **任务 ID 命名与自动去重：** ID 转小写后仅保留 ASCII 字母、数字、`-` 和 `_`（为空时使用 `task`，Windows 保留设备名自动加 `task-` 前缀）。
  - **单任务：** 传 `--name <id>` 时直接使用该 ID（若已存在则报错并提示改用 `cage run -r <id> ...`）。省略 `--name` 时为 `run-<Unix 毫秒>`（撞名自动去重）。
  - **多助手并发（`-a codex,claude` 或 `-a claude,claude`）：** 列表中只出现一次的助手命名为 `<前缀>-<助手名>`，重复或撞名时自动追加 `-1`、`-2` 等后缀。`<前缀>` 优先取 `--name`，否则取 `run-<Unix 毫秒>`。
- **分支命名与旧版本兼容：** 新建任务默认使用 `cage/<id>/work` 分支，使 OS 沙箱能够将写权限精确收口到 `.git/refs/heads/cage/<id>/` 与 `.git/logs/refs/heads/cage/<id>/`。已有仓库中的旧 `cage/<id>` 分支仍完全兼容 `accept`、`clean`、`resume` 与自动发现。
- **智能续跑（`-r <id>`）：** `-r` 与 `--name`、`--base` 及多助手列表互斥。仅当**沿用同一适配器且该任务已有运行记录**时才调用 `adapter.resume_command`。若切换了不同适配器（如 `-r docs -a claude`）或对 `cage spawn` 创建的空工作树首次执行，则调用 `adapter.build_command`。
- **持久化验证配置：** `verify` 命令与超时时间会持久化在 `.cage/meta/<id>.json` 中，`cage run -r <id>` 与仪表盘 `r` 追问默认自动沿用，传入 `--verify` / `--verify-timeout` 时覆盖并更新。
- **脚本与 CI 等待模式（`--wait`）：** 单任务实时向 stdout 流式输出日志，并在任务退出码为 0（未被停止）且验证通过（若已配置）时返回 0。多任务等待全部完成后打印汇总表，至少有一个方案退出码为 0 且通过验证即返回 0。

## 审查、快照与多终端并发安全机制

- **仓库锁和任务锁** `accept` 全程持有 `.cage/accept.lock`，防止多终端并发合并破坏主工作区状态。`accept` 与 `clean` 全程按序持有对应任务（以及 `--prune-others` 涉及的全部任务）的 `TaskLease`（`.cage/locks/<id>.lock`），避免检查后提前释放锁。
- **`accept` 安全护栏：** 要求主工作区干净，并拒绝在分离 `HEAD` 状态下合并。合并前会自动为任务未提交改动打快照（自动排除环境准备时记录的复制文件和符号链接），并拒绝自动提交未跟踪（`??`）敏感文件以及在 `base_commit` 中不存在的新增/重命名/复制暂存敏感路径（如 `.env`、`.env.*`、`*.pem`、`*.key`、`id_rsa`）。文件名恰好为 `.env.example`、`.env.sample`、`.env.template` 的模板可通过检查。合并或压缩合并发生冲突时会自动中止并还原主工作区。
- **默认清理范围** `accept` 成功后默认**只删除被采纳任务的工作树与分支**。使用 `--keep` 保留全部任务，使用 `--prune-others` 一并丢弃其余任务（含未保存改动），两选项互斥。
- **安全清理 `clean`：** 使用 `git worktree remove` 和 `git branch -d`，默认拒绝清理脏工作树与未合并分支（注意压缩合并后 Git 仍可能视原分支为未合并）。**`--force` 会丢弃未合并分支、本地改动和未跟踪文件**，但即使使用 `--force`，活动任务仍会被阻止清理。可使用 `cage clean --dry-run [--json]` 只读预览将清理的项目与阻塞原因，不修改任何内容。

## 故障排查

- **`list --fast` 显示 `?` / `PASS?`：** `--fast` 按设计跳过 Git 检查。请运行不带 `--fast` 的 `cage list`（或 `cage show <id>`）获取实时改动数与经指纹核验的 `PASS` / `STALE`。
- **验收显示 `STALE`：** 验收后工作树发生了改动，或记录早于验证指纹机制。请重新运行 `cage verify <id>`。`accept` 始终会刷新验证状态并拒绝过期的通过结果。
- **任务显示 `Sandbox Tier: unknown`：** 未持久化沙箱级别（例如旧版元数据）。`show --json` 报告 `sandbox_tier: null`。
- **日志包含转义码或 ConPTY 噪声：** 使用 `cage logs <id> --plain`（或 `cage run --wait --plain`）。`--plain` 与 `--raw` 不能同时使用。
- **`diff` 中缺少未跟踪文件或内容被截断：** 传入 `--include-untracked`。敏感文件和已水合路径会被跳过，二进制/符号链接文件仅做摘要，单文件预览上限 64 KiB，总输出上限 256 KiB。
- **`cage wait` / `run --wait` 在任务仍在运行时退出：** 超时或 Ctrl+C/SIGTERM 只会结束本次等待。请用 `cage list` 查看状态，并用 `cage stop <id>` 停止任务。尚未运行的 `spawn` 任务会立即计为失败。
- **`clean` 拒绝清理任务：** 即使使用 `--force`，活动任务也会被阻止。请等待其完成或先运行 `cage stop <id>`。可使用 `cage clean --dry-run [--json]` 只读预览将清理的项目与阻塞原因。
