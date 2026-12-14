"""Tessera task bar module (watch = true): the state of the Claude Code sessions.

Reads the files claude-hook.py keeps (the folder is the first argument, by
default the hook's) and prints one line whenever the picture changes; an
empty line hides the module.

    ● tessera · Bash     working (with the tool it runs)
    ⚠ tessera            waiting for you (a question or a permission)
    ○ tessera            idle: open, waiting for your next prompt

With several sessions the most urgent one is named, the others are counted:

    ⚠ tessera  ●2 ○1     one asks, two work, one is idle

Runs on Windows and Linux with Python 3 alone.
"""
import json
import os
import sys
import time

STALE = 12 * 3600  # seconds after which a file is left out
POLL = 0.5

SYMBOL = {"waiting": "⚠", "working": "●", "idle": "○"}
ORDER = ["waiting", "working", "idle"]


def default_folder():
    if os.name == "nt":
        return os.path.join(os.path.expanduser("~"), "bar", "claude-sessions")
    runtime = os.environ.get("XDG_RUNTIME_DIR")
    base = runtime if runtime and os.path.isabs(runtime) else os.path.expanduser("~/.cache")
    return os.path.join(base, "claude-sessions")


FOLDER = sys.argv[1] if len(sys.argv) > 1 else default_folder()


def alive(status):
    """False for a session whose Claude process is gone (known on Linux only)."""
    pid = status.get("pid")
    if not pid or status.get("platform") != sys.platform or os.name == "nt":
        return True
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except OSError:
        pass
    return True


def sessions():
    now = time.time()
    found = []
    try:
        names = os.listdir(FOLDER)
    except OSError:
        return found
    for name in names:
        if not name.endswith(".json") or name == "usage.json":  # claude-statusline.py's
            continue
        path = os.path.join(FOLDER, name)
        try:
            with open(path, encoding="utf-8") as f:
                status = json.load(f)
        except (OSError, ValueError):
            continue
        if now - status.get("time", 0) > STALE or not alive(status):
            # A session that ended without SessionEnd (closed, crashed).
            try:
                os.remove(path)
            except OSError:
                pass
            continue
        if status.get("state") == "done":  # written by an older hook
            status["state"] = "idle"
        if status.get("state") in SYMBOL:
            found.append(status)
    return found


def line():
    shown = sessions()
    if not shown:
        return ""
    # Most urgent first; within a state the latest change first.
    shown.sort(key=lambda s: (ORDER.index(s["state"]), -s["time"]))
    first, rest = shown[0], shown[1:]
    text = SYMBOL[first["state"]] + " " + first.get("project", "Claude")
    if first["state"] == "working" and first.get("tool"):
        text += " · " + first["tool"]
    counts = [
        "%s%d" % (SYMBOL[state], sum(1 for s in rest if s["state"] == state))
        for state in ORDER
        if any(s["state"] == state for s in rest)
    ]
    if counts:
        text += "  " + " ".join(counts)
    return text


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    last = None
    while True:
        text = line()
        if text != last:
            print(text, flush=True)
            last = text
        time.sleep(POLL)


if __name__ == "__main__":
    main()
