# Changelog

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
