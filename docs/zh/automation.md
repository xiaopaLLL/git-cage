# JSON 与 CI

[git-cage](../../README_ZH.md) · [English](../en/automation.md)

```bash
# 在独立工作树中运行 Rust 测试并保存最终汇总
cage run --wait --json -- cargo test > result.json

# 等待当前全部任务（以启动时快照为准），超时 10 分钟
cage wait --all --timeout 600 --json
```

`cage run --wait --json` 仅在 stdout 输出汇总 JSON（不流式输出日志），失败时以非零状态退出。诊断信息输出到 stderr。使用 `--require-all` 可要求所有启动的任务都成功，而非默认的至少一个成功。`cage wait` 等待已有任务完成但不会停止它们：Ctrl+C/SIGTERM 只退出等待命令并保留后台 Worker 继续运行，达到 `--timeout` 时以非零状态退出，尚未运行的 `spawn` 任务会立即失败。

## JSON 格式

| 命令 | 标准输出 |
| --- | --- |
| `cage run --json` | 启动任务的元数据数组 |
| `cage list --json` | 任务数组，使用 `--fast` 时 `changes` 为 `null` |
| `cage show <id> --json` | 单个任务的详情 |
| `cage run --wait --json` | 本次启动任务的最终汇总 |
| `cage wait --all --json` | 开始等待时已存在的全部任务汇总 |
| `cage compare <a> <b> --json` | 两个任务的文件与补丁差异 |
| `cage clean --dry-run --json` | 清理预览及阻塞原因 |

前两种输出直接返回数组，其余命令返回带 `schema_version: 1` 的对象。

- `WaitSummaryJson` — `schema_version`, `require_all`, `total`, `succeeded`, `failed`, `success`, `timed_out`, `tasks[]`.
- `tasks[]` (`TaskResultJson`) — `schema_version`, `id`, `agent`, `branch`, `path`, `state`, `exit_code`, `verify`, `verify_stale`, `started_at_ms`, `finished_at_ms`, `duration_ms`, `changes`, `last_error`, `success`, `failure_reason`.
- `compare` — `same_base`, `identical`, `truncated`, `task_a`, `task_b`, `only_a`, `only_b`, `both_modified` (`path`, `same_content`, `note`), `diff_text`.
- `clean --dry-run` — `force`, `items`.
