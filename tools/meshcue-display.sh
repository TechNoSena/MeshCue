#!/usr/bin/env bash
# Start the dashboard on the Pi's own screen, with the console kept quiet.
#
# Run it from a console (Ctrl+Alt+F2 on the Pi, log in, then run this), not
# from the desktop — the desktop owns the screen while it is in front.
#
#   ./tools/meshcue-display.sh                       simulated or live, as data arrives
#   ./tools/meshcue-display.sh --record data/s.csv   and keep a recording
#
# Press Q to quit. If the console is ever left blank, switch away and back:
# Ctrl+Alt+F3 then Ctrl+Alt+F2.

set -u
cd "$(dirname "$0")/.."

# Two binaries can exist: one built here (pi/target/release) and one delivered
# by tools/pack-for-pi.sh (pi/meshcue). Preferring either by position is wrong —
# an old local build silently shadowed every freshly copied one. Take the newer.
BIN=""
for cand in pi/target/release/meshcue pi/meshcue; do
    [[ -x "$cand" ]] || continue
    if [[ -z "$BIN" || "$cand" -nt "$BIN" ]]; then BIN="$cand"; fi
done
[[ -n "$BIN" ]] || { echo "no meshcue binary. Copy one over with tools/pack-for-pi.sh, or: cd pi && cargo build --release"; exit 1; }
echo "running $BIN  (built $(date -r "$BIN" '+%Y-%m-%d %H:%M'))"

# kernel messages print straight onto the console and flash over the frames
sudo -n dmesg -n 1 2>/dev/null || true
# the text cursor blinks through, and the console blanks itself after 10 minutes
sudo -n sh -c 'echo 0 > /sys/class/graphics/fbcon/cursor_blink' 2>/dev/null || true
setterm --cursor off --blank 0 --powerdown 0 2>/dev/null || true

restore() {
  setterm --cursor on 2>/dev/null || true
  sudo -n dmesg -n 4 2>/dev/null || true
}
trap restore EXIT

exec "$BIN" --web pi/web --ui "$@"
