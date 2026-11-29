#!/usr/bin/env python3
"""
Pretend to be the four ESP32 nodes, so the hub and the dashboard can be tested
without any hardware. Sends exactly the UDP reports the real firmware sends.

    python3 tools/fake-nodes.py                  # walker crossing the room
    python3 tools/fake-nodes.py --empty          # nobody there
    python3 tools/fake-nodes.py --still 1.0,1.0  # someone parked near N0
    python3 tools/fake-nodes.py --drop 2         # pretend node 2 is dead
    python3 tools/fake-nodes.py --host 192.168.4.1

Stop with Ctrl-C. Nothing here is used in the real system; it only speaks the
protocol in docs/PROTOCOL.md.
"""

import argparse
import math
import random
import socket
import struct
import sys
import time

ROOM = 4.0
LAMBDA = 0.42
NODES = [(0.25, 0.25), (ROOM - 0.25, 0.25), (ROOM - 0.25, ROOM - 0.25), (0.25, ROOM - 0.25)]
QUIET_AMP = 20.0          # amplitude of an undisturbed link
BLOCK_DEPTH = 0.25        # a body takes about a quarter of the amplitude
MAGIC = b"MCU1"


def walker(t):
    """A smooth path that visits all four quadrants."""
    r = (ROOM / 2 - 0.55) * 0.86
    return (
        ROOM / 2 + r * math.sin(t * 0.37) * math.cos(t * 0.11),
        ROOM / 2 + r * math.sin(t * 0.23 + 1.1),
    )


def link_amp(rx, tx, person):
    a, b = NODES[rx], NODES[tx]
    amp = QUIET_AMP
    if person is not None:
        d = math.hypot(a[0] - b[0], a[1] - b[1])
        excess = (
            math.hypot(person[0] - a[0], person[1] - a[1])
            + math.hypot(person[0] - b[0], person[1] - b[1])
            - d
        )
        amp *= 1.0 - BLOCK_DEPTH * math.exp(-((excess / LAMBDA) ** 2) * 1.6)
    return amp * (1.0 + random.gauss(0, 0.004))     # a little receiver noise


def main():
    p = argparse.ArgumentParser(description="fake MeshCue nodes")
    p.add_argument("--host", default="127.0.0.1", help="hub address (default 127.0.0.1)")
    p.add_argument("--port", type=int, default=5555)
    p.add_argument("--rate", type=float, default=5.5, help="cycles per second")
    p.add_argument("--probes", type=int, default=12, help="probes per slot")
    p.add_argument("--loss", type=float, default=0.01, help="probe loss, 0..1")
    p.add_argument("--empty", action="store_true", help="no person in the room")
    p.add_argument("--still", metavar="X,Y", help="park the person at these metres")
    p.add_argument("--drop", type=int, action="append", default=[], help="node id that stays silent")
    args = p.parse_args()

    fixed = None
    if args.still:
        try:
            fixed = tuple(float(v) for v in args.still.split(","))
        except ValueError:
            sys.exit("--still wants X,Y in metres, e.g. --still 2.0,1.5")

    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    period = 1.0 / max(args.rate, 0.1)
    cycle = 0
    t0 = time.time()

    where = "empty room" if args.empty else (f"person at {fixed}" if fixed else "walker")
    print(f"sending to {args.host}:{args.port} — {where}, {args.rate:.1f} cycles/s, "
          f"{args.probes} probes/slot" + (f", nodes {args.drop} silent" if args.drop else ""))
    print("Ctrl-C to stop")

    try:
        while True:
            cycle += 1
            t = time.time() - t0
            person = None if args.empty else (fixed or walker(t))

            for rx in range(4):
                if rx in args.drop:
                    continue
                records = b""
                n = 0
                for tx in range(4):
                    if tx == rx or tx in args.drop:
                        continue
                    amps = [link_amp(rx, tx, person) for _ in range(args.probes)]
                    kept = [a for a in amps if random.random() > args.loss]
                    pkts = len(kept)
                    if pkts:
                        mean = sum(kept) / pkts
                        var = sum((a - mean) ** 2 for a in kept) / pkts
                    else:
                        mean, var = 0.0, 0.0
                    rssi = -46 - int(6 * random.random())
                    records += struct.pack("<BBbbff", tx, pkts, rssi, 0, mean, var)
                    n += 1
                pkt = MAGIC + struct.pack("<BBIB", 1, rx, cycle, n) + records
                sock.sendto(pkt, (args.host, args.port))

            if cycle % 50 == 0:
                pos = "-" if person is None else f"{person[0]:.2f},{person[1]:.2f}"
                print(f"cycle {cycle:>6}  person {pos}")
            time.sleep(period)
    except KeyboardInterrupt:
        print(f"\nstopped after {cycle} cycles")


if __name__ == "__main__":
    main()
