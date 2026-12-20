# Agent adapters

[git-cage](../../README.md) · [简体中文](../zh/adapters.md)

## Built-in non-interactive adapters

Cage runs agents non-interactively. The dashboard displays their output without forwarding keyboard input. Every built-in and custom adapter requires a non-empty `-p / --prompt` or `--prompt-file` (pass `-` to read from stdin). Generic `-- <cmd...>` commands do not need a prompt. On Windows, npm/pnpm/yarn `.cmd` shims (e.g., `codex.cmd`, `claude.cmd`, `gemini.cmd`, `dsh.cmd`, `opencode.cmd`) are unwrapped to invoke `node.exe` or the target `.exe` directly, while generic `.cmd`/`.bat` scripts are validated and escaped against BatBadBut injection.

| Adapter | Run invocation | Auto-approval flag | Resume invocation (`-r` with same adapter) |
| --- | --- | --- | --- |
| `codex` | `codex exec ... <prompt>` | `--dangerously-bypass-approvals-and-sandbox` | `codex exec resume --last ... <prompt>` |
| `claude` | `claude ... -p <prompt>` | `--dangerously-skip-permissions` | `claude --continue ... -p <prompt>` |
| `aider` | `aider ... --message <prompt>` | `--yes-always` | `aider --restore-chat-history ... --message <prompt>` |
| `dsh` | `dsh headless ... <prompt>` | `--approval-policy never` | `dsh headless ... --session-id <id> <prompt>` (pass `-- --session-id <id>`) |
| `gemini` | `gemini ... --prompt <prompt>` | `--approval-mode yolo` | `gemini --resume latest ... --prompt <prompt>` |
| `opencode` | `opencode run ... <prompt>` | `--auto` | `opencode run --continue ... <prompt>` |

> [!NOTE]
> Use the CLI for `dsh` resumes (`cage run -r <id> -p "..." -- --session-id <session-id>`) because the dashboard `r` prompt modal does not pass extra CLI flags.

## Custom adapter template

Add this section to the repository’s `.cage.toml`.

```toml
[adapters.local]
program = "my-agent"
args = ["run"]
resume_args = ["resume", "--last"]
prompt_flag = "-p"
auto_approve_args = ["--yes"]
rw_config_dirs = []
```

The `[adapters.local]` example above assumes a CLI named `my-agent` with `run` and `resume --last` commands. Set `program` to your CLI executable and adjust each argument array element to match your tool:

```sh
cage run -a local --name review -p "Review the parser"
cage run -r review -p "Add edge-case tests for empty input"
```

Set nonempty `resume_args` to enable resuming the same adapter (these replace `args` on resume). Prompts are always required for custom adapters and are positional by default. Set `prompt_flag` to precede the prompt, or place `{prompt}` in either argument list to control its exact placement (takes priority). Cage applies the same sandbox and auto-approve guard to `auto_approve_args` as for built-in agents.
