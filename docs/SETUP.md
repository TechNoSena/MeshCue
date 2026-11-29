# Bringing MeshCue up

Order matters: the Pi's access point has to exist before the nodes can join it.

```
ESP32 ×4  ──ESP-NOW probes──▶  each other        (CSI measured here)
   │
   └──UDP report per cycle──▶  Pi 192.168.4.1:5555
                                 │
                                 └── http://pi:8080  ──▶  your laptop or phone
```

---

## 1. Pi: become the access point

Connect the Pi to your router **by ethernet** first. This script takes `wlan0`
off your home network, so ethernet is how you keep SSH.

```bash
cd ~/MeshCue                     # wherever you cloned the repo on the Pi
chmod +x tools/*.sh
sudo iw dev wlan0 scan | grep -E 'SSID|DS Parameter' | head -40   # find a quiet channel
sudo ./tools/pi-ap-setup.sh 6    # 6 is the default; pass another channel if 6 is busy
```

It creates SSID **MeshCue**, password **meshcue1234**, Pi at **192.168.4.1**, and
hands out addresses by DHCP. Change the SSID or password at the top of the script —
if you do, change them in `menuconfig` for the firmware too.

Check it is up:

```bash
iw dev wlan0 info          # should say type AP and the channel you picked
ip addr show wlan0         # should show 192.168.4.1
```

## 2. Laptop: build and run the hub

The hub is plain Rust with no dependencies, so this is quick.

```bash
rustup target add aarch64-unknown-linux-gnu      # for 64-bit Pi OS
sudo apt install gcc-aarch64-linux-gnu
./tools/deploy-pi.sh pi@raspberrypi.local
```

If `uname -m` on the Pi says `armv7l` instead of `aarch64`:

```bash
rustup target add armv7-unknown-linux-gnueabihf
sudo apt install gcc-arm-linux-gnueabihf
TARGET=armv7-unknown-linux-gnueabihf ./tools/deploy-pi.sh pi@raspberrypi.local
```

Then on the Pi:

```bash
cd meshcue
./meshcue --web ./web --ui --record data/session.csv
```

### No SSH? Carry it on a pen drive

```bash
./tools/pack-for-pi.sh /media/you/MYSTICK     # builds, packs, copies, syncs
```

That writes a single `meshcue-pi.tar.gz` holding the prebuilt binary, the web
dashboard, the scripts and the docs. Copying the project folder itself does not
work: `pi/target` and `firmware/*/build` contain symlinks, which a FAT32 or
exFAT stick cannot store, so the copy fails partway. On the Pi:

```bash
tar -xzf /media/*/*/meshcue-pi.tar.gz -C ~
cd ~/MeshCue && ./tools/meshcue-display.sh --record data/session.csv
```

It unpacks as `~/MeshCue`, updating that folder in place. If the folder on your
Pi is named differently, pass `DIRNAME=thatname` when packing — the names must
match, because paths are case sensitive and `meshcue` would land beside
`MeshCue` as a second copy.

`--ui` draws the dashboard on the Pi's own screen; drop it to run headless. The
screen needs the Pi booted to console rather than the desktop — see
[`DISPLAY.md`](DISPLAY.md), which also covers permissions and touch.

It prints a status line every second. Open `http://<pi-address>:8080` and press
**Connect** — the address box is already filled in. With no nodes running yet you
get 100% loss and four offline nodes, which is the correct empty state.

## 3. Nodes: flash all four

Antennas on every board first.

```bash
. ~/esp/esp-idf/export.sh        # or your eim activate_idf_*.sh
cd ~/MeshCue/firmware/meshcue-node
idf.py set-target esp32
idf.py menuconfig                # MeshCue node -> check SSID, password, Pi address
./../../tools/flash-nodes.sh     # builds once, flashes every board plugged in
```

**One image for all four boards.** Each one reads its own MAC at boot and looks it
up in `NODE_MACS` in `main/meshcue_node.c` to learn whether it is N0, N1, N2 or N3.
Those are already your four MACs from `docs/NODES.md`.

Watch one board while the others run:

```bash
idf.py -p /dev/ttyUSB0 monitor
```

Expected output:

```
I (…) meshcue: === MeshCue node N0 (e0:8c:fe:b9:57:6c) ===
I (…) meshcue: 12 probes per slot, 3 ms apart
I (…) meshcue: joined MeshCue, ip 192.168.4.37
I (…) meshcue: CSI capture on
I (…) meshcue: reporting to 192.168.4.1:5555
I (…) meshcue: starting cycles as master       <- N0 only
I (…) meshcue: cycle 50
```

Press **EN** on each board after powering it. These boards do not start reliably
on power-up until you add the 10 µF capacitor between EN and GND.

**Power them from chargers, not from the laptop.** A laptop USB port cannot
supply the surge when the radio starts — the board resets in a loop at
`phy_init` and the serial port disappears with it. Flashing is fine over USB,
because the radio is off while flashing. See `docs/NODES.md`.

## 4. Calibrate and test

1. All four nodes powered, the dashboard showing four online nodes and ~5 cycles/s.
2. **Leave the room empty** and press **Calibrate**. It averages for 10 seconds and
   stores that as the baseline. (If you never press it, the hub takes a baseline by
   itself about 8 seconds after the first data arrives, assuming the room is empty.)
3. Walk in. The links you cross should rise and the field should follow you.

## What to check when it doesn't work

| Symptom | Where to look |
|---|---|
| Nodes never get an IP | AP channel, SSID, password. `journalctl -fu NetworkManager` on the Pi shows DHCP leases |
| Node log stops after "joined" | The Pi address in menuconfig is wrong, or the hub isn't running |
| Hub prints "ignored N bytes" | Something else is sending to port 5555, or a firmware/hub version mismatch |
| Cycle rate much below 5/s | Probes being lost. Check antennas, and pick a quieter channel |
| Only N0 stays online, the rest flap on then off | The token isn't reaching them. Monitor a slave: `heard nothing for N slots — node X silent?` names the node whose burst it is missing. Check that node's MAC is in `NODE_MACS`, that it joined the same AP, and that it isn't browning out |
| Everything reports, nothing moves on the plot | Baseline taken while someone was in the room — press Calibrate again, empty |
| All six links light up at once | Sensitivity too high, or the baseline drifted. Try `--sensitivity 2.0` and recalibrate |

## Running the hub on boot

```bash
sudo tee /etc/systemd/system/meshcue.service >/dev/null <<'EOF'
[Unit]
Description=MeshCue hub
After=network.target

[Service]
ExecStart=/home/pi/meshcue/meshcue --web /home/pi/meshcue/web --record /home/pi/meshcue/data/session.csv
WorkingDirectory=/home/pi/meshcue
User=pi
Restart=always

[Install]
WantedBy=multi-user.target
EOF
sudo systemctl enable --now meshcue
```

Adjust the user and paths if yours differ.

## Tuning

| Knob | Where | Effect |
|---|---|---|
| `--sensitivity` | hub | How strongly an amplitude drop reads as "disturbed". Start at 3.0 |
| Probes per slot | `menuconfig` | More probes = steadier readings, slower cycles |
| Probe gap | `menuconfig` | 3 ms with the 1000 Hz tick in `sdkconfig.defaults` |
| Room size, node positions | `ROOM` and `NODES` in `pi/web/index.html` | Must match the real room before the numbers mean anything |
| λ, α | `LAMBDA`, `ALPHA` in `pi/web/index.html` | Ellipse width and regularization for the imaging |
