//! Shared state: raw per-direction measurements in, dashboard frames out.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU8, Ordering};
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::fingerprint::{dir_index, Fingerprint, DIRS};
use crate::proto::Report;

pub const N: usize = 4;
/// Undirected links, in the order the dashboard expects.
pub const LINKS: [(usize, usize); 6] = [(0, 1), (0, 2), (0, 3), (1, 2), (1, 3), (2, 3)];

/// Which of the four nodes are in use, one bit per node. All four by default;
/// `--nodes 0,1,3` runs the array without N2. Everything that combines links —
/// the field, the loss figure, both displays — reads this, so a dead board is
/// left out rather than read as a perfectly clear link (which would rule out
/// every cell it crosses and drag the estimate away from it).
static ACTIVE: AtomicU8 = AtomicU8::new(0b1111);

pub fn set_active(mask: u8) {
    ACTIVE.store(mask & 0b1111, Ordering::Relaxed);
}

pub fn node_active(id: usize) -> bool {
    id < N && (ACTIVE.load(Ordering::Relaxed) >> id) & 1 == 1
}

/// Link `i` of LINKS is usable only if both of its ends are.
pub fn link_active(i: usize) -> bool {
    let (a, b) = LINKS[i];
    node_active(a) && node_active(b)
}

pub fn active_nodes() -> Vec<usize> {
    (0..N).filter(|i| node_active(*i)).collect()
}

/// "0,1,3" or "013" -> bit mask. Needs at least three nodes: two give one
/// link, which says how much is in the way but nothing about where.
pub fn parse_nodes(s: &str) -> Result<u8, String> {
    let mut mask = 0u8;
    for c in s.chars().filter(|c| !matches!(c, ',' | ' ' | 'n' | 'N')) {
        match c.to_digit(10) {
            Some(d) if (d as usize) < N => mask |= 1 << d,
            _ => return Err(format!("'{s}': node ids are 0 to {}", N - 1)),
        }
    }
    if mask.count_ones() < 3 {
        return Err(format!("'{s}': need at least three nodes"));
    }
    Ok(mask)
}

const STALE: Duration = Duration::from_millis(2500);
/// A transmitter not heard by anyone for this long is not expected to be, and
/// its directions stop counting as lost. Old node firmware with N2 gone leaves
/// N3 listening but never transmitting; without this every link to N3 would
/// read 50% loss forever.
const TX_EXPECTED: Duration = Duration::from_secs(10);
const AUTO_BASELINE_AFTER: Duration = Duration::from_secs(8);
const CAL_SECS: u64 = 10;

#[derive(Clone, Copy)]
struct Dir {
    amp: f32,
    var: f32,
    pkts: u8,
    rssi: i8,
    at: Instant,
}


/// What both dashboards read: six undirected links and four nodes.
#[derive(Clone, Copy, Default)]
pub struct LinkView {
    pub atten: f32,
    pub var: f32,
    pub loss: f32,
    /// both ends in use (see set_active); an unused link reads all zeros
    pub on: bool,
}

#[derive(Clone, Copy, Default)]
pub struct NodeView {
    /// in use (see set_active)
    pub on: bool,
    pub online: bool,
    pub pps: i64,
    pub rssi: i32,
}

/// What fingerprint mode currently says, for both displays.
#[derive(Clone, Debug)]
pub struct FpView {
    pub present: bool,
    pub name: String,
    /// position in the node square, 0..1 (N0 at 0,0)
    pub u: f32,
    pub v: f32,
    /// shape match with the best spot, and its lead over the runner-up
    pub score: f32,
    pub margin: f32,
    /// size of the change, noise units
    pub size: f32,
}

#[derive(Clone, Default, Debug)]
pub struct FpState {
    pub present: bool,
    pub spot: Option<usize>,
    pub score: f32,
    pub margin: f32,
    pub size: f32,
}

#[derive(Clone)]
pub struct Snapshot {
    pub cycle: u32,
    pub rate: f32,
    pub loss: f32,
    pub baseline_age: Option<f32>,
    pub calibrating: bool,
    pub links: [LinkView; 6],
    pub nodes: [NodeView; N],
    /// Some only when a fingerprint is loaded
    pub fp: Option<FpView>,
}

/// Which per-link number the imaging works from.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Feature {
    /// Received signal strength, converted to linear amplitude. The default,
    /// on measured evidence: on these boards RSSI jitters 1-2 dB with the room
    /// empty and drops where a hand actually is.
    Rssi,
    /// Mean CSI amplitude across subcarriers. Kept for comparison only. The
    /// ESP32's gain control rescales every packet before CSI is computed, so
    /// with the room empty this swung 25-46% between reports and was
    /// uncorrelated, or negatively correlated, with received power. A hand
    /// produced no visible change in it at any position tested.
    CsiAmp,
}

impl Feature {
    pub fn parse(s: &str) -> Option<Feature> {
        match s {
            "rssi" => Some(Feature::Rssi),
            "amp" | "csi" => Some(Feature::CsiAmp),
            _ => None,
        }
    }
}

pub struct Hub {
    /// dir[rx][tx] — what node `rx` measured on probes from node `tx`
    dir: [[Option<Dir>; N]; N],
    base: [[f32; N]; N],
    cal_until: Option<Instant>,
    cal_sum: [[f64; N]; N],
    cal_n: [[u32; N]; N],
    baseline_at: Option<Instant>,
    auto_tried: bool,
    pub cycle: u32,
    cycle_times: VecDeque<Instant>,
    node_seen: [Option<Instant>; N],
    /// last time anyone measured a probe from this node
    tx_seen: [Option<Instant>; N],
    /// fill[rx][tx] — rolling share of recent cycles that carried a real
    /// measurement for this direction. The radio yields roughly one CSI per
    /// burst, so a link legitimately goes quiet for whole cycles; this is what
    /// "loss" should mean, rather than probes that never produce CSI.
    fill: [[f32; N]; N],
    /// how much of a new reading to take, 1.0 = no smoothing
    pub smooth: f32,
    /// what the imaging is computed from
    pub feature: Feature,
    /// Fingerprint mode. Works from raw per-report RSSI over a short window —
    /// not the smoothed, held values the physics view uses — because that is
    /// exactly what the model was trained and validated on.
    fp: Option<Fingerprint>,
    rssi_win: Vec<VecDeque<(Instant, f32)>>,
    fp_base: [Option<f32>; DIRS],
    cal_rssi_sum: [f64; DIRS],
    cal_rssi_n: [u32; DIRS],
    pub fp_state: FpState,
    fp_last_eval: Option<Instant>,
    /// bumps once per fingerprint evaluation, so a replay can sample each one
    pub fp_evals: u64,
    /// Retained for the recording format; loss no longer derives from it.
    #[allow(dead_code)]
    probes_per_slot: f32,
    /// how strongly a drop in amplitude maps to "disturbed"
    sensitivity: f32,
    started: Instant,
    record: Option<BufWriter<File>>,
    last_recorded: u32,
}

impl Hub {
    pub fn new(record_path: Option<String>, probes_per_slot: u8, sensitivity: f32) -> Hub {
        let record = record_path.and_then(|p| {
            match OpenOptions::new().create(true).append(true).open(&p) {
                Ok(f) => {
                    let mut w = BufWriter::new(f);
                    let _ = writeln!(
                        w,
                        "unix_ms,cycle,{}",
                        (0..N)
                            .flat_map(|rx| (0..N).filter(move |tx| *tx != rx).map(move |tx| format!(
                                "amp_{rx}_{tx},var_{rx}_{tx},pkts_{rx}_{tx}"
                            )))
                            .collect::<Vec<_>>()
                            .join(",")
                    );
                    eprintln!("recording to {p}");
                    Some(w)
                }
                Err(e) => {
                    eprintln!("could not open {p} for recording: {e}");
                    None
                }
            }
        });
        Hub {
            dir: [[None; N]; N],
            base: [[0.0; N]; N],
            cal_until: None,
            cal_sum: [[0.0; N]; N],
            cal_n: [[0; N]; N],
            baseline_at: None,
            auto_tried: false,
            cycle: 0,
            cycle_times: VecDeque::new(),
            node_seen: [None; N],
            tx_seen: [None; N],
            fill: [[0.0; N]; N],
            smooth: 0.35,
            feature: Feature::Rssi,
            fp: None,
            rssi_win: (0..DIRS).map(|_| VecDeque::new()).collect(),
            fp_base: [None; DIRS],
            cal_rssi_sum: [0.0; DIRS],
            cal_rssi_n: [0; DIRS],
            fp_state: FpState::default(),
            fp_last_eval: None,
            fp_evals: 0,
            probes_per_slot: probes_per_slot as f32,
            sensitivity,
            started: Instant::now(),
            record: None.or(record),
            last_recorded: u32::MAX,
        }
    }

    pub fn ingest(&mut self, r: Report) {
        self.ingest_at(r, Instant::now());
    }

    /// The same, at a given moment — so a recording can be replayed through
    /// the real hub code at recorded timing, not just at wall-clock pace.
    pub fn ingest_at(&mut self, r: Report, now: Instant) {
        let rx = r.rx as usize;
        // A node left out with --nodes is ignored entirely, even if it comes
        // back to life: the model was set up without it.
        if !node_active(rx) {
            return;
        }
        self.node_seen[rx] = Some(now);

        // A keepalive says only "still here". Letting it past this point would
        // advance the cycle counter and, with no records, quietly age out every
        // link the node had measured.
        if r.keepalive {
            return;
        }

        // Count a cycle only when the mesh moves forward. A node that lost the
        // token keeps reporting its last cycle number as a keepalive, and `!=`
        // counted every one of those as a fresh cycle — inflating the rate
        // precisely when the mesh was in trouble. A large jump either way means
        // a node restarted, so resync to it.
        if r.cycle > self.cycle || r.cycle.abs_diff(self.cycle) > 64 {
            self.cycle = r.cycle;
            self.cycle_times.push_back(now);
            while self.cycle_times.len() > 40 {
                self.cycle_times.pop_front();
            }
            self.write_record(now);
        }

        let mut got = [false; N];
        for rec in r.records {
            let tx = rec.tx as usize;
            if tx >= N || !node_active(tx) {
                continue;
            }

            // No CSI for this link this cycle. Keeping the previous reading is
            // the honest thing: overwriting it with zero amplitude made the
            // link's attenuation collapse to nothing for that frame, so the
            // field flickered on and off at roughly half the cycle rate and
            // the position estimate wandered whenever it blinked out.
            if rec.pkts == 0 || rec.amp <= 0.0 {
                continue;
            }
            got[tx] = true;
            self.tx_seen[tx] = Some(now);

            let d = dir_index(rx, tx);
            self.rssi_win[d].push_back((now, rec.rssi as f32));
            if let Some(until) = self.cal_until {
                if now < until {
                    self.cal_rssi_sum[d] += rec.rssi as f64;
                    self.cal_rssi_n[d] += 1;
                }
            }

            // RSSI is in dB; take it to linear amplitude so it flows through
            // exactly the path CSI amplitude did — baseline, hold, smoothing,
            // attenuation all unchanged. A 3 dB drop reads as a 29% fall.
            let val = match self.feature {
                Feature::Rssi => 10f32.powf(rec.rssi as f32 / 20.0) * 1000.0,
                Feature::CsiAmp => rec.amp,
            };

            // Ease into the new value. At ~1.4 frames a second a single odd
            // reading is otherwise the whole picture for most of a second.
            let amp = match self.dir[rx][tx] {
                Some(p) if p.amp > 0.0 && now.duration_since(p.at) < STALE => {
                    p.amp + (val - p.amp) * self.smooth
                }
                _ => val,
            };

            self.dir[rx][tx] = Some(Dir {
                amp,
                var: rec.var,
                pkts: rec.pkts,
                rssi: rec.rssi,
                at: now,
            });
            if rec.pkts > 0 && val > 0.0 {
                if let Some(until) = self.cal_until {
                    if now < until {
                        self.cal_sum[rx][tx] += val as f64;
                        self.cal_n[rx][tx] += 1;
                    }
                }
            }
        }

        // Fill rate, counted over every link this node should have measured —
        // including the ones that said nothing, which is the point.
        for tx in 0..N {
            if tx == rx || !node_active(tx) {
                continue;
            }
            let hit = if got[tx] { 1.0 } else { 0.0 };
            self.fill[rx][tx] += (hit - self.fill[rx][tx]) * 0.15;
        }

        self.finish_calibration_if_due(now);
        self.auto_baseline(now);
        self.eval_fingerprint(now);
    }

    pub fn set_fingerprint(&mut self, fp: Fingerprint) {
        self.fp = Some(fp);
    }

    pub fn spot_name(&self, i: usize) -> String {
        self.fp.as_ref().map(|f| f.spots[i].name.clone()).unwrap_or_default()
    }

    /// Once a second: mean RSSI per direction over the window, drop against the
    /// baseline, weigh by noise, match by shape. Every constant here is the one
    /// the offline simulation validated on a real recording.
    fn eval_fingerprint(&mut self, now: Instant) {
        let Some(fp) = self.fp.take() else { return };
        let due = self.fp_last_eval.map_or(true, |t| now.duration_since(t) >= Duration::from_millis(1000));
        if due {
            self.fp_last_eval = Some(now);
            self.fp_evals += 1;
            let win = Duration::from_millis(fp.window_ms);
            let mut mean = [None; DIRS];
            for d in 0..DIRS {
                let q = &mut self.rssi_win[d];
                while q.front().map_or(false, |(t, _)| now.duration_since(*t) > win) {
                    q.pop_front();
                }
                if !q.is_empty() {
                    mean[d] = Some(q.iter().map(|(_, r)| *r).sum::<f32>() / q.len() as f32);
                }
            }
            if self.fp_base.iter().any(|b| b.is_some()) {
                let drop: [f32; DIRS] = std::array::from_fn(|d| match (self.fp_base[d], mean[d]) {
                    (Some(b), Some(m)) => b - m,
                    _ => 0.0,
                });
                // Match only on directions measured right now. A missing board
                // (or one that listens but never transmits) leaves holes, and
                // a template still holding values there would be penalised for
                // a difference that is really just absence.
                let measured: [bool; DIRS] =
                    std::array::from_fn(|d| self.fp_base[d].is_some() && mean[d].is_some());
                let x = fp.weigh(&drop);
                let size = x.iter().map(|v| v * v).sum::<f32>().sqrt();
                let (best, score, second) = fp.classify(&x, &measured);

                // Presence needs both a big enough change AND one shaped like a
                // trained spot. Size alone let slow drift look like a hand, and
                // once "present" the baseline stopped tracking — it locked up.
                let looks = score >= fp.look;
                let present = if self.fp_state.present {
                    size > fp.off && looks
                } else {
                    size > fp.on && looks
                };

                // Track drift: fast with no hand, very slow with one, never zero.
                let a = if present { fp.track_present } else { fp.track_absent };
                for d in 0..DIRS {
                    if let (Some(b), Some(m)) = (self.fp_base[d], mean[d]) {
                        self.fp_base[d] = Some(b + (m - b) * a);
                    }
                }
                self.fp_state = FpState {
                    present,
                    spot: if present { Some(best) } else { None },
                    score,
                    margin: score - second,
                    size,
                };
            }
        }
        self.fp = Some(fp);
    }

    pub fn start_calibration(&mut self) {
        self.start_calibration_at(Instant::now());
    }

    pub fn start_calibration_at(&mut self, now: Instant) {
        self.cal_until = Some(now + Duration::from_secs(CAL_SECS));
        self.cal_sum = [[0.0; N]; N];
        self.cal_n = [[0; N]; N];
        self.cal_rssi_sum = [0.0; DIRS];
        self.cal_rssi_n = [0; DIRS];
        eprintln!("calibrating for {CAL_SECS}s — keep the room empty");
    }

    fn finish_calibration_if_due(&mut self, now: Instant) {
        let Some(until) = self.cal_until else { return };
        if now < until {
            return;
        }
        self.cal_until = None;
        let mut taken = 0;
        for rx in 0..N {
            for tx in 0..N {
                if self.cal_n[rx][tx] >= 3 {
                    self.base[rx][tx] = (self.cal_sum[rx][tx] / self.cal_n[rx][tx] as f64) as f32;
                    taken += 1;
                }
            }
        }
        for d in 0..DIRS {
            if self.cal_rssi_n[d] >= 3 {
                self.fp_base[d] = Some((self.cal_rssi_sum[d] / self.cal_rssi_n[d] as f64) as f32);
            }
        }
        if taken > 0 {
            self.baseline_at = Some(now);
            let k = active_nodes().len();
            eprintln!("baseline stored for {taken}/{} directions", k * (k - 1));
        } else {
            eprintln!("calibration got no usable data — are the nodes reporting?");
        }
    }

    /// First run with no baseline: assume the room is empty and take one.
    fn auto_baseline(&mut self, now: Instant) {
        if self.auto_tried || self.baseline_at.is_some() || self.cal_until.is_some() {
            return;
        }
        if now.duration_since(self.started) < AUTO_BASELINE_AFTER {
            return;
        }
        self.auto_tried = true;
        eprintln!("no baseline yet — taking one now, assuming the room is empty");
        self.start_calibration_at(now);
    }

    fn rate(&self) -> f32 {
        if self.cycle_times.len() < 2 {
            return 0.0;
        }
        let span = self
            .cycle_times
            .back()
            .unwrap()
            .duration_since(*self.cycle_times.front().unwrap())
            .as_secs_f32();
        if span <= 0.0 {
            0.0
        } else {
            (self.cycle_times.len() - 1) as f32 / span
        }
    }

    fn fresh(&self, rx: usize, tx: usize, now: Instant) -> Option<Dir> {
        self.dir[rx][tx].filter(|d| now.duration_since(d.at) < STALE)
    }

    /// Attenuation of one direction against its baseline, 0..1.
    fn atten_dir(&self, d: &Dir, base: f32) -> Option<f32> {
        if base <= 0.0 || d.pkts == 0 || d.amp <= 0.0 {
            return None;
        }
        Some((((base - d.amp) / base) * self.sensitivity).clamp(0.0, 1.0))
    }

    fn var_dir(&self, d: &Dir, base: f32) -> Option<f32> {
        if base <= 0.0 || d.pkts == 0 {
            return None;
        }
        Some(((d.var.max(0.0).sqrt() / base) * self.sensitivity).clamp(0.0, 1.0))
    }

    fn write_record(&mut self, _now: Instant) {
        if self.record.is_none() || self.cycle == self.last_recorded {
            return;
        }
        self.last_recorded = self.cycle;
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let mut line = format!("{ms},{}", self.cycle);
        for rx in 0..N {
            for tx in 0..N {
                if tx == rx {
                    continue;
                }
                match self.dir[rx][tx] {
                    Some(d) => line.push_str(&format!(",{:.3},{:.5},{}", d.amp, d.var, d.pkts)),
                    None => line.push_str(",,,0"),
                }
            }
        }
        if let Some(w) = self.record.as_mut() {
            let _ = writeln!(w, "{line}");
            let _ = w.flush();
        }
    }

    /// Everything a display needs, computed once.
    pub fn snapshot(&self) -> Snapshot {
        self.snapshot_at(Instant::now())
    }

    /// The same, as of a given moment — for replaying recordings, where the
    /// wall clock would make every link look fresh forever.
    pub fn snapshot_at(&self, now: Instant) -> Snapshot {
        let rate = self.rate();

        let mut links = [LinkView::default(); 6];
        for (i, (a, b)) in LINKS.iter().enumerate() {
            if !link_active(i) {
                continue;               // stays LinkView::default(): off, all zeros
            }
            let mut atten = Vec::new();
            let mut varr = Vec::new();
            let mut loss = Vec::new();
            for (rx, tx) in [(*a, *b), (*b, *a)] {
                // expected only if the transmitter is being heard AND the receiver
                // is reporting at all — a node that sends probes but no reports
                // (old firmware in a three-node array) is not a lost link
                let recent = |t: Option<Instant>| t.map_or(false, |t| now.duration_since(t) < TX_EXPECTED);
                let expected = recent(self.tx_seen[tx]) && recent(self.node_seen[rx]);
                if let Some(d) = self.fresh(rx, tx, now) {
                    if let Some(v) = self.atten_dir(&d, self.base[rx][tx]) {
                        atten.push(v);
                    }
                    if let Some(v) = self.var_dir(&d, self.base[rx][tx]) {
                        varr.push(v);
                    }
                    let _ = d;
                    loss.push((1.0 - self.fill[rx][tx]).clamp(0.0, 1.0));
                } else if expected {
                    loss.push(1.0);
                }
            }
            let mean = |v: &Vec<f32>| if v.is_empty() { 0.0 } else { v.iter().sum::<f32>() / v.len() as f32 };
            links[i] = LinkView {
                atten: mean(&atten),
                var: mean(&varr),
                // nothing expected and nothing heard: the link is simply down
                loss: if loss.is_empty() { 1.0 } else { mean(&loss) },
                on: true,
            };
        }

        let mut nodes = [NodeView::default(); N];
        for id in 0..N {
            // Alive if it reports, or if others are hearing its probes. With old
            // firmware and a node missing, a board can transmit every cycle yet
            // never get its own report out; it is working, not offline.
            let online = self.node_seen[id].map_or(false, |t| now.duration_since(t) < STALE)
                || self.tx_seen[id].map_or(false, |t| now.duration_since(t) < STALE);
            let got: u32 = (0..N)
                .filter(|tx| *tx != id)
                .filter_map(|tx| self.fresh(id, tx, now).map(|d| d.pkts as u32))
                .sum();
            let rssi: Vec<i32> = (0..N)
                .filter(|tx| *tx != id)
                .filter_map(|tx| self.fresh(id, tx, now).map(|d| d.rssi as i32))
                .collect();
            nodes[id] = NodeView {
                on: node_active(id),
                online,
                pps: (got as f32 * rate).round() as i64,
                rssi: if rssi.is_empty() { 0 } else { rssi.iter().sum::<i32>() / rssi.len() as i32 },
            };
        }

        let on: Vec<&LinkView> = links.iter().filter(|l| l.on).collect();
        let loss = on.iter().map(|l| l.loss).sum::<f32>() / on.len().max(1) as f32 * 100.0;

        Snapshot {
            cycle: self.cycle,
            rate,
            loss,
            baseline_age: self.baseline_at.map(|t| now.duration_since(t).as_secs_f32()),
            calibrating: self.cal_until.is_some(),
            links,
            nodes,
            fp: self.fp.as_ref().map(|fp| {
                let st = &self.fp_state;
                let (name, u, v) = match st.spot {
                    Some(i) => (fp.spots[i].name.clone(), fp.spots[i].u, fp.spots[i].v),
                    None => (String::new(), 0.5, 0.5),
                };
                FpView { present: st.present, name, u, v, score: st.score, margin: st.margin, size: st.size }
            }),
        }
    }

    /// One dashboard frame. Hand-built JSON — it is a fixed, tiny shape.
    pub fn frame_json(&self) -> String {
        let s = self.snapshot();
        let links: Vec<String> = s
            .links
            .iter()
            .map(|l| format!("{{\"on\":{},\"atten\":{:.4},\"var\":{:.4},\"loss\":{:.4}}}", l.on, l.atten, l.var, l.loss))
            .collect();
        // positions too, so the browser draws the array as the hub models it —
        // square or triangle — instead of assuming a square of its own
        let pos = crate::field::nodes();
        let nodes: Vec<String> = s
            .nodes
            .iter()
            .enumerate()
            .map(|(id, n)| format!(
                "{{\"id\":{id},\"on\":{},\"online\":{},\"pps\":{},\"rssi\":{},\"x\":{:.4},\"y\":{:.4}}}",
                n.on, n.online, n.pps, n.rssi, pos[id].0, pos[id].1
            ))
            .collect();
        format!(
            "{{\"cycle\":{},\"rate\":{:.2},\"loss\":{:.2},\"room\":{:.3},\"lambda\":{:.4},\"baseline_age\":{},\"calibrating\":{},\"links\":[{}],\"nodes\":[{}],\"fp\":{}}}",
            s.cycle,
            s.rate,
            s.loss,
            crate::field::room(),
            crate::field::lambda(),
            match s.baseline_age { Some(a) => format!("{a:.0}"), None => "null".into() },
            s.calibrating,
            links.join(","),
            nodes.join(","),
            match &s.fp {
                None => "null".into(),
                Some(f) => {
                    let (x, y) = crate::field::square_to_field(f.u, f.v);
                    format!(
                        "{{\"present\":{},\"spot\":\"{}\",\"u\":{:.3},\"v\":{:.3},\"x\":{:.4},\"y\":{:.4},\"score\":{:.3},\"margin\":{:.3},\"size\":{:.2}}}",
                        f.present, f.name, f.u, f.v, x, y, f.score, f.margin, f.size
                    )
                }
            }
        )
    }

    /// One line for the console, so a headless run still shows what is happening.
    pub fn status_line(&self) -> String {
        let now = Instant::now();
        let online: Vec<String> = (0..N)
            .filter(|i| node_active(*i))
            .map(|i| {
                if self.node_seen[i].map_or(false, |t| now.duration_since(t) < STALE)
                    || self.tx_seen[i].map_or(false, |t| now.duration_since(t) < STALE)
                {
                    format!("N{i}")
                } else {
                    "--".to_string()
                }
            })
            .collect();
        format!(
            "cycle {:>7}  {:.1}/s  nodes {}  baseline {}",
            self.cycle,
            self.rate(),
            online.join(" "),
            if self.baseline_at.is_some() { "yes" } else { "no" }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::{Record, Report};

    fn report(rx: u8, cycle: u32, amps: &[(u8, f32)]) -> Report {
        Report {
            rx,
            cycle,
            keepalive: false,
            records: amps
                .iter()
                .map(|(tx, amp)| Record { tx: *tx, pkts: 12, rssi: -50, amp: *amp, var: 0.0 })
                .collect(),
        }
    }

    fn field(json: &str, key: &str) -> f64 {
        let i = json.find(key).expect("key present") + key.len() + 2;
        let rest = &json[i..];
        let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).unwrap_or(rest.len());
        rest[..end].parse().unwrap()
    }

    #[test]
    fn quiet_room_reads_zero_and_blockage_reads_high() {
        let mut hub = Hub::new(None, 12, 3.0);
        hub.smooth = 1.0;        // this test is about the attenuation maths
        hub.feature = Feature::CsiAmp;
        // two cycles of a quiet room, then a manual baseline
        for c in 1..=2 {
            hub.ingest(report(0, c, &[(1, 20.0), (2, 20.0), (3, 20.0)]));
            hub.ingest(report(1, c, &[(0, 20.0), (2, 20.0), (3, 20.0)]));
        }
        hub.start_calibration();
        for c in 3..=12 {
            hub.ingest(report(0, c, &[(1, 20.0), (2, 20.0), (3, 20.0)]));
            hub.ingest(report(1, c, &[(0, 20.0), (2, 20.0), (3, 20.0)]));
        }
        hub.cal_until = Some(Instant::now());      // force the window closed
        hub.ingest(report(0, 13, &[(1, 20.0), (2, 20.0), (3, 20.0)]));
        assert!(hub.baseline_at.is_some(), "baseline taken");

        let quiet = hub.frame_json();
        assert!(quiet.contains("\"atten\":0.0000"), "quiet room is flat: {quiet}");

        // N0 now measures a 20% drop from N1: 0.2 * sensitivity 3.0 = 0.6
        hub.ingest(report(0, 14, &[(1, 16.0), (2, 20.0), (3, 20.0)]));
        let json = hub.frame_json();
        let first = &json[json.find("\"links\"").unwrap()..];
        let atten = field(first, "\"atten\"");
        assert!(atten > 0.25 && atten < 0.35, "one direction of six blocked: {atten}");
    }

    #[test]
    fn a_cycle_with_no_csi_keeps_the_previous_reading() {
        let mut hub = Hub::new(None, 12, 3.0);
        hub.smooth = 1.0;
        hub.feature = Feature::CsiAmp;
        hub.ingest(report(0, 1, &[(1, 20.0)]));
        let before = hub.dir[0][1].expect("measured").amp;

        // the radio produced no CSI for this link this cycle
        let mut empty = report(0, 2, &[(1, 0.0)]);
        empty.records[0].pkts = 0;
        hub.ingest(empty);

        assert_eq!(hub.dir[0][1].expect("still there").amp, before,
                   "an empty cycle must not erase a measurement");
        assert!(hub.fill[0][1] < 1.0, "but it does count against the fill rate");
    }

    #[test]
    fn rssi_feature_reads_a_3db_drop_as_attenuation() {
        let mut hub = Hub::new(None, 12, 1.0);
        hub.smooth = 1.0;
        assert_eq!(hub.feature, Feature::Rssi, "RSSI is the default");
        let rep = |cycle, rssi| {
            let mut r = report(0, cycle, &[(1, 20.0)]);
            r.records[0].rssi = rssi;
            r
        };
        hub.start_calibration();
        for c in 1..=8 {
            hub.ingest(rep(c, -40));
        }
        hub.cal_until = Some(Instant::now());
        hub.ingest(rep(9, -40));
        assert!(hub.baseline_at.is_some(), "baseline taken from RSSI");
        let base = hub.base[0][1];
        hub.ingest(rep(10, -43));                 // a hand: 3 dB down
        let now_amp = hub.dir[0][1].unwrap().amp;
        let frac = (base - now_amp) / base;
        assert!((frac - 0.292).abs() < 0.01, "3 dB is a 29% fall, got {frac}");
    }

    #[test]
    fn smoothing_eases_into_a_new_reading() {
        let mut hub = Hub::new(None, 12, 3.0);
        hub.smooth = 0.5;
        hub.feature = Feature::CsiAmp;
        hub.ingest(report(0, 1, &[(1, 20.0)]));
        hub.ingest(report(0, 2, &[(1, 10.0)]));
        let amp = hub.dir[0][1].unwrap().amp;
        assert!((amp - 15.0).abs() < 0.01, "should land halfway, got {amp}");
    }

    #[test]
    fn a_keepalive_keeps_a_node_online_without_touching_its_measurements() {
        let mut hub = Hub::new(None, 12, 3.0);
        hub.feature = Feature::CsiAmp;
        hub.ingest(report(0, 1, &[(1, 20.0)]));
        let cycles = hub.cycle_times.len();
        let amp = hub.dir[0][1].expect("measured").amp;

        let mut ka = report(0, 999, &[(1, 0.0)]);
        ka.keepalive = true;
        hub.ingest(ka);

        assert_eq!(hub.cycle_times.len(), cycles, "a keepalive is not a cycle");
        assert_eq!(hub.cycle, 1, "a keepalive does not move the cycle counter");
        assert_eq!(hub.dir[0][1].expect("still there").amp, amp, "measurement untouched");
        assert!(hub.node_seen[0].is_some(), "but the node counts as alive");
    }

    #[test]
    fn a_node_repeating_a_stale_cycle_does_not_inflate_the_rate() {
        let mut hub = Hub::new(None, 12, 3.0);
        for c in 1..=5 {
            hub.ingest(report(0, c, &[(1, 20.0)]));
        }
        let five = hub.cycle_times.len();
        // N2 lost the token and keepalives its last cycle number forever
        for _ in 0..50 {
            hub.ingest(report(2, 2, &[(0, 20.0)]));
        }
        assert_eq!(hub.cycle_times.len(), five, "keepalives are not cycles");
        assert_eq!(hub.cycle, 5, "the mesh cycle does not walk backwards");
        // but a node that restarted, far from the current count, resyncs
        hub.ingest(report(0, 1, &[(1, 20.0)]));
        assert_eq!(hub.cycle, 5, "a small regression is still ignored");
        hub.ingest(report(0, 900, &[(1, 20.0)]));
        assert_eq!(hub.cycle, 900, "a big jump resyncs");
    }

    #[test]
    fn a_node_heard_transmitting_counts_as_online_even_without_reports() {
        // N1 sends probes (N0 measures them) but never gets a report out
        let mut hub = Hub::new(None, 12, 3.0);
        for c in 1..=30 {
            hub.ingest(report(0, c, &[(1, 20.0)]));
        }
        let s = hub.snapshot();
        assert!(s.nodes[1].online, "N1 is transmitting, so it is alive");
        assert!(s.links[0].loss < 0.5, "and N0-N1 is not half lost: {}", s.links[0].loss);
    }

    #[test]
    fn missing_nodes_show_as_full_loss() {
        let hub = Hub::new(None, 12, 3.0);
        let json = hub.frame_json();
        assert!(json.contains("\"loss\":100.00"), "{json}");
        assert!(json.contains("\"online\":false"));
        assert!(json.contains("\"baseline_age\":null"));
    }
}
