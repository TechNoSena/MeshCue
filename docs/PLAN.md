# MeshCue — Build Plan

Four ESP32 nodes take turns transmitting. The other three record the CSI of each frame. After every cycle, all the CSI goes to a Raspberry Pi, which turns it into a heatmap showing where a person is.

## Decisions

| Area | Choice |
|---|---|
| Nodes | 4× ESP32-WROVER-IE, **C + ESP-IDF v5.x**, based on Espressif's `esp-csi` |
| Hub | Raspberry Pi 3B, **Rust** (cross-compiled from the laptop) |
| Probe frames | ESP-NOW broadcast, one node at a time (token passing) |
| Transport to Pi | **WiFi UDP**. The Pi hosts the AP, and nodes report in a slot after each cycle |
| Localization | Radio Tomographic Imaging (RTI) first. kNN fingerprinting later as a comparison |

## Architecture

```
            ESP-NOW probes (fixed channel, e.g. ch 6)
   N0 ───────────────► N1, N2, N3   (slot 0)
   N1 ───────────────► N0, N2, N3   (slot 1)
   N2 ───────────────► ...          (slot 2)
   N3 ───────────────► ...          (slot 3)
   ── report slot: every node → UDP → Pi (192.168.4.1:5555) ──

   Pi: hostapd AP "meshcue" on the same channel
       collector → per-link features → RTI solve → heatmap (web UI)
```

- **4 nodes give 12 directed links, or 6 undirected ones.** Both directions of a link are averaged, because that cuts noise.
- The nodes stay connected to the Pi's AP (STA mode) and send ESP-NOW on that same channel. That is how one radio can both probe and report.
- The Pi's own WiFi hosts the AP, so the Pi needs a wired or USB-ethernet connection if you want SSH or internet while it runs. Another option is to SSH into it over the AP.

## Repo layout (target)

```
MeshCue/
├── docs/            PLAN.md, PROTOCOL.md, hardware/placement notes
├── firmware/
│   └── meshcue-node/    ESP-IDF project (one image; node ID set via menuconfig/NVS)
├── pi/              Cargo workspace
│   ├── crates/proto/       packet parsing (shared definitions)
│   ├── crates/core/        CSI → features → RTI image
│   ├── crates/meshcue/     binary: `record`, `replay`, `calibrate`, `run`
│   └── web/                static heatmap page (served by axum)
├── tools/           optional helper scripts (flash-all, etc.)
└── data/            recordings (git-ignored)
```

---

## Phase 0: Hardware and toolchains

**Hardware**
- [ ] **Attach 2.4 GHz antennas to every WROVER-IE before transmitting.** The -IE variant has only a U.FL connector and no PCB antenna. Transmitting without an antenna gives useless CSI and can stress the RF front end.
- [ ] Label the boards N0–N3. Note each board's MAC address (`esptool.py read_mac`).
- [ ] Plan the placement: one node in each corner of the room (or of the test area, 3×3 m to 5×5 m to start). Mount them all at the same height (~1 m) with the antennas in the same orientation.
- [ ] Power each node from a USB charger or power bank. Keep them powered from USB while you develop.

**Laptop (Debian)**
- [ ] Install ESP-IDF v5.x using Espressif's `install.sh` flow, and check which version the current `esp-csi` README pins.
- [ ] Clone `espressif/esp-csi` somewhere *outside* this repo, for reference only.
- [ ] Install Rust with `rustup`. Then either install `cross` (needs Docker/Podman), or add the target and install `gcc-aarch64-linux-gnu`.
- [ ] On the Pi, run `uname -m`. `aarch64` means the target is `aarch64-unknown-linux-gnu`. `armv7l` means `armv7-unknown-linux-gnueabihf`.

**Pi**
- [ ] Get SSH access (over ethernet for now) and run `sudo apt update && sudo apt full-upgrade`.
- [ ] Set up a deploy loop from the laptop: `cross build --release` → `scp` → run. Do this now so later phases iterate quickly.

**Done when:** `idf.py --version` works, and a Rust "hello" binary cross-compiled on the laptop runs on the Pi.

## Phase 1: CSI bring-up with Espressif's examples (2 boards)

The goal is to prove the hardware produces CSI before you write any of your own code.

- [ ] Flash `esp-csi/examples/get-started/csi_send` to N0 and `csi_recv` to N1.
- [ ] Watch N1's serial output. You should see CSI lines with RSSI and ~128 bytes of I/Q data (LLTF = 64 subcarriers).
- [ ] Walk between the two boards and watch the amplitude change. Save a few minutes of serial log to `data/phase1/`.
- [ ] Read the `wifi_csi_config_t` fields (`lltf_en`, `htltf_en`, `stbc_htltf2_en`, `ltf_merge_en`, `channel_filter_en`, `manu_scale`) and the `wifi_csi_info_t` layout: `buf`, `len`, `rx_ctrl`, `mac`.
- [ ] Confirm the byte order of the I/Q pairs in `buf` from the docs.

**Done when:** you can see the CSI amplitude change clearly when someone crosses the link.

## Phase 2: Pi as access point + UDP sink

- [ ] Set up the Pi's `wlan0` as an AP on a **fixed channel** (e.g. 6): SSID `meshcue`, WPA2, static `192.168.4.1/24` with DHCP. On Pi OS Bookworm the easiest way is `nmcli con add type wifi ifname wlan0 mode ap ...` with `ipv4.method shared`.
- [ ] Choose a channel with little traffic nearby (`sudo iw dev wlan0 scan` beforehand).
- [ ] Write the first piece of Rust: `meshcue listen`, which binds UDP `0.0.0.0:5555` and prints the source and size of each packet.
- [ ] Write a minimal node firmware that joins `meshcue` and sends "hello from N<id>" every second.

**Done when:** all 4 nodes show up in `meshcue listen`.

## Phase 3: Node firmware (round robin + CSI capture)

This is one firmware image. `NODE_ID` (0–3) and the 4 MAC addresses are set through Kconfig or NVS.

- [ ] **WiFi:** STA connected to `meshcue`, and `esp_wifi_set_ps(WIFI_PS_NONE)`. Power save wrecks CSI timing.
- [ ] **ESP-NOW:** add the broadcast peer on the AP channel.
- [ ] **CSI:** enable it, register the callback, and **keep only frames whose `mac` is one of the other 3 nodes.** This drops AP beacons and UDP traffic. Keep the callback minimal: copy into a ring buffer and return.
- [ ] **Probe frame payload:** `{magic, cycle_id:u32, tx_node:u8, seq:u8, last:u8}`.
- [ ] **Token passing:**
  - Node *i* sends K probes (start with K=10, ~2 ms apart), and the last one has `last=1`.
  - Node *i+1* starts its slot when it hears `last=1` from node *i*, or after a timeout if it missed it.
  - After N3's slot there is a **report slot**, where each node sends its buffered records for that cycle over UDP.
  - N0 is the cycle master. It starts cycle `c+1` after the report slot, and restarts if it hears nothing for ~500 ms.
- [ ] **Report packets** are ≤1400 bytes, so one node's data for a cycle is split across several datagrams (see protocol below).

**Done when:** `meshcue listen` shows complete cycles (12 links × K frames) at a steady rate. Expect ~3–8 cycles/s.

### Protocol draft (becomes `docs/PROTOCOL.md`)

All fields are little-endian.

```
Datagram header
  magic      [u8;4] = "MCUE"
  version    u8     = 1
  rx_node    u8
  cycle_id   u32
  part       u8     # index of this datagram within the cycle
  parts      u8     # total datagrams for this cycle from this node
  n_records  u8

Record (repeated n_records times)
  tx_node    u8
  seq        u8
  rssi       i8
  noise      i8
  t_us       u32    # esp_timer at receive
  csi_len    u16
  csi        [i8; csi_len]   # raw buf from wifi_csi_info_t
```

## Phase 4: Collector and recorder (Rust)

- [ ] `crates/proto`: zero-copy parsing of the format above, with unit tests against captured bytes.
- [ ] `meshcue record`: reassemble each cycle from all 4 nodes, allowing for missing parts, and append it to a binary file in `data/` along with a timestamp.
- [ ] `meshcue replay <file>`: feed a recording back through the same pipeline. **You will use this the most.** It lets you tune the processing on your laptop without re-running an experiment each time.
- [ ] Track link health: packets lost per link and cycles per second.

**Done when:** you can record 5 minutes with someone walking around and replay it.

## Phase 5: Signal processing

- [ ] Convert I/Q to amplitude per subcarrier. Drop the DC and guard subcarriers, which leaves ~52 of the 64.
- [ ] **Correct for AGC:** the ESP32's automatic gain changes scale the whole amplitude vector. Normalise each frame (e.g. divide by its mean amplitude) or use RSSI to compensate. Compare both on replayed data.
- [ ] Per undirected link, compute:
  - `atten = baseline_dB − current_dB`, averaged across subcarriers and the K frames. This picks up someone standing still.
  - `var` = short-window variance over the last ~1 s. This picks up movement.
- [ ] `meshcue calibrate`: record 30–60 s with **the room empty** and save each link's baseline mean and standard deviation.

**Done when:** a plot or printout of the 6 link values clearly shows which link someone is standing on.

## Phase 6: Localization (RTI)

- [ ] Divide the room into a grid, e.g. 0.25 m cells, giving 16×16 cells for 4×4 m.
- [ ] Build the weight matrix `W` (6 × cells) with the ellipse model: a cell belongs to link *l* if `d(tx,cell) + d(cell,rx) < d(tx,rx) + λ`. Its weight is `1/√d(tx,rx)`. λ starts at ~0.2–0.3 m.
- [ ] Precompute `Π = (WᵀW + α·CᵀC)⁻¹ Wᵀ` once with Tikhonov regularization, using `nalgebra`. Each frame then only needs `image = Π · y`, a tiny matrix-vector multiply.
- [ ] Take the peak cell as the estimated position, and smooth it over time with an EMA or a simple Kalman filter.

**Keep expectations realistic:** 6 links is very sparse for RTI. Expect roughly quadrant-level to ~0.5–1 m accuracy, not a sharp blob. That is fine for a first version.

**Done when:** the peak of the heatmap follows a person between the four quadrants reliably.

## Phase 7: Heatmap UI

- [ ] Use `axum` to serve `pi/web/index.html`, with a WebSocket that pushes the grid ~5×/s.
- [ ] Draw on a canvas: the heatmap, the 4 node positions, the 6 link lines colored by activity, and the estimated position.
- [ ] Add a status bar showing cycles/s, per-link loss, and when calibration was last done.

**Done when:** you can open `http://<pi-ip>:8080` on your phone and watch yourself move.

## Phase 8: Evaluation and improvements

- [ ] Mark 9–16 test points on the floor with tape. Record 20 s standing at each one and log the error.
- [ ] Tune λ, α, K, the smoothing, and which subcarriers to use.
- [ ] **kNN fingerprinting as a comparison:** use the same labeled recordings. The features are the 6 links × subcarrier amplitudes, and you compare this against RTI. With so few links it often does better.
- [ ] Optional stretch goals: presence detection alone (empty vs occupied), and trying HT-LTF subcarriers.
- [ ] Run the Pi service under `systemd` so it starts on boot.

---

## Risks and mitigations

| Risk | Mitigation |
|---|---|
| AGC scaling masks body attenuation | Per-frame normalisation (Phase 5). Rely on variance for movement |
| Probe and report traffic collide | Strict token and report slots. Nodes never send UDP during probe slots |
| The token is lost and the cycle stalls | Timeouts at every slot, plus a restart from the N0 master |
| Pi 3B WiFi can't keep up as AP + sink | Traffic is small (~5–10 KB/cycle per node). If needed, send per-cycle mean amplitudes instead of raw frames |
| Nearby WiFi on the same channel | Scan first, pick the quietest channel, and filter CSI by node MAC |
| Slow builds on the Pi | Always cross-compile. Never run `cargo build` on the Pi |

## Next step

Phase 0: attach the antennas, install ESP-IDF, and set up Rust cross-compilation. Then tell me what `uname -m` prints on the Pi, and I'll scaffold `firmware/` and `pi/` for the right target.
