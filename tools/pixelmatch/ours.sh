#!/bin/bash
# Renders our port at the views captured by original.sh and compares each with the original.
#
# usage: ours.sh <out dir> <tag> [pose dir names...]
#
# For every <out dir>/<level>_<pose>/view.txt (or just the named ones) renders
# <out dir>/<level>_<pose>/ours_<tag>.png headless at 1280x720 with no HUD, no fog of war and no
# starting forces and no simulation-made level objects, at the capture's quality preset (the original runs without its
# simulation), and writes the comparison against
# the original's anti-aliased frame to <out dir>/<level>_<pose>/cmp_<tag>*. Needs the built
# target/debug/rts_proto.exe (cargo xtask build) and its data_dir.txt; CNC_EXE picks another build
# beside it.
#
# VIEW=albedo or VIEW=normal renders that G-buffer quantity instead (CNC_DEBUG_VIEW) and compares
# it with the original's G-buffer target as its lighting pass reads it.
set -eu
OUT=$1; TAG=$2; shift 2
HERE=$(cd "$(dirname "$0")" && pwd)
EXE=${CNC_EXE:-"$HERE/../../target/debug/rts_proto.exe"}
declare -A LEVELS=(
    [kapukai]=levels/mp/pvp/dm_kapukai_1v1_jks/dm_kapukai_1v1_jks
    [monsoon]=levels/mp/pvp/dm_monsoon_3v3_mo/dm_monsoon_3v3_mo
)
if [ $# -gt 0 ]; then DIRS=("$@"); else mapfile -t DIRS < <(cd "$OUT" && ls -d */ | tr -d / | grep -v '^session_\|^bin$'); fi
TSVS=()
for d in "${DIRS[@]}"; do
    dir="$OUT/$d"
    [ -f "$dir/view.txt" ] || continue
    key=${d%%_*}
    # <level>-high_<pose> holds a capture at the game's high preset, the rest its medium one.
    quality=medium
    [ "${key%-high}" != "$key" ] && quality=high && key=${key%-high}
    shot="$dir/ours_$TAG.png"
    rm -f "$shot"
    CNC_QUALITY=$quality CNC_DEBUG_VIEW=${VIEW:-} CNC_LEVEL=${LEVELS[$key]} CNC_VIEW=$(cat "$dir/view.txt") CNC_WINDOW=1280x720 CNC_SCREENSHOT=$(cygpath -w "$shot") \
        CNC_UI_DIR=$(cygpath -w "$HERE/ui") CNC_MODE=empty CNC_NO_FOG=1 CNC_STATIC_LEVEL=1 "$EXE" > "$dir/ours_$TAG.log" 2>&1 || true
    [ -f "$shot" ] || { echo "$d: no screenshot, see $dir/ours_$TAG.log"; continue; }
    case ${VIEW:-} in
        albedo) orig=$(python -I "$HERE/pm.py" gbuffer "$dir" 1) ;;
        normal) orig=$(python -I "$HERE/pm.py" gbuffer "$dir" 0) ;;
        *) orig=$(ls "$dir"/images/*_antialiased_*.png | head -1) ;;
    esac
    python -I "$HERE/pm.py" compare "$orig" "$shot" "$dir/cmp_$TAG" "$d" > /dev/null
    TSVS+=("$dir/cmp_$TAG.tsv")
done
python -I "$HERE/pm.py" table "${TSVS[@]}" | tee "$OUT/summary_$TAG.txt"
