#!/bin/bash
# Captures the original game at the poses of one level (poses.txt) and dumps every capture.
#
# usage: original.sh <out dir> <level key> [medium|high]
#
# The quality preset is the game's own: medium is what it picks on this machine (an unlisted GPU),
# high selects its "Faked High" hardware profile (`-Core.HardwareProfile Hardware_HighEnd`), whose
# preset in Scripts/UserOptions has HBAO, FXAA high, finer LODs and denser undergrowth.
# High captures go to <out dir>/<level>-high_<pose>/.
# Needs CNC_GAME (the install directory) and RenderDoc. Runs the game only through
# the fbcapture harness (loader, network guard, loopback servers; kept outside the repo, `FBCAPTURE`) and kills it at the end. Each pose
# ends up in <out dir>/<level>_<pose>/ as rdc_dump.py writes it (frame.txt, cbuffers/, images/).
set -eu
OUT=$1; KEY=$2; QUALITY=${3:-medium}
HERE=$(cd "$(dirname "$0")" && pwd)
FBC="${FBCAPTURE:?set FBCAPTURE to the fbcapture harness directory}"
: "${CNC_GAME:?set CNC_GAME to the game install directory}"
case $KEY in
    kapukai) LEVEL=levels/mp/pvp/dm_kapukai_1v1_jks/dm_kapukai_1v1_jks ;;
    monsoon) LEVEL=levels/mp/pvp/dm_monsoon_3v3_mo/dm_monsoon_3v3_mo ;;
    *) echo "unknown level $KEY"; exit 2 ;;
esac
mapfile -t POSES < <(awk -v k="$KEY" '$1 == k { print $2, $3, $4, $5 }' "$HERE/poses.txt")
[ ${#POSES[@]} -gt 0 ] || { echo "no poses for $KEY"; exit 2; }

case $QUALITY in
    medium) NAME=$KEY; ARGS=() ;;
    high) NAME=$KEY-high; ARGS=(-Core.HardwareProfile Hardware_HighEnd) ;;
    *) echo "unknown quality $QUALITY"; exit 2 ;;
esac
SESSION="$OUT/session_$NAME"
rm -rf "$SESSION"
mkdir -p "$SESSION/bin"
if [ ! -f "$OUT/bin/fbguard.dll" ]; then
    cmd //c "$(cygpath -w "$FBC/build.cmd")" "$(cygpath -w "$OUT/bin")" "$(cygpath -w "$CNC_GAME")"
fi
cp "$OUT/bin/"* "$SESSION/bin/"

# The level is in by 60 s; each pose gets its look-at, then a capture 10 s later.
EXEC="$SESSION/exec.txt"
: > "$EXEC"
CAPTURE_AT=""
t=60
for p in "${POSES[@]}"; do
    read -r name x y z <<< "$p"
    echo "$t RtsClient.setCameraLookAt $x $y $z" >> "$EXEC"
    CAPTURE_AT="$CAPTURE_AT $((t + 10))"
    t=$((t + 20))
done
EXEC_FILE="$EXEC" CAPTURE_AT="$CAPTURE_AT" bash "$FBC/session.sh" "$SESSION" "$((t + 10))" "$LEVEL" "${ARGS[@]}"

mapfile -t RDCS < <(ls "$SESSION/rdc/"*.rdc | sort -V)
[ ${#RDCS[@]} -eq ${#POSES[@]} ] || { echo "expected ${#POSES[@]} captures, got ${#RDCS[@]}"; exit 1; }
for i in "${!POSES[@]}"; do
    read -r name _ <<< "${POSES[$i]}"
    dir="$OUT/${NAME}_$name"
    rm -rf "$dir"
    FBDUMP_RDC=$(cygpath -w "${RDCS[$i]}") FBDUMP_OUT=$(cygpath -w "$dir") \
        "/c/Program Files/RenderDoc/qrenderdoc.exe" --python "$(cygpath -w "$FBC/rdc_dump.py")"
    grep -q '^ok' "$dir/dump.log" || { echo "dump of ${RDCS[$i]} failed:"; cat "$dir/dump.log"; exit 1; }
    python -I "$HERE/pm.py" view "$dir" > "$dir/view.txt"
    echo "$NAME $name: $(cat "$dir/view.txt")"
done
