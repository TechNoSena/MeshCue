#!/usr/bin/env bash
# Build the node firmware once and flash it to every board that is plugged in.
# The same binary runs on all four: each board works out its node id from its
# own MAC address.
#
#   ./tools/flash-nodes.sh                flash every ESP32 serial port found
#   ./tools/flash-nodes.sh /dev/ttyUSB0   flash just this one
#
# ESP-IDF does not need to be activated first — this finds it.

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT/firmware/meshcue-node"

# ---- find a usable idf.py -------------------------------------------------
#
# An eim install exposes idf.py as a shell function or alias, and neither is
# inherited by a script — so looking up the bare name and giving up is wrong.
# Resolve the real files instead: source the IDF's own export.sh (which also
# puts the compiler on PATH), or failing that call tools/idf.py with the IDF's
# virtualenv python.

idf_dirs() {
    printf '%s\n' "${IDF_PATH:-}" \
        "$HOME"/.espressif/release-*/esp-idf \
        "$HOME"/.espressif/frameworks/esp-idf-* \
        "$HOME"/esp/esp-idf
}

if ! command -v idf.py >/dev/null 2>&1; then
    while read -r d; do
        [[ -n "$d" && -f "$d/export.sh" ]] || continue
        export IDF_PATH="$d"
        # shellcheck disable=SC1091
        . "$d/export.sh" >/dev/null 2>&1 || true
        command -v idf.py >/dev/null 2>&1 && break
    done < <(idf_dirs)
fi

IDF=(idf.py)
if ! command -v idf.py >/dev/null 2>&1; then
    found=""
    while read -r d; do
        [[ -n "$d" && -f "$d/tools/idf.py" ]] || continue
        for py in "$HOME"/.espressif/python_env/*/bin/python \
                  "$HOME"/.espressif/*/python_env/*/bin/python \
                  "$d"/python_env/*/bin/python; do
            [[ -x "$py" ]] || continue
            export IDF_PATH="$d"
            IDF=("$py" "$d/tools/idf.py")
            found=1
            break
        done
        [[ -n "$found" ]] && break
    done < <(idf_dirs)
fi

if ! "${IDF[@]}" --version >/dev/null 2>&1; then
    echo "ESP-IDF not found. Activate it in this shell and re-run:"
    echo
    echo "  . \$HOME/.espressif/release-v5.5/esp-idf/export.sh"
    echo
    echo "Or flash by hand, which needs no script:"
    echo "  cd firmware/meshcue-node && idf.py -p /dev/ttyUSB0 flash"
    exit 1
fi

# ---- pick the ports ------------------------------------------------------

if [[ $# -gt 0 ]]; then
    PORTS=("$@")
else
    mapfile -t PORTS < <(ls /dev/ttyUSB* /dev/ttyACM* 2>/dev/null || true)
fi
[[ ${#PORTS[@]} -gt 0 ]] || {
    echo "no serial ports found — are the boards plugged in with data cables?"
    exit 1
}

# ---- build once, flash each ---------------------------------------------

"${IDF[@]}" set-target esp32 >/dev/null
"${IDF[@]}" build

failed=()
for p in "${PORTS[@]}"; do
    echo
    echo "=== flashing $p ==="
    if ! "${IDF[@]}" -p "$p" flash; then
        # Keep going: one unplugged board should not stop the other three.
        echo "!!! $p failed"
        failed+=("$p")
    fi
done

echo
echo "Flashed $(( ${#PORTS[@]} - ${#failed[@]} )) of ${#PORTS[@]} board(s)."
[[ ${#failed[@]} -gt 0 ]] && echo "Failed: ${failed[*]}"
echo "Watch one with:  idf.py -p ${PORTS[0]} monitor"
echo "Remember: press EN once after powering a board from a charger."
