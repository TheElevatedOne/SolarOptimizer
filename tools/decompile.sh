#!/usr/bin/env bash
# decompile.sh <rva>...: C-like code of functions of the game's exe, from Ghidra's decompiler.
# Needs Ghidra unpacked under ~/workdir/modding/solar/.tools/ghidra and the exe imported once (Ghidra refuses
# a project below a directory whose name starts with a dot, so the project has a directory of its own):
#   analyzeHeadless ~/workdir/modding/solar/ghidra-project Solar -import Solar-Win64-Shipping.exe -noanalysis
# Calls and data are renamed with tools/names.toml and the generated names where they are known.
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
TOOLS=${SOLAR_TOOLS:-$HOME/workdir/modding/solar/.tools}/ghidra
PROJECT=${SOLAR_GHIDRA_PROJECT:-$HOME/workdir/modding/solar/ghidra-project}
RIG=${SOLAR_RIG:-$HOME/workdir/modding/solar/.rig}
GHIDRA=$(ls -d "$TOOLS"/ghidra_*_PUBLIC | tail -1)
EXE=${SOLAR_EXE:-$HOME/.local/share/Steam/steamapps/common/Solar Ash/Solar/Binaries/Win64/Solar-Win64-Shipping.exe}
# An address inside a function stands for the function; "-address" removes a function made there by mistake.
mapfile -t starts < <(python3 "$HERE/func.py" "$EXE" --start "$@")
wanted=()
for given in "$@"; do
    start=${starts[0]}; starts=("${starts[@]:1}"); given=${given#0x}
    [[ $start == "$given" ]] || wanted+=("-$given")
    wanted+=("$start")
done
out=$(mktemp --suffix=.c)
"$GHIDRA/support/analyzeHeadless" "$PROJECT" Solar -process Solar-Win64-Shipping.exe -noanalysis \
    -scriptPath "$HERE/ghidra" -postScript Decompile.java "$out" "${wanted[@]}" > "$PROJECT/decompile.log" 2>&1 || { tail -5 "$PROJECT/decompile.log" >&2; exit 1; }
if grep -m1 'SCRIPT ERROR' "$PROJECT/decompile.log" >&2; then exit 1; fi
python3 - "$out" "$RIG/names.generated.toml" "$HERE/names.toml" <<'PY'
import re, sys
names = {}
for path in sys.argv[2:]:
    try:
        for line in open(path):
            m = re.match(r'\s*"?(0x[0-9a-fA-F]+)"?\s*=\s*"(.*)"\s*$', line)
            if m:
                names[int(m.group(1), 16)] = re.sub(r'[^A-Za-z0-9_:]', '_', m.group(2))
    except FileNotFoundError:
        pass
def rename(m):
    rva = int(m.group(2), 16) - 0x140000000
    return names.get(rva, m.group(1) + '_' + format(rva, 'x'))
print(re.sub(r'\b(FUN|DAT|PTR_FUN|PTR_DAT|LAB|UNK|PTR|s)_(14[0-9a-f]{7})\b', rename, open(sys.argv[1]).read()))
PY
rm -f "$out"
