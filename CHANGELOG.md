# Changelog

## 2.1.24 – 2026-12-17

**Changed**
- **New windows go where you are working**, in this order: the zone a rule gives them, the
  zone a scene started them for, the zone under the mouse pointer (new option
  `new_windows_at_pointer`, off by default, also in the settings), the zone that has the focus,
  zone 1 of the main screen. Where Windows opens a window no longer matters, so a File Explorer
  window started from the launcher now lands in the zone you started it from. The log says
  which step placed each new window.
- With `memory = "disk"`, only the windows that are open when Tessera starts go back to their
  saved zones; a window you close and open again goes where new windows go.
- **Unplugging a monitor moves its workspaces**, with workspaces on: what it showed goes to the
  remaining monitor as whole workspaces (groups), hidden, and the one you worked in is shown
  there, with the focus on the window you had; they come back with the monitor.
  `unplugged = "windows"` (settings: Monitor unplugged) keeps the old way, the windows joining
  the workspace shown on the remaining monitor.

**Fixed**
- Alt+Tab to a window of a workspace that was hidden a moment ago showed its workspace only
  sometimes; otherwise the window was pulled into the workspace shown.
- A File Explorer window started from the launcher opened where Windows put it, not in the
  zone the launcher was opened from; closing the launcher no longer hands the focus to the
  topmost window.

## 2.0.24 – 2026-12-11

**New**
- **Zone modes `master`, `centered` and `dwindle`**: the main window on the left, in the middle
  with the others by turns on its sides, or each new window halving the newest tile. `promote`
  swaps the focused window with the main window, `master-count more|fewer` changes how many
  windows share the main column. Windows keep the size their program requires; one that would
  keep only a sliver joins its neighbour's stack.
- **Key modes** (`[key_modes.<name>]`, action `key-mode <name>`): one shortcut enters a mode in
  which plain keys act, as in i3's resize mode; Escape or a click on its label leaves it. The
  task bar shows the mode's name while it is active.
- **Rules place windows on a workspace or monitor**: `workspace = 3` and `monitor = { internal =
  true }` (or a model or serial number, as in `[[monitors]]`) for windows that open while
  Tessera runs.
- **Run commands from a shortcut** (action `exec <command line>`), as the Run dialog would; the
  window goes into the zone you are working in.
- **Task bar modules**: volume, network and media indicators, and modules of your own
  (`[[taskbar.modules]]`) that show what a command prints. `examples/claude-code` shows whether
  Claude Code sessions are working, waiting or done.
- **The pointer can follow the focus** (`cursor_follows_focus`, off by default, also in the
  settings): after a shortcut moves the focus to another monitor, the pointer goes there too.
- **Events**: `tesserac subscribe` (or a client on the pipe) receives one JSON line per event:
  focus, windows opened, closed and moved, workspaces shown and hidden, and more.

**Changed**
- Configuration files of newer versions are read as far as this version understands them;
  what it does not is left out with a warning instead of rejecting the file. A preview version
  and the Store version can share one configuration.

## 1.15.24 – 2026-12-10

**New**
- **Workspaces as groups in zones** (optional: `workspace_mode = "zone"` under `[general]`, or
  *Workspace is: A group in a zone* in the settings window): a workspace becomes a named group
  of windows in one zone instead of a whole monitor. Every monitor keeps its layout; every zone
  shows one group and holds more that are hidden, their windows minimized. The workspace keys
  act on zones: `Win+Alt+N` shows a group in its zone, `Win+Ctrl+N` pulls it into the zone you
  are working in, `Win+Alt+Shift+N` moves a window into it, `Win+Ctrl+Alt+Arrows` moves it to
  the neighbouring zone, also on the next monitor. The task bar shows the group buttons at the
  start of each zone's part, with *Move to zone* in their menu; the launcher's `#` offers a move
  to each zone.
- **Pull a workspace** (`Win+Ctrl+1..9`, action `pull-workspace N`): shows workspace N on the
  monitor you are working on, wherever it is now; the monitor it leaves gets back the workspace
  hidden there last.
- The menu of a window's task bar entry has **Move to workspace**, with every workspace and a
  new one.
- **Zone mode buttons** (optional: `zone_mode_buttons = true` under `[taskbar]`): a button at
  the end of each zone's part of the task bar shows how the zone arranges its windows (auto,
  stack, columns, rows); a click offers the others.
- Resting the pointer on a task bar indicator shows its reading, e.g. "Processor 7%" or
  "Battery 76%, plugged in", also when the bar shows pictures only.
- While a window is dragged by its task bar entry, its live picture follows the pointer.

**Changed**
- The task bar's menus are drawn in its colours (`zone_color`, `zone_highlight_color`) instead
  of Windows' light ones.
- With workspaces on, `move-to-zone N` goes to `Win+Ctrl+Shift+1..9` (it was `Win+Ctrl+1..9`,
  which is now `pull-workspace N`).
- Changing a zone's mode by key redraws the task bar right away.

## 1.14.24 – 2026-12-10

**New**
- **Workspaces** (optional: `workspaces = true` under `[general]`, or *Workspaces* in the
  settings window): every monitor can hold several numbered workspaces (layout, zones and
  windows), one shown and the others hidden with their windows minimized. `Win+Alt+1..9`
  (`workspace N`) shows one, `Win+Alt+Shift+1..9` (`move-to-workspace N`) moves the focused
  window there, `Win+Ctrl+Alt+Arrows` (`move-workspace`) moves the workspace to another monitor.
  Switched on, workspaces take these keys unless they are bound to something else;
  `move-to-zone N` then goes from `Win+Alt+N` to `Win+Ctrl+N`. The numbers count across monitors
  and desktops. Workspaces can be named, have buttons on the task bar (click, rename, drop a
  window on them), are found in the launcher with `#`, and are kept across restarts. The task
  bar then shows the current desktop as a label (`D1`, `D2`, …) instead of the desktop buttons.
- **Overflow stacks**: a zone no longer splits its tiles endlessly. A window that would make a
  tile smaller than 400×300 (`min_tile_width` / `min_tile_height` under `[general]`, also in the
  settings window) or smaller than its program allows joins the zone's overflow stack, which
  spreads out again when there is room. Overflow stacks are kept across restarts.
- A stack that shares its zone with other tiles has its own tab bar in the task bar.

**Changed**
- Tiles are no longer always split in halves: a window keeps the room its program needs (e.g.
  Outlook's minimum height). Restored arrangements and shrinking zones are repaired the same way,
  and resizing tiles stops at a program's minimum.

## 1.13.24 – 2026-12-09

**New**
- **App launcher** (`Win+Alt+R`, action `launch`): search the apps of the Start menu and start
  one, or switch to it if it runs. Once you type, it also finds the open windows of the
  current desktop by their title. `> command` runs a command line like the Run dialog.
- **Back to the previous window** (`Win+Alt+Backspace`, action `focus-last`): focuses the
  window that had the focus before; pressed again, it goes back.
- The task bar's indicators and power button can be shown on the primary monitor only.

**Changed**
- The settings window is split into pages (General, Appearance, Task bar, Monitors, Screen
  sharing); the keyboard shortcuts window got the same layout with a tab per group. Both
  windows are now always dark, like the zone editor.

**Fixed**
- "Press the keys" in the keyboard shortcuts window recorded nothing.
- When the window in front of a stack closed, its neighbor came to the front instead of the
  window that was there before.

## Earlier versions

- **1.12.24** – Battery, CPU and memory indicators and a power button on the task bar; the
  arrangement is remembered on disk per layout and monitor setup, and kept across minimize,
  monitor changes and standby.
- **1.11.24** – Private windows are hidden while the screen is shared; settings window;
  close buttons; clock command.
- **1.10.24** – Task bar menu, window preview and mouse wheel; stacks and docked monitors are
  restored.
- **1.9.24** – Attention marks and drag and drop on the task bar.
- **1.8.24** – Optional task bar.
- **1.7.24** – Monitors are recognized after re-docking by their model.
- **1.6.24** – Store version keeps its own config folder.
- **1.5.24** – File Explorer opens through the running shell; Store screenshots.
- **1.4.24** – Microsoft Store (MSIX) package.
- **1.3.24** – Keyboard shortcuts window.
- **1.2.24** – App icons on stack tabs; zones show when dragging onto a monitor with other
  scaling.
- **1.1.24** – Window hints, scratchpads, scenes and a close button on stack tabs.
- **1.0.24** – First release.
