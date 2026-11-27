# agy `/statusline` command

## Verdict

The inspected macOS arm64 `agy 1.5.16` accepts this command in its interactive prompt:

```text
/statusline /path/to/agy-ccline -- /path/to/any/ccline
```

The slash-command handler stores the whole text after `/statusline` as `statusLine.command`. The settings writer must succeed. agy does not split the text at `--` or require a `set` keyword.

The current `agy-ccline` source does not use the target argument. It starts its fixed `~/.claude/ccline/ccline` path. The proposed target selection therefore needs an adapter change. See `src/main.rs:124-127` and `src/main.rs:291-307`.

## Syntax

The binary contains this help text:

```text
Usage:
  /statusline                 Toggle statusline on/off.
  /statusline <command>       Configure a custom shell command to render the statusline.
  /statusline delete          Delete the custom command and revert to the built-in default.
  /statusline on | enable     Enable the statusline.
  /statusline off | disable   Disable the statusline.
  /statusline help            Show this help message.
```

The handler also accepts `reset` for `delete` and `-h` or `--help` for `help`. It trims outer whitespace and compares the complete argument without regard to case. For example, `enable --foo` is a command string, not the `enable` action.

Any other nonempty text becomes the command. Thus `/statusline set foo` stores `set foo`, and `/statusline command foo` stores `command foo`. A natural-language instruction also becomes a shell command. This handler does not send it to an LLM.

## Parsing and execution

In `PromptModel.handleInputWithOptions`, the inspected binary extracts the slash-command name and trims the remaining text. It passes that remaining string to the command interface at `0x1033e20f0..0x1033e2108`. The normal `statusline` command does not use the skill-subcommand rewrite. Spaces, quotes, `--`, and the later absolute path remain in the argument string.

`(*statuslineCommand).Execute` at `0x10322d930..0x10322dd30` checks the reserved words. For another nonempty argument, it retains the trimmed original text. `setCommand.func1` at `0x103231820..0x103231910` creates a command-type config and calls `(*Manager).SetStatusLineConfig`. The manager calls `WriteCliSettings` at `0x103118e08`.

The handler and its set closure have no direct file-existence check, executable lookup, argument splitter, or smoke execution. They do not reject extra flags. A later status-line update runs the saved command through `sh -c` on this macOS build. See `research/agy-statusline-command-args.md` for that runner and its evidence.

These two inputs therefore have the same save path:

```text
/statusline /path/to/agy-ccline -- /path/to/any/ccline
/statusline /path/to/agy-ccline -- /path/to/any/ccline --flag val
```

For paths with spaces, keep shell quotes in the input. For example:

```text
/statusline "$HOME/path with spaces/agy-ccline" -- "$HOME/path with spaces/target" --flag val
```

The handler retains the quotes. Later, `sh -c` expands `$HOME` and treats each quoted path as one word. agy expands a leading `~/` before it invokes the shell. A home path with spaces can then split the first executable word. An unquoted later `~/` is expanded by `sh`. A quoted `~` is not. Use quoted `$HOME` for paths with spaces.

## Failure behavior and limits

The set closure displays `Statusline set to: %s` before it calls the settings writer. That message alone does not prove that the write succeeded. If the backend write fails, `WriteCliSettings` displays `Failed to save settings: %v`. For a malformed settings file, it displays `Failed to save settings: %s is malformed; fix it and retry`. `SetStatusLineConfig` also logs `failed to persist statusline config: %v`.

The handler does not report whether either example points to a valid executable. A bad command can fail when the status-line runner invokes the shell later. This review used static disassembly and did not run the slash command or change settings. The findings apply to the inspected macOS arm64 binary. Other platform binaries were not checked.
