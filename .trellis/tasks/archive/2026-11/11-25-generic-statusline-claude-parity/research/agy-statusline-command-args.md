# agy status-line command arguments

## Verdict

On the inspected macOS `agy 1.5.16`, `statusLine.command` can contain `agy-ccline -- <target> [args...]`: agy passes the command string to `sh -c`. The shell separates the words. The current `agy-ccline` source does not yet use those arguments; it always launches its fixed ccline path. Forwarding the target therefore still requires an adapter change.

The Linux/WSL2 and Windows agy binaries were not available in this check. Verify their runners before treating the same invocation as a cross-platform contract. In particular, the macOS binary does not establish that Windows uses `cmd /c`.

## Execution path in the installed macOS binary

Evidence is from `<macos-home>/.local/bin/agy`, a Mach-O arm64 executable. `agy --version` returns `1.5.16`. Addresses below are its unslid virtual addresses; file offsets are stated where relevant.

1. `(*Manager).initStatusLine` is at `0x1031755e0..0x1031758a0`. At `0x1031756cc..0x103175714`, it checks that a config exists, its command is nonempty, and `enabled` is not explicitly false. It reads the command string at `0x10317572c..0x103175738` and padding at `0x10317574c`, allocates the runner at `0x1031757a4..0x1031757ac`, and installs it at `0x103175818..0x10317581c`. No standalone `NewStatusLineRunner` symbol appeared in the current Go function table; the allocation is visible in `initStatusLine`, so a separate constructor call is not established.
2. `(*Manager).triggerStatusLineUpdate` is at `0x1031758a0`; `(*StatusLineRunner).Run` is at `0x1031761e0`. The lower-case `(*StatusLineRunner).run` is at `0x103176880..0x103176fd0`.
3. In `run`, `encoding/json/v2.Marshal` is called at `0x103176a70`, and `ExpandHome` receives the command string at `0x103176adc..0x103176ae4`. At `0x103176ae8..0x103176b18`, the code builds two arguments, `-c` and the expanded full string, then calls `os/exec.CommandContext`. The executable bytes at file offset `0x3c48124` are `sh`; the switch bytes at `0x3c480c4` are `-c`. Thus the call is `exec.CommandContext(ctx, "sh", "-c", expandedCommand)` on this build. The runner supplies the marshaled JSON as child stdin, inherits the environment, and calls `(*Cmd).Run` (`0x103176b1c..0x103176c34`).
4. The direct calls in the inspected `initStatusLine` and `run` contain no `os.Stat` or `exec.LookPath` on the full command, and no argument splitter. `exec.CommandContext` may resolve the executable `sh` through `PATH`; that is a lookup of the shell, not of the complete command string. This is a finding for the inspected path, not a full audit of every settings loader.

The archived `statusline_disasm.txt` and `statusline_disasm2.txt` use different addresses from the installed binary. They do not identify their binary versions in their headers. Their addresses must not be used as 1.5.16 evidence, and they do not establish a specific 1.5.14 versus 1.5.16 behavior change.

## `StatusLineConfig` fields in 1.5.16

The installed binary's Go type metadata identifies `types.StatusLineConfig` at file offset `0xac9f708`, with its six field records at `0xac9f768`. It contains these exported JSON fields:

| Go field and type | JSON tag |
| --- | --- |
| `Type string` | `type` |
| `Command string` | `command` |
| `Padding int` | `padding,omitempty` |
| `Enabled *bool` | `enabled,omitempty` |
| `StackWithDefault bool` | `stack_with_default,omitempty` |

The sixth field is an embedded, unexported, empty `statusLineConfigInternal` struct. The inspected type has no `args` array and no `refreshInterval` field. Put command arguments in the `command` string; do not assume that a separate JSON `args` field is consumed.

## Home expansion and quoting

On the inspected macOS build, `ExpandHome` is at `0x100e88f70..0x100e89050`. It recognizes only a whole string equal to `~` or beginning with `~/` (`0x100e88f8c..0x100e88fbc`). It calls `os.UserHomeDir` and concatenates the home directory with the original string after its first `~` (`0x100e88fd0..0x100e89008`). It does not parse command words or separately expand a later argument. If `UserHomeDir` fails, it returns the original string and a false result; the runner passes the returned string onward.

For a home directory of `<macos-home>`, these are the exact strings passed as the third `sh -c` argument:

| Configured `command` | String passed to `sh -c` |
| --- | --- |
| `<macos-home>/.agents/statusline/agy-ccline -- ~/.claude/statusline.sh` | `<macos-home>/.agents/statusline/agy-ccline -- ~/.claude/statusline.sh` |
| `~/.agents/statusline/agy-ccline -- npx -y ccstatusline@latest` | `<macos-home>/.agents/statusline/agy-ccline -- npx -y ccstatusline@latest` |

Afterward, POSIX `sh` expands an unquoted `~/...` at the start of a shell word, including the target in the first example. It does not expand `~` inside quotes. A leading `~/` expanded by agy is inserted into the command without shell quoting, so a home path containing spaces can split the executable name. Paths with spaces must be quoted for the shell. For the verified macOS runner, a suitable JSON value is:

```json
{
  "statusLine": {
    "type": "command",
    "command": "\"$HOME/.agents/statusline/agy-ccline\" -- \"$HOME/.claude/ccline/ccline\""
  }
}
```

This uses shell expansion of `$HOME` inside double quotes and protects each path as one argument. It is an example for the proposed forwarding interface, not a claim that the present adapter already implements it.

## Adapter and platform limits

`src/main.rs:109-127` reads stdin and constructs `~/.claude/ccline`; `src/main.rs:291-307` launches its `ccline` or `ccline.exe` executable. No argument reader appears in that file. Therefore agy can launch the adapter with extra words on macOS, but the current adapter does not select or forward a target from them.

For Linux/WSL2, `sh -c` would give the same shell-word rules if that build uses the same runner, but its binary was not inspected. For native Windows, neither the shell executable nor the command string passed to it was established. Do not assume `cmd /c`, POSIX quoting, or `~` expansion there. If Windows does use `cmd /c`, its quoting rules differ from POSIX shell rules and `cmd` does not perform POSIX tilde expansion; test the actual build and paths with spaces before documenting a Windows example.
