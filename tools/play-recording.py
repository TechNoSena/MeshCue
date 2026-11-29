#!/usr/bin/env python3
"""
Play a tools/record-test.py recording into a running hub, at recorded pace,
exactly as the nodes would have sent it. For rehearsing the dashboard — or
checking a new fingerprint — with the nodes switched off.

    ./pi/meshcue --web pi/web --span 1.0 --fingerprint data/fingerprint.txt
    python3 tools/play-recording.py data/test-<time>.csv

    --skip-to 2     play 15 s of the opening empty period (enough for the
                    hub's automatic baseline), then jump straight to step 2
    --loop          start again at the end
    --host / --port where the hub listens (default 127.0.0.1:5555)
"""

import argparse
import csv
import socket
import struct
import sys
import time


def reports(path):
    """Rebuild whole node reports from the one-row-per-record CSV."""
    out = []
    for r in csv.DictReader(open(path)):
        key = (int(r["t_ms"]), int(r["rx"]), int(r["cycle"]))
        rec = (int(r["tx"]), int(r["pkts"]), int(r["rssi"]), float(r["amp"]), float(r["var"]))
        if out and out[-1][0] == key:
            out[-1][3].append(rec)
        else:
            out.append((key, r["label"], int(r["step"]), [rec]))
    return out


def pack(rx, cycle, recs):
    """The firmware's wire format (pi/src/proto.rs)."""
    b = bytearray(b"MCU1") + bytes([1, rx]) + struct.pack("<I", cycle) + bytes([len(recs)])
    for tx, pkts, rssi, amp, var in recs:
        b += struct.pack("<BBbB", tx, pkts, rssi, 0) + struct.pack("<ff", amp, var)
    return bytes(b)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("recording")
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--port", type=int, default=5555)
    ap.add_argument("--skip-to", type=int, default=0, help="jump to this step after a 15 s baseline")
    ap.add_argument("--loop", action="store_true")
    args = ap.parse_args()

    reps = reports(args.recording)
    if not reps:
        sys.exit("no reports in that file")

    if args.skip_to:
        t_first = reps[0][0][0]
        head = [r for r in reps if r[2] == 1 and r[0][0] - t_first < 15000]
        tail = [r for r in reps if r[2] >= args.skip_to]
        if not tail:
            sys.exit(f"no step {args.skip_to} in that recording")
        # close the gap so the jump costs no time
        gap = tail[0][0][0] - head[-1][0][0] - 300
        tail = [((k[0] - gap, k[1], k[2]), l, s, rec) for (k, l, s, rec) in tail]
        reps = head + tail

    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    print(f"playing {len(reps)} reports to {args.host}:{args.port}  (Ctrl-C to stop)")
    while True:
        t0, wall0, shown = reps[0][0][0], time.time(), None
        for (t, rx, cycle), label, step, recs in reps:
            delay = wall0 + (t - t0) / 1000.0 - time.time()
            if delay > 0:
                time.sleep(delay)
            sock.sendto(pack(rx, cycle, recs), (args.host, args.port))
            if (step, label) != shown:
                shown = (step, label)
                print(f"  {time.time() - wall0:6.1f} s   step {step:2d}  {label}")
        if not args.loop:
            break
    print("done")


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        print("\nstopped")
