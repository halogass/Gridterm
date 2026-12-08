#!/usr/bin/env sh
# Build gridterm and install it for the current user.
#   ./install.sh                     binary, icon and app-menu entry
#   ./install.sh --desktop-shortcut  same, plus a launcher on the Desktop
#   BINDIR=~/bin ./install.sh        put the binary somewhere else
#   ./install.sh --uninstall         remove it again
set -eu

APP_ID=io.github.halogass.Gridterm
BINDIR="${BINDIR:-$HOME/.local/bin}"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
APPDIR="$DATA/applications"
ICONDIR="$DATA/icons/hicolor/scalable/apps"
DESKTOP_DIR="$(xdg-user-dir DESKTOP 2>/dev/null || echo "$HOME/Desktop")"
cd "$(dirname "$0")"

refresh() {
    command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APPDIR" >/dev/null 2>&1 || true
    command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t "$DATA/icons/hicolor" >/dev/null 2>&1 || true
}

if [ "${1:-}" = "--uninstall" ]; then
    rm -f "$BINDIR/gridterm" "$APPDIR/$APP_ID.desktop" "$ICONDIR/$APP_ID.svg" "$DESKTOP_DIR/$APP_ID.desktop"
    refresh
    echo "Removed gridterm. Your config (~/.config/gridterm) and layouts were kept."
    exit 0
fi

if [ -f Cargo.toml ]; then
    # Source checkout: build it.
    if ! pkg-config --exists gtk4 vte-2.91-gtk4; then
        echo "Missing GTK4/VTE development files. On Debian/Ubuntu:" >&2
        echo "    sudo apt install libgtk-4-dev libvte-2.91-gtk4-dev" >&2
        exit 1
    fi
    cargo build --release
    BIN=target/release/gridterm
else
    # Release package: use the prebuilt binary next to this script.
    BIN=./gridterm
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
sed "s|^Exec=gridterm|Exec=$BINDIR/gridterm|" "data/$APP_ID.desktop" > "$APPDIR/$APP_ID.desktop"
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
