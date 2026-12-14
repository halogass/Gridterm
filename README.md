<p align="center">
  <img src="data/io.github.halogass.Gridterm.svg" width="128" height="128" alt="gridterm icon">
</p>

<h1 align="center">gridterm</h1>

<p align="center">
  <b>Many terminals in one window, in a grid you design yourself.</b><br>
  A lightweight tiling terminal for Linux, built with Rust, GTK 4 and VTE.
</p>

<p align="center">
  <img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-blue.svg">
  <img alt="Rust" src="https://img.shields.io/badge/rust-stable-orange.svg">
  <img alt="GTK 4 + VTE" src="https://img.shields.io/badge/GTK%204-VTE-4a86cf.svg">
  <img alt="Platform: Linux" src="https://img.shields.io/badge/platform-Linux-lightgrey.svg">
</p>

<p align="center">
  <img src="docs/screenshots/main.png" alt="gridterm with a big pane on the left and two panes on the right" width="900">
</p>

gridterm is a small Linux terminal built with Rust, GTK 4 and VTE (the same
terminal engine as GNOME Terminal). One window holds as many terminals as you
like. You can split them, merge cells into bigger panes, drag panes around, and
save the arrangement as a preset. Each pane can also have its own tabs.

It is meant for people who keep several long-running command-line sessions
open at once (AI coding agents, builds, servers, logs) and are tired of
arranging separate terminal windows by hand.

## Screenshots

**Design a grid.** Drag across cells to merge them into one pane, drag the
lines to resize, and right-click a pane to give it a start folder.

<p align="center"><img src="docs/screenshots/grid-editor.png" alt="The grid editor: dragging across two cells to merge them" width="480"></p>

**Rearrange by dragging.** Pick a pane up by its title bar and drop it on the
edge of another pane to dock it there, or in the middle to swap them.

<p align="center"><img src="docs/screenshots/drag-to-dock.png" alt="Dragging a pane onto the left edge of another pane" width="900"></p>

In the first screenshot, the pane with the yellow border finished its test
run while you were looking elsewhere. Panes that ring the bell, or that were
busy and then go quiet, are highlighted until you look at them.

## Features

- **Grid editor**: pick rows and columns, then drag across cells to merge them
  into one pane, drag the lines to resize, and right-click a pane to give it a
  start folder. Apply it to the window or save it as a preset.
- **Splits**: split any pane right or down, as deep as you like, and drag the
  dividers to resize.
- **Drag panes**: drag a pane by its title bar and drop it in the middle of
  another pane to swap them, or on an edge to dock beside it.
- **Drop files**: drop files or images from your file manager onto a terminal
  to type their paths (quoted for the shell); dropped text is pasted.
- **Zoom**: make one pane fill the window for a moment, then put it back.
- **Full screen**: F11 hides the title bar and gives the whole screen to
  your terminals.
- **Tabs inside each pane**: a new tab opens in the folder the active tab is in.
- **Title bars**: each pane shows its folder, git branch and running command
  (plus the title a program sets, such as a task name).
- **Attention alerts**: a pane that rings the bell, or that was busy and then
  went quiet (for example an agent waiting for your answer), gets a highlighted
  border until you look at it.
- **Layouts**: built-in presets, your own presets in `config.toml`, and
  layouts saved from the app (split sizes plus each pane's tab folders).
- **Session restore**: each window reopens with its last layout and folders.
  Windows use numbered slots, so opening three windows brings back the three
  layouts you had.
- **Close safety**: it asks before closing a pane, tab or window in which
  something other than an idle shell is running.
- **Remote access** (optional): open your terminals from a phone or another
  computer through a Cloudflare Tunnel, behind Cloudflare Access and a
  passkey. Watch them live, take control, and get a notification when a pane
  needs you. See [docs/remote.md](docs/remote.md).
- **Familiar look**: font, colours and scrollback come from your default GNOME
  Terminal profile, and you can override any of them.

## Install

### Download a release (x86_64)

Grab `gridterm-vX.Y.Z-x86_64-linux.tar.gz` from the
[Releases](https://github.com/halogass/Gridterm/releases) page, then:

```sh
tar -xzf gridterm-v*-x86_64-linux.tar.gz
cd gridterm-v*-x86_64-linux
./install.sh                     # or: ./install.sh --desktop-shortcut
```

The prebuilt binary needs glibc 2.39 or newer with GTK 4.14+ and VTE 0.76+
(Ubuntu 24.04+, Debian 13+, Fedora 40+). On Debian/Ubuntu the runtime
libraries are `sudo apt install libgtk-4-1 libvte-2.91-gtk4-0`. On an older
system, build from source instead.

### Build from source

You need Rust (stable) and the GTK 4 and VTE development files.

```sh
# Debian / Ubuntu 24.04+
sudo apt install libgtk-4-dev libvte-2.91-gtk4-dev
# Fedora
sudo dnf install gtk4-devel vte291-gtk4-devel
# Arch
sudo pacman -S gtk4 vte4
```

Then:

```sh
git clone https://github.com/halogass/Gridterm.git gridterm
cd gridterm
./install.sh                 # binary in ~/.local/bin, icon, and an app-menu entry
./install.sh --desktop-shortcut   # same, plus a launcher on your Desktop
```

Use `BINDIR=~/bin ./install.sh` to install somewhere else, and
`./install.sh --uninstall` to remove it.

### Remote access

`./install.sh --remote` also installs `gridterm-remote`, the optional web
server for using your terminals from a phone. It needs `tmux` and
`cloudflared`. Setup takes about 15 minutes; follow
[docs/remote.md](docs/remote.md).

## Usage

```
gridterm                       open a window (restores its last layout)
gridterm --layout "2x2"        open with a layout preset
gridterm --session work        use a named session instead of a numbered slot
gridterm --fresh               ignore the saved layout
gridterm --list-layouts        list available layouts
```

The title bar has **Grid** (the grid editor), **Layouts** (load a preset),
**Save** (save the current layout), plus buttons for full screen, a new
window, equal-sized panes, and the shortcut sheet.

### Shortcuts

All shortcuts use Ctrl+Shift, so they don't clash with shells or
full-screen terminal apps. You can change any of them in the config.

| Keys | Action |
|---|---|
| Ctrl+Shift+D / E | Split right / down |
| Ctrl+Shift+T | New tab in this pane |
| Ctrl+Shift+W | Close tab |
| Ctrl+Shift+Q | Close pane |
| Ctrl+Shift+PgUp / PgDn | Previous / next tab |
| Ctrl+Shift+Arrows | Move focus between panes |
| Ctrl+Shift+X, then an arrow | Swap with the neighbouring pane |
| Ctrl+Shift+Z | Zoom / unzoom pane |
| Ctrl+Shift+B | Make all panes equal |
| Ctrl+Shift+G | Grid editor |
| Ctrl+Shift+L / S | Load / save layout |
| Ctrl+Shift+C / V | Copy / paste |
| Ctrl+Shift+Plus / Minus / 0 | Font size |
| Ctrl+Shift+N | New window |
| F11 or Ctrl+Shift+F | Full screen on / off (hides the title bar) |
| Ctrl+Shift+? | Show all shortcuts |

Mouse: drag a title bar to move a pane, double-click a title bar to zoom,
Ctrl+click a link to open it, middle-click a tab to close it, right-click for
a menu.

## Configuration

`~/.config/gridterm/config.toml` is created on first run with every option
listed and commented out. Example:

```toml
font = "JetBrains Mono 12"

[colors]
background = "#1e1e1e"
foreground = "#e0e0e0"

[ui]
accent = "#3584e4"
quiet_alert_seconds = 5

[keys]
split_right = ["<Ctrl><Shift>d", "<Alt>backslash"]

# Write a layout like CSS grid-template-areas: one string per row, one name
# per cell. Repeat a name to merge cells into one pane.
[[preset]]
name = "work"
areas = ["main logs",
         "main shell"]
columns = [2, 1]
cwd = { main = "~/code/app", logs = "/var/log" }
```

Layouts saved from the app live in `~/.config/gridterm/layouts/`. Session
state is in `~/.local/state/gridterm/`.

## How it works

- The layout is a tree of `GtkPaned` splits. A grid template is turned into
  that tree by cutting it along lines that no merged area crosses. A "pinwheel"
  arrangement that can't be cut that way is reported in the editor.
- Applying a layout never kills anything: existing panes move into the new
  slots in reading order, and any extras become tabs of the last pane.
- The folder, running command and "busy" state come from the terminal's
  foreground process (`tcgetpgrp` and `/proc`), so they work without any shell
  integration.

## License

MIT
