#!/usr/bin/env bash
# Installs/updates rbaloo and its native KDE integration (KRunner, Qt GUI,
# Dolphin context menu, desktop entry, man page, systemd user services).
#
# Optional flags:
#   --disable-baloo    Mask Baloo units, remove its index and disable its
#                      KRunner runner (packages stay because Dolphin/Plasma
#                      depend on their libraries).
#   --dolphin-search   Install the kio_filenamesearch helper backed by rbaloo
#                      and default Dolphin searches to file contents mode.
#   --zsh-completion   Install _rbaloo into /usr/local/share/zsh/site-functions.
#   --all              Enable all three optional flags above.
set -euo pipefail

REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN_DIR="$HOME/.local/bin"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}"
CONFIG_DIR="${XDG_CONFIG_HOME:-$HOME/.config}"
export PATH="$HOME/.cargo/bin:$PATH"

DISABLE_BALOO=0
DOLPHIN_SEARCH=0
ZSH_COMPLETION=0

usage() {
    sed -n '2,13p' "$0" | sed 's/^# \{0,1\}//'
}

for arg in "$@"; do
    case "$arg" in
        --disable-baloo) DISABLE_BALOO=1 ;;
        --dolphin-search) DOLPHIN_SEARCH=1 ;;
        --zsh-completion) ZSH_COMPLETION=1 ;;
        --all) DISABLE_BALOO=1; DOLPHIN_SEARCH=1; ZSH_COMPLETION=1 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "unknown option: $arg" >&2; usage >&2; exit 2 ;;
    esac
done

echo "==> build rbaloo (Rust)"
cargo build --release --manifest-path "$REPO_DIR/Cargo.toml"
install -m 0755 "$REPO_DIR/target/release/rbaloo" "$BIN_DIR/rbaloo"

echo "==> build rbaloo-search (Qt6)"
cmake -S "$REPO_DIR/integrations/gui" -B "$REPO_DIR/integrations/gui/build" -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build "$REPO_DIR/integrations/gui/build"
install -m 0755 "$REPO_DIR/integrations/gui/build/rbaloo-search" "$BIN_DIR/rbaloo-search"

echo "==> config"
mkdir -p "$CONFIG_DIR/rbaloo"
if [ ! -f "$CONFIG_DIR/rbaloo/config.toml" ]; then
    "$BIN_DIR/rbaloo" config > "$CONFIG_DIR/rbaloo/config.toml"
fi

if [ "$DISABLE_BALOO" -eq 1 ]; then
    echo "==> disabling Baloo completely"
    if command -v balooctl6 >/dev/null 2>&1; then
        balooctl6 disable >/dev/null 2>&1 || true
    fi
    kwriteconfig6 --file baloofilerc --group "Basic Settings" --key Indexing-Enabled false || true
    systemctl --user stop kde-baloo.service kde-baloo-idle-monitor.service plasma-baloorunner.service 2>/dev/null || true
    systemctl --user mask kde-baloo.service kde-baloo-idle-monitor.service plasma-baloorunner.service 2>/dev/null || true
    pkill -x baloo_idle_monitor 2>/dev/null || true
    pkill -x baloorunner 2>/dev/null || true
    rm -rf "$DATA_DIR/baloo" "$HOME/.cache/baloo"
    # Disable the Baloo runner in KRunner (key read by KPluginMetaData::isEnabled).
    kwriteconfig6 --file krunnerrc --group Plugins --key baloosearchEnabled false --type bool || true
    kwriteconfig6 --file krunnerrc --group Plugins --key baloosearch --delete 2>/dev/null || true
else
    echo "==> skipping Baloo neutralization (use --disable-baloo to enable)"
fi

echo "==> systemd units (watch + krunner)"
mkdir -p "$CONFIG_DIR/systemd/user"
install -m 0644 "$REPO_DIR/contrib/rbaloo.service" "$CONFIG_DIR/systemd/user/rbaloo.service"
install -m 0644 "$REPO_DIR/contrib/rbaloo-krunner.service" "$CONFIG_DIR/systemd/user/rbaloo-krunner.service"
systemctl --user daemon-reload
systemctl --user enable rbaloo.service rbaloo-krunner.service
systemctl --user restart rbaloo.service rbaloo-krunner.service

echo "==> KRunner D-Bus runner (metadata + activation)"
mkdir -p "$DATA_DIR/krunner/dbusplugins" "$DATA_DIR/dbus-1/services"
install -m 0644 "$REPO_DIR/integrations/krunner/rbaloo.desktop" "$DATA_DIR/krunner/dbusplugins/rbaloo.desktop"
sed "s|@RBALOO_BIN@|$BIN_DIR/rbaloo|g" "$REPO_DIR/integrations/krunner/org.kde.rbaloo.service" \
    > "$DATA_DIR/dbus-1/services/org.kde.rbaloo.service"

if [ "$DOLPHIN_SEARCH" -eq 1 ]; then
    echo "==> Dolphin native search (kio_filenamesearch)"
    mkdir -p "$DATA_DIR/kio_filenamesearch"
    sed "s|@RBALOO_BIN@|$BIN_DIR/rbaloo|g" "$REPO_DIR/integrations/dolphin/kio-filenamesearch-grep.in" \
        > "$DATA_DIR/kio_filenamesearch/kio-filenamesearch-grep"
    chmod 0755 "$DATA_DIR/kio_filenamesearch/kio-filenamesearch-grep"
    # "File contents" is the mode that invokes the external helper; the rbaloo
    # helper searches name, path and content.
    kwriteconfig6 --file dolphinrc --group Search --key What FileContents || true
else
    echo "==> skipping Dolphin native search setup (use --dolphin-search to enable)"
fi

echo "==> desktop entry + Dolphin context menu"
mkdir -p "$DATA_DIR/applications" "$DATA_DIR/kio/servicemenus"
sed "s|@RBALOO_SEARCH@|$BIN_DIR/rbaloo-search|g" "$REPO_DIR/integrations/desktop/rbaloo-search.desktop.in" \
    > "$DATA_DIR/applications/rbaloo-search.desktop"
sed "s|@RBALOO_SEARCH@|$BIN_DIR/rbaloo-search|g" "$REPO_DIR/integrations/desktop/rbaloo-search-servicemenu.desktop.in" \
    > "$DATA_DIR/kio/servicemenus/rbaloo-search.desktop"
kbuildsycoca6 --noincremental >/dev/null 2>&1 || true

echo "==> man page"
mkdir -p "$DATA_DIR/man/man1"
install -m 0644 "$REPO_DIR/contrib/rbaloo.1" "$DATA_DIR/man/man1/rbaloo.1"

if [ "$ZSH_COMPLETION" -eq 1 ]; then
    echo "==> zsh completion"
    if [ -w /usr/local/share/zsh/site-functions ]; then
        install -m 0644 "$REPO_DIR/contrib/_rbaloo" /usr/local/share/zsh/site-functions/_rbaloo
    else
        sudo mkdir -p /usr/local/share/zsh/site-functions
        sudo install -m 0644 "$REPO_DIR/contrib/_rbaloo" /usr/local/share/zsh/site-functions/_rbaloo
    fi
elif [ -f /usr/local/share/zsh/site-functions/_rbaloo ]; then
    echo "==> zsh completion already installed (use --zsh-completion to update)"
else
    echo "==> skipping zsh completion (use --zsh-completion to install)"
fi

echo "==> done"
echo "Dolphin: restart open windows to pick up new search settings; KRunner reloads automatically."
