# 助手适配器

[git-cage](../../README_ZH.md) · [English](../en/adapters.md)

## 内置非交互适配器

`git-cage` 以非交互模式启动助手。工作台显示日志，不转发键盘输入。使用内置或自定义适配器时**必须传入非空 `-p / --prompt` 或 `--prompt-file`**（传入 `-` 可从 stdin 读取。通用 `-- <cmd...>` 命令透传不受此限）。在 Windows 上，npm/pnpm/yarn 生成的 `.cmd` shim（如 `codex.cmd`、`claude.cmd`、`gemini.cmd`、`dsh.cmd`、`opencode.cmd`）会被自动解包并直接启动 `node.exe` 或真实 `.exe`，通用 `.cmd`/`.bat` 脚本则经严格校验与转义防御 BatBadBut 注入。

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

## 自定义适配器模板

将下列配置加入仓库根目录的 `.cage.toml`。

```toml
[adapters.local]
program = "my-agent"
args = ["run"]
resume_args = ["resume", "--last"]
prompt_flag = "-p"
auto_approve_args = ["--yes"]
rw_config_dirs = []
```

上面的 `[adapters.local]` 示例假设本地程序名为 `my-agent`，支持 `run` 和 `resume --last`。接入其他 CLI 或内部工具时，将 `program` 改为实际可执行文件名，并按该 CLI 支持的参数修改数组（每个元素代表一个参数）：

```sh
cage run -a local --name review -p "审查解析器"
cage run -r review -p "补充空输入的边界测试"
```

配置非空的 `resume_args` 即可启用同适配器续跑（续跑时替代 `args`）。自定义适配器同样要求非空提示词，默认作为位置参数传递。可用 `prompt_flag` 指定前置参数名，或在任一参数数组内用 `{prompt}` 指定插入位置（优先级最高）。`auto_approve_args` 与内置助手遵循相同的沙箱与自动批准防卡死策略。
