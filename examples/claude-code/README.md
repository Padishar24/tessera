# Claude Code sessions in the task bar

An example of a [task bar module](../../README.md#modules) that follows a program through hooks
and Tessera's [pipe](../../README.md#events): it shows what your
[Claude Code](https://claude.com/claude-code) sessions are doing.

```
● TilingMgr · Bash     working (with the tool it runs)
⚠ TilingMgr            waiting for you (a question or a permission)
✓ TilingMgr            finished its turn
● TilingMgr · Edit  +⚠1 ✓2    the most urgent session, the others as counts
```

A finished session disappears once Claude has had the focus, or a window whose title names
its project (VS Code shows the folder); with no session to show, the module is hidden.

| File | Does |
|---|---|
| `claude-hook.py` | Run by Claude Code's hooks: writes one small status file per session to `%USERPROFILE%\bar\claude-sessions`, or to the folder given as its argument |
| `claude-status.py` | The module (`watch = true`): reads those files and prints a line whenever the picture changes; follows the focus through the pipe's `focus` events |
| `hooks.json` | The hooks for Claude Code's settings |

Both scripts need Python 3 and nothing else.

## Setting it up

1. Copy the two scripts to `%USERPROFILE%\bar`.
2. Add the `hooks` of `hooks.json` to `%USERPROFILE%\.claude\settings.json`, with
   `C:/Users/YOU` replaced by your user folder. If the file has `hooks` already, add these
   to them. The tool hooks run with `async`, so they never slow Claude down.
3. Add the module to Tessera's `config.toml`:

   ```toml
   [[taskbar.modules]]
   command = 'python "%USERPROFILE%\bar\claude-status.py"'
   watch = true
   interval = 5            # seconds before a restart, should the script end
   width = 220
   position = "right"
   ```

## Claude Code in WSL

The module stays on Windows; the hooks in WSL write into the same folder, which WSL sees under
`/mnt/c`. The script needs no copy: WSL runs the one in your Windows folder, with that folder
as its argument. Add the same hooks to `~/.claude/settings.json` in WSL, with this command
(`python3` is in most distributions):

```
python3 /mnt/c/Users/YOU/bar/claude-hook.py /mnt/c/Users/YOU/bar/claude-sessions
```

Claude in WSL runs in a terminal or in VS Code rather than in `claude.exe`, so a finished
session counts as seen once a window whose title contains its project had the focus. VS Code
shows the folder in its title; a terminal whose title does not (Claude sets its own there)
leaves the mark until the session's next turn or for 12 hours.

## Turning it off

The hooks apply to every Claude Code session on the computer (or in that WSL distribution).
To turn them off, remove these hooks again, leaving any others; old status files are cleaned
up after 12 hours.
