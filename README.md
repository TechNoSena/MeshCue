# MeshCue

Device-free indoor localization from WiFi CSI. Four ESP32-WROVER-IE nodes take
turns probing each other with ESP-NOW; a Raspberry Pi 3B collects what they
measured and serves a dashboard that draws where a person is.

```
firmware/meshcue-node/   ESP32 firmware (C, ESP-IDF v5.x) — one image for all four boards
pi/                      hub: UDP collector, framebuffer display, HTTP/WebSocket server
                         (Rust, no dependencies at all)
pi/web/index.html        the browser dashboard (self-contained)
tools/                   AP setup, cross-compile and deploy, flash-all
docs/                    PLAN, SETUP, PROTOCOL, DASHBOARD, NODES
data/                    recordings (git-ignored)
```

**Two displays, same binary.** `--ui` draws a CRT-styled dashboard straight into
the Pi's framebuffer for the 7" panel — about 10 MB, no browser, no X. The web
dashboard stays available on port 8080 for a phone or laptop. See
[`docs/DISPLAY.md`](docs/DISPLAY.md).

**Start here:** [`docs/SETUP.md`](docs/SETUP.md) — bring the Pi, the nodes and the
dashboard up in that order. [`docs/PLAN.md`](docs/PLAN.md) is the phase-by-phase
build plan; [`docs/PROTOCOL.md`](docs/PROTOCOL.md) and
[`docs/DASHBOARD.md`](docs/DASHBOARD.md) are the two wire formats.

## How the work is split

The Pi has 1 GB of RAM and does the least interesting part on purpose. Nodes
reduce each burst of CSI to two numbers per link, the Pi turns twelve directed
measurements into six link values against an empty-room baseline, and the
browser does the imaging and all of the drawing. Per cycle the Pi sends about
300 bytes.

## Quick reference

```bash
# Pi: become the access point (over ethernet, this takes wlan0 off your network)
sudo ./tools/pi-ap-setup.sh 6

# laptop: cross-compile the hub and copy it over
./tools/deploy-pi.sh pi@raspberrypi.local

# laptop: build the firmware once, flash every board that is plugged in
. ~/esp/esp-idf/export.sh && ./tools/flash-nodes.sh

# Pi: run it, with the display on the attached screen
./meshcue --web ./web --ui --record data/session.csv
```

Then open `http://<pi-address>:8080`, leave the room empty, and press Calibrate.

## Status

- Phase 1 (CSI bring-up with Espressif's `esp-csi` examples) — done
- Phases 2–4 (AP, firmware, hub, dashboard) — code written, not yet run on hardware
- Phases 5–8 (AGC handling, tuned reconstruction, evaluation) — see `docs/PLAN.md`
