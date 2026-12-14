#!/usr/bin/env sh
# Build gridterm and install it for the current user.
#   ./install.sh                     binary, icon and app-menu entry
#   ./install.sh --desktop-shortcut  same, plus a launcher on the Desktop
#   ./install.sh --remote            same, plus remote access (docs/remote.md)
#   BINDIR=~/bin ./install.sh        put the binary somewhere else
#   ./install.sh --uninstall         remove it again
set -eu

APP_ID=io.github.halogass.Gridterm
BINDIR="${BINDIR:-$HOME/.local/bin}"
# Absolute, since it goes into the app-menu entry and the systemd units.
case "$BINDIR" in /*) ;; *) BINDIR="$PWD/$BINDIR" ;; esac
DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
APPDIR="$DATA/applications"
ICONDIR="$DATA/icons/hicolor/scalable/apps"
DESKTOP_DIR="$(xdg-user-dir DESKTOP 2>/dev/null || echo "$HOME/Desktop")"
CONF="${XDG_CONFIG_HOME:-$HOME/.config}"
UNITDIR="$CONF/systemd/user"
cd "$(dirname "$0")"

# The path goes into the app-menu entry and the systemd units; allow only
# characters that need no escaping there (spaces are fine, it is quoted).
case "$BINDIR" in
    *[!A-Za-z0-9._/@+\ -]*)
        echo "BINDIR may only contain letters, digits, spaces and . _ / @ + -  ($BINDIR)" >&2
        exit 1 ;;
esac

refresh() {
    command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APPDIR" >/dev/null 2>&1 || true
    command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t "$DATA/icons/hicolor" >/dev/null 2>&1 || true
}

if [ "${1:-}" = "--uninstall" ]; then
    if [ -f "$UNITDIR/gridterm-remote.service" ]; then
        systemctl --user disable --now gridterm-tunnel.service gridterm-remote.service >/dev/null 2>&1 || true
        rm -f "$UNITDIR/gridterm-remote.service" "$UNITDIR/gridterm-tunnel.service"
        systemctl --user daemon-reload >/dev/null 2>&1 || true
    fi
    rm -f "$BINDIR/gridterm" "$BINDIR/gridterm-remote" "$APPDIR/$APP_ID.desktop" "$ICONDIR/$APP_ID.svg" "$DESKTOP_DIR/$APP_ID.desktop"
    refresh
    echo "Removed gridterm. Your config (~/.config/gridterm), layouts and passkeys were kept."
    exit 0
fi

if [ -f Cargo.toml ]; then
    # Source checkout: build it.
    if ! pkg-config --exists gtk4 vte-2.91-gtk4; then
        echo "Missing GTK4/VTE development files. On Debian/Ubuntu:" >&2
        echo "    sudo apt install libgtk-4-dev libvte-2.91-gtk4-dev" >&2
        exit 1
    fi
    if [ "${1:-}" = "--remote" ]; then
        cargo build --release --workspace
    else
        cargo build --release
    fi
    # Honours CARGO_TARGET_DIR and build.target-dir in cargo's config.
    TARGET="$(cargo metadata --no-deps --format-version 1 | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')"
    BIN="${TARGET:-target}/release/gridterm"
else
    # Release package: use the prebuilt binary next to this script.
    BIN=./gridterm
    TARGET=.
    if [ ! -x "$BIN" ]; then
        echo "No gridterm binary found next to install.sh." >&2
        exit 1
    fi
    if command -v ldd >/dev/null 2>&1 && ldd "$BIN" | grep -q "not found"; then
        echo "gridterm needs the GTK 4 and VTE runtime libraries. On Debian/Ubuntu:" >&2
        echo "    sudo apt install libgtk-4-1 libvte-2.91-gtk4-0" >&2
        exit 1
    fi
fi

mkdir -p "$BINDIR" "$APPDIR" "$ICONDIR"
install -m 755 "$BIN" "$BINDIR/gridterm"
install -m 644 "data/$APP_ID.svg" "$ICONDIR/$APP_ID.svg"
sed "s|^Exec=gridterm|Exec=\"$BINDIR/gridterm\"|" "data/$APP_ID.desktop" > "$APPDIR/$APP_ID.desktop"
rm -f "$APPDIR/gridterm.desktop"   # name used by older versions
refresh
echo "Installed $BINDIR/gridterm, its icon, and an app-menu entry (search “gridterm”)."

if [ "${1:-}" = "--desktop-shortcut" ]; then
    mkdir -p "$DESKTOP_DIR"
    install -m 755 "$APPDIR/$APP_ID.desktop" "$DESKTOP_DIR/$APP_ID.desktop"
    # GNOME's desktop icons only launch files marked as trusted.
    command -v gio >/dev/null 2>&1 && gio set "$DESKTOP_DIR/$APP_ID.desktop" metadata::trusted true 2>/dev/null || true
    echo "Added a launcher to $DESKTOP_DIR."
fi

if [ "${1:-}" = "--remote" ]; then
    RBIN="$(dirname "$BIN")/gridterm-remote"
    if [ ! -x "$RBIN" ]; then
        echo "No gridterm-remote binary found ($RBIN)." >&2
        exit 1
    fi
    command -v tmux >/dev/null 2>&1 || echo "Note: remote access needs tmux:  sudo apt install tmux" >&2
    command -v cloudflared >/dev/null 2>&1 || echo "Note: the tunnel needs cloudflared (see docs/remote.md, step 3)." >&2
    install -m 755 "$RBIN" "$BINDIR/gridterm-remote"
    mkdir -p "$UNITDIR" "$CONF/gridterm"
    sed "s|@BINDIR@|$BINDIR|" data/remote/gridterm-remote.service > "$UNITDIR/gridterm-remote.service"
    CLOUDFLARED="$(command -v cloudflared 2>/dev/null || echo /usr/bin/cloudflared)"
    case "$CLOUDFLARED" in *[!A-Za-z0-9._/@+-]*) CLOUDFLARED=/usr/bin/cloudflared ;; esac
    sed "s|@CLOUDFLARED@|$CLOUDFLARED|" data/remote/gridterm-tunnel.service > "$UNITDIR/gridterm-tunnel.service"
    install -m 644 data/remote/cloudflared.example.yml "$CONF/gridterm/cloudflared.example.yml"
    if [ ! -f "$CONF/gridterm/remote.toml" ]; then
        (umask 077; "$BINDIR/gridterm-remote" example-config > "$CONF/gridterm/remote.toml")
        echo "Wrote $CONF/gridterm/remote.toml: fill it in (docs/remote.md, step 2)."
    fi
    systemctl --user daemon-reload >/dev/null 2>&1 || true
    # Already running: switch to the new binary now.
    systemctl --user try-restart gridterm-remote.service >/dev/null 2>&1 || true
    echo "Installed $BINDIR/gridterm-remote and its systemd user units (not started)."
    echo "Next: docs/remote.md. Then set  [remote] tmux = true  in ~/.config/gridterm/config.toml"
    echo "and use the Remote button in gridterm's header bar to turn it on and off."
fi
