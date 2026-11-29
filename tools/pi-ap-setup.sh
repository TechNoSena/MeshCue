#!/usr/bin/env bash
# Turn the Pi's built-in Wi-Fi into the MeshCue access point.
# Run on the Pi, over ethernet — this takes wlan0 off your home network.
#
#   sudo ./tools/pi-ap-setup.sh [channel]
#
# Default channel is 6. Pick a quiet one: sudo iw dev wlan0 scan | grep -E 'SSID|DS Param'

set -euo pipefail

SSID="MeshCue"
PSK="meshcue1234"
IFACE="wlan0"
CON="meshcue-ap"
ADDR="192.168.4.1/24"
CHANNEL="${1:-6}"

if [[ $EUID -ne 0 ]]; then echo "run with sudo"; exit 1; fi
command -v nmcli >/dev/null || { echo "nmcli not found — this script needs NetworkManager (Pi OS Bookworm or newer)"; exit 1; }

echo "setting up $SSID on $IFACE, channel $CHANNEL"

nmcli con delete "$CON" >/dev/null 2>&1 || true

nmcli con add type wifi ifname "$IFACE" con-name "$CON" autoconnect yes ssid "$SSID"
nmcli con modify "$CON" \
  802-11-wireless.mode ap \
  802-11-wireless.band bg \
  802-11-wireless.channel "$CHANNEL" \
  802-11-wireless.powersave 2 \
  ipv4.method shared \
  ipv4.addresses "$ADDR" \
  ipv6.method disabled

# WPA2-PSK only. ESP32 does not do WPA3, and a mixed-mode AP can confuse it.
nmcli con modify "$CON" \
  802-11-wireless-security.key-mgmt wpa-psk \
  802-11-wireless-security.proto rsn \
  802-11-wireless-security.pairwise ccmp \
  802-11-wireless-security.group ccmp \
  802-11-wireless-security.pmf 1 \
  802-11-wireless-security.psk "$PSK"

nmcli con up "$CON"

echo
echo "done:"
nmcli -f GENERAL.STATE,IP4.ADDRESS con show "$CON" | sed 's/^/  /'
iw dev "$IFACE" info | sed 's/^/  /'
echo
echo "SSID $SSID / password $PSK / Pi at ${ADDR%/*}"
echo "Nodes get addresses by DHCP. Watch them arrive with:  journalctl -fu NetworkManager | grep DHCP"
