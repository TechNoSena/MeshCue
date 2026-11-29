//! Turning six link values into a picture.
//!
//! Not a backprojection: with four corner nodes only the two diagonals cross
//! the middle of the room, so smearing each blocked link across its own
//! corridor leaves a ridge with no idea where along it the person is — the
//! answer slides into whichever corner the normalisation favours.
//!
//! Instead this is a matched filter. For every cell we know what all six links
//! *would* look like if someone stood there (the same ellipse model, used
//! forwards), and we score how well that prediction explains what was actually
//! measured, allowing for the unknown strength of the person. A clear link is
//! then evidence too: it rules out every cell it crosses. Mean error against
//! the simulator drops from 0.74 m to about 0.25 m.
//!
//! Two positions mirrored about a diagonal give near-identical readings, and
//! no amount of maths fixes that with this geometry — the confidence figure
//! reports it instead of hiding it.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

pub const GRID: usize = 16;     // cells per side
pub const CELLS: usize = GRID * GRID;

const SHARP: f32 = 1.6;         // how fast the shadow falls off past the line of sight
const SIGMA: f32 = 0.45;        // match tolerance
const QUIET: f32 = 0.08;        // below this the room counts as empty

/// How far inside the field edge the nodes sit, as a fraction of the side.
const INSET: f32 = 0.0625;

/// Side of the square field, in metres.
///
/// This has to be a runtime value. It is a property of the room the array is
/// standing in, not of the code, and getting it wrong is not a small error:
/// with the nodes 1 m apart and the model built for 3.5 m, every excess-path
/// length in the forward model is out by a factor of three and the output is
/// indistinguishable from noise.
static ROOM_BITS: AtomicU32 = AtomicU32::new(0x4080_0000);     // 4.0f32

pub fn room() -> f32 {
    f32::from_bits(ROOM_BITS.load(Ordering::Relaxed))
}

/// The field side that puts the nodes `span` metres apart.
pub fn room_for_span(span: f32) -> f32 {
    span.clamp(0.3, 50.0) / (1.0 - 2.0 * INSET)
}

/// Set the geometry from the node spacing actually measured on the floor.
/// Call before building a Field — the cell templates are baked at construction.
pub fn set_span(span: f32) {
    ROOM_BITS.store(room_for_span(span).to_bits(), Ordering::Relaxed);
}

/// Ellipse width: how far off the line of sight a body still shadows a link.
///
/// Scaling this linearly with the array was wrong and made the model blind at
/// short range — at a 1 m span it demanded the target pass within 12 cm of the
/// line. Two reasons it should not scale that way: a Fresnel zone grows with
/// the *square root* of path length, and the target itself does not shrink
/// when the nodes move closer. A hand is a hand.
pub fn lambda() -> f32 {
    if let Some(v) = override_of(&LAMBDA_BITS) {
        return v;
    }
    const WAVELENGTH: f32 = 0.125;          // metres at 2.4 GHz
    let span = room() * (1.0 - 2.0 * INSET);
    // 0.635 reproduces the hand-tuned 0.42 m at the original 3.5 m span.
    (0.635 * (WAVELENGTH * span).sqrt()).max(0.18)
}

/// An unset override is NaN, which no sane value collides with.
fn override_of(bits: &AtomicU32) -> Option<f32> {
    let v = f32::from_bits(bits.load(Ordering::Relaxed));
    if v.is_finite() && v > 0.0 { Some(v) } else { None }
}

static LAMBDA_BITS: AtomicU32 = AtomicU32::new(0x7fc0_0000);   // NaN = unset
static QUIET_BITS: AtomicU32 = AtomicU32::new(0x7fc0_0000);

/// Override the ellipse width, for when the derived one does not suit the room.
pub fn set_lambda(m: f32) {
    LAMBDA_BITS.store(m.to_bits(), Ordering::Relaxed);
}

/// Override the "the room is empty" threshold.
pub fn set_quiet(v: f32) {
    QUIET_BITS.store(v.to_bits(), Ordering::Relaxed);
}

/// Below this peak attenuation the field counts as empty.
pub fn quiet_level() -> f32 {
    quiet()
}

fn quiet() -> f32 {
    override_of(&QUIET_BITS).unwrap_or(QUIET)
}

/// How far a rival peak must be before it counts as a genuinely different
/// answer. Also a fraction of the room, not a fixed metre.
fn rival_min() -> f32 {
    room() / 4.0
}

/// Three nodes laid out as an equilateral triangle, `span` on every side,
/// instead of on the corners of a square (--layout triangle).
static TRIANGLE: AtomicBool = AtomicBool::new(false);

pub fn set_triangle(on: bool) {
    TRIANGLE.store(on, Ordering::Relaxed);
}

pub fn triangle() -> bool {
    TRIANGLE.load(Ordering::Relaxed)
}

/// Where the array's bounding box sits in the field: left, top, width, height.
/// A square fills the field less its inset; a triangle is span wide and
/// span x 0.866 tall, centred top to bottom.
fn frame() -> (f32, f32, f32, f32) {
    let r = room();
    let i = r * INSET;
    let span = r - 2.0 * i;
    if triangle() {
        let h = span * 3f32.sqrt() / 2.0;
        (i, (r - h) / 2.0, span, h)
    } else {
        (i, i, span, span)
    }
}

/// A point given as a fraction of the array's bounding box (0,0 at N0), in
/// field metres — how fingerprint spots are placed on the display.
pub fn square_to_field(u: f32, v: f32) -> (f32, f32) {
    let (x0, y0, w, h) = frame();
    (x0 + u * w, y0 + v * h)
}

/// Node positions in metres. Square: N0 top-left then clockwise. Triangle:
/// the three nodes in use, lowest id top-left, next top-right, last at the
/// bottom point; a node not in use is parked in the middle, where nothing
/// reads it.
pub fn nodes() -> [(f32, f32); 4] {
    layout_nodes(frame(), triangle(), &crate::hub::active_nodes())
}

fn layout_nodes((x0, y0, w, h): (f32, f32, f32, f32), tri: bool, active: &[usize]) -> [(f32, f32); 4] {
    if tri && active.len() == 3 {
        let corners = [(x0, y0), (x0 + w, y0), (x0 + w / 2.0, y0 + h)];
        let mid = (x0 + w / 2.0, y0 + h / 3.0);
        let mut out = [mid; 4];
        for (k, id) in active.iter().enumerate() {
            out[*id] = corners[k];
        }
        out
    } else {
        [(x0, y0), (x0 + w, y0), (x0 + w, y0 + h), (x0, y0 + h)]
    }
}

/// Positions of the nodes in use, in node order — which runs round the square,
/// so with any of them left out it is still the outline of the array.
pub fn hull() -> Vec<(f32, f32)> {
    let nd = nodes();
    (0..4).filter(|i| crate::hub::node_active(*i)).map(|i| nd[i]).collect()
}

/// How far (x, y) lies outside the outline `poly` (convex, in order); zero or
/// negative inside. Exact along the edges, which is where it matters.
pub fn outside(poly: &[(f32, f32)], x: f32, y: f32) -> f32 {
    let n = poly.len() as f32;
    let (gx, gy) = poly.iter().fold((0.0, 0.0), |a, p| (a.0 + p.0 / n, a.1 + p.1 / n));
    let mut worst = f32::MIN;
    for k in 0..poly.len() {
        let (ax, ay) = poly[k];
        let (bx, by) = poly[(k + 1) % poly.len()];
        let len = (bx - ax).hypot(by - ay).max(1e-6);
        // signed distance from the edge's line, positive on the far side from the middle
        let side = |px: f32, py: f32| ((bx - ax) * (py - ay) - (by - ay) * (px - ax)) / len;
        let d = if side(gx, gy) > 0.0 { -side(x, y) } else { side(x, y) };
        worst = worst.max(d);
    }
    worst
}

/// The forward model: what the six links look like with someone at (x, y).
pub fn predict(x: f32, y: f32) -> [f32; 6] {
    let mut out = [0.0f32; 6];
    let nd = nodes();
    let lam = lambda();
    for (i, (a, b)) in crate::hub::LINKS.iter().enumerate() {
        let (ax, ay) = nd[*a];
        let (bx, by) = nd[*b];
        let dab = ((ax - bx).powi(2) + (ay - by).powi(2)).sqrt();
        let excess = ((x - ax).powi(2) + (y - ay).powi(2)).sqrt()
            + ((x - bx).powi(2) + (y - by).powi(2)).sqrt()
            - dab;
        out[i] = (-(excess / lam).powi(2) * SHARP).exp();
    }
    out
}

pub struct Field {
    templates: Vec<[f32; 6]>,    // one per cell: the forward model
    pub grid: [f32; CELLS],      // smoothed likelihood, what gets drawn
    target: [f32; CELLS],
    pub est: (f32, f32),
    pub conf: f32,
    seeded: bool,
    /// indices into hub::LINKS that take part (both ends in use)
    links_on: Vec<usize>,
    /// cells too far outside the array to be judged at all
    excluded: Vec<bool>,
}

impl Field {
    /// A field over the links whose nodes are in use (hub::set_active).
    pub fn new() -> Field {
        Field::with_links((0..6).filter(|l| crate::hub::link_active(*l)).collect())
    }

    /// The same over an explicit set of links — for tests, which must not
    /// touch the process-wide node mask while other tests run beside them.
    pub fn with_links(links_on: Vec<usize>) -> Field {
        // The outline of the nodes these links join. Outside it, with three
        // nodes, only one link reaches at all — every cell there reads exactly
        // like a point on that link, so they are left out rather than allowed
        // to win. A margin keeps a hand right on an edge link in play. With
        // all four nodes the outline is the square and nothing is excluded.
        let poly: Vec<(f32, f32)> = {
            let nd = nodes();
            let mut used: Vec<usize> = links_on.iter()
                .flat_map(|l| [crate::hub::LINKS[*l].0, crate::hub::LINKS[*l].1]).collect();
            used.sort();
            used.dedup();
            used.into_iter().map(|i| nd[i]).collect()
        };
        let margin = 0.5 * lambda();
        let mut excluded = Vec::with_capacity(CELLS);
        let mut templates = Vec::with_capacity(CELLS);
        for gy in 0..GRID {
            for gx in 0..GRID {
                let cx = (gx as f32 + 0.5) * room() / GRID as f32;
                let cy = (gy as f32 + 0.5) * room() / GRID as f32;
                templates.push(predict(cx, cy));
                excluded.push(poly.len() >= 3 && outside(&poly, cx, cy) > margin);
            }
        }
        Field {
            templates,
            grid: [0.0; CELLS],
            target: [0.0; CELLS],
            est: (room() / 2.0, room() / 2.0),
            conf: 0.0,
            seeded: false,
            links_on,
            excluded,
        }
    }

    /// Fingerprint mode: draw a blob on a trained spot, or an empty field.
    /// Uses the same easing as update(), so the picture moves the same way
    /// whichever model is driving it.
    pub fn show_spot(&mut self, spot: Option<(f32, f32, f32)>, dt: f32) {
        match spot {
            None => self.target = [0.0; CELLS],
            Some((x, y, _)) => {
                let w = (room() * 0.16).max(0.05);       // blob radius, metres
                for gy in 0..GRID {
                    for gx in 0..GRID {
                        let cx = (gx as f32 + 0.5) * room() / GRID as f32;
                        let cy = (gy as f32 + 0.5) * room() / GRID as f32;
                        let d2 = (cx - x).powi(2) + (cy - y).powi(2);
                        self.target[gy * GRID + gx] = (-d2 / (2.0 * w * w)).exp();
                    }
                }
            }
        }
        if !self.seeded {
            self.grid = self.target;
            self.seeded = true;
        } else {
            let k = 1.0 - 0.0015f32.powf(dt.clamp(0.001, 0.5));
            for i in 0..CELLS {
                self.grid[i] += (self.target[i] - self.grid[i]) * k;
            }
        }
        let k = 1.0 - 0.02f32.powf(dt.clamp(0.001, 0.5));
        match spot {
            Some((x, y, c)) => {
                self.est.0 += (x - self.est.0) * k;
                self.est.1 += (y - self.est.1) * k;
                self.conf += (c - self.conf) * k;
            }
            None => self.conf += (0.0 - self.conf) * k,
        }
    }

    /// New measurements in; `dt` is seconds since the last call.
    pub fn update(&mut self, y: &[f32; 6], dt: f32) {
        // Links to a node that is not in use carry no information. Read as
        // zero they would be "clear", and a clear link is evidence: it rules
        // out every cell it crosses. So they are left out of the match.
        let on = self.links_on.clone();
        let ymax = on.iter().map(|l| y[*l]).fold(0.0f32, f32::max);
        let ynorm2 = on.iter().map(|l| y[*l] * y[*l]).sum::<f32>();

        if ymax < quiet() {
            self.target = [0.0; CELLS];      // nothing to explain
        } else {
            let denom = 2.0 * SIGMA * SIGMA * ynorm2.max(0.04);
            let mut max = 1e-6f32;
            for (i, t) in self.templates.iter().enumerate() {
                if self.excluded[i] {
                    self.target[i] = 0.0;
                    continue;
                }
                let mut dot = 0.0;
                let mut tt = 0.0;
                for &l in &on {
                    dot += y[l] * t[l];
                    tt += t[l] * t[l];
                }
                // Attenuation saturates at 1, so no real body is "stronger"
                // than a full block. Without this cap a cell barely touching a
                // link could explain any reading by scaling its faint shadow
                // up — harmless with six links, but with three it made the
                // whole far side of a single link fit as well as the link.
                let amp = if tt > 1e-9 { (dot / tt).clamp(0.0, 1.0) } else { 0.0 };
                let mut err = 0.0;
                for &l in &on {
                    let r = y[l] - amp * t[l];
                    err += r * r;
                }
                let score = (-err / denom).exp();
                self.target[i] = score;
                if score > max {
                    max = score;
                }
            }
            for v in self.target.iter_mut() {
                *v /= max;                   // display scale: best cell is 1.0
            }
        }

        if !self.seeded {
            self.grid = self.target;
            self.seeded = true;
        } else {
            let k = 1.0 - 0.0015f32.powf(dt.clamp(0.001, 0.5));
            for i in 0..CELLS {
                self.grid[i] += (self.target[i] - self.grid[i]) * k;
            }
        }
        self.track(dt, ymax);
    }

    fn track(&mut self, dt: f32, ymax: f32) {
        let (mut bi, mut bv) = (0usize, -1.0f32);
        for (i, v) in self.grid.iter().enumerate() {
            if *v > bv {
                bv = *v;
                bi = i;
            }
        }
        let gx = (bi % GRID) as i32;
        let gy = (bi / GRID) as i32;
        let at = |x: i32, y: i32| -> f32 {
            if x < 0 || y < 0 || x >= GRID as i32 || y >= GRID as i32 {
                0.0
            } else {
                self.grid[y as usize * GRID + x as usize]
            }
        };
        let sub = |m: f32, c: f32, p: f32| {
            let d = m - 2.0 * c + p;
            if d.abs() < 1e-6 { 0.0 } else { (0.5 * (m - p) / d).clamp(-0.5, 0.5) }
        };
        let px = (gx as f32 + 0.5 + sub(at(gx - 1, gy), bv, at(gx + 1, gy))) * room() / GRID as f32;
        let py = (gy as f32 + 0.5 + sub(at(gx, gy - 1), bv, at(gx, gy + 1))) * room() / GRID as f32;

        // confidence: is there a rival answer somewhere else in the room? With
        // four corner nodes, mirrored positions read almost the same, and that
        // should show as low confidence rather than a confident wrong fix.
        let mut rival = 0.0f32;
        for (i, v) in self.grid.iter().enumerate() {
            let cx = ((i % GRID) as f32 + 0.5) * room() / GRID as f32;
            let cy = ((i / GRID) as f32 + 0.5) * room() / GRID as f32;
            if (cx - px).hypot(cy - py) >= rival_min() && *v > rival {
                rival = *v;
            }
        }
        let unique = if bv > 1e-6 { 1.0 - rival / bv } else { 0.0 };
        let strength = (ymax / 0.35).min(1.0);
        let conf = (unique * 2.2).clamp(0.0, 1.0) * strength;

        let k = 1.0 - 0.02f32.powf(dt.clamp(0.001, 0.5));
        self.est.0 += (px - self.est.0) * k;
        self.est.1 += (py - self.est.1) * k;
        self.conf += (conf - self.conf) * k;
    }

    /// Smooth sample of the grid in 0..1 texture coordinates.
    pub fn sample(&self, u: f32, v: f32) -> f32 {
        let x = (u * GRID as f32 - 0.5).clamp(-0.5, GRID as f32 - 0.5);
        let y = (v * GRID as f32 - 0.5).clamp(-0.5, GRID as f32 - 0.5);
        let x0 = x.floor();
        let y0 = y.floor();
        let fx = x - x0;
        let fy = y - y0;
        // smoothstep weights: softer than bilinear, far cheaper than bicubic
        let sx = fx * fx * (3.0 - 2.0 * fx);
        let sy = fy * fy * (3.0 - 2.0 * fy);
        let at = |gx: i32, gy: i32| -> f32 {
            let cx = gx.clamp(0, GRID as i32 - 1) as usize;
            let cy = gy.clamp(0, GRID as i32 - 1) as usize;
            self.grid[cy * GRID + cx]
        };
        let (ix, iy) = (x0 as i32, y0 as i32);
        let top = at(ix, iy) + (at(ix + 1, iy) - at(ix, iy)) * sx;
        let bot = at(ix, iy + 1) + (at(ix + 1, iy + 1) - at(ix, iy + 1)) * sx;
        (top + (bot - top) * sy).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run the field to convergence with someone standing at (x, y).
    fn settle(x: f32, y: f32) -> Field {
        let mut f = Field::new();
        let truth = predict(x, y).map(|v| v * 0.75);
        f.update(&truth, 1.0);
        for _ in 0..60 {
            f.update(&truth, 0.2);
        }
        f
    }

    #[test]
    fn it_finds_someone_standing_near_a_corner() {
        // the case that used to land in the corner at 0.44, 0.44
        let f = settle(1.0, 1.0);
        let (x, y) = f.est;
        let err = (x - 1.0).hypot(y - 1.0);
        assert!(err < 0.35, "estimate {x:.2},{y:.2} is {err:.2} m out");
    }

    #[test]
    fn a_fingerprint_spot_lands_where_it_says() {
        let mut f = Field::new();
        let (x, y) = square_to_field(0.2, 0.2);
        for _ in 0..40 {
            f.show_spot(Some((x, y, 0.8)), 0.1);
        }
        assert!((f.est.0 - x).abs() < 0.05 && (f.est.1 - y).abs() < 0.05, "marker on the spot");
        let peak = (0..CELLS).max_by(|a, b| f.grid[*a].total_cmp(&f.grid[*b])).unwrap();
        let (cx, cy) = (((peak % GRID) as f32 + 0.5) * room() / GRID as f32,
                        ((peak / GRID) as f32 + 0.5) * room() / GRID as f32);
        assert!((cx - x).hypot(cy - y) < room() / GRID as f32 * 1.5, "blob under the marker");
        for _ in 0..60 {
            f.show_spot(None, 0.1);
        }
        assert!(f.grid.iter().all(|v| *v < 0.05), "no hand clears the field");
    }

    #[test]
    fn the_triangle_layout_is_equilateral_and_fits() {
        let r = 1.0 / (1.0 - 2.0 * INSET);            // a 1 m span
        let i = r * INSET;
        let span = r - 2.0 * i;
        let h = span * 3f32.sqrt() / 2.0;
        let nd = layout_nodes((i, (r - h) / 2.0, span, h), true, &[0, 1, 3]);
        let d = |a: usize, b: usize| (nd[a].0 - nd[b].0).hypot(nd[a].1 - nd[b].1);
        for (a, b) in [(0, 1), (1, 3), (3, 0)] {
            assert!((d(a, b) - 1.0).abs() < 1e-4, "N{a}-N{b} is {:.4} m", d(a, b));
        }
        for p in [nd[0], nd[1], nd[3]] {
            assert!(p.0 >= 0.0 && p.0 <= r && p.1 >= 0.0 && p.1 <= r, "inside the field");
        }
        assert!(nd[3].1 > nd[0].1, "the third node is the bottom point");
    }

    #[test]
    fn span_sets_a_field_that_puts_the_nodes_that_far_apart() {
        for span in [0.8f32, 1.0, 3.5, 6.0] {
            let r = room_for_span(span);
            let i = r * INSET;
            // adjacent nodes sit `span` apart in the field this returns
            assert!(((r - i) - i - span).abs() < 1e-3, "span {span} -> room {r}");
        }
        assert!((room_for_span(3.5) - 4.0).abs() < 1e-3, "the old default still holds");
    }

    #[test]
    fn it_finds_someone_in_the_middle() {
        let f = settle(2.0, 2.0);
        let err = (f.est.0 - 2.0).hypot(f.est.1 - 2.0);
        assert!(err < 0.35, "estimate {:.2},{:.2} is {err:.2} m out", f.est.0, f.est.1);
    }

    #[test]
    fn accuracy_across_the_room() {
        let pts = [(0.6, 0.6), (1.0, 1.0), (1.0, 3.0), (3.0, 1.0), (2.0, 2.0), (2.0, 3.4), (3.2, 0.8)];
        let mut total = 0.0;
        for (tx, ty) in pts {
            let f = settle(tx, ty);
            total += (f.est.0 - tx).hypot(f.est.1 - ty);
        }
        let mean = total / pts.len() as f32;
        assert!(mean < 0.35, "mean error {mean:.2} m across the room");
    }

    #[test]
    fn a_mirrored_pair_is_reported_as_uncertain() {
        // (1.5, 2.5) and its reflection read almost the same to this geometry
        let ambiguous = settle(1.5, 2.5);
        let clear = settle(0.6, 0.6);
        assert!(
            ambiguous.conf < clear.conf - 0.3,
            "ambiguous {:.2} should be well below unambiguous {:.2}",
            ambiguous.conf,
            clear.conf
        );
    }

    /// The same with only some links in use.
    fn settle_on(links: &[usize], x: f32, y: f32) -> Field {
        let mut f = Field::with_links(links.to_vec());
        let mut truth = predict(x, y).map(|v| v * 0.75);
        for l in 0..6 {
            if !links.contains(&l) {
                truth[l] = 0.0;          // a dead board reports nothing
            }
        }
        for _ in 0..60 {
            f.update(&truth, 0.2);
        }
        f
    }

    #[test]
    fn three_nodes_still_tell_which_link_is_blocked() {
        // N2 gone: N0-N1, N0-N3, N1-N3 remain (indices 0, 2, 4). Three links
        // cannot say where *along* a link a hand is — every point on a line of
        // sight predicts the same shadow — but they do say which link it is on.
        let three = [0usize, 2, 4];
        let nd = nodes();
        let off_line = |p: (f32, f32), a: usize, b: usize| {
            let ((ax, ay), (bx, by)) = (nd[a], nd[b]);
            ((bx - ax) * (ay - p.1) - (ax - p.0) * (by - ay)).abs() / (bx - ax).hypot(by - ay)
        };
        let lerp = |a: usize, b: usize, t: f32| (nd[a].0 + (nd[b].0 - nd[a].0) * t, nd[a].1 + (nd[b].1 - nd[a].1) * t);
        for (a, b) in [(0usize, 1usize), (0, 3), (1, 3)] {
            let (x, y) = lerp(a, b, 0.5);
            let f = settle_on(&three, x, y);
            let d = off_line(f.est, a, b);
            // within that link's own shadow, which is about lambda wide
            assert!(d < 0.8 * lambda(), "hand on N{a}-N{b}: estimate {:.2},{:.2} is {d:.2} m off that link", f.est.0, f.est.1);
        }
    }

    #[test]
    fn a_dead_board_is_not_read_as_clear_links() {
        // Someone near N1 on the N0-N1 edge. If the three links to a dead N2
        // were scored as "clear", they would push the estimate away from N1's
        // side. Left out, the estimate stays put.
        let r = room();
        let (x, y) = (0.62 * r, 0.22 * r);
        let masked = settle_on(&[0, 2, 4], x, y);
        let mut naive = Field::with_links((0..6).collect());
        let mut truth = predict(x, y).map(|v| v * 0.75);
        for l in [1usize, 3, 5] {
            truth[l] = 0.0;
        }
        for _ in 0..60 {
            naive.update(&truth, 0.2);
        }
        let e_masked = (masked.est.0 - x).hypot(masked.est.1 - y);
        let e_naive = (naive.est.0 - x).hypot(naive.est.1 - y);
        assert!(e_masked <= e_naive + 1e-3, "masked {e_masked:.3} m vs naive {e_naive:.3} m");
    }

    #[test]
    fn a_quiet_room_stays_dark_and_unconfident() {
        let mut f = Field::new();
        f.update(&[0.0; 6], 1.0);
        assert!(f.grid.iter().all(|v| *v < 0.01));
        assert!(f.sample(0.5, 0.5) < 0.01);
        assert!(f.conf < 0.05);
    }

    #[test]
    fn sampling_never_leaves_the_range() {
        let f = settle(2.0, 2.0);
        for i in 0..50 {
            let t = i as f32 / 49.0;
            for v in [f.sample(t, 0.0), f.sample(0.0, t), f.sample(t, 1.0), f.sample(1.0, t), f.sample(t, t)] {
                assert!((0.0..=1.0).contains(&v));
            }
        }
    }
}
