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

| 补充内容                                                                                              | 来源与途径                                                                                                                                                                 |
| ----------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `version`（`"2.1.295"`）、`COLUMNS` 环境变量                                                          | 写入兼容 Claude Code 的版本号；按输入 `terminal_width` 设给子进程                                                                                                          |
| `effort.level`、`session_name`、`cost.total_cost_usd`、`context_window.total_input_tokens`            | 从 `agy` 原生 JSON 映射（`model.effort` 并裁剪 `display_name` 末尾重复档位、`conversation_title`、`cost.total_usd`、`used_percentage × context_window_size`）              |
| `rate_limits.{five_hour, seven_day}`                                                                  | 从 `agy` 原生 `quota`（`gemini-5h`/`3p-5h`、`gemini-weekly`/`3p-weekly`）换算已用比例与重置时间                                                                            |
| `prompt_cache`、`cost.total_api_duration_ms`、`output_style.name`（会话累计消耗）                     | 只读流式读取 `~/.gemini/antigravity-cli/conversations/<session_id>.db`（SQLite）计算；`output_style.name` 在无库数据时改用 `context_window` 推算                           |
| `workspace.{git_worktree, repo}`、顶层 `worktree.*`                                                   | 前台直接读本地 `.git`、`config`、`HEAD` 与 worktree 文件（不启动 `git` 进程）                                                                                              |
| `pr.{number, url, review_state, kind}`                                                                | 按 `.git` 分支状态触发后台进程调用本机 `gh` / `glab`，结果缓存于 `<系统临时目录>/agy-ccline/pr/<user_hash>/`                                                               |
| `ccline` 桥接文件（仅在目标 `ccline` 目录已存在时启用：非空 `$CCLINE_HOME`，否则 `~/.claude/ccline`） | 写入 `<ccline_home>/bridge/<session_key>.json`，提供 `turn`（TTFT、吐字速度）及来自 `gen_metadata` 的真实上下文分类与压缩阈值（无 `gen_metadata` 时改用 `context_window`） |

## Build

```bash
cargo build --release
```

## LICENSE

[MIT License](LICENSE)
