# agy-ccline

通过补齐缺失字段与会话指标，为 Antigravity CLI（`agy`）包装任意兼容 Claude Code `statusLine` 格式的状态栏程序。

## Usage

在 `agy` 的 TUI 中执行：

```text
/statusline /path/to/agy-ccline /path/to/your/claude-code-statusline [args]
```

目标命令开头的 `~` 会自动展开为用户目录；若目标命令名以 `-` 开头，可在其前加 `--` 分隔（`agy-ccline -- <target> [args]`）。

## Preview (+ [CCometixLine](https://github.com/Haleclipse/CCometixLine))

![Statusline preview with CCometixLine](assets/preview.png)

## Context

### `agy` 原生传入的指标

`cwd`、`session_id`、`conversation_id`、`conversation_title`、`transcript_path`、`model.{id, display_name, effort}`、`workspace.{current_dir, project_dir}`、`context_window`、`exceeds_200k_tokens`、`agent.name`、`vim.mode`、`cost.{total_usd, subagent_usd, estimated}`、`quota`、`subagents`、`vcs`、`sandbox`、`terminal_width` 等。

### 项目补充的信息与来源

| 补充内容                                                                                                                                                | 来源与途径                                                                                                                                                                 |
| ------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `version`（`"2.1.336"`）、`COLUMNS`                                                                                                                     | 兼容 Claude Code 的版本号；从 `terminal_width` 提取                                                                                                                        |
| `effort.level`、`session_name`、`thinking.enabled`、`cwd` ↔ `workspace.{current_dir, added_dirs}`、`subagents[].role`（256 B 上限）                     | 从 session JSON 映射、互补（`model.effort` + 裁剪 `display_name` 末尾重复档位、`conversation_title`、目录补齐与 `added_dirs`、截断子 agent 提示词）                        |
| `context_window.{context_window_size, total_input_tokens, used_percentage, remaining_percentage}`                                                       | 按版本计算（`< 1.5.30` 按原始窗口换算，`>= 1.5.30` 保留输入并反推压缩上限）                                                                                                |
| `cost.total_cost_usd`                                                                                                                                   | 优先映射上游 `cost.total_usd`；按内置官方单价结合 `.pb`/`.db` 或上下文用量估算                                                                                             |
| `rate_limits.{five_hour, seven_day}`                                                                                                                    | 从 session JSON `quota`（`gemini-5h`/`3p-5h`、`gemini-weekly`/`3p-weekly`）换算已用比例与重置时间，并兼容缺失 `remaining_fraction`                                         |
| `context_window.current_usage`、`exceeds_200k_tokens`、`prompt_cache`（含 `recache_tokens_if_cold`）、`cost.total_api_duration_ms`、`output_style.name` | 只读流式读取 `~/.gemini/antigravity-cli/conversations/<session_id>.{pb,db}`；无库数据时由上下文推算                                                                        |
| `workspace.{git_worktree, repo}`、顶层 `worktree.*`                                                                                                     | 读本地 `.git`、`config`、`HEAD` 与 worktree 文件                                                                                                                           |
| `pr.{number, url, review_state, kind}`                                                                                                                  | 按 `.git` 状态在后台异步调用本机 `gh` / `glab` 查询并缓存                                                                                                                  |
| `ccline` 桥接文件（仅在目标 `ccline` 目录已存在时启用）                                                                                                 | 写入 `<ccline_home>/bridge/<session_key>.json`（支持 `CCLINE_HOME`），提供 `turn`、真实 `gen_metadata` 分类与自动压缩窗口、活跃子 agent（`agents`）及运行中工具（`tools`） |
| `transcript_path` 与 Node 虚拟 `.claude` 会话记录                                                                                                       | 通过 `NODE_OPTIONS`（`--import=data:`）在内存中提供只读虚拟 Claude Code 会话文件                                                                                           |

## Build

```bash
cargo build --release
```

## LICENSE

[MIT License](LICENSE)

## Credits

[LINUX DO - 新的理想型社区](https://linux.do)
