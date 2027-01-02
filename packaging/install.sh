#!/bin/sh
# Builds and installs for the current user, without root. Run from anywhere:
#   ./packaging/install.sh            install
#   ./packaging/install.sh --remove   uninstall (the archive and settings are kept)
set -eu

repo=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
bin="$HOME/.local/bin"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
apps="$data/applications"
icons="$data/icons/hicolor/scalable/apps"

if [ "${1:-}" = "--remove" ]; then
    rm -f "$bin/notebooks" "$bin/notebooks-gui" "$apps/notebooks.desktop" "$icons/notebooks.svg"
    rm -rf "$data/notebooks/extension" "$HOME/.local/share/notebooks/gpsoauth-venv"
    rm -f "$HOME/.local/share/notebooks/nblm-master-auth.py"
    echo "Removed. Your archive and ~/.config/notebooks were not touched."
    exit 0
fi

command -v cargo >/dev/null || { echo "cargo missing: sudo pacman -S rustup"; exit 1; }
command -v cc >/dev/null || { echo "C compiler missing: sudo pacman -S base-devel"; exit 1; }

cd "$repo"
cargo build --release --locked -p notebooks -p notebooks-gui
target="${CARGO_TARGET_DIR:-$repo/target}/release"

install -Dm755 "$target/notebooks" "$bin/notebooks"
install -Dm755 "$target/notebooks-gui" "$bin/notebooks-gui"
install -Dm644 packaging/notebooks.svg "$icons/notebooks.svg"
# An absolute Exec works even when ~/.local/bin is not in the compositor's PATH.
mkdir -p "$apps"
sed "s|^Exec=.*|Exec=\"$bin/notebooks-gui\"|" packaging/notebooks.desktop >"$apps/notebooks.desktop"
rm -rf "$data/notebooks/extension"
mkdir -p "$data/notebooks"
cp -r extension "$data/notebooks/extension"

"$bin/notebooks" extension install

# Master Token sign-in: a private Python environment for the gpsoauth helper.
install -Dm755 scripts/nblm-master-auth.py "$HOME/.local/share/notebooks/nblm-master-auth.py"
venv="$HOME/.local/share/notebooks/gpsoauth-venv"
if command -v python3 >/dev/null; then
    { [ -x "$venv/bin/python" ] || python3 -m venv "$venv"; } &&
        "$venv/bin/python" -m pip install --quiet --upgrade gpsoauth requests ||
        echo "Warning: gpsoauth not installed; Master Token sign-in is unavailable"
else
    echo "Warning: python3 missing; Master Token sign-in is unavailable"
fi

command -v secret-tool >/dev/null ||
    echo "Warning: secret-tool missing, sessions cannot be saved: sudo pacman -S libsecret gnome-keyring"

echo
echo "Done. Open 'Notebooks' from your launcher, or run: $bin/notebooks-gui"
