"""Tessera task bar module (watch = true): the state of the Claude Code sessions.

Reads the files claude-hook.py keeps in %USERPROFILE%\\bar\\claude-sessions and
prints one line whenever the picture changes; an empty line hides the module.

    ● TilingMgr · Bash     working (with the tool it runs)
    ⚠ TilingMgr            waiting for you (a question or a permission)
    ✓ TilingMgr            finished its turn

With several sessions the most urgent one is shown in full, the others as
counts. A finished session is not shown while Claude has the focus, nor once
it had it: a thread follows Tessera's focus events on its pipe. Claude Code
in WSL runs in a terminal or VS Code, not in claude.exe: there a window whose
title contains the session's project (VS Code shows the folder) counts.
"""
import ctypes
import json
import os
import sys
import threading
import time
from ctypes import wintypes

FOLDER = os.path.join(os.path.expanduser("~"), "bar", "claude-sessions")
STALE = 12 * 3600  # seconds after which a file is left out
POLL = 0.5
CLAUDE_EXES = {"claude.exe"}

SYMBOL = {"waiting": "\u26a0", "working": "\u25cf", "done": "\u2713"}
ORDER = ["waiting", "working", "done"]

# Time Claude last had the focus; finished sessions up to then are seen, and
# all of them while Claude has it. The same per project, for windows whose
# title names it.
seen_until = 0.0
claude_focused = False
seen_projects = {}
focused_title = ""
lock = threading.Lock()


def pipe_name():
    session = wintypes.DWORD()
    kernel32 = ctypes.windll.kernel32
    kernel32.ProcessIdToSessionId(kernel32.GetCurrentProcessId(), ctypes.byref(session))
    return r"\\.\pipe\tessera-%d" % session.value


SEEN_FILE = os.path.join(FOLDER, "seen.txt")  # kept when the module restarts


def read_seen():
    """The seen times: {"claude": time, "projects": {project: time}}; an
    older file holds the first only."""
    try:
        with open(SEEN_FILE, encoding="utf-8") as f:
            text = f.read().strip()
    except OSError:
        return 0.0, {}
    try:
        data = json.loads(text or "0")
    except ValueError:
        return 0.0, {}
    if isinstance(data, dict):
        return float(data.get("claude", 0)), dict(data.get("projects", {}))
    return float(data), {}


def save_seen():
    for project, when in list(seen_projects.items()):
        if time.time() - when > STALE:
            del seen_projects[project]
    try:
        os.makedirs(FOLDER, exist_ok=True)
        with open(SEEN_FILE, "w", encoding="utf-8") as f:
            json.dump({"claude": seen_until, "projects": seen_projects}, f)
    except OSError:
        pass


def named_in(title):
    """The projects of the current sessions that `title` names."""
    title = title.lower()
    return {
        s["project"]
        for s in sessions()
        if len(s.get("project", "")) >= 3 and s["project"].lower() in title
    }


def set_focused(focused, title=""):
    global seen_until, claude_focused, focused_title
    now = time.time()
    # The window that had the focus up to now and the one that gets it.
    projects = named_in(focused_title) | named_in(title)
    with lock:
        changed = bool(projects)
        if focused or claude_focused:
            seen_until = now
            changed = True
        for project in projects:
            seen_projects[project] = now
        claude_focused = focused
        focused_title = title
        if changed:
            save_seen()


def ask(request):
    """One request to Tessera and its answer."""
    with open(pipe_name(), "r+b", buffering=0) as pipe:
        pipe.write((json.dumps(request) + "\n").encode())
        data = b""
        while not data.endswith(b"\n"):
            chunk = pipe.read(65536)
            if not chunk:
                break
            data += chunk
    return json.loads(data)


def follow_focus():
    """Follows whether Claude has the focus; reconnects when Tessera restarts."""
    while True:
        try:
            state = ask({"type": "query-state"})
            foreground = state.get("foreground")
            window = next(
                (w for w in state.get("windows", []) if w.get("hwnd") == foreground), {}
            )
            set_focused(
                (window.get("exe") or "").lower() in CLAUDE_EXES, window.get("title") or ""
            )
            with open(pipe_name(), "r+b", buffering=0) as pipe:
                pipe.write(b'{"type":"subscribe","events":["focus"]}\n')
                buffer = b""
                while True:
                    chunk = pipe.read(65536)
                    if not chunk:
                        break
                    buffer += chunk
                    *lines, buffer = buffer.split(b"\n")
                    for line in lines:
                        try:
                            event = json.loads(line)
                        except ValueError:
                            continue
                        if event.get("event") == "focus":
                            exe = (event.get("exe") or "").lower()
                            set_focused(exe in CLAUDE_EXES, event.get("title") or "")
        except (OSError, ValueError):
            pass
        set_focused(False)
        time.sleep(5)


def sessions():
    now = time.time()
    found = []
    try:
        names = os.listdir(FOLDER)
    except OSError:
        return found
    for name in names:
        if not name.endswith(".json"):
            continue
        try:
            with open(os.path.join(FOLDER, name), encoding="utf-8") as f:
                status = json.load(f)
        except (OSError, ValueError):
            continue
        if now - status.get("time", 0) > STALE:
            # A session that ended without SessionEnd (closed, crashed).
            try:
                os.remove(os.path.join(FOLDER, name))
            except OSError:
                pass
            continue
        if status.get("state") not in SYMBOL:
            continue
        found.append(status)
    return found


def is_seen(status):
    """A finished session that you have looked at since."""
    if status["state"] != "done":
        return False
    project = status.get("project", "")
    with lock:
        if claude_focused:
            return True
        if len(project) >= 3 and project.lower() in focused_title.lower():
            return True
        seen = max(seen_until, seen_projects.get(project, 0))
    return status["time"] <= seen


def line():
    shown = [s for s in sessions() if not is_seen(s)]
    if not shown:
        return ""
    # Most urgent first; within a state the latest change first.
    shown.sort(key=lambda s: (ORDER.index(s["state"]), -s["time"]))
    first, rest = shown[0], shown[1:]
    text = SYMBOL[first["state"]] + " " + first.get("project", "Claude")
    if first["state"] == "working" and first.get("tool"):
        text += " \u00b7 " + first["tool"]
    counts = [
        "%s%d" % (SYMBOL[state], sum(1 for s in rest if s["state"] == state))
        for state in ORDER
        if any(s["state"] == state for s in rest)
    ]
    if counts:
        text += "  +" + " ".join(counts)
    return text


def main():
    global seen_until, seen_projects
    sys.stdout.reconfigure(encoding="utf-8")
    seen_until, seen_projects = read_seen()
    threading.Thread(target=follow_focus, daemon=True).start()
    last = None
    while True:
        text = line()
        if text != last:
            print(text, flush=True)
            last = text
        time.sleep(POLL)


if __name__ == "__main__":
    main()
