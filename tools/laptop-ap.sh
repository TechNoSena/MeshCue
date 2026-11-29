#!/usr/bin/env bash
# Make this laptop the MeshCue access point, in place of the Pi. The nodes
# need no changes: same network name, password and address as the Pi used.
#
#   sudo ./tools/laptop-ap.sh          start it
#   sudo ./tools/laptop-ap.sh stop     remove it, back to your normal Wi-Fi
#
# Turn the Pi OFF first. Two access points with the same name and the nodes
# may stick to whichever they found first.
#
# Your Wi-Fi card becomes the access point, so it cannot also be on your home
# network: you lose internet while this runs, unless you have ethernet or
# USB-tether your phone. tools/record-test.py does not need internet.

set -euo pipefail

SSID="MeshCue"
PSK="meshcue1234"
CON="meshcue-laptop-ap"
ADDR="192.168.4.1/24"
CHANNEL="${CHANNEL:-6}"

[[ $EUID -eq 0 ]] || { echo "run with sudo"; exit 1; }
command -v nmcli >/dev/null || { echo "needs NetworkManager (nmcli)"; exit 1; }

if [[ "${1:-}" == "stop" ]]; then
    nmcli con down "$CON" >/dev/null 2>&1 || true
    nmcli con delete "$CON" >/dev/null 2>&1 || true
    echo "access point removed. NetworkManager will rejoin your usual Wi-Fi in a few seconds."
    exit 0
fi

IFACE="${IFACE:-$(nmcli -t -f DEVICE,TYPE dev | awk -F: '$2=="wifi"{print $1; exit}')}"
[[ -n "$IFACE" ]] || { echo "no Wi-Fi device found"; exit 1; }

if command -v iw >/dev/null; then
    if ! iw list 2>/dev/null | sed -n '/Supported interface modes/,/^\s*[A-Z]/p' | grep -q '\* AP$'; then
        echo "warning: $IFACE does not list access-point mode — this may fail."
    fi
fi

nmcli con delete "$CON" >/dev/null 2>&1 || true
nmcli con add type wifi ifname "$IFACE" con-name "$CON" autoconnect no ssid "$SSID" >/dev/null
# Same security as the Pi's access point, which the ESP32s are known to join.
nmcli con modify "$CON" \
    802-11-wireless.mode ap \
    802-11-wireless.band bg \
    802-11-wireless.channel "$CHANNEL" \
    ipv4.method shared \
    ipv4.addresses "$ADDR" \
    ipv6.method disabled \
    802-11-wireless-security.key-mgmt wpa-psk \
    802-11-wireless-security.proto rsn \
    802-11-wireless-security.pairwise ccmp \
    802-11-wireless-security.group ccmp \
    802-11-wireless-security.pmf 1 \
    802-11-wireless-security.psk "$PSK"
nmcli con up "$CON"

# A laptop firewall blocks the nodes' reports silently. Open just that port.
if command -v ufw >/dev/null && ufw status 2>/dev/null | grep -q "Status: active"; then
    ufw allow in on "$IFACE" to any port 5555 proto udp >/dev/null
    echo "opened UDP 5555 on $IFACE in ufw"
fi

echo
echo "MeshCue access point up on $IFACE, channel $CHANNEL, this laptop at ${ADDR%/*}"
echo "Power-cycle the nodes (or press EN) if they were joined to the Pi."
echo "Then:  python3 tools/record-test.py --short"
echo "When finished:  sudo ./tools/laptop-ap.sh stop"
