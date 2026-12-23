#!/usr/bin/env bash
# Removes SolarOptimizer from Solar Ash on Linux and the Steam Deck, with its settings, and puts back what was there.
#
#   ./uninstall.sh                        finds the game in your Steam libraries
#   ./uninstall.sh "/path/to/Solar Ash"   takes the folder you name
set -euo pipefail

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

is_mod() {
    [ -f "$1" ] && grep -q SolarOptimizer "$1"
}

main() {
    local game=${1:-}
    if [ -n "$game" ]; then
        [ -f "$game/$GAME" ] || fail "Solar Ash isn't in $game"
    else
        game=$(find_game)
        [ -n "$game" ] || fail 'Solar Ash was not found. Name its folder: uninstall.sh "/path/to/Solar Ash"'
    fi
    local from=$game/$PROGRAMS

    if ! is_mod "$from/dxgi.dll" && [ ! -e "$from/SolarOptimizer.toml" ]; then
        echo "SolarOptimizer isn't installed in $from"
        return
    fi
    if is_mod "$from/dxgi.dll"; then
        rm -f -- "$from/dxgi.dll"
    fi
    if [ -e "$from/dxgi.dll.before-SolarOptimizer" ] && [ ! -e "$from/dxgi.dll" ]; then
        mv -- "$from/dxgi.dll.before-SolarOptimizer" "$from/dxgi.dll"
        echo "The dxgi.dll that was there before is back."
    fi
    # The settings, the log and the reports: everything the mod writes has a name like that.
    rm -f -- "$from"/SolarOptimizer.*

    echo "SolarOptimizer is removed from $from"
    echo 'You can take WINEDLLOVERRIDES="dxgi=n,b" out of the launch options in Steam, unless another mod needs it.'
}

main "$@"
