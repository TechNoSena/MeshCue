# Demo: which spot is the hand on?

A 1 m table square, four nodes, five marked spots. The hub learns what the six
links look like with a hand on each spot, then shows live which one it's on.

## What to expect

Measured by replaying a real recording through the hub, trained on one pass and
scored on another it never saw:

| | once the hand has settled (~2 s) | counting every second |
|---|---|---|
| right spot shown | 81–93% | 78–84% |
| no hand → nothing shown | 100% | 84–86% |

The likeliest mistake is **left ↔ right**. They are mirror images across the
square, and the radio can barely tell them apart. If the self-check (step 5)
shows L or R below ~85%, drop one.

## Running on three nodes (N2 out)

N2's board stopped working, so the array runs on N0, N1 and N3, set out as an
**equilateral triangle with 1 m sides**:

```
  [N0] ───────── 1 m ───────── [N1]
     \   •N0             •N1   /
      \                       /
       \         •MID        /
    1 m \                   / 1 m
         \                 /
          \      •N3      /
           \             /
            \           /
                [N3]

  [..] board     • spot to put the hand on
```

N0 and N1 stay where they were. N3 moves to the bottom point, 1 m from both
(measure both — it's 87 cm straight down from the middle of the N0–N1 edge).

**Run the hub with `--nodes 0,1,3 --layout triangle --span 1.0`.** The console
then draws the field as that triangle, leaves N2's links out of the model, and
counts loss over the three links that exist.

**Spots: N0, N1, N3 and MID.** One by each board, about 23 cm in from it
towards the middle, and the middle itself. Each blocks a different
combination of the three links: by a board, the two links meeting there; in the
middle, all three. Three links can tell *which* link a hand is on but not where
along it, so these four are what the array can actually tell apart.

```bash
python3 tools/record-test.py --triangle --passes 3
python3 tools/fingerprint.py $(ls -t data/test-*.csv | head -1)
```

**What to expect.** On simulated data at your noise level, raw mode put the
marker nearest the right spot 91–100% of the time in this layout, against
86–95% for the same three boards left on the square's corners. That is a best
case: real hands, arms and tables do worse.

The square-corner layout still works (`--nodes 0,1,3` without `--layout`):
the field is then the right-angled triangle N0–N1–N3, and the spots are TL,
TR, BL and C.

**Firmware: no reflash needed.** With the firmware already on the boards, N3
waits for N2, never hears it, and so only listens. Each cycle then ends on a
0.9 s timeout instead. It works: N0–N1 is still measured both ways and the
two links to N3 one way each, at about 1 cycle a second.

Reflashing **N3 only** makes it transmit after N1, which measures every link in
both directions and shortens the cycle. This needs ESP-IDF to rebuild:
`sdkconfig.defaults` already sets `CONFIG_MESHCUE_ACTIVE_NODES="0,1,3"`. Check
it in `idf.py menuconfig` → *MeshCue* → *Nodes in use*, then `idf.py build` and
flash N3. Its boot log should say `round robin: after N1, tail N3`. N0 and N1
behave the same with either firmware.

## Setup

1. **Square**: 1 m. Clockwise from top-left: **N0, N1, N2, N3**. Boards lie flat
   and don't move from here on.
2. **Mark the spots** with coins or stickers, 20 / 50 / 80 cm from N0:

   ```
     N0 ───────────── N1
     │  TL         TR  │
     │                 │
     │  L     C     R  │
     │                 │
     N3 ───────────── N2
   ```

3. **Pick where you'll stand**, on one side of the table, and stay there for the
   calibration AND the demo. Your body near the square is part of the fingerprint.

## Calibrate (about 6 minutes, at the demo table, on the day)

On the Pi, from its console (Ctrl+Alt+F2):

```bash
cd ~/MeshCue
pkill -f meshcue                      # the recorder needs UDP 5555 to itself
python3 tools/record-test.py --short  # all four nodes showing? reports/s ~5?
python3 tools/record-test.py --triangle --passes 3                    # three nodes, triangle
# with all four: --grid --spots TL,TR,L,C,R
python3 tools/fingerprint.py $(ls -t data/test-*.csv | head -1)
```

**Hand technique, every time:** straight **down from above**, fingers to the
table, forearm vertical. Reaching in from the side lays your arm across other
links; on the first recording that wrecked four positions out of five.

The first pass is a warm-up and gets left out automatically. Held out, it
scored 72% against 90–100% for the others, because the hand placement settles
in after the first round.

**Read the self-check** that `fingerprint.py` prints. 85% or more and you're
good. If one spot drags it down:

```bash
python3 tools/fingerprint.py $(ls -t data/test-*.csv | head -1) --drop L
```

## Reusing a calibration

A fingerprint stays valid as long as **nothing at the table has moved**: the
boards, the spot marks, where you stand, and roughly where the laptop or Pi
sits. It doesn't matter whether the laptop or the Pi was the access point while
recording; the fingerprint only uses the node-to-node links. `pack-for-pi.sh`
carries `data/fingerprint.txt` across automatically.

The current one was built from `test-20261018-110259.csv`, passes 2 and 3
(self-check 97%).

To check it still holds, put your hand on each spot for a few seconds. If any
come up wrong, recalibrate — it takes 6 minutes.

You still press **Calibrate** with no hand in the square each time you start the
hub. That's a 10-second empty-room baseline, not the full calibration, and it's
what absorbs the day-to-day drift.

## Run

```bash
./tools/meshcue-display.sh --span 1.0 --nodes 0,1,3 --layout triangle --fingerprint data/fingerprint.txt
```

or for the browser, `./pi/meshcue --web pi/web --span 1.0 --nodes 0,1,3 --layout triangle --fingerprint data/fingerprint.txt`
and open `http://localhost:8080`. It connects by itself.

Then **press Calibrate with no hand in the square** and wait for the baseline.

**During the demo**: hand down onto a spot, **hold it ~3 seconds**, lift well
away between spots. The display takes about 2 s to settle on a new spot. That's
the averaging window, and it's what makes it steady.

## Rehearse without the nodes

Play a recording into the hub exactly as the nodes would send it:

```bash
./pi/meshcue --web pi/web --span 1.0 --fingerprint data/fingerprint.txt &
python3 tools/play-recording.py data/test-<time>.csv --skip-to 2
```

## Check a calibration offline

Score what the hub would show, second by second, on any recording:

```bash
./pi/meshcue --replay data/test-<time>.csv --fingerprint data/fingerprint.txt
```

For an honest number, build the fingerprint from one pass (`--use 2`) and score
on another (`--score-steps 21-31`). Scoring on the same passes it was trained
on flatters it.

## Why fingerprinting, not the heatmap

The physics model assumes clean straight-line shadows. A table-top square
breaks that: table reflections, antenna patterns that differ by 20 dB between
boards, and a hand that sometimes *raises* a link by reflecting into it. Raw CSI
amplitude is unusable on these boards, because the radio's gain control rescales
every packet. It moved 25–46% with nobody there, and didn't respond to a hand at
all. RSSI does respond, and a fingerprint learns the quirks instead of fighting
them.
