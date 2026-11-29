# MeshCue dashboard

`pi/web/index.html` — one self-contained file. No build step, no dependencies, no browser on the Pi.

## Why this is light on the Pi

The Pi never renders anything. It serves the page once (~42 KB) and then pushes about
**six numbers per cycle** over a WebSocket, roughly 300 bytes/s at 5 Hz. Imaging and
drawing both happen in the viewer's browser on its GPU. A hosted copy of the page is at
<https://claude.ai/artifact/CwcjLDCSAd7qnpC8dJP8cY>.

Until a WebSocket connects, the page runs its own simulator (a walker crossing a 4 m room)
so the layout can be worked on before any hardware is wired up.

## What the Pi has to serve

| Route | Purpose |
|---|---|
| `GET /` | `pi/web/index.html` |
| `GET /ws` | WebSocket, one JSON frame per cycle |

Suggested crates: `axum` + `tokio-tungstenite` (axum has `ws` built in), `serde_json`.

## Frame format (Pi → browser)

```json
{
  "cycle": 10432,
  "rate": 5.1,
  "loss": 1.4,
  "links": [
    {"atten": 0.03, "var": 0.01, "loss": 0.004},
    {"atten": 0.61, "var": 0.18, "loss": 0.000}
  ],
  "nodes": [
    {"id": 0, "online": true, "pps": 49, "rssi": -47}
  ]
}
```

- `links` is always **6 entries in this fixed order**: N0–N1, N0–N2, N0–N3, N1–N2, N1–N3, N2–N3.
- `atten` is attenuation against the empty-room baseline, normalised so that ~1.0 means a
  person is standing right on that link. `var` is the short-window variance (movement).
  `loss` is that link's packet loss as a fraction.
- `loss` at the top level is a percentage, for the status bar.
- `grid` is optional. If the Pi sends `grid` as `w*h = 256` floats, the page draws it directly
  instead of solving. Leave it out and the browser does the imaging — less work for the Pi,
  and you can change the reconstruction without reflashing anything.

## Command (browser → Pi)

```json
{"cmd": "calibrate"}
```

Record the current link values as the new empty-room baseline.

## Imaging

A matched filter over a 16 × 16 grid of a 4 × 4 m room, in both dashboards and
in `pi/src/field.rs`:

- For every cell, the **forward model** says what all six links would look like
  with someone standing there: `exp(-(excess/λ)² · 1.6)` per link, where
  `excess` is how much longer the path through that cell is than the direct
  line of sight, and `λ = 0.42 m`.
- Each cell is then scored by how well its prediction explains the six measured
  values, after fitting the unknown strength of the person:
  `score = exp(-‖y − a·t‖² / 2σ²‖y‖²)` with `σ = 0.45`.
- The estimate is the best-scoring cell with parabolic sub-cell refinement,
  smoothed over time.

**Why not backprojection.** Smearing each blocked link across its own corridor
is the obvious approach and it fails here: with four corner nodes, only the two
diagonals cross the middle of the room, so one blocked link leaves a ridge with
no information about where along it the person is, and the normalisation slides
the answer into a corner. Someone at (1.0, 1.0) came out at (0.44, 0.44). The
matched filter uses the *clear* links as evidence too — a link that reads zero
rules out every cell it crosses — which pins the position down. Mean error
against the simulator went from 0.74 m to about 0.25 m.

**Confidence** is not peak brightness. It asks whether a rival cell at least 1 m
away explains the data nearly as well, scaled by how strong the disturbance is.
With four corner nodes, positions mirrored about a diagonal read almost
identically, so those report low confidence and the field shows both blobs —
the ambiguity is real and the display says so rather than picking one.

## Node geometry

Set in `index.html`, in `ROOM` and `NODES`: a 4.0 m square with nodes 0.25 m in from each
corner, N0 top-left, going clockwise. Change those to match the actual room before the
first real test.
