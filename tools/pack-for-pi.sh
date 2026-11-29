#!/usr/bin/env bash
# Build the hub for the Pi and pack everything it needs into ONE file you can
# carry on a pen drive. No SSH, no network, nothing to compile on the Pi.
#
#   ./tools/pack-for-pi.sh                       -> meshcue-pi.tar.gz in the project root
#   ./tools/pack-for-pi.sh /media/you/MYSTICK    -> and copy it onto the stick
#   TARGET=armv7-unknown-linux-gnueabihf ./tools/pack-for-pi.sh   (32-bit Pi OS)
#
# Why not just copy the project folder: pi/target and firmware/*/build hold
# hundreds of thousands of files and symlinks. A FAT32 or exFAT stick cannot
# store a symlink at all, so that copy fails partway through every time.

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${1:-}"
TARGET="${TARGET:-aarch64-unknown-linux-gnu}"

case "$TARGET" in
    aarch64-*) LINKER=aarch64-linux-gnu-gcc ; APT=gcc-aarch64-linux-gnu  ;;
    armv7-*)   LINKER=arm-linux-gnueabihf-gcc ; APT=gcc-arm-linux-gnueabihf ;;
    *)         LINKER="" ; APT="" ;;
esac

if [[ -n "$LINKER" ]] && ! command -v "$LINKER" >/dev/null 2>&1; then
    echo "The cross-compiler for $TARGET is not installed. Once, on this laptop:"
    echo
    echo "  sudo apt install $APT"
    echo "  rustup target add $TARGET"
    echo
    echo "Check which one you need with 'uname -m' on the Pi:"
    echo "  aarch64 -> the default; armv7l -> TARGET=armv7-unknown-linux-gnueabihf"
    exit 1
fi

cd "$ROOT/pi"
echo "building the hub for $TARGET"
if [[ -n "$LINKER" ]]; then
    export CARGO_TARGET_"$(echo "$TARGET" | tr 'a-z-' 'A-Z_')"_LINKER="$LINKER"
fi
cargo build --release --target "$TARGET"

BIN="$ROOT/pi/target/$TARGET/release/meshcue"
[[ -x "$BIN" ]] || { echo "no binary at $BIN"; exit 1; }

# Mirror the project layout so tools/meshcue-display.sh works unchanged there,
# and name the top directory exactly as the folder on the Pi is named — paths
# are case sensitive, so "meshcue" would unpack as a second folder beside it.
DIRNAME="${DIRNAME:-MeshCue}"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
mkdir -p "$STAGE/$DIRNAME"/{pi/web,tools,docs,data}

install -m 755 "$BIN"                    "$STAGE/$DIRNAME/pi/meshcue"
install -m 644 "$ROOT/pi/web/index.html" "$STAGE/$DIRNAME/pi/web/index.html"
install -m 755 "$ROOT"/tools/*.sh        "$STAGE/$DIRNAME/tools/"
# the recorder, fingerprint builder and playback run on the Pi at the demo table
install -m 755 "$ROOT"/tools/*.py        "$STAGE/$DIRNAME/tools/"
install -m 644 "$ROOT"/docs/*.md         "$STAGE/$DIRNAME/docs/"
if [[ -f "$ROOT/README.md" ]]; then
    install -m 644 "$ROOT/README.md" "$STAGE/$DIRNAME/README.md"
fi
# A calibration made on the laptop is valid on the Pi as long as nothing at the
# table has moved, so carry it across. Recordings stay behind.
if [[ -f "$ROOT/data/fingerprint.txt" ]]; then
    install -m 644 "$ROOT/data/fingerprint.txt" "$STAGE/$DIRNAME/data/fingerprint.txt"
    echo "including data/fingerprint.txt"
fi

TARBALL="$ROOT/meshcue-pi.tar.gz"
tar -czf "$TARBALL" -C "$STAGE" "$DIRNAME"
echo "wrote $TARBALL ($(du -h "$TARBALL" | cut -f1))"

if [[ -n "$OUT" ]]; then
    [[ -d "$OUT" ]] || { echo "no such directory: $OUT"; exit 1; }
    cp "$TARBALL" "$OUT/"
    sync                      # a pen drive pulled early loses the write
    echo "copied to $OUT/meshcue-pi.tar.gz — safe to unmount"
fi

cat <<EOF

On the Pi, from a console (Ctrl+Alt+F2 on its own keyboard):

  tar -xzf /media/*/*/meshcue-pi.tar.gz -C ~
  cd ~/$DIRNAME
  ./tools/meshcue-display.sh --record data/session.csv

It unpacks as ~/$DIRNAME, so it updates that folder in place rather than making
a second one. The binary is prebuilt — nothing compiles on the Pi. Recordings
already in data/ survive: the archive carries only data/fingerprint.txt, if you
have one, and replaces just that file.
If your folder there is named something else:  DIRNAME=thatname $0
EOF
