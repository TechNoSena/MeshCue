# Testing the whole chain without hardware

`tools/fake-nodes.py` sends exactly the UDP reports the real firmware sends, for
all four nodes. So you can run the hub and the dashboard on your laptop now and
know the plumbing works before an ESP32 is ever flashed.

```
fake-nodes.py ──UDP 5555──▶ meshcue hub ──WebSocket──▶ dashboard in your browser
```

Everything below runs on the laptop. One-time: `chmod +x tools/*.sh`.

## 1. Build and start the hub

```bash
cd ~/Documents/MeshCue/pi
cargo run --release -- --web ./web
```

It has no dependencies, so this takes a few seconds. You should see:

```
listening for node reports on 0.0.0.0:5555
dashboard on http://0.0.0.0:8080/  (ws at /ws)
cycle       0  0.0/s  nodes -- -- -- --  baseline no
```

Leave it running.

## 2. Open the dashboard

Go to **http://localhost:8080** and press **Connect** (the address box already
says `ws://raspberrypi.local:8080/ws` — change it to `ws://localhost:8080/ws`).

The status chip should go from "Simulated" to "Live". The plot goes dark and the
links read 100% loss, because no nodes exist yet. That is the correct empty state:
it proves the browser is getting real frames from the hub rather than running its
own simulation.

## 3. Start the fake nodes, empty room first

In a second terminal:

```bash
cd ~/Documents/MeshCue
python3 tools/fake-nodes.py --empty
```

Within a second the dashboard should show four nodes online and about 5.5
cycles/s. **Leave it on `--empty` for 20 seconds.** The hub takes a baseline by
itself about 8 seconds in and averages for 5 more, and a baseline captured with
someone in the room is the single most common way to get a dead-looking plot. The
chip reads `BASELINE taking…` and then a seconds counter.

## 4. Put someone in the room

Stop that command with Ctrl-C and run:

```bash
python3 tools/fake-nodes.py --still 1.0,1.0
```

Someone standing near N0. Expected within a second or two:

| Link | Atten |
|---|---|
| N0–N2 | ~0.75 — the diagonal straight through them |
| N0–N1 | ~0.16 |
| N0–N3 | ~0.16 |
| the rest | ~0.00 |

The estimate should read about **1.14, 1.14** — within ~0.2 m of the truth. You
will also see a second, fainter blob out near (2.9, 2.9) and a confidence around
0.4: positions mirrored about the diagonal look almost the same to four corner
nodes, so the display shows both rather than pretending to be sure. Confidence
climbs above 0.9 for a position with no mirror twin, such as `--still 0.6,0.6`.

Then try the walker:

```bash
python3 tools/fake-nodes.py          # moves continuously
```

The crosshair should track it and leave a trail.

## 5. Things worth trying

```bash
python3 tools/fake-nodes.py --drop 2          # node 2 goes silent
python3 tools/fake-nodes.py --loss 0.25       # a quarter of probes lost
python3 tools/fake-nodes.py --rate 2          # a slow mesh
python3 tools/fake-nodes.py --still 2.0,2.0   # dead centre: both diagonals
```

With `--drop 2`, N2 should go red in the node panel and its three links go to
100% loss while the other three keep working. With `--still 2.0,2.0` you get the
X-shaped pattern: with four corner nodes, a person in the middle blocks both
diagonals and the imaging can't do better than that shape.

Press **Calibrate** on the dashboard at any point to re-take the baseline. It
averages for 10 seconds — keep the room "empty" (`--empty`) while it does.

## 6. The on-Pi display

Everything above tests the browser dashboard. The framebuffer display takes the
same data; on your laptop you can render one frame to a file instead of a screen:

```bash
cd pi
cargo run --release -- --web ./web --ui-ppm /tmp/frame.ppm --ui-size 800x480
```

Run `fake-nodes.py --empty` for 20 seconds first so it has a baseline, then start
`--still 1.0,1.0`; the renderer waits for both and writes the frame once the field
has something in it. Any image viewer opens a PPM. `docs/DISPLAY.md` covers running
it for real on the Pi.

## 7. Check the recording

```bash
cargo run --release -- --web ./web --record ../data/session.csv
```

One row per cycle, 38 columns: timestamp, cycle, and amp/var/pkts for all 12
directed links. This is what Phase 8 needs for tuning and for the fingerprinting
comparison, so get into the habit of recording real runs.

## What this does and doesn't prove

Proves: the packet format, the hub's baseline and attenuation maths, the
WebSocket, the imaging, and every part of the dashboard.

Doesn't prove: anything about real CSI. The simulator produces clean amplitudes
with a little gaussian noise. Real ESP32 CSI has AGC steps, multipath and
reflections off walls and furniture, and will need `--sensitivity` tuning and
probably the AGC compensation in Phase 5.
