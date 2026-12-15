# Tessera

A window tiling manager for Windows 11 that combines **PowerToys FancyZones** with the
**tiling of the Cosmic desktop**:

- A layout splits each monitor into **zones** (like FancyZones).
- Each zone is its own **tiling tree** (like Cosmic): several windows in one zone are tiled
  automatically, stacked (tabs), or fill the zone (monocle).
- The `single` layout (one zone per monitor) gives you pure auto-tiling.
- Each monitor **and** each virtual desktop has its own layout.

> [!WARNING]
> **This app was coded entirely by AI** (Anthropic's Claude), directed and tested by a human but
> without a line-by-line human code review. It hooks the keyboard and moves other programs'
> windows. Review the code before you rely on it, and use it at your own risk.

## Getting started

Download `tessera-<version>-x64.zip` (or `-arm64`) from the
[releases](https://github.com/Padishar24/tessera/releases), unzip it to a folder of your choice
and run `tessera.exe`. No installation or administrator rights are needed. Keep the folder where
it is once you have turned on "Start with Windows": the autostart entry points to that path.

The binaries are not signed yet, so Windows SmartScreen may warn on first start
("More info" → "Run anyway").

**Microsoft Store version** (once published): signed by Microsoft and updated automatically.
It keeps its configuration and logs in its own package folder
(`%LOCALAPPDATA%\Packages\<package>\LocalCache\Roaming\Tessera` and `...\Local\Tessera\logs`;
`tesserac paths` shows them), which Windows deletes on uninstall. On its first start it copies
the zip version's configuration, if there is one; after that the two are separate. Do not run
both at the same time: quit one and turn off its "Start with Windows". In the Store version,
"Start with Windows" is a startup app that
you also find under Settings → Apps → Startup; `tesserac` works in any new terminal (the
`tessera` command does not, use the tray menu instead).

To build it yourself:

```bash
cargo build --release
target/release/tessera.exe
```

On first start, Tessera creates `%APPDATA%\Tessera\config.toml` and `layouts.toml`. It runs in
the system tray. From the tray menu you can open the configuration, the zone editor or the
keyboard shortcuts and turn on "Start with Windows". On exit, every window returns to its original
position; maximized windows are maximized again.

Logs are written to `%LOCALAPPDATA%\Tessera\logs`.

### Linux (river)

On Linux, Tessera is the window manager of the [river](https://codeberg.org/river/river) Wayland
compositor (0.5+, protocol `river-window-management-v1`): it decides where every window goes, so
nothing needs to be corrected afterwards. Desktops like COSMIC or GNOME do not let other programs
move windows, so Tessera runs as a login session of its own, "Tessera (river)", next to them.
Most of Tessera works there; see the status below.

On Pop!_OS / Ubuntu 24.04, whose libraries are too old for river, the script
[`packaging/linux/build-river.sh`](packaging/linux/build-river.sh) builds river with what it needs
into `~/.local/opt/river`, leaving the system untouched:

```bash
packaging/linux/build-river.sh --install-deps   # once: build packages (sudo apt)
packaging/linux/build-river.sh                  # river v0.5.2, wlroots 0.20 and libraries
cargo build --release                           # tessera and tesserac in target/release
packaging/linux/build-river.sh --session        # login screen entry, river init, portal config
```

`~/.local/opt/river/bin/tessera-session` starts river (with COSMIC's keyboard layout); run from a
terminal inside another Wayland session it opens as a window there, handy for trying things out.
river runs `~/.config/river/init`, which starts Tessera last (put `tessera` on your `PATH`, or
change the path there); [`packaging/linux/river-init`](packaging/linux/river-init) is the
example. Tessera's task bar works as on Windows (it reserves its strip through the layer shell, like
other bars). The task bar is off by default, as on Windows: `enabled = true` under `[taskbar]`. On
Linux it also has the system tray, left of the indicators and the clock where the notification area
sits on Windows: the tray icons of all apps (StatusNotifierItems: Qt, Electron and libappindicator
apps, Tessera's own icon with the menu that has "Exit"). A left click activates an app (or opens its
menu if the app is only a menu), the right button opens its menu in the colours of the bar, the
middle button and the wheel go to the app as well. Tessera serves the
`org.kde.StatusNotifierWatcher` on the session bus while its bar is shown; if another program has it
(waybar started first), Tessera shows the icons as one more host and takes over when that program
quits. Without Tessera's task bar, start a bar with a system tray (e.g.
[waybar](https://github.com/Alexays/Waybar)) from the init file. Quitting Tessera ends the session;
if it crashes, the init file starts it again (`pkill -HUP -x tessera` restarts it on purpose, e.g.
after a new build). Ubuntu's `mako-notifier` package (notifications) enables a systemd service that
starts it in every session, COSMIC's included; the river init starts it itself, so turn that off
with `systemctl --user mask mako.service` (the same goes for `waybar.service` if you use waybar).
The power menu's "Lock" needs a screen locker (`swaylock`, `waylock` or `gtklock`). river has no
settings for the screen arrangement; the init file starts [kanshi](https://sr.ht/~emersion/kanshi/)
if it is installed, with profiles in `~/.config/kanshi/config`. Tessera's main screen is the one at
position 0,0.

Apps look as in COSMIC: the init file uses COSMIC's settings (GTK theme, icons, font, dark mode,
cursor; `DCONF_PROFILE`), and `--session` also installs
[`river-portals.conf`](packaging/linux/river-portals.conf), without which Flatpak apps get no
portal for dark mode and file choosers in river. X11 apps (XWayland, e.g. Bambu Studio) need an
XSETTINGS daemon for theme and font, which COSMIC's compositor has built in: with
`sudo apt install xsettingsd`, the init file starts it with COSMIC's settings.

On Linux the configuration lives in `~/.config/tessera/`, the logs in
`~/.local/state/tessera/logs`; `tesserac` talks to the daemon over
`$XDG_RUNTIME_DIR/tessera/tessera.sock`. `win+` in key bindings is the Super key (`super+` is
accepted as well). Rules that match `exe` or `class` match the Wayland app_id on Linux (Wayland
does not tell other programs which process a window belongs to). Tessera's own windows have the
app_ids `tessera-editor`, `tessera-shortcuts` and `tessera-settings`; they float, and the daemon
places the zone editor over the work area (a Wayland window cannot place itself). While the
shortcuts window records a shortcut, Tessera's shortcuts are off so that it sees them too.
Windows without a title bar can be dragged with Super held (Super+drag moves, like dragging the
title bar, so swapping and the zone key work the same; Super+right-drag resizes from the nearest
edges).

river has no keys of its own, so Tessera binds the ones every desktop has (`desktop_keys = true`
under `[general]`, also in the settings window; each only if you have not bound the key to
something else): Alt+Tab and Alt+Shift+Tab switch windows (hold Alt and press Tab again for the
next one, let go to switch), Alt+F4 closes the window, Super+L locks the screen, Ctrl+Alt+Delete
opens the power menu, Ctrl+Shift+Escape a system monitor, Ctrl+Escape the launcher and Super+E the
file manager. Print takes a screenshot of the screen, Shift+Print or Super+Shift+S of an area,
Alt+Print of the window, saved in `~/Pictures/Screenshots` and copied to the clipboard (needs
`sudo apt install grim slurp`; `wl-clipboard` for the clipboard). The volume, microphone, media and
brightness keys work too (brightness through logind, or `brightnessctl`). See
[System keys](#sound-screen-and-system-keys) for the actions behind them.

Status: zones, layouts, tiling, focus and moving, workspaces, rules, key bindings and key modes,
dragging (with the zone overlay), the launcher, window hints, tab bars, the task bar with its menus
and indicators (volume over PulseAudio/PipeWire, network over NetworkManager, media over MPRIS)
and its system tray, the tray icon, the power menu (logind), the desktop keys (window switcher,
screenshots, volume, media and brightness keys), the zone editor and the settings and shortcuts
windows work under river. Not yet: window previews over the task bar, windows asking for attention.
Not possible or not planned on Linux: Windows virtual desktops (Tessera's workspaces take their
place; river 0.5 has no workspace protocol for bars), File Explorer tabs, Miracast screens,
"Start with Windows" (river's init file starts Tessera).

## Usage

| Shortcut (default) | Effect |
|---|---|
| `Win+Alt+H/J/K/L`, `Win+Alt+Arrows` | Focus left/down/up/right, across zones and monitors |
| `Win+Alt+Shift+H/J/K/L`, `Win+Alt+Shift+Arrows` | Move the window: swap with its neighbor inside the same zone, otherwise move it into the neighboring zone (placed automatically there), or onto the neighboring monitor at the edge |
| `Win+Alt+1..9` | Move the window to zone *n* (with [workspaces](#workspaces) on: show workspace *n*, and zone *n* is `Win+Ctrl+Shift+1..9`) |
| `Win+Alt+^` / `Win+Alt+Shift+^` | Next / previous layout |
| `Win+Alt+F` | Toggle floating |
| `Win+Alt+S`, `Win+Alt+Tab` | Turn the whole zone into a stack (or back to auto), cycle through the stack |
| `Win+Alt+O` | Arrange the zone as columns ↔ rows |
| `Win+Alt+Plus/Minus` | Grow/shrink |
| `Win+Alt+Space` | Monocle (window fills the zone) |
| `Win+Alt+P` | Pause tiling on this monitor |
| `Win+Alt+W` | Window hints: jump to any window by typing its letters (see below) |
| `Win+Alt+Backspace` | Back to the window that had the focus before; again goes forth |
| `Win+Alt+R` | App launcher: start an app, or switch to it or to any open window (see below) |
| `Win+Ctrl+Alt+1..4` / `+Shift` | Switch desktop / move the window there |
| `Win+Alt+E` | Zone editor |
| `Win+Alt+Shift+C` | Reload the configuration |

**With the mouse:**
- **Hold Shift while dragging:** the zones appear with a preview of where the window will
  land. Release it on the edge of a window to insert it beside that window; release it in the
  middle to add it to that window's stack.
- **Drag without Shift:** the window swaps places with the window under the cursor, or moves
  to another monitor.
- **Drag an edge between two tiles:** changes the split.
- **Click a tab above a stack:** switches the visible window. The **×** on a tab, or a
  middle-click on it, closes that window (`stack_close_button = false` under `[appearance]`
  hides the button).

Windows you maximize yourself stay maximized and return to their tile when restored.

**The pointer can follow the focus:** with `cursor_follows_focus = true` under `[general]`
(also in the settings window), a shortcut that moves the focus to a window on another monitor
takes the mouse pointer along to the middle of that window, so that the next click or turn of
the wheel lands there. The same goes for actions on the [pipe](#command-line), the window hints
and the launcher; clicks, and anything while a mouse button is held, leave the pointer alone.

## Configuration

- `config.toml`:
  - Gaps, colors, the key that shows the zones while dragging
  - The smallest tile (`min_tile_width`, `min_tile_height` under `[general]`, see
    [Overflow stacks](#overflow-stacks))
  - The task bar (`[taskbar]`, see below)
  - When the monitors are read after docking, closing the lid or waking up (`[displays]`)
  - What Tessera remembers of your arrangement (`[restore]`) and when automatic scenes apply
    (`[scenes]`), see below
  - Keyboard shortcuts (`"win+alt+h" = "focus left"`), also ones that run a command line
    (`"win+alt+t" = "exec wt.exe"`, see [Running commands](#running-commands))
  - Key modes (`[key_modes.<name>]`, plain keys while a mode is active, see
    [Key modes](#key-modes))
  - Window rules (`[[rules]]` with `exe`, `class` or `title` → `ignore`, `float`, `zone`,
    `workspace` or `monitor`). `workspace = 3` sends a window that opens to workspace 3 like
    `move-to-workspace` (with [workspaces](#workspaces) on); `monitor = { internal = true }` or
    `{ model = "DELD12C" }` puts it on the first connected monitor that fits, named as in
    `[[monitors]]`, and `zone` picks the zone there. Both only place windows that open while
    Tessera runs: at the start, the arrangement your windows had counts.
  - Scratchpads (`[[scratchpads]]`, see below)
- `layouts.toml`: layouts as a template (`columns`, `rows`, `grid`, `priority-grid`), as a
  nested split (`split`), or as free rectangles in percent (`canvas`).
- Both files are **reloaded automatically** when you save them. If there is an error, the
  previous configuration stays active and a message appears.
- **Files of a newer version** still work: what this version does not understand is left out
  with a message, and everything else is used. That is an option or a section it does not
  know, a value it cannot read (the option keeps its default), and a shortcut with an action
  or key it does not know. A `[[rules]]` or `[[monitors]]` entry with such an option is left
  out as a whole, since without it the entry could mean something else (e.g. a rule that
  matches more windows). Scratchpads keep their place (`toggle-scratchpad N` counts them), and
  private windows and indicators under `[privacy]` only lose the option, so that rather more
  windows are hidden; one with nothing left to recognize its windows by is left out. In
  `layouts.toml`, a layout this version cannot draw is left out, and what uses it gets the
  default layout. The settings window keeps what it does not understand when it saves.
  `tesserac check-config` lists what is left out. Syntax errors still make the file invalid.
- **Tray menu → Settings** (or `tessera settings`, action `open-settings`) changes the general
  options in a window: tiling, default layout, gaps, colors, the task bar, the drag key,
  what happens when monitors come and go, and the layout each monitor starts with.
  Each change is written to `config.toml` right away, only that key, with your comments kept;
  Tessera applies it at once. Shortcuts have their own window (below), layouts the zone
  editor; rules and scratchpads stay in the file.
- A monitor that has a serial number in its EDID (most external monitors do) is recognized by
  it, on whichever dock or port it is connected: its layout, zone modes, windows and scenes
  follow it. Other monitors, like most laptop panels, are recognized by their port, or by their
  model while it is the only one of its kind. What earlier versions saved per port is taken
  over the first time the monitor is seen.
- When a monitor is disconnected (undocking, standby), its windows move to the primary
  monitor. When it is connected again, they return to it, into their zones and stacks, on
  every virtual desktop; an automatic scene (see below) is then not applied over them. The
  same goes for the windows Windows minimizes when their monitor is disconnected, whether
  they stay minimized until it is back or you restore them on another monitor meanwhile.
  The monitors that stay connected get back the arrangement they had in that setup, with
  splits, stacks and the window in front, whatever passed through them meanwhile; the next
  time the monitor goes away, the windows it leaves are arranged as they were the last time.
  A monitor that only shows up under another name for a while, like the laptop panel while
  the lid is closed, counts as connected all along.
- A tiled window that you minimize returns to its place when you restore it: same zone, same
  split and size, same position in its stack, unless that zone was rearranged in the meantime.
- `placement.json` remembers, for every combination of monitors Tessera has seen, the layout
  and pause state per monitor and desktop, the mode of each zone, each window's zone and
  stack, minimized windows included, and how each zone is split. After a restart, windows land
  back in their zones, and stacks form again with their windows in the same order and the same
  one in front. With `memory = "disk"`, the windows that are open when Tessera starts also get
  their splits back; windows that open later only find their zone and stack. A window
  that is not open keeps its place there for when it opens again, up to 20 per monitor and
  desktop. The laptop panel alone can be arranged differently from the laptop next to two monitors. What
  earlier versions kept in `state.json` is taken over once; the file stays for them.
- `memory = "disk"` under `[restore]` (the default; settings window: Remember the
  arrangement) uses this also when monitors come and go: when monitors are connected, windows
  go where they were the last time exactly these monitors were connected, also after Tessera
  or Windows was restarted in between, and a window you close and open again (or that its
  program hides and shows) goes back into the zone it was in, if it opens on the same
  monitor. Windows are matched by program, so two windows of the same program can swap
  places. `"session"` brings windows back to a monitor only while Tessera runs.

### Workspaces

Off by default; switch them on with `workspaces = true` in `[general]` (or *Workspaces* in the
settings window).

A workspace is a layout with its zones and the windows in them. Every monitor shows one
workspace per virtual desktop; it can hold more, which are hidden meanwhile, with their windows
minimized. Workspaces have numbers, which count across all monitors and desktops, and can have
a name.

With workspaces on, these keys are theirs unless your configuration binds them to something
else; `Win+Alt+1..9` also when it is bound to `move-to-zone N` (the default), which then goes to
`Win+Ctrl+Shift+1..9` if that is free. The actions can also be bound to other keys.

| Shortcut | Action | Effect |
|---|---|---|
| `Win+Alt+1..9` | `workspace N` | Show workspace *n*. If it does not exist yet, it is made on the monitor you are working on, with that monitor's default layout. If it is shown on another monitor, the focus goes there; if it is on another desktop, or hidden on a monitor that is gone, it comes over to the monitor you are working on. The workspace a disconnected monitor was showing waits for that monitor |
| `Win+Ctrl+1..9` | `pull-workspace N` | Show workspace *n* on the monitor you are working on, wherever it is now: like `workspace N`, but one shown or hidden on another monitor comes over too. The monitor it leaves gets back the workspace hidden there last |
| `Win+Alt+Shift+1..9` | `move-to-workspace N` | Move the focused window into workspace *n* (made if needed); into a hidden one it is minimized with it |
| `Win+Ctrl+Alt+Arrows` | `move-workspace left/right/up/down` | Move the workspace you are working in to the next monitor in that direction, where it is shown; the one hidden last on the old monitor comes back there |

The numbers are given in the order of use: the first monitor that gets a window has workspace
1, the next one 2, and so on, and `workspace N` makes the workspace with number *n*. A workspace
keeps its layout and zones when it moves to another monitor; the zones are fitted to that
monitor. An empty workspace without a name goes away when it is hidden.

The windows of hidden workspaces stay in the Windows taskbar and in Alt+Tab. Restoring one of
them shows its workspace. Tessera's task bar lists only the windows of the workspaces shown.
Floating windows belong to no workspace and stay as they are when workspaces are switched.

**Task bar.** With the [task bar](#task-bar) on, every monitor has a button for each of its
workspaces on the current desktop, the one shown framed. The desktop buttons give way to a
label of the current desktop (`D1`, `D2`, …); desktops are switched with Windows' keys or
`switch-desktop N`. A
click shows that workspace, dropping a window's entry on a button moves the window there, and a
right-click offers *Show*, *Rename…* and *Move to monitor*. *Rename…* opens the launcher's search
field with the name to edit: Enter keeps it, an empty name takes it away.

**Launcher.** In the [app launcher](#app-launcher), `#` lists the workspaces and `#text` the
ones whose number or name contains the text: Enter shows one, and for every other monitor
there is an entry that moves the workspace there. Named workspaces also turn up in the plain
search.

Workspaces, their names and the windows of the hidden ones are kept in `placement.json`. After
a restart of Tessera the hidden workspaces come back with their windows, which stay minimized
on exit. After a restart of Windows, only windows that are minimized again when Tessera starts
are recognized, by program and title; apps usually come back restored, or not at all, so
mostly the numbers and names of the workspaces come back. A window that was restored
meanwhile stays where it is. While private windows are hidden for screen sharing, showing a workspace
keeps its private windows hidden.

Switched off again, the hidden workspaces are given up and their windows restored, each tiled on
the monitor it comes up on.

#### Workspaces as groups in zones

With `workspace_mode = "zone"` in `[general]` (or *Workspace is: A group in a zone* in the
settings window) a workspace is a named group of windows in **one zone** instead of a whole
monitor. Every monitor keeps its layout; every zone shows one group, and holds more that are
hidden meanwhile, with their windows minimized. A group keeps its arrangement and its zone mode
(stack, columns, …) when it moves to another zone.

The keys stay the same and act on zones:

| Shortcut | Action | Effect in zone mode |
|---|---|---|
| `Win+Alt+1..9` | `workspace N` | Show group *n* in its zone (the focus goes there). If it does not exist yet, it is made in the zone you are working in; from another desktop, or from a monitor that is gone, it comes to that zone |
| `Win+Ctrl+1..9` | `pull-workspace N` | Show group *n* in the zone you are working in, wherever it is now. The zone it leaves gets back the group hidden there last |
| `Win+Alt+Shift+1..9` | `move-to-workspace N` | Move the focused window into group *n*: into its zone if it is shown, minimized with it if it is hidden |
| `Win+Ctrl+Alt+Arrows` | `move-workspace left/right/up/down` | Move the group you are working in to the next zone in that direction, also on the next monitor. The group shown there is hidden; the zone it left gets back the group hidden there last |

A zone gets its number when its first window arrives. The zone you are working in is that of
the focused window, otherwise the one under the mouse pointer. If a layout with fewer zones is
chosen, the groups of the zones that are gone are hidden; shown again, they go into the last
zone.

On the task bar, every zone's part starts with the buttons of its groups; the menu of a button
moves the group to another zone (*Move to zone*). The launcher's `#` entries move a group to
each zone. Changing the mode gives up the hidden workspaces of the other mode and restores
their windows, as switching workspaces off does.

### Window hints

`Win+Alt+W` (action `hint`) puts a badge with one or two letters in the middle of every
visible window on all monitors. Type the letters to act on that window:

| Typed | Effect |
|---|---|
| Letters | Focus the window |
| `Shift` + letters | Swap it with the focused window (both tiled; also across zones and monitors) |
| `Ctrl` + letters | Pull it into the focused window's stack |
| `Backspace` | Take back a letter |
| `Esc` or any other key | Cancel |

While the badges are shown, Tessera captures the keyboard. The capture ends after 8 seconds
without typing at the latest (the keyboard hook ends it by itself after 10 seconds).

### App launcher

`Win+Alt+R` (action `launch`) slides a search field out of the top of the monitor you are
working on (out of Tessera's task bar, if it is on), over the zone you are working in. It finds the apps of the Start menu (desktop programs, Store apps and installed web apps) and,
once you type, the open windows of the current virtual desktop by their title or their app.
Matches at the start of the name come first, then the start of a word, the initials (`vsc` finds
Visual Studio Code), any part of the name, and the letters in order. The app you picked last
for exactly what you typed comes first; with nothing typed, the apps you start most often are
listed. A window comes after an app that matches as well; the only window of an app that is
already listed is left out, as the app's entry switches to it.

| Key | Effect |
|---|---|
| `Enter` | Start the selected app; if it is running, switch to its window. On a window: switch to it (restored if it is minimized, brought to the front of its stack) |
| `Shift+Enter` | Start it even if it is running (a new window, if the app makes one) |
| `Ctrl+1` … `Ctrl+9` | The same as `Enter` on the first … ninth result; a click works too |
| `Up` / `Down`, `Tab` | Select a result |
| `Backspace`, `Ctrl+Backspace` | Delete a character, a word |
| `Ctrl+V` | Paste |
| `Esc`, the shortcut again | Close; the window that had the focus gets it back |

The window of an app you start goes into the zone of the window that had the focus (or the
zone under the mouse pointer), unless a rule puts it elsewhere. An app that only brings its
existing window to the front stays where it is. An app counts as running if it has a window on
the current virtual desktop; programs that several Start menu entries share (`cmd.exe` behind
the developer prompts, say) are always started anew.

The search field only grows and shrinks at its end: there is no text cursor to move.

Scratchpads are not listed. While the private windows are hidden for screen sharing, they are
not listed either, so their titles do not show up in the launcher.

**Workspaces.** Type `#` to list the [workspaces](#workspaces), to show one or move it to
another monitor.

**Command lines.** Type `>` and a command line to run it as the Run dialog (`Win+R`) would, e.g.
`> notepad %APPDATA%\Tessera\config.toml` or `> https://example.com`. The program goes in
quotes if its path has spaces. Command lines run since Tessera started are offered again; they
are not saved.

Which app you started for what you typed is kept in `launcher.json` next to `config.toml`,
which the launcher uses to rank its results. The app list is read when Tessera starts and again
when the launcher opens and it is older than two minutes, so new apps show up without a
restart.

### Running commands

A shortcut with the action `exec <command line>` runs the command line as the Run dialog
(`Win+R`) or the launcher's `>` would: a program, file, folder or link, also
`shell:AppsFolder\<AppID>` for Store apps, with `%VARIABLES%` expanded. The window it opens
goes into the zone you are working in, unless a rule puts it elsewhere. Holding the keys down
starts it only once.

```toml
[keybindings]
"win+alt+t" = "exec wt.exe"
"win+alt+b" = 'exec "C:\Program Files\Mozilla Firefox\firefox.exe" -new-window'
"win+alt+shift+s" = "exec ms-screenclip:"
```

Write the value in single quotes if the command line has quotes or backslashes: TOML takes it
as it is then. The shortcuts window lists these under *Commands*, where they can be given
other keys or removed; new ones go into `config.toml`. `tesserac msg` runs them too, with the
whole action as one argument: `tesserac msg 'exec notepad.exe %APPDATA%\Tessera\config.toml'`.

### Sound, screen and system keys

These actions work as shortcuts and with `tesserac msg`:

| Action | Effect |
|---|---|
| `switch-window next` / `prev` | Window switcher: the windows of the desktop in the order you used them, the previous one selected; the shortcut again (with its modifiers still held) selects the next, letting go switches. A short press goes back and forth between two windows |
| `close` | Close the focused window, like its close button |
| `volume up` / `down`, `mute`, `mic-mute` | Volume of the default playback device in steps of 5 %, mute it, mute the microphone |
| `media play-pause` / `next` / `prev` / `stop` | Control the player that plays (the one the task bar's media module shows) |
| `brightness up` / `down` | Brightness of the built-in screen in steps of 5 % (Linux; Windows does this itself) |
| `screenshot screen` / `region` / `window` | Screenshot of every monitor, of an area picked with the mouse, of the focused window (on Windows: the Snipping Tool) |
| `lock` | Lock the screen |
| `power-menu` | The task bar's power menu (needs a task bar) |
| `task-manager` | The Task Manager, or a system monitor on Linux |

Keys without letters may be bound without a modifier: `print`, `volumeup`, `volumedown`,
`volumemute`, `micmute`, `mediaplay`, `medianext`, `mediaprev`, `mediastop`, `brightnessup` and
`brightnessdown`. On Windows, Windows handles these keys itself, so binding them is rarely
needed; under river, `desktop_keys` binds them (see [Linux](#linux-river)).

```toml
[keybindings]
"win+alt+m" = "mute"
"shift+volumeup" = "media next"
```

### Key modes

A key mode gives keys another meaning for a while, as i3's resize mode does: one shortcut
enters it, then plain keys act, without Win and Alt, as often as you like. Escape leaves it,
always; so do a click on its label and `key-mode default`.

```toml
[keybindings]
"win+alt+s" = "key-mode resize"

[key_modes.resize]
"h" = "resize shrink"
"l" = "resize grow"
"left" = "focus left"
"right" = "focus right"
"m" = "key-mode move"      # on to another mode

[key_modes.move]
"h" = "move left"
"l" = "move right"
"enter" = "key-mode default"
```

While a mode is active, only its keys count: the shortcuts of `[keybindings]` rest, and the
plain keys it does not bind are swallowed, so they do not type into the window. Combinations
with Win, Ctrl or Alt it does not bind reach Windows as usual (`Alt+Tab`, `Ctrl+C`). The task
bar shows the mode's name at its left end, marked in the attention color, on every monitor.
Reloading the configuration leaves the mode. A key without a modifier is only allowed in a key
mode; a key or action it does not understand is left out with a warning, as in `[keybindings]`.
The shortcuts window lists the shortcuts that enter a mode under *Commands*; the keys inside a
mode are edited in `config.toml`. `tesserac msg "key-mode resize"` enters a mode too.

### Scratchpads

A scratchpad is a window that stays minimized until its shortcut summons it, centered (or at
the top edge) of the monitor you are working on, in front of everything. The same shortcut
hides it again; if it is visible but behind other windows, the shortcut brings it to the
front.

```toml
[[scratchpads]]
name = "notes"
exe = "notepad\\.exe"        # patterns like in [[rules]]
title = "scratch"
command = "notepad.exe"      # started if no window matches
args = ["%USERPROFILE%\\scratch.txt"]
key = "win+alt+n"
width = 50                   # percent of the work area
height = 60
position = "center"          # or "top"
hide_on_focus_loss = false   # hide it as soon as another window gets the focus
```

- The first window that matches becomes the scratchpad; further windows of the program are
  managed as usual. A scratchpad always floats.
- Windows that already exist when Tessera starts (or when the configuration adds the
  scratchpad) are minimized right away. A window you start yourself, or that `command` starts,
  is shown.
- Hidden scratchpads stay in the taskbar; clicking them there summons them as well. Summoning
  also brings a scratchpad over from another virtual desktop.
- Instead of `key`, any shortcut can use the action `toggle-scratchpad <n>` (the *n*-th
  `[[scratchpads]]` entry).

### Private windows during screen sharing

Windows you do not want others to see, e.g. your mail, can be hidden while you share your
screen and come back when the sharing ends:

```toml
[privacy]
auto = true                  # hide them while the screen is shared
hide = "desktop"             # or "minimize"

[[privacy.windows]]
exe = "OUTLOOK\\.EXE"        # patterns like in [[rules]]

[[privacy.windows]]
title = "Salary"             # any window whose title contains this
```

- **How sharing is detected.** Windows has no notice for it, but the sharing programs show it:
  while Teams shares the screen, it draws a frame around it, a window of its own. Tessera
  watches for such *indicator windows*; while one is shown, the private windows are hidden.
  The default indicator is that frame of Teams (`ms-teams.exe`, class `ScreenBorderWindow`).
  Other programs can be added under `[[privacy.indicators]]` with patterns like in `[[rules]]`
  (`exe`, and `class` or `title`), e.g. for a sharing bar a program shows; own entries replace
  the default, so list Teams again if you use it. The log notes `Screen sharing started` with
  the program and class of the indicator.
- **Casting via Miracast** (Win+K, "Connect to a wireless display") counts as sharing too, in
  every mode (duplicate, extend, second screen only): Windows reports the receiver as a display
  connected via Miracast. `miracast = false` under `[privacy]` turns that off.
- **`hide = "desktop"`** (default) moves the windows to a virtual desktop of their own, named
  "🔒 Private (Tessera)" (Tessera's task bar shows it as 🔒), so that their taskbar buttons
  disappear as well; afterwards each one
  returns to its desktop and its zone, and the extra desktop is removed. **`hide = "minimize"`**
  minimizes them instead: their taskbar buttons stay visible, with their titles. Without
  control over the virtual desktops, Tessera minimizes.
- Private windows opened during the sharing are hidden right away, as are windows whose title
  starts to match (e.g. a document is opened). The windows come back 2.5 seconds after the
  sharing ended (a program may end and start its indicator again, e.g. when you pick another
  screen).
- **`toggle-privacy`** hides and shows the private windows by hand, also as a shortcut or via
  `tesserac msg toggle-privacy`. Shown by hand during the sharing, they stay visible until it
  ends. With `auto = false` this is the only way to hide them.
- The settings window (tray menu → Settings) switches `auto`, `hide` and `miracast`; the
  windows and indicators are set in `config.toml`.

**Limits.** Hiding is a precaution, not a guarantee:

- Only sharing that shows an indicator window is detected. By default that is Teams sharing a
  whole screen (tested with the new Teams); sharing a single window and other programs are
  not covered unless you add their indicators. Otherwise use `toggle-privacy` before you
  share.
- The sharing has already started when Tessera hides the windows: the first frames may still
  show them. Hide them by hand before sharing if that matters.
- Windows running as administrator, scratchpads and windows that a rule ignores
  (`ignore = true`) are not hidden.
- Which windows were hidden is not kept across a restart of Tessera; a Tessera that is quit
  during the sharing brings them back first.

### Scenes

A scene is a named snapshot of the arrangement on all monitors of the current desktop: the
layout and zone modes of each monitor and which program sits in which zone. Applying it
restores the layouts and moves the tiled windows of those programs back into their zones.

- **Tray menu → Scenes → Save for this monitor setup** saves a scene named after the connected
  monitors that is applied **automatically** when exactly these monitors get connected
  again, e.g. when you dock or undock a laptop. Not when the windows of a monitor that comes
  back return to their places on it: that arrangement is the more recent one.
- **Tray menu → Scenes → *name*** applies a scene.
- From the command line:

  ```bash
  tesserac scene save coding            # --auto: apply with these monitors; --launch: see below
  tesserac scene apply coding
  tesserac scene list
  tesserac scene delete coding
  ```

Windows are matched by program and window class; window titles are not saved. A scene saved
with `--launch` also starts programs that have no window yet when it is applied (not Store
apps); their windows land in their zones when they appear within a minute. Only such scenes
save the full paths of the programs, which starting them needs. Scenes are stored in
`scenes.toml` next to `config.toml`, where you can also switch `auto` on or off, and `launch`
off. `auto_apply` under `[scenes]` says when automatic scenes apply: `"new-setup"` (the
default) only to monitors that Tessera has not arranged together before, so that what you
arranged since wins (best with `memory = "disk"`), `"on-connect"` whenever exactly their
monitors are connected, or `"never"`.

### Miracast screens

A screen that is cast via Miracast (Win+K, "Connect to a wireless display") and extends the
desktop is left alone by default: no tiling and no task bar there, windows you move onto it
stay where you put them. Dragged back to another monitor, or when the cast ends, they are tiled
again. `miracast_screens = true` under `[general]` (or the settings window) arranges such a
screen like any other. In "duplicate" mode there is no screen of its own; if the cast is the
only screen ("second screen only"), Tessera arranges it. Other ways of presenting (an HDMI
cable to a projector, Chromecast, AirPlay) are not recognized as casting.

### File Explorer tabs

With `explorer_tabs = true` under `[general]` (off by default), `Win+E` opens a new tab in the
topmost File Explorer window on the current desktop instead of another window, restoring that
window if it is minimized. Without such a window, a new one opens as usual. A `win+e` entry
under `[keybindings]` takes precedence. The action is also available as `open-explorer`, e.g.
for another shortcut or `tesserac msg open-explorer`.

### Task bar

With `enabled = true` under `[taskbar]` (off by default), every monitor gets a bar at its top
edge:

| Part | Shows | Click |
|---|---|---|
| Desktops | One button for each virtual desktop up to the last one that holds windows, and one more, shown fainter; the current one highlighted; the desktop of hidden private windows last, as 🔒. With [workspaces](#workspaces) on, only the current desktop as a label (`D2`) | Switches to that desktop; the extra button creates the desktop if it does not exist yet. The label is not a button |
| Workspaces | With [workspaces](#workspaces) on: number and name of each workspace of the monitor, the one shown framed | Shows that workspace; right-click: *Show*, *Rename…*, *Move to monitor* |
| Windows | Icon and title of every window on this monitor and desktop, above the zone it is in | Focuses the window (restores it if minimized); the × at its right end or a middle-click closes it; right-click opens its menu |
| Clock | Date and time | Opens `clock_command`, e.g. a calendar app |
| Zone mode buttons | With `zone_mode_buttons = true`: at the end of each zone's part, a picture of how the zone arranges its windows (auto, stack, columns, rows, master, centered, dwindle) | Opens a menu with the modes; the chosen one rearranges the zone, like `toggle-stack` does for a stack |
| Indicators | Charge of the battery (only if there is one), processor load and memory in use; resting the pointer on one shows its reading in percent | Battery: opens the power settings; CPU, RAM: open the Task Manager |
| Volume, network, media | Off by default, see [Modules](#modules): the volume, how the computer is connected, what a media player plays | Volume: mute (wheel: louder, quieter); network: network settings; media: play or pause |
| Modules | The output of your own commands (`[[taskbar.modules]]`), see [Modules](#modules) | Runs the module's `click` |
| Power button | A power symbol | Opens a menu: *Lock*, *Sign out*, *Sleep*, *Hibernate* (if available), *Restart*, *Shut down* |

The windows are **aligned to the zones**: the part of the bar above a zone lists the windows
of that zone, followed by floating and minimized windows that are over it. Only the room taken
by the desktop buttons, the clock, the indicators and the power button is left out. The focused window is highlighted, windows
hidden in a stack or behind a monocle window are dimmed, minimized ones more so.

While the task bar is on, **a stack that fills its zone has no tab bar of its own**: its
windows look like any others in the task bar, but are stretched over the whole width of the
zone, like the tabs were, and a click brings one to the front of the stack. A stack that
shares its zone with other tiles, like an [overflow stack](#overflow-stacks), keeps its tab
bar, so you can see which tile it is. Turning the **mouse wheel** over the
entries of a stack goes through its windows (this needs the Windows setting *Scroll inactive
windows when hovering over them*, which is on by default).

**Menu.** A right-click on an entry offers: *Float* or *Tile*, *Move to desktop* (also to a
new one), *Move to monitor*, with [workspaces](#workspaces) on *Move to workspace* (also to a
new one, like `move-to-workspace N`; into a hidden one the window is minimized) and *Close*. A
minimized window can be closed and sent to another desktop or workspace this way, but not
rearranged.

**Preview.** While the pointer rests on an entry, a live picture of that window appears below
it, also for windows hidden in a stack and minimized ones. Once it is there, it follows the
pointer from entry to entry. While a window is dragged by its entry, its picture follows the
pointer. `preview = false` switches both off.

The menus of the task bar are drawn in its colours (`zone_color`, `zone_highlight_color`).
The menu of Tessera's icon in the notification area is Windows' own.

**Attention.** A window that asks for attention (its button in the Windows taskbar flashes,
e.g. for a new chat message) is marked in `attention_color` until it gets the focus. If it is
on another desktop, the button of that desktop gets a dot. Applications that only show a
notification or a badge on their taskbar icon cannot be seen this way. `attention = false`
switches the marks off.

**Indicators and power button.** `battery`, `cpu`, `memory` and `power_button` (and the
[modules](#modules)) each take
`"right"` (the default: indicators next to the clock, the power button in the corner),
`"left"` (at the left edge, before the desktop buttons) or `"off"`. On either side the order
stays battery, CPU, RAM, with the power button at the outer end. The readings are taken every
two seconds. `percentages = false` shows them as pictures only: the battery's fill, and a small
gauge after the CPU and RAM labels. The battery is filled in the highlight color with a
lightning bolt next to it while plugged in, and marked in `attention_color` at 15 % or less on
battery; processor load and memory are marked from 90 %. The menu only acts once an entry is
chosen. On computers with modern standby (S0), *Sleep* switches the display off, which lets
Windows enter standby; on others it suspends the computer. *Restart* and *Shut down* ask
running applications to close first. With several monitors, `indicators_primary_only = true`
shows the indicators and the power button only on the task bar of the primary monitor (the
main display in the Windows display settings); the other task bars leave them out. The
name of an active [key mode](#key-modes) shows on every task bar.

```toml
[taskbar]
battery = "left"
cpu = "off"
power_button = "left"
percentages = false
```

#### Modules

Three more indicators can be switched on under `[taskbar]` (or in the settings window), each
`"right"`, `"left"` or `"off"` (the default) like the others:

| Option | Shows | Mouse |
|---|---|---|
| `volume` | `VOL 40%` (`Mute`), as a gauge with `percentages = false`; it follows the default playback device | Click: mute or unmute; wheel: louder or quieter (2 % a step); right-click: sound settings |
| `network` | `NET LAN`, `Wi-Fi`, `Mobile`, `Online` or `Offline`, marked in `attention_color` without internet. The name of the network is not shown: reading it needs the location permission | Click: network settings |
| `media` | `⏸ Artist – Title` of the player Windows shows in its media controls (Spotify, a browser, …); the symbol is what a click does: ⏸ while it plays, ▶ while paused; always `media_width` logical pixels wide (240), so that the bar does not move with each title; a longer one is cut off | Click: play or pause; middle-click: next; right-click: *Play/Pause*, *Next*, *Previous*, *Open the player* |

**Your own modules** show the first line a command prints, e.g. the weather, a VPN state or
the next meeting:

```toml
[[taskbar.modules]]
command = 'powershell -NoProfile -File "%USERPROFILE%\bar\weather.ps1"'
interval = 600          # seconds between runs (at least 2)
click = "https://wttr.in"
width = 160             # the widest it gets, in logical pixels
position = "right"

[[taskbar.modules]]
command = 'powershell -NoProfile -File "%USERPROFILE%\bar\vpn.ps1"'
watch = true            # keeps running: each line it prints replaces the last
```

The command line is run as the Run dialog would, without a console window, with
`%VARIABLES%` expanded. A run that takes longer than `interval` (at most 30 seconds) is stopped.
With `watch = true` the program is started once and kept running; if it ends, it is started
again after `interval` seconds. A command that prints nothing leaves the module out, and so
does a module with `position = "off"`; a `watch` program hides its module by printing an
empty line. `click` is a command line too, run like an `exec`
shortcut. Resting the pointer on a module shows its whole text. On either side the order is
media, your modules (in the order of the file), network, volume, battery, CPU, RAM.

Starting a program costs time on every run, and some security software checks every start;
for readings that change often, prefer a `watch` script that keeps running over a short
`interval`. A script can also follow Tessera itself through the [events](#events) on the
pipe. [`examples/claude-code`](examples/claude-code) has a complete watch module: with Claude
Code's hooks it shows whether your Claude Code sessions, on Windows, in WSL or on Linux, are
working, waiting for you or idle, and how much of your plan's usage limits you have used.

**Drag and drop.** Windows can be moved by dragging their entry along the task bar, also onto
the task bar of another monitor. The zones appear and show where the window would land:

| Dropped on | Result |
|---|---|
| The entry of a window in a stack, left or right half | Into that stack, before or after that window |
| The entry of another tiled window, left or right third | Next to that window, on that side |
| The entry of another tiled window, middle | Into a stack with that window |
| Free room of the bar | Into the zone below (of zones on top of each other: the upper one) |
| A desktop button | To that desktop; the extra button creates it first |
| A workspace button | Into that workspace; minimized with it if it is hidden |

A floating window gets tiled by this. Releasing the button away from the task bars cancels
the drag; minimized windows cannot be dragged.

The bar registers with Windows as an app bar, so its strip is taken off the work area: tiles,
maximized windows and floating windows all start below it. A full-screen application covers
it. `height` sets its height in logical pixels; `time_format` and `date_format` are Windows
format pictures (`HH:mm:ss`, `h:mm tt`, `dddd d MMMM yyyy`, ...) and `""` hides that part;
`attention` switches the attention marks on or off and `attention_color` sets their color,
`preview` switches the window pictures on or off. `clock_command` is opened by a click on the
date and time: a program, file or link, or a Store app as `shell:AppsFolder\<AppID>`
(`Get-StartApps` in PowerShell lists the IDs), e.g. the Calendar app of Microsoft 365:

```toml
[taskbar]
clock_command = "shell:AppsFolder\\Microsoft.M365Companions_8wekyb3d8bbwe!Calendar"
```
Scratchpads are not listed. The desktop buttons need the desktop interface described under
[Limitations](#limitations).

### Overflow stacks

A zone does not split its tiles endlessly. When a new window would make a tile smaller than
**400×300** logical pixels (`min_tile_width`, `min_tile_height` under `[general]`, also in the
settings window; 0 = no limit), or smaller than a window's program allows (many programs set
a minimum size, e.g. browsers or Outlook), it goes elsewhere:

1. It splits the focused tile, along the longer side or, if only that has room, the shorter one.
   A split gives both halves the same size, unless one side needs more: Outlook, which needs
   650 pixels of height, keeps them, and the window below it gets the rest.
2. Otherwise it splits the largest tile of the zone that still has room.
3. Otherwise it joins the zone's **overflow stack**, an ordinary stack with tabs. If there is
   none yet, the focused tile becomes one. Further windows go there as long as the zone is
   full.

With the zone modes `columns` and `rows` (below), a window that does not fit as another
column or row joins the last tile, which becomes the overflow stack.

When a window closes or leaves the zone, or the zone grows (e.g. a higher resolution or a
smaller minimum), windows of the overflow stack get their own tile again where there is room;
the one in front stays. With one window left, it is a plain tile again. A minimized window
keeps its room, so it returns to its place; while one is minimized, the zone waits with this
until it is back. Stacks you make yourself (`Win+Alt+S`, dragging) are not overflow stacks and
never spread out on their own.

The minimum sizes of the programs also count for arrangements that come back (after a restart,
on another monitor, when switching back to a layout) and when a zone shrinks: the boundaries
between tiles move until each window has the room its program needs, and a window for which
that is not enough goes elsewhere like a new one. Resizing tiles with the mouse or the
keyboard stops there, too. The smallest tile of the settings only applies to windows that
join: tiles you made smaller by hand stay as they are.

### Zone modes

Each zone has a mode that decides how its windows are arranged. New windows follow it, and it
is remembered across restarts:

| Mode | Arrangement | Set with |
|---|---|---|
| `auto` (default) | A new window splits the focused one along its longer side | `Win+Alt+S` on a stack zone |
| `stack` | All windows of the zone in one stack with tabs | `Win+Alt+S` |
| `columns` | All windows side by side | `Win+Alt+O` |
| `rows` | All windows on top of each other | `Win+Alt+O` |
| `master` | The main window on the left (55 %), the others on top of each other on the right | `zone-mode master` |
| `centered` | The main window in the middle (half the width), the others on its right and left by turns | `zone-mode centered` |
| `dwindle` | Each new window halves the newest tile, whichever window has the focus: the tiles wind inwards | `zone-mode dwindle` |

Every mode can be set with the action `zone-mode <mode>`, from the menu of a
[zone mode button](#task-bar) or for a monitor's start (below). In `master` and `centered`
the first window of the zone is the main window. When it closes, the next one takes its place
and its size; a minimized main window gets its place back when it returns. Windows that do
not fit any more (see the smallest tile above) join a stack beside the main window, never the
main window's tile. A main window that leaves no room for a column beside it (a program with a
large minimum size in a narrow zone) gets the others as in `auto`, below it, and the zone
takes further windows like `auto` until its mode is set again. A window that changes places
(`promote`, `master-count`, `swap`, a main window that closes) gets the room its program
needs where it lands; a window that would keep only a sliver joins a stack beside it. In
`centered` the windows beside the main window take turns anew whenever one comes or goes, so
heights set by hand on the sides do not last. Two actions work on the main window (in other
modes they do nothing):

| Action | Effect |
|---|---|
| `promote` | Swaps the focused window with the main window; on the main window, swaps it with the next one |
| `master-count more` / `fewer` | `master`: moves the top window on the right into the main column, or the bottom one back |

They have no shortcut by default; `config.toml` has examples. A zone you rearranged by hand
(dragging, moving windows) takes new windows like `auto` until its mode is set again. Files
that keep zone modes (`placement.json`, `scenes.toml`) still open in versions up to 1.15:
those see `auto` for the three newer modes.

The mode belongs to the zone of a layout on a given monitor and desktop. When a monitor
switches to another layout, its windows are spread over the new zones; switching back brings
the earlier arrangement back: zone modes, splits, stacks and the window in front, without the
windows that closed meanwhile (those that came join the zone with their zone's number). With
`memory = "disk"` this is kept in `placement.json` too, so it also works after a restart.

Which layout and zone modes a monitor starts with where nothing is remembered for it (a new
monitor, a new desktop) can be set per monitor, in the settings window under Monitors or in
`config.toml`:

```toml
[[monitors]]
model = "DELD12C"          # and/or serial = "...", or internal = true for the laptop panel
layout = "spalten-23-77"   # from layouts.toml; left out: general.default_layout
zones = ["auto", "stack"]  # one mode per zone of that layout
```

The first entry whose criteria all fit a monitor applies. Model and serial number are those
in the monitor's identifier (`tesserac query state`).

Shortcuts marked ⚠ in `config.toml` override built-in Windows shortcuts; delete the line to
keep the Windows function. `Win+L` and `Ctrl+Alt+Del` cannot be assigned.

## Keyboard shortcuts window

Open it from the tray ("Keyboard shortcuts"), with `tessera shortcuts`, or bind the action
`open-shortcuts` to a shortcut (none by default). The window floats (`Win+Alt+F` tiles it, a
`[[rules]]` entry for `tessera\.exe` overrides this). It lists every action Tessera has, grouped by
topic, with its shortcuts or "Not bound", and shows for each shortcut whether it

- overrides a Windows shortcut (⚠, with the Windows function),
- uses a key that does not exist on the current keyboard layout and therefore never fires,
- comes from `explorer_tabs`, from `workspaces` or from a scratchpad's `key` instead of
  `[keybindings]`. A key that workspaces take cannot be removed, only bound to another action.

Default shortcuts that are missing from your `config.toml` appear as "Default … removed" with
a "Restore" button. Search filters by action or key; "Find by keys" shows what a combination
does when you press it.

Click a shortcut to change or remove it, or `+` to add one. "Press the keys" records the next
combination, including ones Windows or Tessera use; you can also type it, e.g. `win+alt+k`. If
the combination already belongs to another action, saving moves it. Changes go straight into
`config.toml`, keep its comments and the order of the lines, and work right away while Tessera
runs. A new shortcut that overrides a Windows shortcut gets a `# ⚠` note in the file.

## Zone editor

Open it with `Win+Alt+E`, from the tray ("Open zone editor"), or with `tessera editor`. The
editor lies transparently over the monitor and shows the zones at their actual size.

| Input | Effect |
|---|---|
| Click | Split the zone vertically |
| Shift+click | Split the zone horizontally |
| Right-click | Remove the zone |
| Drag a divider | Resize |
| Esc | Close the editor |

"Save & apply" writes `layouts.toml` and keeps its comments and all
other layouts. The editor then applies the layout to the monitor immediately.

## Command line

`tesserac.exe` controls the running daemon through a named pipe:

```bash
tesserac msg focus left
tesserac msg move-to-zone 2
tesserac msg workspace 3
tesserac set-layout columns-3
tesserac query windows
tesserac query state
tesserac scene list
tesserac check-config
tesserac desktop list
tesserac subscribe focus workspace-shown   # see Events below
```

### Events

`tesserac subscribe` prints one JSON line for each change until it is stopped (Ctrl+C), for
your own status bar, widgets or automation. Names after it pick the events, otherwise all
come:

```bash
tesserac subscribe focus title-changed workspace-shown
```

```json
{"event":"focus","hwnd":1180412,"exe":"OUTLOOK.EXE","class":"Olk Host","title":"Inbox","monitor":"DELD12C-…","zone":2,"floating":false,"minimized":false,"workspace":null}
{"event":"workspace-shown","number":3,"name":"Coding","monitor":"DELD12C-…","zone":null,"shown":true}
```

| Event | When | Fields |
|---|---|---|
| `focus` | Another window has the focus | `hwnd` (`null`: no managed window, e.g. the desktop) and the window's fields |
| `window-opened`, `window-moved` | A window is managed now; it went to another monitor, zone or workspace, was floated, tiled, minimized or restored | `hwnd`, `exe`, `class`, `title`, `monitor`, `zone`, `floating`, `minimized`, `workspace` |
| `window-closed` | A managed window is gone | `hwnd`, `exe` |
| `title-changed` | A window's title changed | `hwnd`, `title` |
| `workspace-shown`, `workspace-hidden`, `workspace-moved` | With [workspaces](#workspaces) on | `number`, `name`, `monitor`, `zone` (zone mode), `shown` |
| `workspace-renamed`, `workspace-removed` | | `number`, `name` |
| `layout-changed`, `zone-mode-changed`, `pause-changed` | On the current desktop | `monitor`, `layout` / `zone`, `mode` / `paused` |
| `desktop-switched` | | `number` (1-based), `id` |
| `monitors-changed` | Monitors came or went | `monitors` (identifiers) |
| `screen-sharing`, `private-windows` | See [private windows](#private-windows-during-screen-sharing) | `active` / `hidden` |
| `config-reloaded` | | `warnings` (parts left out) |

The stream starts with what changes after you subscribe; `tesserac query state` gives the
state at that moment. While windows are taken over at the start or the monitors are changing,
nothing is reported; what changed meanwhile comes as one batch afterwards. Private windows
hidden for screen sharing are left out. Every change Tessera notices is reported, including
the windows of other desktops and of hidden workspaces.

Programs can also read the pipe directly instead of running `tesserac`, which saves starting
a process for every subscriber: connect to `\\.\pipe\tessera-<session>` (the session number
of Windows, as in `query session`), send one line `{"type":"subscribe","events":[...]}` and
read lines. The first one is `{"type":"ok"}` or `{"type":"error","message":"..."}`. In
PowerShell:

```powershell
$session = (Get-Process -Id $PID).SessionId
$pipe = [System.IO.Pipes.NamedPipeClientStream]::new('.', "tessera-$session", 'InOut')
$pipe.Connect(5000)
$writer = [System.IO.StreamWriter]::new($pipe); $writer.AutoFlush = $true
$writer.WriteLine('{"type":"subscribe","events":["focus"]}')
$reader = [System.IO.StreamReader]::new($pipe)
while ($null -ne ($line = $reader.ReadLine())) {
    $event = $line | ConvertFrom-Json
    if ($event.event -eq 'focus') { "Focus: $($event.exe) $($event.title)" }
}
```

A subscriber that falls more than 1 MB behind, or reads nothing for 10 seconds while events
wait for it, is disconnected; up to 16 can be subscribed at the same time.

## Architecture

| Crate | Contents |
|---|---|
| `tessera-core` | Platform-independent logic: configuration, layouts, tiling tree, navigation, state, covered by unit tests (`cargo test`) |
| `tessera-win` | Win32: events, windows, monitors, positioning, keyboard hook, overlays (Direct2D), virtual desktops |
| `tessera-linux` | Linux: the same module API as `tessera-win`, as the window manager client of the river compositor; software rendering (tiny-skia, cosmic-text) of Tessera's own surfaces |
| `tessera-editor` | Zone editor (eframe/egui with glow) |
| `tessera` | Daemon `tessera.exe` and command line `tesserac.exe` |

The daemon and the editor use `tessera-win` on Windows and `tessera-linux` on Linux under the
name `platform` (see the `extern crate` lines at their crate roots); the compiler checks that both
offer the same API. To type-check the Windows code on Linux:
`rustup target add x86_64-pc-windows-msvc` and
`TESSERA_NO_RESOURCES=1 cargo clippy --workspace --target x86_64-pc-windows-msvc --all-targets`.

## Releasing

In Claude Code, `/release [version]` runs the whole release (see
[`.claude/skills/release/SKILL.md`](.claude/skills/release/SKILL.md)): checks, changelog, version
bump, CI, tag, release and download of the Store bundle. By hand:

Add a section `## X.Y.Z – <date>` at the top of [CHANGELOG.md](CHANGELOG.md) (it becomes the
release notes), bump `version` in `Cargo.toml` and `crates/tessera/tessera.exe.manifest`,
commit, then tag and push:

```bash
git tag vX.Y.Z
git push origin vX.Y.Z
```

The `Release` workflow checks that the tag matches `Cargo.toml`, runs the tests and
`cargo deny` (security advisories, licenses, sources; see `deny.toml`), and attaches
`tessera-<tag>-x64.zip` and `tessera-<tag>-arm64.zip` (with SHA-256 files and a build
provenance attestation) to a GitHub release. Each zip contains `THIRD_PARTY_LICENSES.html`
(generated by `cargo about` from `about.toml`/`about.hbs`) and a CycloneDX SBOM, `sbom.cdx.json`. Releases are immutable: a published version cannot
be changed, so fix mistakes with a new version. See [SECURITY.md](SECURITY.md) for reporting
vulnerabilities and verifying downloads.

The same run builds the Microsoft Store package: the workflow artifact `msix-store` contains an
unsigned `.msixbundle` (x64 + ARM64) that the Store signs on submission. It is built by
[`packaging/msix/build.ps1`](packaging/msix/build.ps1) from the manifest template and the logos
in `packaging/msix` (regenerate the logos with `make-assets.py` after changing the icon). The
package identity comes from the repository variables `MSIX_IDENTITY_NAME`, `MSIX_PUBLISHER`
and `MSIX_PUBLISHER_DISPLAY_NAME`. How to submit it, test it locally and publish updates:
[packaging/store/submission.md](packaging/store/submission.md).

## Limitations

- **Windows running as administrator** cannot be moved by a normally started Tessera (UIPI).
  They float instead; to manage them, Tessera itself must run as administrator.
- **Virtual desktops** rely on an undocumented Windows interface (`winvd`, tested with build
  26200). If it breaks after an update, tiling and zones keep working; only the desktop
  shortcuts report an error.
- A window with a **minimum size** extends beyond its tile only if the zone itself is too
  small for it (see [Overflow stacks](#overflow-stacks)). A program whose minimum Tessera
  cannot read can still extend beyond its tile; let it float with a rule (`float = true`).
- The editor shows **canvas layouts** but they can only be changed in `layouts.toml`.

## License

MIT, see [LICENSE](LICENSE). Privacy: Tessera collects no data, see [PRIVACY.md](PRIVACY.md).
