"""Tessera task bar module (watch = true): the usage limits of your Claude plan.

Reads usage.json, which claude-statusline.py keeps (the folder is the first
argument, by default the one of claude-hook.py), and prints a line whenever
it changes; an empty line hides the module.

    23% | 41% | 12%

The current 5-hour session | the week | the week of one model (Fable), the
last only where Claude Code reports it. A window whose reset time has passed
shows 0%. The numbers are those of the last
answer in any Claude Code session: use elsewhere (claude.ai) shows up with the
next one.
"""
import json
import os
import sys
import time

POLL = 2
STALE = 8 * 24 * 3600  # older than a week: nothing to show


def default_folder():
    if os.name == "nt":
        return os.path.join(os.path.expanduser("~"), "bar", "claude-sessions")
    runtime = os.environ.get("XDG_RUNTIME_DIR")
    base = runtime if runtime and os.path.isabs(runtime) else os.path.expanduser("~/.cache")
    return os.path.join(base, "claude-sessions")


FOLDER = sys.argv[1] if len(sys.argv) > 1 else default_folder()
PATH = os.path.join(FOLDER, "usage.json")


def line():
    try:
        with open(PATH, encoding="utf-8") as f:
            usage = json.load(f)
    except (OSError, ValueError):
        return ""
    now = time.time()
    if now - usage.get("time", 0) > STALE:
        return ""
    percents = []
    for window in usage.get("windows", []):
        # A window whose reset time has passed starts again at 0.
        passed = window.get("resets_at") and now >= window["resets_at"]
        percents.append("%d%%" % (0 if passed else round(window.get("used", 0))))
    return " | ".join(percents)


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
