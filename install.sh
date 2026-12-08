#!/usr/bin/env sh
# Build gridterm and install it for the current user.
#   ./install.sh                 install to ~/.local/bin
#   BINDIR=~/bin ./install.sh    install somewhere else
#   ./install.sh --uninstall     remove it again
set -eu

BINDIR="${BINDIR:-$HOME/.local/bin}"
APPDIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
cd "$(dirname "$0")"

if [ "${1:-}" = "--uninstall" ]; then
    rm -f "$BINDIR/gridterm" "$APPDIR/gridterm.desktop"
    echo "Removed gridterm. Your config (~/.config/gridterm) and layouts were kept."
    exit 0
fi

if ! pkg-config --exists gtk4 vte-2.91-gtk4; then
    echo "Missing GTK4/VTE development files. On Debian/Ubuntu:" >&2
    echo "    sudo apt install libgtk-4-dev libvte-2.91-gtk4-dev" >&2
    exit 1
fi

cargo build --release
mkdir -p "$BINDIR" "$APPDIR"
install -m 755 target/release/gridterm "$BINDIR/gridterm"
sed "s|^Exec=gridterm|Exec=$BINDIR/gridterm|" data/gridterm.desktop > "$APPDIR/gridterm.desktop"
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$APPDIR" >/dev/null 2>&1 || true
echo "Installed $BINDIR/gridterm and a launcher entry (search “gridterm” in Activities)."
