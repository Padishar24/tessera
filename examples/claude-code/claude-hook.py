"""Claude Code hook: keeps one status file per session for the Tessera task bar.

Run by the hooks in ~/.claude/settings.json with the hook's JSON on stdin.
Writes <folder>/<session_id>.json; claude-status.py shows them. The folder is
the first argument, by default %USERPROFILE%\\bar\\claude-sessions. Claude Code in
WSL passes the Windows one, e.g. /mnt/c/Users/<you>/bar/claude-sessions.
Never fails and never prints, so it cannot disturb Claude Code.
"""
import json
import os
import sys
import time

FOLDER = (
    sys.argv[1]
    if len(sys.argv) > 1
    else os.path.join(os.path.expanduser("~"), "bar", "claude-sessions")
)

# Tools that wait for the user rather than work.
ASKING_TOOLS = {"AskUserQuestion", "ExitPlanMode"}


def short_tool(name):
    # mcp__server__tool -> tool
    if name.startswith("mcp__"):
        name = name.rsplit("__", 1)[-1]
    return name


def state_for(hook):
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
    if event in ("Stop", "StopFailure", "Interrupt"):
        return "done", None
    return "keep", None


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
    cwd = hook.get("cwd") or ""
    status = {
        "state": state,
        "tool": tool,
        "project": os.path.basename(cwd.rstrip("\\/")) or "Claude",
        "time": time.time(),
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
