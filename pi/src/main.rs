//! MeshCue hub: collects per-cycle reports from the ESP32 nodes over UDP and
//! serves the dashboard, which it feeds over a WebSocket.
//!
//!   meshcue --web ./web --http 0.0.0.0:8080 --udp 0.0.0.0:5555
//!
//! Options:
//!   --http ADDR      dashboard address            (default 0.0.0.0:8080)
//!   --udp ADDR       where nodes send reports     (default 0.0.0.0:5555)
//!   --web DIR        folder holding index.html    (default ./web)
//!   --record FILE    append every cycle to a CSV  (default off)
//!   --probes N       probes per slot, for the loss figure (default 12)
//!   --sensitivity F  amplitude drop -> disturbance gain (default 3.0)
//!   --smooth F       how much of each new reading to take, 1.0 = none (default 0.35)
//!   --span M         metres between adjacent nodes — MEASURE THIS (default 3.5)
//!   --lambda M       shadow width off the line of sight (default: from the span)
//!   --quiet V        below this peak the room reads as empty (default 0.08)
//!   --feature F      rssi (default) or amp — what the imaging works from
//!   --nodes LIST     which nodes are in use, e.g. 0,1,3 to run without N2
//!                    (default 0,1,2,3); at least three
//!   --layout L       square (default: nodes on the corners) or triangle
//!                    (three nodes, equilateral, --span on every side)
//!   --fingerprint P  spot fingerprints from tools/fingerprint.py: show which
//!                    trained spot the hand is on, instead of the physics model
//!   --hz N           web dashboard updates per second (default 5)
//!   --replay CSV     score a record-test.py recording offline through this
//!                    same code and exit: the fingerprint path with
//!                    --fingerprint, otherwise the physics path (use --span)
//!   --score-steps A-B  with --replay, score only these steps
//!
//! On-screen display (the Pi's own 7" panel, no browser):
//!   --ui             draw the CRT dashboard on the framebuffer
//!   --fb DEV         framebuffer device                (default /dev/fb0)
//!   --ui-fps N       frames per second                 (default 20)
//!   --ui-size WxH    force a canvas size
//!   --ui-ppm FILE    write one frame to a PPM and exit (for checking over SSH)
//!   --touch-max X,Y  pin the touch panel's range       (default learned)
//!   --no-boot-anim   skip the start-up sequence
//!   --console-graphics  silence the console completely; this also stops
//!                       Ctrl+Alt+Fn from switching consoles while it runs

mod fbdev;
mod field;
mod fingerprint;
mod gfx;
mod http;
mod hub;
mod input;
mod proto;
mod ui;
mod ws;

use std::net::UdpSocket;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use hub::Hub;

/// Civil date from a day number since 1970-01-01 (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as i64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// When this binary was built, read off the executable itself. Printed at
/// startup so "is the Pi running the version I just copied over?" is a
/// question you answer by reading, rather than by assuming.
fn build_stamp() -> String {
    let secs = std::env::current_exe()
        .and_then(std::fs::metadata)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs());
    match secs {
        Some(s) => {
            let (y, mo, d) = civil_from_days((s / 86_400) as i64);
            let rem = s % 86_400;
            format!("{y:04}-{mo:02}-{d:02} {:02}:{:02}Z", rem / 3600, (rem % 3600) / 60)
        }
        None => "unknown".to_string(),
    }
}

#[cfg(test)]
mod build_stamp_tests {
    use super::civil_from_days;

    #[test]
    fn known_dates_round_trip() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));   // a leap year
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));  // its leap day
        assert_eq!(civil_from_days(20_742), (2026, 10, 16));
    }
}

type Replayed = Vec<(u64, String, u32, proto::Report)>;

/// A tools/record-test.py recording, rebuilt into whole node reports.
fn load_recording(path: &str) -> Option<Replayed> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{path}: {e}");
            return None;
        }
    };
    // t_ms,label,step,rx,cycle,tx,pkts,rssi,amp,var — one row per record
    let mut reports: Vec<(u64, String, u32, proto::Report)> = Vec::new();
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split(',').collect();
        if f.len() < 10 {
            continue;
        }
        let t: u64 = f[0].parse().unwrap_or(0);
        let rx: u8 = f[3].parse().unwrap_or(255);
        let cycle: u32 = f[4].parse().unwrap_or(0);
        let rec = proto::Record {
            tx: f[5].parse().unwrap_or(255),
            pkts: f[6].parse().unwrap_or(0),
            rssi: f[7].parse().unwrap_or(0),
            amp: f[8].parse().unwrap_or(0.0),
            var: f[9].parse().unwrap_or(0.0),
        };
        match reports.last_mut() {
            Some((lt, _, _, r)) if *lt == t && r.rx == rx && r.cycle == cycle => r.records.push(rec),
            _ => reports.push((
                t,
                f[1].to_string(),
                f[2].parse().unwrap_or(0),
                proto::Report { rx, cycle, records: vec![rec], keepalive: false },
            )),
        }
    }
    if reports.is_empty() {
        eprintln!("{path}: no reports");
        return None;
    }

    Some(reports)
}

/// Where each grid spot is, as a fraction of the node square (N0 at 0,0).
/// Spot positions as fractions of the array's bounding box — the same table
/// as tools/fingerprint.py. The last four are the triangle layout's: 40% of
/// the way from each node towards the middle, and the middle itself.
const GRID_SPOTS: [(&str, f32, f32); 13] = [
    ("TL", 0.2, 0.2), ("T", 0.5, 0.2), ("TR", 0.8, 0.2),
    ("L", 0.2, 0.5), ("C", 0.5, 0.5), ("R", 0.8, 0.5),
    ("BL", 0.2, 0.8), ("B", 0.5, 0.8), ("BR", 0.8, 0.8),
    ("N0", 0.2, 0.1333), ("N1", 0.8, 0.1333), ("N3", 0.5, 0.7333), ("MID", 0.5, 0.3333),
];

/// Replay a grid recording through the physics path — the hub feeding the same
/// Field the displays draw — and measure how far the marker lands from where
/// the hand really was. No fingerprint involved.
fn run_replay_physics(path: &str, hub_cfg: (f32, f32, hub::Feature), score: Option<(u32, u32)>) {
    let Some(reports) = load_recording(path) else { return };
    let (sensitivity, smooth, feature) = hub_cfg;
    let mut hub = Hub::new(None, 6, sensitivity);
    hub.smooth = smooth;
    hub.feature = feature;
    let mut fieldm = field::Field::new();
    let used: Vec<(&str, f32, f32)> = GRID_SPOTS
        .iter()
        .filter(|(n, _, _)| reports.iter().any(|r| r.1 == *n))
        .cloned()
        .collect();
    let base = std::time::Instant::now();
    let t0 = reports[0].0;
    let mut calibrated = false;
    let mut last_t: Option<std::time::Instant> = None;
    let mut next_sample = 0u64;
    let mut settled_from: std::collections::HashMap<u32, u64> = Default::default();
    let mut errs: Vec<(String, f32, bool)> = Vec::new();   // spot, error m, nearest-spot right
    let mut per: std::collections::BTreeMap<String, Vec<f32>> = Default::default();
    let (mut missed, mut hand_n, mut quiet_ok, mut empty_n) = (0u32, 0u32, 0u32, 0u32);
    for (t, label, step, rep) in reports {
        let now = base + Duration::from_millis(t.saturating_sub(t0));
        if !calibrated && label == "empty" && step == 1 {
            hub.start_calibration_at(now);
            calibrated = true;
        }
        if label != "moving" {
            settled_from.entry(step).or_insert(t);
        }
        hub.ingest_at(rep, now);
        let snap = hub.snapshot_at(now);
        let y: [f32; 6] = std::array::from_fn(|i| snap.links[i].atten);
        let dt = last_t.map_or(0.2, |l| now.duration_since(l).as_secs_f32());
        last_t = Some(now);
        fieldm.update(&y, dt);

        if t < next_sample {
            continue;
        }
        next_sample = t + 1000;
        if label == "moving" || score.map_or(false, |(a, b)| step < a || step > b) {
            continue;
        }
        if !settled_from.get(&step).map_or(false, |s0| t >= s0 + 2000) {
            continue;                                  // same 2 s settling as the fingerprint scores
        }
        let quiet = y.iter().cloned().fold(0.0f32, f32::max) < field::quiet_level();
        if label == "empty" {
            empty_n += 1;
            quiet_ok += quiet as u32;
            continue;
        }
        let Some(&(_, u, v)) = GRID_SPOTS.iter().find(|(n, _, _)| *n == label) else { continue };
        hand_n += 1;
        if quiet {
            missed += 1;
            continue;
        }
        let (tx, ty) = field::square_to_field(u, v);
        let (ex, ey) = fieldm.est;
        let err = (ex - tx).hypot(ey - ty);
        let nearest = used
            .iter()
            .min_by(|a, b| {
                let da = { let (x, y) = field::square_to_field(a.1, a.2); (ex - x).hypot(ey - y) };
                let db = { let (x, y) = field::square_to_field(b.1, b.2); (ex - x).hypot(ey - y) };
                da.total_cmp(&db)
            })
            .map(|s| s.0)
            .unwrap_or("");
        errs.push((label.clone(), err, nearest == label));
        per.entry(label.clone()).or_default().push(err);
    }
    let span = field::room() * (1.0 - 2.0 * 0.0625);
    let cm = |m: f32| m / span * 100.0;     // as cm on a 1 m square
    println!("replayed {path} through the physics path ({:?}), settled seconds only", feature);
    if errs.is_empty() {
        println!("  no hand-present seconds to score");
        return;
    }
    let mut e: Vec<f32> = errs.iter().map(|x| cm(x.1)).collect();
    e.sort_by(|a, b| a.total_cmp(b));
    let mean = e.iter().sum::<f32>() / e.len() as f32;
    let med = e[e.len() / 2];
    let within = |c: f32| 100.0 * e.iter().filter(|x| **x <= c).count() as f32 / e.len() as f32;
    let near = 100.0 * errs.iter().filter(|x| x.2).count() as f32 / errs.len() as f32;
    println!("  hand present: located {}/{} seconds, missed (field quiet) {missed}", hand_n - missed, hand_n);
    println!("  error, cm on a 1 m square: mean {mean:.1}  median {med:.1}  within 15 cm {:.0}%  within 25 cm {:.0}%", within(15.0), within(25.0));
    println!("  nearest marked spot is the right one: {near:.0}%  ({} spots in use)", used.len());
    for (k, v) in &per {
        let m = v.iter().map(|x| cm(*x)).sum::<f32>() / v.len() as f32;
        println!("    {k:3} mean error {m:5.1} cm  (n={})", v.len());
    }
    if empty_n > 0 {
        println!("  no hand: field quiet {quiet_ok}/{empty_n} seconds ({:.0}%)", 100.0 * quiet_ok as f32 / empty_n as f32);
    }
}

/// Push a tools/record-test.py recording through the real hub, at recorded
/// timing, and score what fingerprint mode would have shown each second.
/// This is the check that the Pi behaves like the analysis said it would.
fn run_replay(path: &str, fp: fingerprint::Fingerprint, score: Option<(u32, u32)>) {
    let Some(reports) = load_recording(path) else { return };
    let window_ms = fp.window_ms;
    let mut hub = Hub::new(None, 6, 3.0);
    hub.set_fingerprint(fp);
    let base = std::time::Instant::now();
    let t0 = reports[0].0;
    let mut calibrated = false;
    let mut last = 0u64;
    let mut tally: std::collections::BTreeMap<String, (u32, u32)> = Default::default();
    let (mut hand_ok, mut hand_n, mut none_ok, mut none_n) = (0u32, 0u32, 0u32, 0u32);
    // Second tally: only once the hand has been settled for a whole window.
    // The gap between the two is lag — the window still holding the previous
    // position just after a change — not the model getting spots wrong.
    let (mut sh_ok, mut sh_n, mut sn_ok, mut sn_n) = (0u32, 0u32, 0u32, 0u32);
    let mut settled_from: std::collections::HashMap<u32, u64> = Default::default();
    for (t, label, step, rep) in reports {
        if label != "moving" {
            settled_from.entry(step).or_insert(t);
        }
        let now = base + Duration::from_millis(t.saturating_sub(t0));
        if !calibrated && label == "empty" && step == 1 {
            hub.start_calibration_at(now);      // as if Calibrate were pressed
            calibrated = true;
        }
        hub.ingest_at(rep, now);
        if hub.fp_evals == last {
            continue;
        }
        last = hub.fp_evals;
        if label == "moving" || score.map_or(false, |(a, b)| step < a || step > b) {
            continue;
        }
        let shown = hub.fp_state.spot.map(|i| hub.spot_name(i)).unwrap_or_else(|| "empty".into());
        let ok = shown == label;
        let e = tally.entry(label.clone()).or_insert((0, 0));
        e.1 += 1;
        e.0 += ok as u32;
        let steady = settled_from.get(&step).map_or(false, |s0| t >= s0 + window_ms);
        if label == "empty" {
            none_n += 1;
            none_ok += ok as u32;
            if steady {
                sn_n += 1;
                sn_ok += ok as u32;
            }
        } else {
            hand_n += 1;
            hand_ok += ok as u32;
            if steady {
                sh_n += 1;
                sh_ok += ok as u32;
            }
        }
    }
    let pct = |a: u32, b: u32| if b == 0 { 0.0 } else { 100.0 * a as f32 / b as f32 };
    println!("replayed {path} through the hub, one sample per second");
    if let Some((a, b)) = score {
        println!("  scored steps {a}-{b} only");
    }
    println!("  hand present, right spot shown : {:5.1}%  ({hand_ok}/{hand_n})", pct(hand_ok, hand_n));
    println!("  no hand, nothing shown         : {:5.1}%  ({none_ok}/{none_n})", pct(none_ok, none_n));
    for (k, (a, b)) in &tally {
        println!("    {k:6} {:5.1}%  ({a}/{b})", pct(*a, *b));
    }
    println!("  once settled for a full {:.0} s window:", window_ms as f32 / 1000.0);
    println!("    hand present, right spot     : {:5.1}%  ({sh_ok}/{sh_n})", pct(sh_ok, sh_n));
    println!("    no hand, nothing shown       : {:5.1}%  ({sn_ok}/{sn_n})", pct(sn_ok, sn_n));
}

/// A fingerprint trained with all four nodes still works with one missing —
/// it is matched only on the directions that remain — but a spot whose
/// pattern lived mostly on the missing board cannot be found any more. Say so
/// up front rather than let it silently never appear.
fn warn_fingerprint_coverage(fp: &fingerprint::Fingerprint) {
    if hub::active_nodes().len() == hub::N {
        return;
    }
    let mut measured = [false; fingerprint::DIRS];
    for rx in 0..hub::N {
        for tx in 0..hub::N {
            if rx != tx && hub::node_active(rx) && hub::node_active(tx) {
                measured[fingerprint::dir_index(rx, tx)] = true;
            }
        }
    }
    let k = measured.iter().filter(|m| **m).count();
    let trained = fp.noise.iter().filter(|n| **n != 1.0).count();
    if trained > k {
        println!("fingerprint was trained with more nodes than are in use; matching on the {k} directions that remain.");
        println!("re-record it with these nodes for the best result (docs/DEMO.md).");
    }
    for (i, s) in fp.spots.iter().enumerate() {
        let c = fp.coverage(i, &measured);
        if c < 0.5 {
            println!("  spot {} keeps only {:.0}% of its pattern without the missing node \u{2014} it will be hard to find",
                     s.name, c * c * 100.0);
        }
    }
}

fn main() {
    let mut http_addr = "0.0.0.0:8080".to_string();
    let mut udp_addr = "0.0.0.0:5555".to_string();
    let mut web_dir = PathBuf::from("./web");
    let mut record: Option<String> = None;
    let mut probes: u8 = 12;
    let mut sensitivity: f32 = 3.0;
    let mut smooth: f32 = 0.35;
    let mut span: f32 = 3.5;
    let mut lambda: f32 = 0.0;      // 0 = derive from the span
    let mut quiet: f32 = 0.0;       // 0 = use the built-in threshold
    let mut feature = hub::Feature::Rssi;
    let mut fp_path: Option<String> = None;
    let mut nodes_mask: u8 = 0b1111;
    let mut triangle = false;
    let mut replay: Option<String> = None;
    let mut score_steps: Option<(u32, u32)> = None;
    let mut hz: f32 = 5.0;
    let mut want_ui = false;
    let mut fb_path = "/dev/fb0".to_string();
    let mut ui_fps: f32 = 20.0;
    let mut ui_size: Option<(usize, usize)> = None;
    let mut ui_ppm: Option<String> = None;
    let mut touch_max: Option<(i32, i32)> = None;
    let mut boot_anim = true;
    let mut console_graphics = false;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let next = |i: usize| -> String {
            args.get(i + 1).cloned().unwrap_or_else(|| {
                eprintln!("{} needs a value", args[i]);
                std::process::exit(2);
            })
        };
        match args[i].as_str() {
            "--http" => { http_addr = next(i); i += 2 }
            "--udp" => { udp_addr = next(i); i += 2 }
            "--web" => { web_dir = PathBuf::from(next(i)); i += 2 }
            "--record" => { record = Some(next(i)); i += 2 }
            "--probes" => { probes = next(i).parse().unwrap_or(12); i += 2 }
            "--sensitivity" => { sensitivity = next(i).parse().unwrap_or(3.0); i += 2 }
            "--smooth" => { smooth = next(i).parse().unwrap_or(0.35f32).clamp(0.05, 1.0); i += 2 }
            "--span" => { span = next(i).parse().unwrap_or(3.5f32); i += 2 }
            "--lambda" => { lambda = next(i).parse().unwrap_or(0.0f32); i += 2 }
            "--quiet" => { quiet = next(i).parse().unwrap_or(0.0f32); i += 2 }
            "--fingerprint" => { fp_path = Some(next(i)); i += 2 }
            "--layout" => {
                triangle = match next(i).as_str() {
                    "triangle" => true,
                    "square" => false,
                    v => {
                        eprintln!("--layout takes square or triangle, not {v}");
                        std::process::exit(2)
                    }
                };
                i += 2
            }
            "--nodes" => {
                let v = next(i);
                nodes_mask = hub::parse_nodes(&v).unwrap_or_else(|e| {
                    eprintln!("--nodes {e}");
                    std::process::exit(2)
                });
                i += 2
            }
            "--replay" => { replay = Some(next(i)); i += 2 }
            "--score-steps" => {
                let v = next(i);
                score_steps = v.split_once('-').and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)));
                i += 2
            }
            "--feature" => {
                let v = next(i);
                feature = hub::Feature::parse(&v).unwrap_or_else(|| {
                    eprintln!("--feature takes rssi or amp, not {v}");
                    std::process::exit(2)
                });
                i += 2
            }
            "--hz" => { hz = next(i).parse().unwrap_or(5.0); i += 2 }
            "--ui" => { want_ui = true; i += 1 }
            "--fb" => { fb_path = next(i); i += 2 }
            "--ui-fps" => { ui_fps = next(i).parse().unwrap_or(20.0); i += 2 }
            "--ui-size" => { ui_size = parse_pair(&next(i)).map(|(a, b)| (a as usize, b as usize)); i += 2 }
            "--ui-ppm" => { ui_ppm = Some(next(i)); want_ui = true; i += 2 }
            "--touch-max" => { touch_max = parse_pair(&next(i)); i += 2 }
            "--no-boot-anim" => { boot_anim = false; i += 1 }
            "--console-graphics" => { console_graphics = true; i += 1 }
            "-h" | "--help" => { print_help(); return }
            other => { eprintln!("unknown option {other}"); print_help(); std::process::exit(2) }
        }
    }

    // Before anything builds a Field: the cell templates are baked from this,
    // and so is the set of links that take part.
    hub::set_active(nodes_mask);
    if triangle && nodes_mask.count_ones() != 3 {
        eprintln!("--layout triangle needs exactly three nodes, e.g. --nodes 0,1,3");
        std::process::exit(2);
    }
    field::set_triangle(triangle);
    field::set_span(span);
    if lambda > 0.0 { field::set_lambda(lambda); }
    if quiet > 0.0 { field::set_quiet(quiet); }

    if let Some(path) = &replay {
        match &fp_path {
            Some(fpp) => match fingerprint::Fingerprint::load(fpp) {
                Ok(fp) => {
                    warn_fingerprint_coverage(&fp);
                    run_replay(path, fp, score_steps)
                }
                Err(e) => eprintln!("cannot use fingerprint: {e}"),
            },
            None => run_replay_physics(path, (sensitivity, smooth, feature), score_steps),
        }
        return;
    }
    println!("array span {:.2} m between adjacent nodes, field {:.2} m square",
             span, field::room());
    let in_use = hub::active_nodes();
    if in_use.len() < hub::N {
        let names: Vec<String> = in_use.iter().map(|i| format!("N{i}")).collect();
        let k = in_use.len();
        println!("running on {} nodes: {} ({} links){}", k, names.join(" "), k * (k - 1) / 2,
                 if triangle { ", equilateral triangle" } else { ", square corners" });
    }

    let hub = Arc::new(Mutex::new(Hub::new(record, probes, sensitivity)));
    hub.lock().unwrap().smooth = smooth;
    hub.lock().unwrap().feature = feature;
    println!("imaging from {:?}", feature);
    if let Some(p) = &fp_path {
        match fingerprint::Fingerprint::load(p) {
            Ok(fp) => {
                let names: Vec<&str> = fp.spots.iter().map(|s| s.name.as_str()).collect();
                println!("fingerprint mode: {} spots ({}) from {p}", names.len(), names.join(" "));
                println!("press Calibrate with no hand in the square before you start");
                warn_fingerprint_coverage(&fp);
                hub.lock().unwrap().set_fingerprint(fp);
            }
            Err(e) => {
                eprintln!("cannot use fingerprint: {e}");
                std::process::exit(2);
            }
        }
    }

    // UDP collector
    {
        let hub = hub.clone();
        let udp_addr = udp_addr.clone();
        thread::spawn(move || {
            let sock = match UdpSocket::bind(&udp_addr) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("cannot bind {udp_addr}: {e}");
                    std::process::exit(1);
                }
            };
            println!(
                "listening for node reports on {udp_addr} \u{2014} hub built {} (proto v{}, keepalive-aware)",
                build_stamp(),
                crate::proto::VERSION,
            );
            let mut buf = [0u8; 2048];
            let mut rejected: u64 = 0;
            loop {
                match sock.recv_from(&mut buf) {
                    Ok((n, from)) => match proto::parse(&buf[..n]) {
                        Some(report) => hub.lock().unwrap().ingest(report),
                        None => {
                            rejected += 1;
                            if rejected <= 3 || rejected % 500 == 0 {
                                eprintln!("ignored {n} bytes from {from} (not a MeshCue report; {rejected} so far)");
                            }
                        }
                    },
                    Err(e) => eprintln!("udp error: {e}"),
                }
            }
        });
    }

    // one status line a second, so a headless run is still readable
    {
        let hub = hub.clone();
        thread::spawn(move || loop {
            thread::sleep(Duration::from_secs(1));
            println!("{}", hub.lock().unwrap().status_line());
        });
    }

    // the on-screen dashboard owns the main thread; the web server moves to its own
    if want_ui {
        let web_hub = hub.clone();
        let cfg = http::Config {
            http: http_addr,
            udp: udp_addr.clone(),
            web_dir,
            period: Duration::from_secs_f32(1.0 / hz.max(0.5)),
        };
        thread::spawn(move || {
            if let Err(e) = http::serve(cfg, web_hub) {
                eprintln!("http server failed: {e}");
            }
        });
        ui::run(
            hub,
            ui::UiOptions {
                fb_path,
                ppm_out: ui_ppm,
                size: ui_size,
                fps: ui_fps,
                touch_max,
                crt: true,
                boot_anim,
                console_graphics,
            },
        );
        return;
    }

    let cfg = http::Config {
        http: http_addr,
        udp: udp_addr,
        web_dir,
        period: Duration::from_secs_f32(1.0 / hz.max(0.5)),
    };
    let _ = cfg.udp;
    if let Err(e) = http::serve(cfg, hub) {
        eprintln!("http server failed: {e}");
        std::process::exit(1);
    }
}

fn parse_pair(s: &str) -> Option<(i32, i32)> {
    let (a, b) = s.split_once(['x', 'X', ',', ':'])?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

fn print_help() {
    println!(
        "meshcue — MeshCue hub\n\n\
         --http ADDR      dashboard address            (default 0.0.0.0:8080)\n\
         --udp ADDR       where nodes send reports     (default 0.0.0.0:5555)\n\
         --web DIR        folder holding index.html    (default ./web)\n\
         --record FILE    append every cycle to a CSV  (default off)\n\
         --probes N       probes per slot, for loss    (default 12)\n\
         --sensitivity F  amplitude drop gain          (default 3.0)\n\
         --span M         metres between adjacent nodes (default 3.5)\n\
         --nodes LIST     nodes in use, e.g. 0,1,3     (default 0,1,2,3)\n\
         --layout L       square or triangle (3 nodes)  (default square)\n\
         --quiet V        below this the field reads empty (default 0.08)\n\
         --fingerprint P  show trained spots instead of the heat map\n\
         --replay CSV     score a recording offline and exit\n\
         --hz N           web dashboard updates per second (default 5)\n\n\
         on-screen display:\n\
         --ui             draw the CRT dashboard on the framebuffer\n\
         --fb DEV         framebuffer device            (default /dev/fb0)\n\
         --ui-fps N       frames per second             (default 20)\n\
         --ui-size WxH    force a canvas size\n\
         --ui-ppm FILE    write one frame and exit\n\
         --touch-max X,Y  pin the touch panel range\n\
         --no-boot-anim   skip the start-up sequence\n\
         --console-graphics  silence the console, but lose Ctrl+Alt+Fn"
    );
}
