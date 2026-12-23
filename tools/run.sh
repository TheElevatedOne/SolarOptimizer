#!/usr/bin/env bash
# Test rig. Runs Solar Ash with the freshly built mod without touching the installed game, the real Proton
# prefix, the real save or the desktop: the game gets a directory of links to the installed files, its own
# prefix with a copy of the save, and an offscreen gamescope (or a window on a silent workspace).
#
#   tools/run.sh start [--slow] [--window] [--sound] [--config FILE] [--route FILE] [--label NAME] [--seconds N] [--env K=V]...
#   tools/run.sh stop                 stop the game this script started and keep its log under runs/
#   tools/run.sh pad "<route line>"   hold one controller state, e.g. pad "A" or pad "- 0 1" (stick forward)
#   tools/run.sh shot FILE.png        screenshot of the game
#   tools/run.sh perf SECONDS [N]     Linux perf profile of the running game: top N functions per thread
#   tools/run.sh status
#
# --slow pins the game to four physical cores, shows it no others (the engine starts its worker threads by their
# number) and makes DXVK report 4 GB of video memory.
# --seconds N stops the game after N seconds; without it the game runs until `stop`.
set -euo pipefail

HERE=$(cd "$(dirname "$0")/.." && pwd)
RIG=${SOLAR_RIG:-$HOME/workdir/modding/solar/.rig}
GAME=${GAME_DIR:-$HOME/.local/share/Steam/steamapps/common/Solar Ash}
REAL_PREFIX=${SOLAR_PREFIX:-$HOME/.local/share/Steam/steamapps/compatdata/1867530/pfx}
PROTON=${SOLAR_PROTON:-$HOME/.local/share/Steam/compatibilitytools.d/GE-Proton11_11}
DLL=$HERE/target/x86_64-pc-windows-gnu/release/SolarOptimizer.dll
BIN=$RIG/game/Solar/Binaries/Win64
APPDATA=drive_c/users/steamuser/AppData/Local/Solar
WIDTH=${SOLAR_WIDTH:-1600}
HEIGHT=${SOLAR_HEIGHT:-900}
WORKSPACE=${SOLAR_WORKSPACE:-9}

die() { echo "run.sh: $*" >&2; exit 1; }

prepare_game() {
    mkdir -p "$BIN"
    ln -sfn "$GAME/Engine" "$RIG/game/Engine"
    ln -sfn "$GAME/Solar/Content" "$RIG/game/Solar/Content"
    local f
    for f in Solar-Win64-Shipping.exe embree.2.14.0.dll libScePad.dll tbb.dll tbbmalloc.dll; do
        ln -sfn "$GAME/Solar/Binaries/Win64/$f" "$BIN/$f"
    done
}

# The save and settings are copied from the real prefix once and put back before every run, so that each run
# starts from the same place and nothing a test run saves is kept.
prepare_prefix() {
    mkdir -p "$RIG/pfx"
    if [ ! -d "$RIG/snapshot" ]; then
        mkdir -p "$RIG/snapshot"
        cp -a "$REAL_PREFIX/$APPDATA/." "$RIG/snapshot/"
        rm -rf "$RIG/snapshot/Saved/Crashes" "$RIG/snapshot/Saved/Logs"
    fi
    rm -rf "${RIG:?}/pfx/$APPDATA"
    mkdir -p "$RIG/pfx/$APPDATA"
    cp -a "$RIG/snapshot/." "$RIG/pfx/$APPDATA/"
    # Without Steam the game keeps its saves under the user id 00000.
    local saves
    saves=$(find "$RIG/pfx/$APPDATA/Steam" -mindepth 2 -maxdepth 2 -name SaveGames | head -1)
    if [ -n "$saves" ] && [ ! -d "$RIG/pfx/$APPDATA/Steam/00000" ]; then
        mkdir -p "$RIG/pfx/$APPDATA/Steam/00000"
        cp -a "$saves" "$RIG/pfx/$APPDATA/Steam/00000/"
    fi
    local ini=$RIG/pfx/$APPDATA/Saved/Config/WindowsNoEditor/GameUserSettings.ini
    if [ -f "$ini" ]; then
        sed -i -E \
            -e 's/^(FullscreenMode|LastConfirmedFullscreenMode|PreferredFullscreenMode)=.*/\1=2/' \
            -e "s/^(ResolutionSizeX|LastUserConfirmedResolutionSizeX|DesiredScreenWidth|LastUserConfirmedDesiredScreenWidth)=.*/\1=$WIDTH/" \
            -e "s/^(ResolutionSizeY|LastUserConfirmedResolutionSizeY|DesiredScreenHeight|LastUserConfirmedDesiredScreenHeight)=.*/\1=$HEIGHT/" \
            "$ini"
    fi
}

start() {
    local slow= window= sound= config=$HERE/SolarOptimizer.toml route= label=run seconds=0
    local -a extra=()
    while [ $# -gt 0 ]; do
        case $1 in
            --slow) slow=1 ;;
            --window) window=1 ;;
            --config) config=$2; shift ;;
            --route) route=$2; shift ;;
            --label) label=$2; shift ;;
            --seconds) seconds=$2; shift ;;
            --sound) sound=1 ;;
            --env) extra+=("$2"); shift ;;
            *) die "unknown option $1" ;;
        esac
        shift
    done
    [ -f "$RIG/run.pid" ] && die "a run is active; tools/run.sh stop"
    [ -f "$DLL" ] || die "no DLL; make build"
    prepare_game
    prepare_prefix
    rm -f "$BIN/xinput1_3.dll"
    cp "$DLL" "$BIN/dxgi.dll"
    cp "$config" "$BIN/SolarOptimizer.toml"
    rm -f "$BIN/SolarOptimizer.log" "$BIN"/SolarOptimizer.profile*.txt "$BIN/SolarOptimizer.ticks.txt" "$BIN/SolarOptimizer.objects.txt" "$BIN/SolarOptimizer.frames.csv"
    python3 -c 'import sys; open(sys.argv[1], "w").write("0 0 0 0 0 0 0\n")' "$RIG/pad.txt"
    echo "dxgi.maxDeviceMemory = 4096" > "$RIG/dxvk.conf"

    rm -f "$RIG/sound-guard.txt"
    {
        echo '#!/usr/bin/env bash'
        echo "export WINEPREFIX='$RIG/pfx' GAMEID=0 STORE=none PROTONPATH='$PROTON' UMU_RUNTIME_UPDATE=0"
        # No Steam: the test must not show the account in the game or earn achievements.
        echo "export SteamAppId=0 SteamGameId=0"
        # Without --sound Wine gets no sound driver, so the game has no sound device at all. (A silent
        # PulseAudio sink isn't enough: programs like EasyEffects move every stream to their own sink.)
        local overrides='dxgi=n,b'
        [ -z "$sound" ] && overrides+=';winepulse.drv=d;winealsa.drv=d;wineoss.drv=d'
        echo "export WINEDLLOVERRIDES='$overrides'"
        echo "export SOLAROPT_FAKE_PAD='Z:$RIG/pad.txt'"
        [ -n "$slow" ] && echo "export DXVK_CONFIG_FILE='$RIG/dxvk.conf' WINE_CPU_TOPOLOGY=4:0,1,2,3"
        local pair
        for pair in "${extra[@]}"; do echo "export ${pair%%=*}='${pair#*=}'"; done
        echo "cd '$BIN'"
        echo "exec ${slow:+taskset -c 0-3 }umu-run '$BIN/Solar-Win64-Shipping.exe' -windowed -ResX=$WIDTH -ResY=$HEIGHT"
    } > "$RIG/launch.sh"
    chmod +x "$RIG/launch.sh"

    echo "label=$label slow=${slow:-0} started=$(date +%Y%m%d-%H%M%S)" > "$RIG/run.info"
    if [ -n "$window" ]; then
        hyprctl dispatch "hl.dsp.exec_cmd(\"$RIG/launch.sh\", { workspace = \"$WORKSPACE silent\" })" >/dev/null
        echo window > "$RIG/run.pid"
    else
        setsid gamescope --backend headless -W $WIDTH -H $HEIGHT -w $WIDTH -h $HEIGHT -r 240 -- \
            "$RIG/launch.sh" > "$RIG/gamescope.log" 2>&1 &
        echo $! > "$RIG/run.pid"
    fi
    [ -z "$sound" ] && command -v pactl > /dev/null && { guard_sound & }
    if [ -n "$route" ]; then
        setsid python3 "$HERE/tools/route.py" "$RIG/pad.txt" "$route" > /dev/null 2>&1 &
        echo $! > "$RIG/route.pid"
    fi
    if [ "$seconds" -gt 0 ]; then
        sleep "$seconds"
        stop
    fi
}

# Stops the run if the game makes sound after all: the tests run while the computer is in use.
guard_sound() {
    local i
    for i in $(seq 1 120); do
        sleep 1
        [ -f "$RIG/run.pid" ] || return 0
        if ! python3 -c '
import json, subprocess, sys
for s in json.loads(subprocess.check_output(["pactl", "-f", "json", "list", "sink-inputs"])):
    p = s.get("properties", {})
    if "Solar" in p.get("application.name", "") or "wine" in p.get("application.process.binary", ""):
        sys.exit(1)
'; then
            echo "sound guard: the game has a sound stream, run stopped" > "$RIG/sound-guard.txt"
            stop > /dev/null
            return 1
        fi
    done
}

stop() {
    if [ -f "$RIG/route.pid" ]; then
        kill "$(cat "$RIG/route.pid")" 2>/dev/null || true
        rm -f "$RIG/route.pid"
    fi
    # Only this prefix's processes.
    WINEPREFIX=$RIG/pfx "$PROTON/files/bin/wineserver" -k 2>/dev/null || true
    local pid
    pid=$(cat "$RIG/run.pid" 2>/dev/null || true)
    if [ -n "$pid" ] && [ "$pid" != window ]; then
        sleep 2
        kill -- "-$pid" 2>/dev/null || kill "$pid" 2>/dev/null || true
    fi
    rm -f "$RIG/run.pid"
    if [ -f "$RIG/run.info" ] && [ -f "$BIN/SolarOptimizer.log" ]; then
        # shellcheck disable=SC1091
        local label started slow
        eval "$(tr ' ' '\n' < "$RIG/run.info" | grep -E '^(label|started|slow)=[A-Za-z0-9._-]*$')"
        local out=$RIG/runs/$started-$label
        mkdir -p "$out"
        cp "$BIN/SolarOptimizer.log" "$BIN/SolarOptimizer.toml" "$out/"
        cp "$BIN"/SolarOptimizer.profile*.txt "$BIN"/SolarOptimizer.ticks.txt "$BIN"/SolarOptimizer.objects.txt "$BIN"/SolarOptimizer.frames.csv "$BIN"/SolarOptimizer.tiles.txt "$out/" 2>/dev/null || true
        echo "$out"
    fi
}

# The game's own process among those of the rig (the launcher's command lines name the exe too).
game_pid() {
    local p
    for p in $(pgrep -f "${RIG##*/}.*Solar-Win64-Shipping.exe"); do
        if [ "$(cat "/proc/$p/comm" 2>/dev/null)" = Solar-Win64-Shi ]; then echo "$p"; return 0; fi
    done
    return 1
}

case ${1:-help} in
    start) shift; start "$@" ;;
    stop) stop ;;
    pad)
        python3 -c 'import sys; sys.path.insert(0, sys.argv[1]); import route; route.write(sys.argv[2], route.state(sys.argv[3].split()))' \
            "$HERE/tools" "$RIG/pad.txt" "$2" ;;
    shot)
        [ -n "${2:-}" ] || die "shot FILE.png"
        if [ "$(cat "$RIG/run.pid" 2>/dev/null)" = window ]; then die "screenshots need the offscreen mode"; fi
        GAMESCOPE_WAYLAND_DISPLAY=${GAMESCOPE_WAYLAND_DISPLAY:-gamescope-0} gamescopectl screenshot "$(realpath -m "$2")" ;;
    perf)
        pid=$(game_pid) || die "the game isn't running"
        python3 "$HERE/tools/perftop.py" modules "$pid" > "$RIG/perf.modules.txt"
        perf record -q -e cycles:u -F 2000 -p "$pid" -o "$RIG/perf.data" -- sleep "${2:-10}" 2>/dev/null
        perf script -i "$RIG/perf.data" -F comm,tid,ip 2>/dev/null |
            python3 "$HERE/tools/perftop.py" "$RIG/perf.modules.txt" "$RIG/names.generated.toml" "$HERE/tools/names.toml" --top "${3:-25}" ;;
    status)
        cat "$RIG/run.info" 2>/dev/null || echo "no run"
        game_pid || true
        tail -n 3 "$BIN/SolarOptimizer.log" 2>/dev/null || true ;;
    *) sed -n '2,14p' "$0" ;;
esac
