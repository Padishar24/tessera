# Claude Code sessions in the task bar

Two [task bar modules](../../README.md#modules) that follow a program through its hooks: what
your [Claude Code](https://claude.com/claude-code) sessions are doing, and how much of your
plan's usage limits you have used.

```
● tessera · Bash       working (with the tool it runs)
⚠ tessera              waiting for you (a question or a permission)
○ tessera              idle: open, waiting for your next prompt
⚠ tessera  ●2 ○1       the most urgent session named, the others counted
```

```
2% | 22% | 12%         usage: the 5-hour session | the week | the week of one model
```

The usage module shows the percentages Claude Code reports to its status line, for claude.ai
Pro, Max and Ultra plans; the third (a model's own week, such as Fable's) only where Claude Code
reports one. They are those of the last answer in any session: use elsewhere (claude.ai) shows
up with the next one. A window whose reset time has passed shows 0%.

Every open session counts until it ends; with none, the module is hidden. A session that
ends without its `SessionEnd` hook (a closed terminal) goes once its process is gone (Linux)
or after 12 hours.

| File | Does |
|---|---|
| `claude-hook.py` | Run by Claude Code's hooks: writes one small status file per session to `%USERPROFILE%\bar\claude-sessions` (Windows), `$XDG_RUNTIME_DIR/claude-sessions` (Linux), or to the folder given as its argument |
| `claude-status.py` | The module (`watch = true`): reads those files (same folder, same argument) and prints a line whenever the picture changes |
| `claude-statusline.py` | Claude Code's status line: saves the usage limits to `usage.json` in the same folder and shows them in the terminal (`Opus 5.5 · 2% \| 22%`) |
| `claude-usage.py` | The usage module (`watch = true`): prints `usage.json` whenever it changes |
| `hooks.json` | The hooks and the status line for Claude Code's settings on Windows |
| `hooks-linux.json` | The same on Linux |

The scripts need Python 3 and nothing else.

## Setting it up

1. Copy the four scripts to `%USERPROFILE%\bar`.
2. Add the `hooks` and the `statusLine` of `hooks.json` to
   `%USERPROFILE%\.claude\settings.json`, with `C:/Users/YOU` replaced by your user folder.
   If the file has `hooks` already, add these to them. The tool hooks run with `async`, so
   they never slow Claude down. A `statusLine` replaces one you have.
3. Add the modules to Tessera's `config.toml`:

   ```toml
   [[taskbar.modules]]
   command = 'python "%USERPROFILE%\bar\claude-status.py"'
   watch = true
   interval = 5            # seconds before a restart, should the script end
   width = 220
   position = "right"

   [[taskbar.modules]]
   command = 'python "%USERPROFILE%\bar\claude-usage.py"'
   watch = true
   interval = 5
   width = 130
   position = "right"
   ```

## Setting it up on Linux

1. Copy the four scripts to `~/.config/tessera/claude-code`.
2. Add the `hooks` and the `statusLine` of `hooks-linux.json` to `~/.claude/settings.json`
   (to the hooks there are, if any; a `statusLine` replaces one you have).
3. Add the modules to `~/.config/tessera/config.toml` (`exec` lets the script take the place
   of the shell that starts it):

   ```toml
   [[taskbar.modules]]
   command = 'exec python3 "$HOME/.config/tessera/claude-code/claude-status.py"'
   watch = true
   interval = 5
   width = 220
   position = "right"

   [[taskbar.modules]]
   command = 'exec python3 "$HOME/.config/tessera/claude-code/claude-usage.py"'
   watch = true
   interval = 5
   width = 130
   position = "right"
   ```

## Claude Code in WSL

The module stays on Windows; the hooks in WSL write into the same folder, which WSL sees under
`/mnt/c`. The script needs no copy: WSL runs the one in your Windows folder, with that folder
as its argument. Add the same hooks and status line to `~/.claude/settings.json` in WSL,
with these commands (`python3` is in most distributions):

```
python3 /mnt/c/Users/YOU/bar/claude-hook.py /mnt/c/Users/YOU/bar/claude-sessions
python3 /mnt/c/Users/YOU/bar/claude-statusline.py /mnt/c/Users/YOU/bar/claude-sessions
```

## Turning it off

The hooks apply to every Claude Code session on the computer (or in that WSL distribution).
To turn them off, remove these hooks and the `statusLine` again, leaving any others; old
status files are cleaned up after 12 hours.
