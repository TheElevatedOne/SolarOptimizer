#!/usr/bin/env bash
# Installs SolarOptimizer into Solar Ash on Linux and the Steam Deck, where the game runs through Proton.
#
#   ./install.sh                        finds the game in your Steam libraries
#   ./install.sh "/path/to/Solar Ash"   takes the folder you name
#
# Run without a copy of the repository around it, it downloads the mod from GitHub.
set -euo pipefail

SOURCE=https://raw.githubusercontent.com/TheElevatedOne/SolarOptimizer/main
PROGRAMS=Solar/Binaries/Win64
GAME=$PROGRAMS/Solar-Win64-Shipping.exe

fail() {
    echo "SolarOptimizer: $*" >&2
    exit 1
}

# Where the game would be in each of Steam's libraries, one folder per line.
candidates() {
    local steam list library
    for steam in "$HOME/.local/share/Steam" "$HOME/.steam/root" "$HOME/.steam/steam" \
        "$HOME/.var/app/com.valvesoftware.Steam/.local/share/Steam" "$HOME/snap/steam/common/.local/share/Steam"; do
        echo "$steam/steamapps/common/Solar Ash"
        list=$steam/steamapps/libraryfolders.vdf
        [ -f "$list" ] || continue
        sed -n 's/^[[:space:]]*"path"[[:space:]]*"\(.*\)"[[:space:]]*$/\1/p' "$list" | while IFS= read -r library; do
            echo "$library/steamapps/common/Solar Ash"
        done
    done
}

find_game() {
    local folder
    while IFS= read -r folder; do
        if [ -f "$folder/$GAME" ]; then
            echo "$folder"
            return
        fi
    done < <(candidates)
}

# fetch FILE TO: a file of the repository, from the copy this script is in or from GitHub.
fetch() {
    local script=${BASH_SOURCE[0]:-}
    if [ -n "$script" ] && [ -f "$(dirname -- "$script")/$1" ]; then
        cp -- "$(dirname -- "$script")/$1" "$2"
    elif command -v curl > /dev/null; then
        curl -fsSL "$SOURCE/$1" -o "$2"
    elif command -v wget > /dev/null; then
        wget -qO "$2" "$SOURCE/$1"
    else
        fail "the download needs curl or wget"
    fi
}

is_mod() {
    [ -f "$1" ] && grep -q SolarOptimizer "$1"
}

main() {
    local game=${1:-}
    if [ -n "$game" ]; then
        [ -f "$game/$GAME" ] || fail "Solar Ash isn't in $game"
    else
        game=$(find_game)
        [ -n "$game" ] || fail 'Solar Ash was not found. Name its folder: install.sh "/path/to/Solar Ash"'
    fi
    local to=$game/$PROGRAMS

    # Not local: it is still needed when the script ends.
    work=$(mktemp -d)
    trap 'rm -rf -- "$work"' EXIT
    fetch download/dxgi.dll "$work/dxgi.dll" || fail "the mod couldn't be downloaded"
    fetch SolarOptimizer.toml "$work/SolarOptimizer.toml" || fail "the settings couldn't be downloaded"
    is_mod "$work/dxgi.dll" || fail "what was downloaded isn't the mod"

    if [ -e "$to/dxgi.dll" ] && ! is_mod "$to/dxgi.dll"; then
        mv -- "$to/dxgi.dll" "$to/dxgi.dll.before-SolarOptimizer"
        echo "Another mod's dxgi.dll was in the way. It is set aside, and uninstall.sh puts it back."
    fi
    # Under another name first: a running game keeps the file it has, and the next start finds a whole one.
    cp -- "$work/dxgi.dll" "$to/dxgi.dll.new"
    mv -f -- "$to/dxgi.dll.new" "$to/dxgi.dll"
    # Settings from an earlier version stay as they are.
    [ -e "$to/SolarOptimizer.toml" ] || cp -- "$work/SolarOptimizer.toml" "$to/SolarOptimizer.toml"

    echo "SolarOptimizer is installed in $to"
    echo
    echo "One step is left. In Steam, open Solar Ash > Properties > General and enter these launch options:"
    echo
    echo '    WINEDLLOVERRIDES="dxgi=n,b" %command%'
}

main "$@"
