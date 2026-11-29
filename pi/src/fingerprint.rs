//! Fingerprint localisation: which of a few trained spots is the hand on?
//!
//! The physics model (field.rs) asks where a body would have to be to cast the
//! measured shadows. On a 1 m table square that breaks down: table reflections,
//! board antenna patterns that differ by 20 dB, a hand that is small against
//! the shadow zone and sometimes *raises* a link by reflecting into it. A
//! fingerprint ignores all of that. It records what the twelve directions look
//! like with the hand on each spot, then matches live readings to the closest.
//!
//! Measured by replaying a real recording through this code (meshcue --replay),
//! five spots, trained on one pass and scored on another: once the hand has
//! settled, right spot 81-93% and "no hand" 100%; counting every second
//! including the moments just after a change, 78-84% and 84-86%. Without the
//! noise weighting it was ~72%; without the look-alike test, drift locked
//! "no hand" up entirely; with drift tracking at 0.3 the baseline swallowed
//! weak spots.
//!
//! File format (plain text, built by tools/fingerprint.py):
//!
//!   window_ms 2000
//!   on 3.5            presence enters above this, noise units
//!   off 2.7           ...and stays while above this
//!   look 0.5          and the change must resemble a trained spot this well
//!   track_absent 0.1  baseline drift tracking per evaluation, no hand
//!   track_present 0.01   ...and with a hand (so drift can never lock it up)
//!   noise n0 .. n11   per-direction RSSI jitter with the square empty, dB
//!   spot NAME u v t0 .. t11   u,v = position in the node square, 0..1
//!
//! Directions are rx-major, skipping rx == tx: rx0<-tx1, rx0<-tx2, rx0<-tx3,
//! rx1<-tx0, rx1<-tx2, ... — the same order tools/fingerprint.py writes.

pub const DIRS: usize = 12;

/// Index of the direction "rx heard tx" in the fingerprint's order.
pub fn dir_index(rx: usize, tx: usize) -> usize {
    rx * 3 + if tx < rx { tx } else { tx - 1 }
}

#[derive(Clone, Debug)]
pub struct Spot {
    pub name: String,
    pub u: f32,
    pub v: f32,
    /// noise-weighted drop pattern, scaled to unit length
    pub t: [f32; DIRS],
}

#[derive(Clone, Debug)]
pub struct Fingerprint {
    pub window_ms: u64,
    pub on: f32,
    pub off: f32,
    pub look: f32,
    pub track_absent: f32,
    pub track_present: f32,
    pub noise: [f32; DIRS],
    pub spots: Vec<Spot>,
}

fn unit(mut t: [f32; DIRS]) -> [f32; DIRS] {
    let n = t.iter().map(|v| v * v).sum::<f32>().sqrt();
    if n > 1e-9 {
        for v in t.iter_mut() {
            *v /= n;
        }
    }
    t
}

fn twelve(words: &[&str], what: &str) -> Result<[f32; DIRS], String> {
    if words.len() != DIRS {
        return Err(format!("{what}: need {DIRS} numbers, found {}", words.len()));
    }
    let mut out = [0.0; DIRS];
    for (i, w) in words.iter().enumerate() {
        out[i] = w.parse().map_err(|_| format!("{what}: '{w}' is not a number"))?;
    }
    Ok(out)
}

impl Fingerprint {
    pub fn parse(text: &str) -> Result<Fingerprint, String> {
        let mut fp = Fingerprint {
            window_ms: 2000,
            on: 3.5,
            off: 2.7,
            look: 0.5,
            track_absent: 0.1,
            track_present: 0.01,
            noise: [1.0; DIRS],
            spots: Vec::new(),
        };
        let mut have_noise = false;
        for (n, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let w: Vec<&str> = line.split_whitespace().collect();
            let num = |i: usize| -> Result<f32, String> {
                w.get(i)
                    .ok_or_else(|| format!("line {}: missing value", n + 1))?
                    .parse()
                    .map_err(|_| format!("line {}: bad number", n + 1))
            };
            match w[0] {
                "window_ms" => fp.window_ms = num(1)? as u64,
                "on" => fp.on = num(1)?,
                "off" => fp.off = num(1)?,
                "look" => fp.look = num(1)?,
                "track_absent" => fp.track_absent = num(1)?,
                "track_present" => fp.track_present = num(1)?,
                "noise" => {
                    fp.noise = twelve(&w[1..], &format!("line {} noise", n + 1))?;
                    for v in fp.noise.iter_mut() {
                        *v = v.max(0.5);             // never divide by a lucky quiet link
                    }
                    have_noise = true;
                }
                "spot" => {
                    if w.len() != 4 + DIRS {
                        return Err(format!("line {}: spot needs name, u, v and {DIRS} numbers", n + 1));
                    }
                    fp.spots.push(Spot {
                        name: w[1].to_string(),
                        u: num(2)?,
                        v: num(3)?,
                        t: unit(twelve(&w[4..], &format!("line {} spot", n + 1))?),
                    });
                }
                other => return Err(format!("line {}: unknown key '{other}'", n + 1)),
            }
        }
        if !have_noise {
            return Err("no 'noise' line".into());
        }
        if fp.spots.len() < 2 {
            return Err("need at least two spots".into());
        }
        Ok(fp)
    }

    pub fn load(path: &str) -> Result<Fingerprint, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        Fingerprint::parse(&text).map_err(|e| format!("{path}: {e}"))
    }

    /// Turn raw drops in dB into noise units, so a 6 dB swing on a link that
    /// jitters 3 dB counts for less than 2 dB on a link that jitters 0.8.
    pub fn weigh(&self, drop_db: &[f32; DIRS]) -> [f32; DIRS] {
        std::array::from_fn(|i| drop_db[i] / self.noise[i])
    }

    /// Best spot by shape (cosine), with its score and the runner-up's. Shape,
    /// not size: the same spot's drops varied 2x between visits with hand
    /// height, while which links moved stayed put.
    ///
    /// Only directions marked in `measured` take part, and each template is
    /// re-normalised over those, so a fingerprint trained on four nodes still
    /// compares fairly when one board is missing.
    pub fn classify(&self, x: &[f32; DIRS], measured: &[bool; DIRS]) -> (usize, f32, f32) {
        let n = (0..DIRS).filter(|d| measured[*d]).map(|d| x[d] * x[d]).sum::<f32>().sqrt();
        let mut best = (0usize, -2.0f32);
        let mut second = -2.0f32;
        for (i, s) in self.spots.iter().enumerate() {
            let (mut dot, mut tt) = (0.0f32, 0.0f32);
            for d in (0..DIRS).filter(|d| measured[*d]) {
                dot += x[d] * s.t[d];
                tt += s.t[d] * s.t[d];
            }
            let c = if n > 1e-9 && tt > 1e-9 { dot / (n * tt.sqrt()) } else { 0.0 };
            if c > best.1 {
                second = best.1;
                best = (i, c);
            } else if c > second {
                second = c;
            }
        }
        (best.0, best.1, second)
    }

    /// How many directions a template actually uses among `measured` — a spot
    /// whose whole pattern sat on a missing board cannot be found any more.
    pub fn coverage(&self, spot: usize, measured: &[bool; DIRS]) -> f32 {
        let t = &self.spots[spot].t;
        (0..DIRS).filter(|d| measured[*d]).map(|d| t[d] * t[d]).sum::<f32>().sqrt()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> String {
        let mut s = String::from("window_ms 2000\non 4.2\noff 3.2\nlook 0.5\n");
        s += "noise 1 1 1 1 1 1 1 1 1 1 1 1\n";
        s += "spot A 0.2 0.2 5 0 0 0 0 0 0 0 0 0 0 0\n";
        s += "spot B 0.8 0.2 0 0 0 0 0 0 0 0 0 0 0 5\n";
        s
    }

    #[test]
    fn direction_order_matches_the_python_side() {
        let mut seen = vec![];
        for rx in 0..4 {
            for tx in 0..4 {
                if rx != tx {
                    seen.push(dir_index(rx, tx));
                }
            }
        }
        assert_eq!(seen, (0..12).collect::<Vec<_>>());
    }

    #[test]
    fn parses_and_normalises() {
        let fp = Fingerprint::parse(&sample()).unwrap();
        assert_eq!(fp.spots.len(), 2);
        assert!((fp.spots[0].t[0] - 1.0).abs() < 1e-6, "templates are unit length");
    }

    #[test]
    fn classifies_by_shape_not_size() {
        let fp = Fingerprint::parse(&sample()).unwrap();
        let all = [true; DIRS];
        let mut x = [0.0; DIRS];
        x[11] = 0.3;                 // tiny, but shaped like B
        assert_eq!(fp.classify(&x, &all).0, 1);
        x[11] = 30.0;                // huge, same shape
        assert_eq!(fp.classify(&x, &all).0, 1);
    }

    #[test]
    fn a_missing_direction_does_not_count_against_a_spot() {
        // B lives mostly on direction 11 with a little on 10. With 11 gone
        // (its board is dead), a reading on 10 alone must still say B.
        let mut s = String::from("noise 1 1 1 1 1 1 1 1 1 1 1 1\n");
        s += "spot A 0.2 0.2 5 0 0 0 0 0 0 0 0 0 0 0\n";
        s += "spot B 0.8 0.2 0 0 0 0 0 0 0 0 0 0 2 5\n";
        let fp = Fingerprint::parse(&s).unwrap();
        let mut measured = [true; DIRS];
        measured[11] = false;
        let mut x = [0.0; DIRS];
        x[10] = 2.0;
        let (best, score, _) = fp.classify(&x, &measured);
        assert_eq!(best, 1);
        assert!(score > 0.99, "B over the directions that remain is exactly this shape: {score}");
    }

    #[test]
    fn rejects_a_broken_file() {
        assert!(Fingerprint::parse("noise 1 2 3\n").is_err());
        assert!(Fingerprint::parse("spot A 0 0 1 2\n").is_err());
        assert!(Fingerprint::parse("bogus 1\nnoise 1 1 1 1 1 1 1 1 1 1 1 1\n").is_err());
    }
}
