#!/usr/bin/env python3
"""
Guided MeshCue recording. Tells you where to put your hand and when, and saves
every raw node report tagged with the instruction that was on screen.

    python3 tools/record-test.py            hand test, ~4 minutes
    python3 tools/record-test.py --body     whole-body test, ~4 minutes
    python3 tools/record-test.py --grid     3x3 grid of hand spots, twice, ~6 minutes
    python3 tools/record-test.py --grid --spots TL,TR,L,C,R --passes 3
                                            chosen spots only, three times each
    python3 tools/record-test.py --short    1-minute check that data is flowing

Nothing else needs to run: this listens on the port the nodes report to
(UDP 5555) itself. Stop the hub first if it is running on this machine.

Why raw: the hub smooths readings and holds the last good one through empty
cycles. That is right for a display and wrong for working out what the radio
is actually telling us, which is what this file is for.
"""

import argparse
import os
import socket
import struct
import sys
import time

# label, seconds, what to do
FULL = [
    ("empty",   30, "Step back, hands away, keep still. This is the baseline."),
    ("centre",  20, "Hand upright in the CENTRE of the square, at board height."),
    ("empty",   15, "Hand away. Keep still."),
    ("edge_01", 20, "Hand in the MIDDLE of the N0-N1 edge, right on the line."),
    ("empty",   15, "Hand away. Keep still."),
    ("edge_12", 20, "Hand in the MIDDLE of the N1-N2 edge, right on the line."),
    ("empty",   15, "Hand away. Keep still."),
    ("near_n3", 20, "Hand INSIDE the square, about 15 cm from N3."),
    ("empty",   15, "Hand away. Keep still."),
    ("wave",    20, "Wave your hand slowly back and forth across the CENTRE."),
    ("empty",   15, "Hand away. Keep still. Last one."),
]
SHORT = [
    ("empty",  20, "Step back, hands away, keep still."),
    ("centre", 20, "Hand upright in the CENTRE of the square."),
    ("empty",  20, "Hand away. Keep still."),
]
# A person standing in the square. A hand on a small square turned out to be a
# poor test: reaching the far side puts your forearm across two or three other
# links, so the system correctly sees a long diagonal blocker, not a point.
BODY = [
    ("empty",   30, "Stand OUTSIDE the square, a metre away. Keep still. Baseline."),
    ("centre",  20, "Walk in and stand in the CENTRE of the square. Keep still."),
    ("empty",   15, "Walk back out, a metre away. Keep still."),
    ("edge_01", 20, "Stand ON the N0-N1 edge, halfway along. Keep still."),
    ("empty",   15, "Walk back out. Keep still."),
    ("edge_12", 20, "Stand ON the N1-N2 edge, halfway along. Keep still."),
    ("empty",   15, "Walk back out. Keep still."),
    ("near_n3", 20, "Stand INSIDE the square, about 40 cm from N3. Keep still."),
    ("empty",   15, "Walk back out. Keep still."),
    ("walk",    20, "Walk slowly round inside the square, close to the edges."),
    ("empty",   15, "Walk back out, a metre away. Keep still. Last one."),
]

# A 3x3 grid on a 1 m table square, for training a fingerprint model. Spots
# are 20, 50 and 80 cm from the N0 corner along each side. The grid is visited
# twice in different orders so the model can be trained on the first pass and
# honestly tested on the second — minutes apart, the way a demo will be.
SPOTS = {
    "TL": ("top-left",     "20 cm right of N0, 20 cm down"),
    "T":  ("top",          "middle of the top, 20 cm in from the N0-N1 edge"),
    "TR": ("top-right",    "20 cm left of N1, 20 cm down"),
    "L":  ("left",         "middle of the left, 20 cm in from the N3-N0 edge"),
    "C":  ("centre",       "dead centre"),
    "R":  ("right",        "middle of the right, 20 cm in from the N1-N2 edge"),
    "BL": ("bottom-left",  "20 cm right of N3, 20 cm up"),
    "B":  ("bottom",       "middle of the bottom, 20 cm in from the N2-N3 edge"),
    "BR": ("bottom-right", "20 cm left of N2, 20 cm up"),
    # Three boards in an equilateral triangle, 1 m sides (hub --layout
    # triangle): one spot by each board, 40% of the way to the middle, where
    # its two links cross, plus the middle itself.
    "N0":  ("by N0",  "about 23 cm in from N0, towards the middle"),
    "N1":  ("by N1",  "about 23 cm in from N1, towards the middle"),
    "N3":  ("by N3",  "about 23 cm in from N3, towards the middle"),
    "MID": ("middle", "centre of the triangle, 58 cm from each board"),
}
TRIANGLE_SPOTS = ["N0", "N1", "N3", "MID"]
HOW = "hand straight DOWN from above, fingers to the table, forearm vertical"


def grid_plan(spots=None, passes=2):
    import random
    spots = spots or ["TL", "T", "TR", "L", "C", "R", "BL", "B", "BR"]
    rng = random.Random(7)              # fixed, so a re-run visits the same order
    orders = [list(spots)]
    while len(orders) < passes:
        o = rng.sample(spots, len(spots))
        if o[0] != orders[-1][-1]:      # never the same spot twice in a row
            orders.append(o)
    plan = [("empty", 30, "Hands away, keep still. Baseline. Stand where you will stay.")]
    for order in orders:
        for k in order:
            name, where = SPOTS[k]
            plan.append((k, 12, f"{name.upper()} ({where}): {HOW}"))
            plan.append(("empty", 6, "Hand up and away."))
    plan.append(("empty", 15, "Hand away. Keep still. Last one."))
    return plan


SETTLE = 2.0          # seconds after each change, tagged "moving" and set aside

MAGIC, HDR, REC = b"MCU1", 11, 12


def parse(buf):
    """One node report, or None. Mirrors pi/src/proto.rs."""
    if len(buf) < HDR or buf[:4] != MAGIC or buf[4] != 1:
        return None
    rx = buf[5]
    cycle = struct.unpack_from("<I", buf, 6)[0]
    keepalive = bool(buf[10] & 0x80)
    n = buf[10] & 0x7F
    if len(buf) < HDR + n * REC:
        return None
    recs = []
    for i in range(n):
        o = HDR + i * REC
        tx, pkts, rssi, _flags = struct.unpack_from("<BBbB", buf, o)
        amp, var = struct.unpack_from("<ff", buf, o + 4)
        recs.append((tx, pkts, rssi, amp, var))
    return rx, cycle, keepalive, recs


def screen(step, total, label, text, left, overall, rate, heard, samples, nxt):
    out = ["\033[2J\033[H", ""]
    out.append(f"  MeshCue guided test      step {step}/{total}      {overall:4.0f} s left overall")
    out.append("")
    out.append("")
    out.append(f"    >>>  {text.upper()}")
    out.append("")
    out.append(f"         {left:4.1f} s left in this step")
    out.append("")
    out.append("")
    nodes = " ".join(f"N{i}" if heard[i] else "--" for i in range(4))
    out.append(f"  reports/s {rate:4.1f}     nodes {nodes}     samples this step {samples}")
    out.append(f"  next: {nxt}")
    sys.stdout.write("\n".join(out) + "\n")
    sys.stdout.flush()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--short", action="store_true", help="1-minute check")
    ap.add_argument("--body", action="store_true", help="whole-body positions")
    ap.add_argument("--grid", action="store_true", help="3x3 hand grid, twice")
    ap.add_argument("--spots", default="", help="grid spots to use, e.g. TL,TR,L,C,R")
    ap.add_argument("--triangle", action="store_true",
                    help="three boards in a triangle: spots N0,N1,N3,MID (implies --grid)")
    ap.add_argument("--passes", type=int, default=2, help="times through the spots")
    ap.add_argument("--port", type=int, default=5555)
    ap.add_argument("--scale", type=float, default=1.0, help=argparse.SUPPRESS)
    args = ap.parse_args()

    global SETTLE
    if args.body:
        plan, SETTLE = BODY, 4.0        # walking in and out takes a few seconds
    elif args.grid or args.triangle:
        spots = [x.strip().upper() for x in args.spots.split(",") if x.strip()] or \
                (TRIANGLE_SPOTS if args.triangle else None)
        bad = [x for x in (spots or []) if x not in SPOTS]
        if bad:
            sys.exit(f"unknown spot(s) {bad}; choose from {' '.join(SPOTS)}")
        plan = grid_plan(spots, max(1, args.passes))
    else:
        plan = SHORT if args.short else FULL
    plan = [(l, d * args.scale, t) for l, d, t in plan]

    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    os.makedirs(os.path.join(root, "data"), exist_ok=True)
    path = os.path.join(root, "data", time.strftime("test-%Y%m%d-%H%M%S.csv"))

    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        sock.bind(("0.0.0.0", args.port))
    except OSError as e:
        sys.exit(f"cannot listen on UDP {args.port} ({e}).\n"
                 f"Something else has it — stop the hub first:  pkill -f meshcue")
    sock.settimeout(0.2)

    # Do not start the clock until the nodes are actually talking — a run that
    # records nothing because the network was not up is four wasted minutes.
    print("waiting for the nodes to report on UDP", args.port, "...")
    t0 = time.time()
    while True:
        try:
            buf, _ = sock.recvfrom(2048)
            if parse(buf):
                break
        except socket.timeout:
            pass
        if time.time() - t0 > 20:
            sys.exit("nothing heard in 20 s. Are the nodes joined to the MeshCue network,\n"
                     "and is this machine at 192.168.4.1? (A firewall can also block UDP 5555.)")

    f = open(path, "w")
    f.write("t_ms,label,step,rx,cycle,tx,pkts,rssi,amp,var\n")

    total_s = sum(d for _, d, _ in plan)
    start = time.time()
    seg_start = [sum(d for _, d, _ in plan[:i]) for i in range(len(plan))]
    counts = {}
    window = []
    heard_at = [0.0] * 4
    keepalives = 0
    last_draw = 0.0
    cur = -1

    while True:
        now = time.time()
        el = now - start
        if el >= total_s:
            break
        i = max(k for k in range(len(plan)) if seg_start[k] <= el)
        label, dur, text = plan[i]
        if i != cur:
            cur = i
            sys.stdout.write("\a")          # beep on every change
        moving = el - seg_start[i] < SETTLE
        tag = "moving" if moving else label

        try:
            buf, _ = sock.recvfrom(2048)
            rep = parse(buf)
        except socket.timeout:
            rep = None

        if rep:
            rx, cycle, keep, recs = rep
            if rx < 4:
                heard_at[rx] = now
            window.append(now)
            if keep:
                keepalives += 1
            else:
                ms = int(now * 1000)
                for tx, pkts, rssi, amp, var in recs:
                    f.write(f"{ms},{tag},{i + 1},{rx},{cycle},{tx},{pkts},{rssi},{amp:.4f},{var:.6f}\n")
                    if pkts > 0:
                        counts[(i, tag)] = counts.get((i, tag), 0) + 1

        if now - last_draw > 0.25:
            last_draw = now
            window = [t for t in window if now - t < 2.0]
            nxt = plan[i + 1][2] if i + 1 < len(plan) else "done"
            screen(i + 1, len(plan), label, text,
                   dur - (el - seg_start[i]), total_s - el,
                   len(window) / 2.0,
                   [now - h < 3.0 for h in heard_at],
                   counts.get((i, label), 0), nxt)

    f.close()
    sys.stdout.write("\a\033[2J\033[H")
    print("Done.\n")
    print("  saved", path)
    print(f"  keepalives (no measurement) {keepalives}")
    print("  CSI samples per step:")
    for i, (label, _, _) in enumerate(plan):
        print(f"    {i + 1:2d}  {label:8s} {counts.get((i, label), 0):5d}")
    print("\nTell Claude the file name above — it reads it straight from your MeshCue folder.")


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        print("\nstopped — the partial recording is still saved in data/")
