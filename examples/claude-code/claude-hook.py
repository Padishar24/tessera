"""Claude Code hook: keeps one status file per session for the Tessera task bar.

Run by the hooks in ~/.claude/settings.json with the hook's JSON on stdin.
Writes <folder>/<session_id>.json; claude-status.py shows them. The folder is
the first argument, by default:

    Windows   %USERPROFILE%\\bar\\claude-sessions
    Linux     $XDG_RUNTIME_DIR/claude-sessions (~/.cache/claude-sessions without one)

Claude Code in WSL passes the Windows one, e.g. /mnt/c/Users/<you>/bar/claude-sessions.
Never fails and never prints, so it cannot disturb Claude Code.
"""
import json
import os
import sys
import time


def default_folder():
    if os.name == "nt":
        return os.path.join(os.path.expanduser("~"), "bar", "claude-sessions")
    runtime = os.environ.get("XDG_RUNTIME_DIR")
    base = runtime if runtime and os.path.isabs(runtime) else os.path.expanduser("~/.cache")
    return os.path.join(base, "claude-sessions")


FOLDER = sys.argv[1] if len(sys.argv) > 1 else default_folder()

# Tools that wait for the user rather than work.
ASKING_TOOLS = {"AskUserQuestion", "ExitPlanMode"}


def short_tool(name):
    # mcp__server__tool -> tool
    if name.startswith("mcp__"):
        name = name.rsplit("__", 1)[-1]
    return name


def state_for(hook):
    """working, waiting (for you), idle; None: the session ended; keep: no change."""
    event = hook.get("hook_event_name", "")
    tool = short_tool(hook.get("tool_name") or "")
    if event == "SessionEnd":
        return None, None
    if event in ("UserPromptSubmit", "PostToolUse", "PostToolUseFailure"):
        return "working", None
    if event == "PreToolUse":
        if tool in ASKING_TOOLS:
            return "waiting", None
        return "working", tool
    if event == "PermissionRequest":
        return "waiting", tool
    if event == "Notification":
        # The reminder after a minute of idling changes nothing.
        if hook.get("notification_type") == "idle_prompt":
            return "keep", None
        return "waiting", None
    if event in ("SessionStart", "Stop", "StopFailure", "Interrupt"):
        return "idle", None
    return "keep", None


def claude_pid():
    """The Claude Code process that runs this hook (Linux only), so that the
    task bar can drop a session whose process is gone without a SessionEnd."""
    pid = os.getppid()
    for _ in range(8):
        try:
            with open("/proc/%d/comm" % pid, encoding="utf-8") as f:
                if f.read().strip() == "claude":
                    return pid
            with open("/proc/%d/stat" % pid, encoding="utf-8") as f:
                # The name in parentheses may contain spaces.
                pid = int(f.read().rsplit(")", 1)[1].split()[1])
        except (OSError, ValueError, IndexError):
            return None
        if pid <= 1:
            return None
    return None


def main():
    hook = json.loads(sys.stdin.buffer.read().decode("utf-8") or "{}")
    session = "".join(c for c in hook.get("session_id", "") if c.isalnum() or c in "-_")
    if not session:
        return
    path = os.path.join(FOLDER, session + ".json")
    state, tool = state_for(hook)
    if state is None:
        try:
            os.remove(path)
        except FileNotFoundError:
            pass
        return
    if state == "keep":
        return
    # PreToolUse runs in the background and may land just after the
    # PermissionRequest of the same tool: the question still stands.
    if hook.get("hook_event_name") == "PreToolUse" and state == "working":
        try:
            with open(path, encoding="utf-8") as f:
                old = json.load(f)
            if old.get("state") == "waiting" and time.time() - old.get("time", 0) < 2:
                return
        except (OSError, ValueError):
            pass
    os.makedirs(FOLDER, exist_ok=True)
    # The folder Claude was started in; cwd follows the shell's cd.
    cwd = os.environ.get("CLAUDE_PROJECT_DIR") or hook.get("cwd") or ""
    status = {
        "state": state,
        "tool": tool,
        "project": os.path.basename(cwd.rstrip("\\/")) or "Claude",
        "time": time.time(),
        "platform": sys.platform,
        "pid": claude_pid() if sys.platform.startswith("linux") else None,
    }
    temp = path + ".tmp"
    with open(temp, "w", encoding="utf-8") as f:
        json.dump(status, f)
    # The reader may have the file open for a moment.
    for _ in range(10):
        try:
            os.replace(temp, path)
            return
        except PermissionError:
            time.sleep(0.02)


if __name__ == "__main__":
    try:
        main()
    except Exception:
        pass
    sys.exit(0)
