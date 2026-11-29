#!/usr/bin/env bash
# Cross-compile the hub on this laptop and copy it to the Pi.
#
#   ./tools/deploy-pi.sh pi@raspberrypi.local
#
# First time on this laptop, for a 64-bit Pi OS (uname -m = aarch64):
#   rustup target add aarch64-unknown-linux-gnu
#   sudo apt install gcc-aarch64-linux-gnu
# For 32-bit (armv7l):
#   rustup target add armv7-unknown-linux-gnueabihf
#   sudo apt install gcc-arm-linux-gnueabihf
#   TARGET=armv7-unknown-linux-gnueabihf ./tools/deploy-pi.sh pi@raspberrypi.local

set -euo pipefail

HOST="${1:-}"
[[ -n "$HOST" ]] || { echo "usage: $0 user@pi-host"; exit 1; }

TARGET="${TARGET:-aarch64-unknown-linux-gnu}"
DEST="${DEST:-meshcue}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"

case "$TARGET" in
  aarch64-*) LINKER=aarch64-linux-gnu-gcc ;;
  armv7-*)   LINKER=arm-linux-gnueabihf-gcc ;;
  *)         LINKER="" ;;
esac

cd "$ROOT/pi"
echo "building for $TARGET"
if [[ -n "$LINKER" ]]; then
  export CARGO_TARGET_"$(echo "$TARGET" | tr 'a-z-' 'A-Z_')"_LINKER="$LINKER"
fi
cargo build --release --target "$TARGET"

echo "copying to $HOST:$DEST/"
ssh "$HOST" "mkdir -p '$DEST/web' '$DEST/data'"
scp "target/$TARGET/release/meshcue" "$HOST:$DEST/meshcue"
scp web/index.html "$HOST:$DEST/web/index.html"

cat <<EOF

Done. On the Pi:

  cd $DEST
  ./meshcue --web ./web --record data/session.csv

Then open  http://<pi-address>:8080  and press Connect.
EOF
