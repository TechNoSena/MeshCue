#!/usr/bin/env python3
"""
Build a spot fingerprint from a guided recording, for the hub's --fingerprint.

    python3 tools/record-test.py --grid --spots TL,TR,L,C,R --passes 3
    python3 tools/fingerprint.py data/test-<time>.csv

Writes data/fingerprint.txt and prints how well the spots separate. By default
the first pass is treated as warm-up and left out: on the validation recording
it scored 72% held out against 90-100% for the others, which looked like the
hand placement settling in.

    --use 2,3        build only from these passes
    --drop L         leave a spot out (comma-separate several) — for one that
                     will not separate reliably, without recording again
    --use all        use every pass, warm-up included
    -o FILE          write somewhere else
"""

import argparse
import collections
import csv
import math
import os
import statistics as st
import sys

DIRS = [(rx, tx) for rx in range(4) for tx in range(4) if rx != tx]   # matches fingerprint.rs
# Fractions of the array's bounding box, N0 at 0,0 — the hub's GRID_SPOTS.
# N0/N1/N3/MID are the triangle layout's (hub --layout triangle).
POS = {"TL": (.2, .2), "T": (.5, .2), "TR": (.8, .2), "L": (.2, .5), "C": (.5, .5),
       "R": (.8, .5), "BL": (.2, .8), "B": (.5, .8), "BR": (.8, .8),
       "N0": (.2, .1333), "N1": (.8, .1333), "N3": (.5, .7333), "MID": (.5, .3333)}
WINDOW_MS = 2000

# Tuned by replaying a real recording through the actual hub (meshcue --replay),
# trained on one pass and scored on another it never saw. Settled: right spot
# 81-93%, no hand 100%. Drift tracking of 0.3 — the first choice — let the
# baseline swallow a weak spot judged "no hand"; 0.1 fixed that. Change these
# only with a recording and the replay to check on.
SETTINGS = dict(on=3.5, off=2.7, look=0.5, track_absent=0.1, track_present=0.01)


def load(path):
    E, lab = collections.defaultdict(list), {}
    for r in csv.DictReader(open(path)):
        if int(r["pkts"]) == 0 or r["label"] == "moving":
            continue
        s = int(r["step"])
        lab[s] = r["label"]
        E[s].append((int(r["t_ms"]), DIRS.index((int(r["rx"]), int(r["tx"]))), int(r["rssi"])))
    return E, lab


def vec(evs):
    v = [[] for _ in DIRS]
    for _, d, rs in evs:
        v[d].append(rs)
    return [st.mean(x) if x else None for x in v]


def windows(evs, w):
    evs = sorted(evs)
    out, t = [], evs[0][0]
    while t + w <= evs[-1][0]:
        c = [e for e in evs if t <= e[0] < t + w]
        if len(c) >= 8:
            out.append(c)
        t += w // 2
    return out


def cos(a, b):
    na, nb = math.sqrt(sum(x * x for x in a)), math.sqrt(sum(x * x for x in b))
    return sum(x * y for x, y in zip(a, b)) / (na * nb) if na and nb else 0.0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("recording")
    ap.add_argument("--use", default="", help="passes to build from, e.g. 2,3 or all")
    ap.add_argument("--drop", default="", help="spots to leave out, e.g. L or L,R")
    ap.add_argument("-o", "--out", default="")
    args = ap.parse_args()

    E, lab = load(args.recording)
    steps = sorted(E)

    # Passes: a new pass starts when a spot repeats.
    passes, seen = [], set()
    for s in steps:
        l = lab[s]
        if l == "empty" or l not in POS:
            continue
        if not passes or l in seen:
            passes.append({})
            seen = set()
        passes[-1][l] = s
        seen.add(l)
    if not passes:
        sys.exit("no spot steps found — was this recorded with --grid?")
    dropped = {x.strip().upper() for x in args.drop.split(",") if x.strip()}
    spots = [k for k in POS if any(k in p for p in passes) and k not in dropped]
    if len(spots) < 2:
        sys.exit("need at least two spots left after --drop")

    if args.use == "all":
        use = list(range(len(passes)))
    elif args.use:
        use = [int(x) - 1 for x in args.use.split(",")]
    else:
        use = list(range(1, len(passes))) if len(passes) > 1 else [0]

    def neighbours(s):
        return [e for x in (s - 1, s + 1) if lab.get(x) == "empty" for e in E[x]]

    def drop(s, evs):
        b, v = vec(neighbours(s)), vec(evs)
        return [(bb - vv) if bb is not None and vv is not None else 0.0 for bb, vv in zip(b, v)]

    # Noise: how much each direction's 1 s mean wanders with nobody there.
    noise = []
    for i in range(len(DIRS)):
        vals = [vec(c)[i] for s in steps if lab[s] == "empty"
                for c in windows(E[s], 1000) if vec(c)[i] is not None]
        noise.append(max(st.pstdev(vals), 0.5) if len(vals) > 3 else 1.0)
    nz = lambda x: [a / n for a, n in zip(x, noise)]

    def template(pass_ids):
        out = {}
        for k in spots:
            ws = [nz(drop(p[k], c)) for i in pass_ids for p in [passes[i]] if k in p
                  for c in windows(E[p[k]], WINDOW_MS)]
            if ws:
                out[k] = [st.mean(v) for v in zip(*ws)]
        return out

    tmpl = template(use)
    missing = [k for k in spots if k not in tmpl]
    if missing:
        sys.exit(f"no usable data for spot(s) {missing} in the chosen passes")

    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    out = args.out or os.path.join(root, "data", "fingerprint.txt")
    with open(out, "w") as f:
        f.write(f"# MeshCue fingerprint from {os.path.basename(args.recording)}, "
                f"passes {','.join(str(i + 1) for i in use)} of {len(passes)}\n")
        f.write("# directions, rx-major: " + " ".join(f"{rx}<{tx}" for rx, tx in DIRS) + "\n")
        f.write(f"window_ms {WINDOW_MS}\n")
        for k, v in SETTINGS.items():
            f.write(f"{k} {v}\n")
        f.write("noise " + " ".join(f"{n:.3f}" for n in noise) + "\n")
        for k in spots:
            u, v = POS[k]
            f.write(f"spot {k} {u:.2f} {v:.2f} " + " ".join(f"{x:.4f}" for x in tmpl[k]) + "\n")

    print(f"wrote {out}")
    print(f"  {len(spots)} spots: {' '.join(spots)}")
    print(f"  built from pass(es) {', '.join(str(i + 1) for i in use)} of {len(passes)}"
          + ("  (pass 1 left out as warm-up)" if 0 not in use and len(passes) > 1 else ""))

    # Self-check: if there is more than one pass to learn from, hold each out
    # in turn. This is the number to look at before a demo.
    if len(use) >= 2:
        res = []
        for held in use:
            tm = template([i for i in use if i != held])
            for k in spots:
                if k in passes[held]:
                    s = passes[held][k]
                    for c in windows(E[s], WINDOW_MS):
                        x = nz(drop(s, c))
                        res.append((k, max(tm, key=lambda q: cos(x, tm[q]))))
        if res:
            conf = collections.defaultdict(collections.Counter)
            for a, b in res:
                conf[a][b] += 1
            acc = sum(a == b for a, b in res) / len(res)
            print(f"\n  self-check, each pass held out in turn: {100 * acc:.0f}% of 2 s windows right")
            for k in spots:
                n = sum(conf[k].values())
                wrong = {q: c for q, c in conf[k].items() if q != k}
                print(f"    {k:3s} {100 * conf[k][k] / n:4.0f}%" + (f"   confused with {wrong}" if wrong else ""))
            if acc < 0.85:
                print("\n  Below 85%. Consider dropping the weakest spot, or recalibrating with a")
                print("  steadier hand placement — straight down from above, same spot each time.")
    else:
        print("\n  (only one pass used, so no self-check — record --passes 3 for one)")


if __name__ == "__main__":
    main()
