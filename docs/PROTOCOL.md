# MeshCue wire formats

Two hops: ESP-NOW probes between nodes, UDP reports from each node to the Pi.
Everything is little-endian. The browser-facing format is in `DASHBOARD.md`.

## Probe (ESP-NOW broadcast, 12 bytes)

Sent by whichever node holds the slot. The other three measure CSI from it.

| Offset | Size | Field | Notes |
|---|---|---|---|
| 0 | 4 | magic | `"MCUP"` |
| 4 | 1 | version | 1 |
| 5 | 1 | tx_node | 0–3 |
| 6 | 4 | cycle | u32 |
| 10 | 1 | seq | 0 … probes−1 |
| 11 | 1 | last | 1 on the final probe of the burst |

`last = 1` is the token. The next node starts its burst 4 ms after hearing it,
and after node 3's burst every node sends its report.

## Report (UDP to the Pi, 11 + 12·n bytes)

One per node per cycle, normally 47 bytes with three records.

Header:

| Offset | Size | Field | Notes |
|---|---|---|---|
| 0 | 4 | magic | `"MCU1"` |
| 4 | 1 | version | 1 |
| 5 | 1 | rx_node | the node that measured |
| 6 | 4 | cycle | u32 |
| 10 | 1 | n_rec | normally 3 |

Record, repeated `n_rec` times:

| Offset | Size | Field | Notes |
|---|---|---|---|
| 0 | 1 | tx_node | who transmitted |
| 1 | 1 | pkts | probes actually captured in that slot |
| 2 | 1 | rssi | i8, mean dBm |
| 3 | 1 | flags | reserved, 0 |
| 4 | 4 | amp | f32, mean CSI amplitude |
| 8 | 4 | var | f32, variance of the per-probe amplitude |

### How `amp` is computed

For each captured probe the node takes `sqrt(re² + im²)` for every usable LLTF
subcarrier and averages them. Subcarrier 0 (DC) and 27–37 (guard band) are
skipped, and the first two are skipped when `first_word_invalid` is set — that
leaves about 52 of the 64. `amp` is the mean of those per-probe values across the
slot, and `var` their variance, which is what picks up movement rather than
presence.

**Twelve directed links, six physical ones.** Node A measuring B is not the same
measurement as B measuring A, so the hub averages the two directions. That halves
the noise and papers over one node having a worse antenna position than another.

### Known weakness: AGC

The ESP32 changes its receive gain automatically, which scales the whole
amplitude vector. A gain step looks exactly like someone walking through the
link. The `rssi` field is in the record so this can be compensated later; right
now nothing does, which is the main reason real data will be noisier than the
simulator. Phase 5 in `PLAN.md` is where that gets handled.

## Timing

With the defaults (12 probes, 3 ms apart):

```
slot    36 ms   ×4 nodes = 144 ms
report   ~0 ms  (one UDP datagram per node)
guard    12 ms
                 ≈ 180 ms per cycle  →  about 5.5 cycles/s
```

Node 0 is the master: it starts each cycle and, if it hears nothing for 500 ms,
starts a fresh one. Any other node that misses the token simply waits for the
next cycle, so a dropped packet costs one cycle rather than stalling the mesh.
