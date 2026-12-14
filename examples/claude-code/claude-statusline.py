"""Claude Code status line: passes the plan's usage limits on to the Tessera task bar.

Set as `statusLine` in ~/.claude/settings.json. Claude Code runs it after each
answer with the session's JSON on stdin, which carries `rate_limits` for
claude.ai subscriptions: the current 5-hour session, the week and, where
reported, a model's own week, in percent used. Writes them to <folder>/usage.json for claude-usage.py (the folder is the
first argument, by default the one of claude-hook.py) and prints the status
line for the terminal:

    Opus 5.5 · 23% | 41%        5-hour session | week (| week of one model)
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


def windows(limits):
    """The windows in display order: the 5-hour session, the week, then any
    weekly window of one model (seven_day_<model>, should Claude Code report one)."""
    names = [n for n in ("five_hour", "seven_day") if n in limits]
    names += sorted(n for n in limits if n.startswith("seven_day_"))
    return [
        (n, limits[n])
        for n in names
        if isinstance(limits[n], dict) and limits[n].get("used_percentage") is not None
    ]


def save(limits):
    """The windows Claude Code reported, for the task bar."""
    found = windows(limits)
    if not found:
        return
    usage = {
        "windows": [
            {
                "name": name,
                "used": float(window["used_percentage"]),
                "resets_at": float(window.get("resets_at") or 0),
            }
            for name, window in found
        ],
        "time": time.time(),
    }
    os.makedirs(FOLDER, exist_ok=True)
    path = os.path.join(FOLDER, "usage.json")
    temp = path + ".%d.tmp" % os.getpid()
    with open(temp, "w", encoding="utf-8") as f:
        json.dump(usage, f)
    for _ in range(10):
        try:
            os.replace(temp, path)
            return
        except PermissionError:
            time.sleep(0.02)


def main():
    data = json.loads(sys.stdin.buffer.read().decode("utf-8") or "{}")
    limits = data.get("rate_limits") or {}
    try:
        save(limits)
    except (OSError, ValueError, TypeError):
        pass
    parts = []
    model = (data.get("model") or {}).get("display_name")
    if model:
        parts.append(model)
    percents = " | ".join("%d%%" % round(w["used_percentage"]) for _, w in windows(limits))
    if percents:
        parts.append(percents)
    sys.stdout.reconfigure(encoding="utf-8")
    print(" · ".join(parts))


if __name__ == "__main__":
    try:
        main()
    except Exception:
        print("")
