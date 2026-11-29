//! The on-Pi display: a cyberpunk HUD drawn straight into the framebuffer.
//! Cyan chrome, amber data, lime for healthy, magenta for blocked. Chamfered
//! frames and corner brackets rather than boxes, gradient meters, and real
//! padding everywhere. No browser, no X, no GPU — about 10 MB and a few ms
//! per frame.
//!
//! All spacing is a multiple of `s`, the text unit (one font pixel), so the
//! layout scales with the panel instead of being tuned to one screen.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::fbdev::{self, Framebuffer};
use crate::field::{hull, nodes, outside, room, Field};
use crate::gfx::{add, mix, rgb, scale, Canvas, Color};
use crate::hub::{link_active, node_active, Hub, Snapshot, LINKS};
use crate::input;

/* ---------- palette ---------- */

const BG: Color = rgb(0x04, 0x07, 0x0B);
const PANEL: Color = rgb(0x09, 0x18, 0x20); // panel ground, visible on a cheap LCD
const CHROME_DIM: Color = rgb(0x24, 0x76, 0x8C);
const CHROME: Color = rgb(0x3B, 0xB2, 0xCE);
const CYAN: Color = rgb(0x35, 0xE0, 0xFF);
const LIME: Color = rgb(0x9B, 0xFF, 0x3C);
const AMBER: Color = rgb(0xFF, 0xA7, 0x33);
const MAGENTA: Color = rgb(0xFF, 0x3D, 0x9A);
const INK: Color = rgb(0xCF, 0xEF, 0xF7);
const DIM: Color = rgb(0x86, 0xAE, 0xBE);
const RED: Color = rgb(0xFF, 0x43, 0x57);

/// Eight solid steps, lightness rising the whole way: deep teal to cream.
/// These stay flat on purpose — a gradient here would hide where a band ends.
const BANDS: [Color; 8] = [
    rgb(0x09, 0x22, 0x2B),
    rgb(0x08, 0x3A, 0x45),
    rgb(0x07, 0x56, 0x4E),
    rgb(0x0D, 0x84, 0x45),
    rgb(0x39, 0xB9, 0x3E),
    rgb(0x8F, 0xDC, 0x3A),
    rgb(0xFF, 0xBE, 0x42),
    rgb(0xFF, 0xF3, 0xCF),
];
const LEVELS: usize = 8;

/* ---------- options ---------- */

pub struct UiOptions {
    pub fb_path: String,
    pub ppm_out: Option<String>,
    pub size: Option<(usize, usize)>,
    pub fps: f32,
    pub touch_max: Option<(i32, i32)>,
    pub crt: bool,
    pub boot_anim: bool,
    /// Graphics mode silences the console completely, but Linux refuses to
    /// switch consoles while one is in it, so Ctrl+Alt+Fn stops working.
    pub console_graphics: bool,
}

/// The spacing scale. Everything else is built from these.
struct Space {
    s: i32,   // one font pixel
    edge: i32, // screen margin
    gap: i32,  // between panels
    pin: i32,  // panel inner padding
    row: i32,  // list row pitch
}

struct Layout {
    sp: Space,
    plot: (i32, i32, i32, i32),
    right: (i32, i32, i32, i32),
    top_h: i32,
    rail_y: i32,
    rail_h: i32,
    cal_btn: (i32, i32, i32, i32),
}

fn layout(w: i32, h: i32) -> Layout {
    let s = (h / 240).clamp(1, 4);
    let sp = Space { s, edge: 5 * s, gap: 6 * s, pin: 5 * s, row: 11 * s };

    let top_h = 20 * s;
    let rail_h = 14 * s;
    let rail_y = h - rail_h - sp.edge;
    let content_y = top_h + sp.gap;
    let content_h = rail_y - content_y - sp.gap;

    let plot_w = (content_h + 10 * s).min((w as f32 * 0.55) as i32);
    let plot = (sp.edge, content_y, plot_w, content_h);
    let right_x = sp.edge + plot_w + sp.gap * 2;
    let right = (right_x, content_y, w - right_x - sp.edge, content_h);

    let btn_w = 56 * s;
    let cal_btn = (w - sp.edge - btn_w, rail_y, btn_w, rail_h);
    Layout { sp, plot, right, top_h, rail_y, rail_h, cal_btn }
}

pub struct Ui {
    canvas: Canvas,
    field: Field,
    trail: Vec<(f32, f32)>,
    activity: Vec<f32>,
    start: Instant,
    last: Instant,
    frame: u64,
    smooth: bool,
    tap_note: Option<(i32, i32, Instant)>,
    flash: Option<(String, Instant)>,
}

impl Ui {
    pub fn new(w: usize, h: usize) -> Ui {
        Ui {
            canvas: Canvas::new(w, h),
            field: Field::new(),
            trail: Vec::new(),
            activity: vec![0.0; 120],
            start: Instant::now(),
            last: Instant::now(),
            frame: 0,
            smooth: false,
            tap_note: None,
            flash: None,
        }
    }

    pub fn canvas(&self) -> &Canvas {
        &self.canvas
    }

    pub fn toggle_smooth(&mut self) {
        self.smooth = !self.smooth;
        self.flash(if self.smooth { "FIELD: SMOOTH" } else { "FIELD: BANDS" });
    }

    pub fn note_tap(&mut self, x: i32, y: i32) {
        self.tap_note = Some((x, y, Instant::now()));
    }

    pub fn flash(&mut self, msg: &str) {
        self.flash = Some((msg.to_string(), Instant::now()));
    }

    pub fn step(&mut self, snap: &Snapshot, boot_anim: bool) {
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f32().min(0.5);
        self.last = now;
        let t = now.duration_since(self.start).as_secs_f32();

        match &snap.fp {
            // Fingerprint loaded: it decides, the physics model stays out of it.
            Some(f) => {
                let spot = f.present.then(|| {
                    let (x, y) = crate::field::square_to_field(f.u, f.v);
                    (x, y, (f.margin * 3.0).clamp(0.0, 1.0))
                });
                self.field.show_spot(spot, dt);
            }
            None => {
                let y: [f32; 6] = std::array::from_fn(|i| snap.links[i].atten);
                self.field.update(&y, dt);
            }
        }

        let (ex, ey) = self.field.est;
        if snap.fp.is_some() {
            self.trail.clear();     // discrete spots: a trail would only draw jumps
        } else if self.trail.last().map_or(true, |(lx, ly)| (lx - ex).hypot(ly - ey) > 0.015) {
            self.trail.push((ex, ey));
            if self.trail.len() > 70 {
                self.trail.remove(0);
            }
        }
        if self.frame % 6 == 0 {
            let on: Vec<f32> = snap.links.iter().filter(|l| l.on).map(|l| l.atten).collect();
            let mean = on.iter().sum::<f32>() / on.len().max(1) as f32;
            self.activity.remove(0);
            self.activity.push(mean);
        }

        if boot_anim && t < 3.2 {
            self.draw_boot(t, snap);
        } else {
            self.draw(snap, t);
        }
        self.frame += 1;
    }

    /* ---------- boot ---------- */

    fn draw_boot(&mut self, t: f32, snap: &Snapshot) {
        let c = &mut self.canvas;
        let (w, h) = (c.w as i32, c.h as i32);
        let s = (h / 240).clamp(1, 4);
        c.clear(BG);

        let grow = (t / 0.5).min(1.0);
        let fw = (w as f32 * grow) as i32;
        c.brackets(6 * s, 6 * s, fw.max(24 * s) - 12 * s, h - 12 * s, 11 * s, CHROME);

        let x = 16 * s;
        let mut y = h / 2 - 28 * s;
        let title = c.text(x, y - 18 * s, "MESHCUE", 2 * s, CYAN);
        c.text(title + 3 * s, y - 18 * s, "//", 2 * s, MAGENTA);
        c.text(x, y - 4 * s, "RADIO TOMOGRAPHIC IMAGING", s, DIM);

        let found = snap.nodes.iter().any(|n| n.online);
        let n_links = format!("{}", (0..LINKS.len()).filter(|i| link_active(*i)).count());
        let lines: [(&str, &str, Color); 5] = [
            ("FRAMEBUFFER", "OK", LIME),
            ("IMAGING KERNEL", "16X16", LIME),
            ("UDP COLLECTOR", "5555", LIME),
            ("LINKS", n_links.as_str(), LIME),
            ("NODE ARRAY", if found { "FOUND" } else { "SEARCHING" }, if found { LIME } else { AMBER }),
        ];
        y += 12 * s;
        let shown = ((t - 0.4).max(0.0) / 0.4) as usize;
        let col_w = 150 * s;
        for (i, (label, value, col)) in lines.iter().enumerate() {
            if i >= shown {
                break;
            }
            c.text(x, y, label, s, DIM);
            let from = x + Canvas::text_w(label, s) + 5 * s;
            let to = x + col_w - Canvas::text_w(value, s) - 5 * s;
            if to > from {
                c.dotted_h(from, y + 5 * s, to - from, 3 * s, CHROME_DIM);
            }
            c.text(x + col_w - Canvas::text_w(value, s), y, value, s, *col);
            y += 11 * s;
        }
        if (t * 3.0) as i32 % 2 == 0 {
            c.fill(x, y + 2 * s, 5 * s, 7 * s, CYAN);
        }
        c.barcode(w - 64 * s, h - 16 * s, 48 * s, 6 * s, 0x5EED, CHROME);
        c.scanlines(0.12);
        c.vignette(0.34);
    }

    /* ---------- the HUD ---------- */

    fn draw(&mut self, snap: &Snapshot, t: f32) {
        let (w, h) = (self.canvas.w as i32, self.canvas.h as i32);
        let l = layout(w, h);
        self.canvas.clear(BG);

        self.draw_header(snap, &l, t, w);
        self.draw_plot(snap, &l, t);
        self.draw_spine(&l, t);
        self.draw_right(snap, &l, t);
        self.draw_rail(snap, &l, t, w);

        let s = l.sp.s;
        for (cx, cy) in [(3 * s, 3 * s), (w - 4 * s, 3 * s), (3 * s, h - 4 * s), (w - 4 * s, h - 4 * s)] {
            self.canvas.hline(cx - 2 * s, cy, 4 * s, CHROME_DIM);
            self.canvas.vline(cx, cy - 2 * s, 4 * s, CHROME_DIM);
        }

        if let Some((msg, at)) = self.flash.clone() {
            if at.elapsed() < Duration::from_secs(2) {
                let tw = Canvas::text_w(&msg, s) + 14 * s;
                let x = (w - tw) / 2;
                let y = l.plot.1 + l.plot.3 / 2 - 7 * s;
                self.canvas.fill(x, y, tw, 14 * s, BG);
                self.canvas.chamfer(x, y, tw, 14 * s, 3 * s, MAGENTA);
                self.canvas.text(x + 7 * s, y + 4 * s, &msg, s, MAGENTA);
            } else {
                self.flash = None;
            }
        }

        if self.canvas.w >= 400 {
            self.canvas.scanlines(0.10);
            self.canvas.glow(0.26);
            self.canvas.vignette(0.30);
        }
    }

    fn draw_header(&mut self, snap: &Snapshot, l: &Layout, t: f32, w: i32) {
        let c = &mut self.canvas;
        let s = l.sp.s;
        let edge = l.sp.edge;

        let x = c.text(edge, 3 * s, "MESHCUE", 2 * s, CYAN);
        let x = c.text(x + 3 * s, 3 * s, "//", 2 * s, MAGENTA);
        let subtitle_x = x + 6 * s;

        let live = snap.rate > 0.5;
        let online = snap.nodes.iter().filter(|n| n.on && n.online).count();
        let in_use = snap.nodes.iter().filter(|n| n.on).count();
        let (state, scol) = if !live {
            ("NO SIGNAL", RED)
        } else if snap.calibrating {
            ("CALIBRATING", AMBER)
        } else {
            ("TRACKING", LIME)
        };
        let cells: [(&str, String, Color); 3] = [
            ("STATE", state.to_string(), scol),
            ("ARRAY", format!("{online}/{in_use}"), if online == in_use { LIME } else { AMBER }),
            ("CYCLE", format!("{}", snap.cycle), AMBER),
        ];
        let ch = 13 * s;
        let cy = (l.top_h - ch) / 2;
        let mut cx = w - edge;
        for (label, value, col) in cells.iter().rev() {
            let cw = Canvas::text_w(label, s) + Canvas::text_w(value, s) + 17 * s;
            let x0 = cx - cw;
            c.grad_h(x0 + 2, cy + 2, cw - 4, ch - 4, PANEL, BG);
            c.chamfer(x0, cy, cw, ch, 3 * s, CHROME_DIM);
            let tx = c.text(x0 + 6 * s, cy + 3 * s, label, s, DIM);
            c.text(tx + 4 * s, cy + 3 * s, value, s, *col);
            cx = x0 - l.sp.gap;
        }

        let k = hull().len();
        let short = format!("RTI {}N {}L", k, k * (k - 1) / 2);
        for text in ["RADIO TOMOGRAPHIC IMAGING", short.as_str(), ""] {
            if subtitle_x + Canvas::text_w(text, s) < cx - 8 * s {
                c.text(subtitle_x, 11 * s, text, s, DIM);
                break;
            }
        }

        if live && (t * 2.0) as i32 % 2 == 0 {
            c.fill(cx - 5 * s, l.top_h / 2 - 2 * s, 4 * s, 4 * s, scol);
        } else if !live {
            c.rect(cx - 5 * s, l.top_h / 2 - 2 * s, 4 * s, 4 * s, RED);
        }

        c.hline(0, l.top_h, w, CHROME_DIM);
        c.ruler(edge, l.top_h + 2, 60 * s, 2 * s, 5, s, 2 * s, CHROME_DIM);
    }

    fn draw_plot(&mut self, snap: &Snapshot, l: &Layout, t: f32) {
        let (px, py, pw, ph) = l.plot;
        let s = l.sp.s;
        let axis = 15 * s; // left gutter: tick + label + breathing room
        let head = 16 * s; // tab, then a gap
        let foot = 13 * s + 12 * s; // x labels, gap, scale strip
        let mut inner = (pw - axis - l.sp.pin).min(ph - head - foot);
        inner -= inner % 2;
        let ox = px + axis;
        let oy = py + head;

        // Three nodes: the field is drawn as the triangle they enclose. Outside
        // it only one link reaches, so there is nothing to show there.
        let poly = hull();
        let tri = poly.len() == 3;
        {
            let c = &mut self.canvas;
            let tx = c.tab(px, py, "FIELD", s, CHROME, CYAN);
            let size = if tri {
                let side = (poly[1].0 - poly[0].0).hypot(poly[1].1 - poly[0].1);
                format!("TRIANGLE {:.2} M", side)
            } else {
                format!("{:.2} X {:.2} M", room(), room())
            };
            let end = c.text(tx + 6 * s, py + 2 * s, &size, s, DIM);
            // only if it fits: on a 7" panel the triangle label leaves no room
            if end + 8 * s + Canvas::text_w("16X16 MATCH", s) <= px + pw {
                c.text_right(px + pw, py + 2 * s, "16X16 MATCH", s, DIM);
            }
        }
        let inside = |xx: i32, yy: i32| -> bool {
            !tri || outside(&poly, (xx as f32 + 0.5) / inner as f32 * room(),
                            (yy as f32 + 0.5) / inner as f32 * room()) <= 0.0
        };

        let step = 2;
        let mut last_band = vec![0usize; (inner / step) as usize + 2];
        for yy in (0..inner).step_by(step as usize) {
            let v = (yy as f32 + 0.5) / inner as f32;
            let mut prev_band = 0usize;
            for (xi, xx) in (0..inner).step_by(step as usize).enumerate() {
                if !inside(xx, yy) {
                    self.canvas.fill(ox + xx, oy + yy, step, step, BG);
                    prev_band = 0;
                    last_band[xi] = 0;
                    continue;
                }
                let u = (xx as f32 + 0.5) / inner as f32;
                let val = self.field.sample(u, v);
                let band = ((val * LEVELS as f32) as usize).min(LEVELS - 1);
                let col = if self.smooth {
                    let f = (val * LEVELS as f32).fract();
                    mix(BANDS[band], BANDS[(band + 1).min(LEVELS - 1)], f)
                } else {
                    BANDS[band]
                };
                self.canvas.fill(ox + xx, oy + yy, step, step, col);
                if !self.smooth {
                    let edge = if band.max(prev_band) < 2 { scale(CYAN, 0.35) } else { scale(INK, 0.85) };
                    if xi > 0 && band != prev_band {
                        self.canvas.fill(ox + xx, oy + yy, 1, step, edge);
                    }
                    if yy > 0 && band != last_band[xi] {
                        self.canvas.fill(ox + xx, oy + yy, step, 1, edge);
                    }
                }
                prev_band = band;
                last_band[xi] = band;
            }
        }

        let c = &mut self.canvas;
        let mx = |m: f32| ox + (m / room() * inner as f32) as i32;
        let my = |m: f32| oy + (m / room() * inner as f32) as i32;

        for gx in 1..8 {
            for gy in 1..8 {
                if inside(inner * gx / 8, inner * gy / 8) {
                    c.set(ox + inner * gx / 8, oy + inner * gy / 8, scale(CYAN, 0.5));
                }
            }
        }

        let sweep = ((t * 0.3).fract() * inner as f32) as i32;
        for d in 0..7 {
            let a = 0.09 * (1.0 - d as f32 / 7.0);
            let x = ox + sweep - d;
            if x >= ox && x < ox + inner {
                for yy in 0..inner {
                    if !inside(x - ox, yy) {
                        continue;
                    }
                    let under = c.get(x, oy + yy);
                    c.set(x, oy + yy, add(under, scale(CYAN, a)));
                }
            }
        }

        if tri {
            // the outline is the three links themselves, drawn heavy
            let pts: Vec<(i32, i32)> = poly.iter().map(|(x, y)| (mx(*x), my(*y))).collect();
            for k in 0..3 {
                let (a, b) = (pts[k], pts[(k + 1) % 3]);
                for d in 0..s.max(1) {
                    c.line(a.0 + d, a.1, b.0 + d, b.1, CHROME_DIM);
                    c.line(a.0, a.1 + d, b.0, b.1 + d, CHROME_DIM);
                }
            }
        } else {
            c.rect(ox - 1, oy - 1, inner + 2, inner + 2, CHROME_DIM);
            c.brackets(ox - 3 * s, oy - 3 * s, inner + 6 * s, inner + 6 * s, 8 * s, CYAN);
        }

        let mut m = 0.0;
        while m <= room() {
            let major = m.fract() == 0.0;
            let len = if major { 4 * s } else { 2 * s };
            c.hline(ox - 3 * s - len, my(m), len, CHROME);
            c.vline(mx(m), oy + inner + 3 * s, len, CHROME);
            if major {
                c.text(ox - 8 * s - 6 * s, my(m) - 3 * s, &format!("{}", m as i32), s, DIM);
                let lx = (mx(m) - 2 * s).min(ox + inner - 5 * s);
                c.text(lx, oy + inner + 9 * s, &format!("{}", m as i32), s, DIM);
            }
            m += 0.5;
        }
        c.text(ox + inner + 4 * s, oy + inner + 9 * s, "M", s, CHROME);

        for (i, (a, b)) in LINKS.iter().enumerate() {
            if !link_active(i) {
                continue;
            }
            let (ax, ay) = nodes()[*a];
            let (bx, by) = nodes()[*b];
            let v = snap.links[i].atten;
            let phase = (t * 26.0) as i32;
            if v > 0.12 {
                let col = if v > 0.5 { MAGENTA } else { AMBER };
                c.dashed(mx(ax), my(ay), mx(bx), my(by), 4, 3, phase, col);
            } else {
                c.dashed(mx(ax), my(ay), mx(bx), my(by), 1, 6, 0, CHROME_DIM);
            }
        }

        for (i, (tx, ty)) in self.trail.iter().enumerate() {
            let f = i as f32 / self.trail.len().max(1) as f32;
            c.set(mx(*tx), my(*ty), mix(BG, CYAN, 0.2 + f * 0.8));
        }

        let mut tags: Vec<(i32, i32, i32, i32)> = Vec::new();
        for (i, (nx, ny)) in nodes().iter().enumerate() {
            if !node_active(i) {
                continue;             // a corner left empty on purpose
            }
            let (x, y) = (mx(*nx), my(*ny));
            let online = snap.nodes[i].online;
            let col = if online { LIME } else { RED };
            c.chamfer(x - 4 * s, y - 4 * s, 8 * s, 8 * s, 2 * s, col);
            c.fill(x - s, y - s, 2 * s + 1, 2 * s + 1, col);
            if online {
                let p = ((t * 0.9 + i as f32 * 0.25).fract() * 15.0 * s as f32) as i32;
                if p > 3 {
                    c.circle(x, y, p, mix(BG, col, (1.0 - p as f32 / (15.0 * s as f32)) * 0.45));
                }
            }
            let tag = format!("N{i}");
            let tw = Canvas::text_w(&tag, s);
            let left = *nx < room() / 2.0;
            let tx = if left { x + 8 * s } else { x - 8 * s - tw };
            let ty = if *ny < room() / 2.0 { y + 3 * s } else { y - 11 * s };
            c.fill(tx - 2 * s, ty - 2 * s, tw + 4 * s, 11 * s, BG);
            c.text(tx, ty, &tag, s, col);
            tags.push((tx - 2 * s, ty - 2 * s, tw + 4 * s, 11 * s));
            tags.push((x - 6 * s, y - 6 * s, 12 * s, 12 * s));
        }

        let peak = self.field.grid.iter().cloned().fold(0.0f32, f32::max);
        let quiet = peak < 0.06;

        let (ex, ey) = self.field.est;
        let (cx, cy) = (mx(ex), my(ey));
        if !quiet {
        let r = 5 * s + ((t * 2.0).sin() * s as f32) as i32;
        c.circle(cx, cy, r, INK);
        c.circle(cx, cy, r + 1, scale(INK, 0.3));
        c.hline(cx - r - 4 * s, cy, 2 * s, CYAN);
        c.hline(cx + r + 2 * s, cy, 2 * s, CYAN);
        c.vline(cx, cy - r - 4 * s, 2 * s, CYAN);
        c.vline(cx, cy + r + 2 * s, 2 * s, CYAN);
        c.disc(cx, cy, s, INK);

        let label = format!("{:.2},{:.2}", ex, ey);
        let lw = Canvas::text_w(&label, s) + 8 * s;
        let lh = 11 * s;
        let hits = |b: (i32, i32, i32, i32)| -> i32 {
            let mut n = 0;
            if b.0 < ox || b.0 + b.2 > ox + inner || b.1 < oy || b.1 + b.3 > oy + inner {
                n += 4;
            }
            for tg in &tags {
                if b.0 < tg.0 + tg.2 && b.0 + b.2 > tg.0 && b.1 < tg.1 + tg.3 && b.1 + b.3 > tg.1 {
                    n += 1;
                }
            }
            n
        };
        let gap = r + 6 * s;
        let candidates = [
            (cx + gap, cy - lh / 2),
            (cx - gap - lw, cy - lh / 2),
            (cx - lw / 2, cy - gap - lh),
            (cx - lw / 2, cy + gap),
            (cx + gap / 2, cy - gap - lh),
            (cx - gap / 2 - lw, cy - gap - lh),
            (cx + gap / 2, cy + gap),
            (cx - gap / 2 - lw, cy + gap),
        ];
        let mut best = candidates[0];
        let mut best_hits = i32::MAX;
        for cand in candidates {
            let hc = hits((cand.0, cand.1, lw, lh));
            if hc < best_hits {
                best_hits = hc;
                best = cand;
                if hc == 0 {
                    break;
                }
            }
        }
        let (lx, ly) = (best.0.clamp(ox, ox + inner - lw), best.1.clamp(oy, oy + inner - lh));
        c.fill(lx, ly, lw, lh, BG);
        c.chamfer(lx, ly, lw, lh, 2 * s, CYAN);
        c.text(lx + 4 * s, ly + 2 * s, &label, s, INK);
        }

        // an empty field looks like a failure; say what it actually means
        if quiet {
            let msg = if snap.baseline_age.is_none() { "NO BASELINE" } else { "FIELD QUIET" };
            let sub = if snap.baseline_age.is_none() { "PRESS CALIBRATE" } else { "NO DISTURBANCE DETECTED" };
            let w1 = Canvas::text_w(msg, 2 * s);
            let w2 = Canvas::text_w(sub, s);
            let bw2 = w1.max(w2) + 16 * s;
            // centre of the shape: the triangle's own middle sits well off the square's
            let (mcx, mcy) = if tri {
                let g = poly.iter().fold((0.0, 0.0), |a, p| (a.0 + p.0 / 3.0, a.1 + p.1 / 3.0));
                (mx(g.0), my(g.1))
            } else {
                (ox + inner / 2, oy + inner / 2)
            };
            // keep it on the plot; a box wider than the plot just centres on it
            // (clamp with min > max would panic)
            let bx2 = if bw2 < inner { (mcx - bw2 / 2).clamp(ox, ox + inner - bw2) } else { ox + (inner - bw2) / 2 };
            let by2 = mcy - 14 * s;
            c.fill(bx2, by2, bw2, 30 * s, BG);
            c.chamfer(bx2, by2, bw2, 30 * s, 4 * s, CHROME_DIM);
            c.text_center(bx2 + bw2 / 2, by2 + 6 * s, msg, 2 * s, CHROME);
            c.text_center(bx2 + bw2 / 2, by2 + 21 * s, sub, s, DIM);
        }

        // scale strip, well clear of the x labels
        let sy = oy + inner + 18 * s;
        let bw = ((inner - 30 * s) / LEVELS as i32).min(9 * s);
        c.text(px, sy + s, "LO", s, DIM);
        let strip = px + 16 * s;
        for i in 0..LEVELS {
            c.fill(strip + i as i32 * bw, sy, bw - 1, 5 * s, BANDS[i]);
        }
        c.text(strip + LEVELS as i32 * bw + 5 * s, sy + s, "HI", s, DIM);
        c.text_right(px + pw, sy + s, if self.smooth { "SMOOTH" } else { "BANDS" }, s, CHROME);
    }

    fn draw_spine(&mut self, l: &Layout, t: f32) {
        let s = l.sp.s;
        let x = l.plot.0 + l.plot.2 + l.sp.gap;
        let (y0, y1) = (l.plot.1 + 4 * s, l.plot.1 + l.plot.3 - 4 * s);
        let c = &mut self.canvas;
        c.dotted_v(x, y0, y1 - y0, 4 * s, CHROME_DIM);
        for k in 0..3 {
            let p = ((t * 0.25 + k as f32 / 3.0).fract() * (y1 - y0) as f32) as i32;
            c.chevron(x - s, y0 + p, 2 * s, CHROME);
        }
    }

    fn draw_right(&mut self, snap: &Snapshot, l: &Layout, t: f32) {
        let (rx, ry, rw, rh) = l.right;
        let s = l.sp.s;
        let pin = l.sp.pin;
        let gap = l.sp.gap;
        let row = l.sp.row;
        let head = 16 * s; // tab plus a gap before the first row

        // the lists get their preferred spacing, unless that would squeeze the
        // trace below a useful height — then they tighten instead
        let shown_links: Vec<usize> = (0..LINKS.len()).filter(|i| link_active(*i)).collect();
        let shown_nodes: Vec<usize> = (0..snap.nodes.len()).filter(|i| node_active(*i)).collect();
        let n_rows = shown_links.len() as i32;
        let node_rows = (shown_nodes.len() as i32 + 1) / 2;
        let (mut row, mut cell_h) = (row, 14 * s);
        let mut links_h = head + n_rows * row + pin;
        let mut nodes_h = head + node_rows * cell_h + (node_rows - 1).max(0) * 3 * s + pin;
        let mut act_h = rh - links_h - nodes_h - 2 * gap;
        if act_h < 46 * s {
            row = 9 * s;
            cell_h = 12 * s;
            links_h = head + n_rows * row + pin;
            nodes_h = head + node_rows * cell_h + (node_rows - 1).max(0) * 3 * s + pin;
            act_h = rh - links_h - nodes_h - 2 * gap;
        }

        /* ---- links ---- */
        {
            let c = &mut self.canvas;
            c.tab(rx, ry, "LINK ATTENUATION", s, CHROME, CYAN);
            c.brackets(rx, ry, rw, links_h, 7 * s, CHROME_DIM);
        }
        let name_w = 32 * s;
        let val_w = 26 * s;
        let bar_x = rx + pin + name_w + 4 * s;
        let bar_w = rw - (bar_x - rx) - val_w - pin;
        for (k, &i) in shown_links.iter().enumerate() {
            let (a, b) = LINKS[i];
            let y = ry + head + k as i32 * row;
            let v = snap.links[i].atten.clamp(0.0, 1.0);
            let loss = snap.links[i].loss;
            let c = &mut self.canvas;
            let hot = v > 0.5;
            c.text(rx + pin, y, &format!("N{a}-N{b}"), s, if v > 0.12 { INK } else { DIM });
            let bar_y = y + 2 * s;
            let bar_h = 4 * s;
            c.fill(bar_x, bar_y, bar_w, bar_h, rgb(0x0C, 0x26, 0x30));
            c.rect(bar_x, bar_y, bar_w, bar_h, CHROME_DIM);
            for q in 1..4 {
                c.vline(bar_x + bar_w * q / 4, bar_y, bar_h, CHROME_DIM);
            }
            let fillw = (bar_w as f32 * v) as i32;
            let col = if loss > 0.5 { RED } else if hot { MAGENTA } else { LIME };
            if fillw > 0 {
                c.meter(bar_x, bar_y, fillw, bar_h, col, INK);
            }
            let txt = if loss > 0.5 { "----".to_string() } else { format!("{:.2}", v) };
            c.text_right(rx + rw - pin, y, &txt, s, if loss > 0.5 { RED } else { AMBER });
        }

        /* ---- nodes ---- */
        let ny0 = ry + links_h + gap;
        {
            let c = &mut self.canvas;
            let tx = c.tab(rx, ny0, "NODE ARRAY", s, CHROME, CYAN);
            c.text_right(rx + rw, ny0 + 2 * s, "PKT/S    DBM", s, DIM);
            let _ = tx;
        }
        let cell_w = (rw - 4 * s) / 2;
        for (k, &i) in shown_nodes.iter().enumerate() {
            let cx = rx + (k as i32 % 2) * (cell_w + 4 * s);
            let cy = ny0 + head + (k as i32 / 2) * (cell_h + 3 * s);
            let n = &snap.nodes[i];
            let col = if n.online { LIME } else { RED };
            let c = &mut self.canvas;
            c.grad_h(cx + 2, cy + 2, cell_w - 4, cell_h - 4, PANEL, BG);
            c.chamfer(cx, cy, cell_w, cell_h, 3 * s, if n.online { CHROME_DIM } else { RED });
            let ty = cy + (cell_h - 7 * s) / 2;
            if n.online && (t * 1.5 + i as f32 * 0.3) as i32 % 2 == 0 {
                c.fill(cx + 4 * s, ty + s, 4 * s, 4 * s, col);
            } else {
                c.rect(cx + 4 * s, ty + s, 4 * s, 4 * s, col);
            }
            c.text(cx + 11 * s, ty, &format!("N{i}"), s, col);
            if n.online {
                c.text(cx + 25 * s, ty, &format!("{:>4}", n.pps), s, INK);
                c.text_right(cx + cell_w - 5 * s, ty, &format!("{}", n.rssi), s, AMBER);
            } else {
                c.text(cx + 25 * s, ty, "OFFLINE", s, RED);
            }
        }

        /* ---- activity ---- */
        let ay0 = ny0 + nodes_h + gap;
        {
            let c = &mut self.canvas;
            c.tab(rx, ay0, "ACTIVITY", s, CHROME, CYAN);
            c.brackets(rx, ay0, rw, act_h, 7 * s, CHROME_DIM);
        }
        let gx = rx + pin;
        let gy = ay0 + head + 2 * s;
        let gw = rw - 2 * pin;
        let gh = act_h - (gy - ay0) - 12 * s;
        if gh > 8 {
            let top = self.activity.iter().cloned().fold(0.0f32, f32::max).max(0.2) * 1.15;
            let c = &mut self.canvas;
            c.hatch(gx, gy, gw, gh, 9 * s, rgb(0x07, 0x14, 0x19));
            for q in 0..=2 {
                c.dotted_h(gx, gy + gh * q / 2, gw, 5 * s, CHROME_DIM);
            }
            c.text_right(gx + gw, ay0 + 3 * s, &format!("PEAK {:.2}", top), s, DIM);

            let n = self.activity.len() as i32;
            let mut prev: Option<(i32, i32)> = None;
            for (i, v) in self.activity.iter().enumerate() {
                let x = gx + (i as i32 * gw) / n;
                let y = gy + gh - ((v / top).clamp(0.0, 1.0) * gh as f32) as i32;
                // area under the trace, fading downward
                if y < gy + gh {
                    c.grad_v(x, y, (gw / n).max(1), gy + gh - y, scale(LIME, 0.45), BG);
                }
                if let Some((lx, ly)) = prev {
                    c.line(lx, ly, x, y, LIME);
                }
                prev = Some((x, y));
            }
            if let Some((lx, ly)) = prev {
                c.hline(gx, ly, gw, scale(AMBER, 0.22));
                c.disc(lx, ly, s, AMBER);
            }
            c.text(gx, gy + gh + 4 * s, "-24S", s, DIM);
            c.text_right(gx + gw, gy + gh + 4 * s, "NOW", s, DIM);
        }
    }

    fn draw_rail(&mut self, snap: &Snapshot, l: &Layout, t: f32, w: i32) {
        let s = l.sp.s;
        let y = l.rail_y;
        let c = &mut self.canvas;
        c.hline(0, y - l.sp.gap, w, CHROME_DIM);

        let ty = y + (l.rail_h - 7 * s) / 2;
        let base = if snap.calibrating {
            "TAKING".to_string()
        } else {
            match snap.baseline_age {
                Some(a) => format!("{:.0}S", a),
                None => "NONE".to_string(),
            }
        };
        let mut x = l.sp.edge;
        for (k, v, col) in [
            ("RATE", format!("{:.1}/S", snap.rate), AMBER),
            ("LOSS", format!("{:.0}%", snap.loss), if snap.loss > 20.0 { MAGENTA } else { AMBER }),
            ("BASE", base, if snap.calibrating { MAGENTA } else { AMBER }),
            ("CONF", format!("{:.2}", self.field.conf), AMBER),
        ] {
            c.text(x, ty, k, s, DIM);
            x += Canvas::text_w(k, s) + 4 * s;
            c.text(x, ty, &v, s, col);
            x += Canvas::text_w(&v, s) + 8 * s;
            c.vline(x, ty - 2 * s, 11 * s, CHROME_DIM);
            x += 8 * s;
        }

        let (bx, by, bw, bh) = l.cal_btn;
        let active = snap.calibrating;
        let col = if active { MAGENTA } else { LIME };
        c.grad_h(bx + 2, by + 2, bw - 4, bh - 4, scale(col, 0.10), scale(col, 0.30));
        c.chamfer(bx, by, bw, bh, 3 * s, col);
        c.text_center(bx + bw / 2, by + (bh - 7 * s) / 2, "CALIBRATE", s, if active { INK } else { col });
        c.chevron(bx - 5 * s, by + bh / 2, 2 * s, col);

        let hint = if let Some((rx, ry, at)) = self.tap_note {
            if at.elapsed() < Duration::from_secs(3) {
                Some((format!("TAP {rx},{ry}"), MAGENTA))
            } else {
                self.tap_note = None;
                None
            }
        } else if (t * 0.4) as i32 % 2 == 0 {
            Some(("TAP TO SET BASELINE".to_string(), DIM))
        } else {
            Some(("C BASE   T FIELD   Q QUIT".to_string(), DIM))
        };
        if let Some((text, hcol)) = hint {
            let tw = Canvas::text_w(&text, s);
            if bx - 12 * s - tw > x {
                c.text_right(bx - 12 * s, ty, &text, s, hcol);
            }
        }
    }
}

/* ---------- the loop ---------- */

pub fn run(hub: Arc<Mutex<Hub>>, opts: UiOptions) {
    if let Some(path) = opts.ppm_out.clone() {
        let (w, h) = opts.size.unwrap_or((800, 480));
        let mut ui = Ui::new(w, h);
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut settled: Option<Instant> = None;
        loop {
            let snap = hub.lock().unwrap().snapshot();
            ui.step(&snap, false);
            let ready = snap.rate > 0.5
                && snap.baseline_age.is_some()
                && !snap.calibrating
                && snap.links.iter().any(|l| l.atten > 0.15);
            match settled {
                Some(at) if at.elapsed() > Duration::from_secs(2) => break,
                Some(_) => {}
                None if ready => settled = Some(Instant::now()),
                None if Instant::now() > deadline => break,
                None => {}
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        match ui.canvas().write_ppm(&path) {
            Ok(()) => println!("wrote {path} ({w}x{h})"),
            Err(e) => eprintln!("could not write {path}: {e}"),
        }
        return;
    }

    let mut fb = match Framebuffer::open(&opts.fb_path) {
        Ok(fb) => fb,
        Err(e) => {
            eprintln!("framebuffer: {e}");
            eprintln!("the display needs the console. Boot to it with: sudo raspi-config -> System Options -> Boot / Auto Login -> Console Autologin");
            return;
        }
    };
    println!("display: {}", fb.describe());
    if fbdev::desktop_is_running() {
        eprintln!("warning: a desktop session is running, which will paint over this.");
        eprintln!("switch to a console with Ctrl+Alt+F1, or set the Pi to boot to console.");
    }

    let (w, h) = opts.size.unwrap_or((fb.w, fb.h));
    let touch = input::start(w as i32, h as i32, opts.touch_max);
    fbdev::hide_console_cursor();
    // keys arrive without Enter; restored on exit
    let _raw = input::RawMode::enter();
    let vt = fbdev::VtWatch::new();
    // graphics mode silences the console, at the cost of Ctrl+Alt+Fn
    let mut console = if opts.console_graphics { Some(fbdev::ConsoleGraphics::enter()) } else { None };

    let mut ui = Ui::new(w, h);
    let frame_time = Duration::from_secs_f32(1.0 / opts.fps.clamp(1.0, 60.0));
    let l = layout(w as i32, h as i32);
    let _ = opts.crt;

    let mut was_visible = true;
    loop {
        let started = Instant::now();

        if touch.quit.load(Ordering::Acquire) {
            break;
        }

        // another console is in front: stop painting over it, and give the
        // console back its text mode until we return
        let visible = vt.is_visible();
        if visible != was_visible {
            if visible {
                if opts.console_graphics {
                    console = Some(fbdev::ConsoleGraphics::enter());
                }
                fbdev::hide_console_cursor();
            } else {
                console = None; // dropping restores text mode
                println!("paused: another console is in front");
            }
            was_visible = visible;
        }
        if !visible {
            std::thread::sleep(Duration::from_millis(250));
            continue;
        }
        let mut calibrate = touch.key_calibrate.swap(false, Ordering::AcqRel);
        if touch.key_toggle.swap(false, Ordering::AcqRel) {
            ui.toggle_smooth();
        }
        if let Some((tx, ty)) = touch.take() {
            ui.note_tap(touch.raw_x.load(Ordering::Relaxed), touch.raw_y.load(Ordering::Relaxed));
            let (bx, by, bw, bh) = l.cal_btn;
            if tx >= bx - 8 && tx <= bx + bw + 8 && ty >= by - 8 && ty <= by + bh + 8 {
                calibrate = true;
            } else if tx < l.plot.0 + l.plot.2 && ty > l.plot.1 {
                ui.toggle_smooth();
            }
        }

        let snap = {
            let mut hub = hub.lock().unwrap();
            if calibrate {
                hub.start_calibration();
            }
            hub.snapshot()
        };
        if calibrate {
            ui.flash("CALIBRATING - KEEP CLEAR");
        }

        ui.step(&snap, opts.boot_anim);
        if let Err(e) = fb.present(ui.canvas()) {
            eprintln!("framebuffer write failed: {e}");
            break;
        }

        if let Some(rest) = frame_time.checked_sub(started.elapsed()) {
            std::thread::sleep(rest);
        }
    }

    drop(console); // restores the console's text mode
    fbdev::show_console_cursor();
    println!("display stopped");
}
