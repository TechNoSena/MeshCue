#!/usr/bin/env bash
# Make the Pi start MeshCue by itself: power on -> logged in on the console
# -> dashboard on the screen. No Ctrl+Alt+F2, no password.
#
# Run once, on the Pi, from the MeshCue folder:
#
#   ./tools/install-autostart.sh                 # default settings below
#   ./tools/install-autostart.sh --span 1.0 --nodes 0,1,3 --layout triangle --fingerprint data/fingerprint.txt
#   ./tools/install-autostart.sh --off           # back to the desktop, no autostart
#
# Then reboot. Press Q on the dashboard to get a shell; type  meshcue-start
# to bring it back. To change the settings later, run this script again.
#
# What it does:
#   - boots to the text console with automatic login (raspi-config's
#     "Console Autologin"), instead of the desktop. The desktop stays
#     installed; start it any time with  startx
#   - starts tools/meshcue-display.sh on that console, with your settings
#   - keeps kernel messages and the blinking cursor off the screen, so the
#     display script never needs sudo (and never stops to ask for a password)

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ARGS_FILE="$HOME/.meshcue-args"
# bash reads ~/.bash_profile instead of ~/.profile when it exists
if [[ -f "$HOME/.bash_profile" ]]; then PROFILE="$HOME/.bash_profile"; else PROFILE="$HOME/.profile"; fi
BEGIN="# >>> meshcue autostart >>>"
END="# <<< meshcue autostart <<<"
DEFAULT_ARGS="--span 1.0 --nodes 0,1,3 --layout triangle"

strip_block() {
    [[ -f "$PROFILE" ]] || return 0
    sed -i "/^$BEGIN\$/,/^$END\$/d" "$PROFILE"
}

if [[ "${1:-}" == "--off" ]]; then
    strip_block
    rm -f "$ARGS_FILE"
    sudo raspi-config nonint do_boot_behaviour B4      # desktop, auto login
    echo "autostart removed; the Pi boots to the desktop again. Reboot to apply."
    exit 0
fi

ARGS="${*:-$DEFAULT_ARGS}"
echo "$ARGS" > "$ARGS_FILE"

# 1. Boot to the console, logged in automatically. B2 = Console Autologin.
if ! command -v raspi-config >/dev/null; then
    echo "raspi-config not found — is this Raspberry Pi OS?"
    exit 1
fi
sudo raspi-config nonint do_boot_behaviour B2

# 2. Quiet console, set once at boot by the system rather than by sudo in the
#    display script: kernel messages off the screen, no blinking cursor.
echo "kernel.printk = 1 4 1 7" | sudo tee /etc/sysctl.d/90-meshcue-quiet.conf >/dev/null
echo "w /sys/class/graphics/fbcon/cursor_blink - - - - 0" | sudo tee /etc/tmpfiles.d/meshcue-cursor.conf >/dev/null

# 3. Start the dashboard when the console logs in — only on the Pi's own
#    screen (tty1), so an SSH login or a second console gets a normal shell.
strip_block
cat >> "$PROFILE" <<EOF
$BEGIN
meshcue-start() { cd "$ROOT" && ./tools/meshcue-display.sh \$(cat "$ARGS_FILE"); }
if [ "\$(tty)" = "/dev/tty1" ] && [ -z "\${MESHCUE_STARTED:-}" ]; then
    export MESHCUE_STARTED=1
    sleep 3                      # let the Wi-Fi access point come up first
    meshcue-start
    echo
    echo "MeshCue stopped. Type  meshcue-start  to run it again,  startx  for the desktop."
fi
$END
EOF

echo
echo "done. On every boot the Pi now logs in on its own screen and runs:"
echo "  ./tools/meshcue-display.sh $ARGS"
echo
echo "Reboot now to try it:  sudo reboot"
echo "Change the settings:   ./tools/install-autostart.sh <new options>"
echo "Undo all of this:      ./tools/install-autostart.sh --off"
