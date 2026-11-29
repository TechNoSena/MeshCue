//! Software canvas: a flat 0xRRGGBB buffer, primitives, a 5x7 pixel font and
//! the CRT post-processing. No dependencies, no GPU — a frame at 800x480 costs
//! a few milliseconds on a Pi 3B.

pub type Color = u32;

pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
    ((r as u32) << 16) | ((g as u32) << 8) | b as u32
}
pub fn parts(c: Color) -> (u32, u32, u32) {
    ((c >> 16) & 0xff, (c >> 8) & 0xff, c & 0xff)
}
pub fn scale(c: Color, f: f32) -> Color {
    let (r, g, b) = parts(c);
    let m = |v: u32| ((v as f32 * f).clamp(0.0, 255.0)) as u32;
    rgb(m(r) as u8, m(g) as u8, m(b) as u8)
}
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let (ar, ag, ab) = parts(a);
    let (br, bg, bb) = parts(b);
    let f = |x: u32, y: u32| (x as f32 + (y as f32 - x as f32) * t).clamp(0.0, 255.0) as u8;
    rgb(f(ar, br), f(ag, bg), f(ab, bb))
}
pub fn add(a: Color, b: Color) -> Color {
    let (ar, ag, ab) = parts(a);
    let (br, bg, bb) = parts(b);
    let f = |x: u32, y: u32| (x + y).min(255) as u8;
    rgb(f(ar, br), f(ag, bg), f(ab, bb))
}

pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub px: Vec<Color>,
}

impl Canvas {
    pub fn new(w: usize, h: usize) -> Canvas {
        Canvas { w, h, px: vec![0; w * h] }
    }

    #[inline]
    pub fn set(&mut self, x: i32, y: i32, c: Color) {
        if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h {
            self.px[y as usize * self.w + x as usize] = c;
        }
    }

    #[inline]
    pub fn get(&self, x: i32, y: i32) -> Color {
        if x >= 0 && y >= 0 && (x as usize) < self.w && (y as usize) < self.h {
            self.px[y as usize * self.w + x as usize]
        } else {
            0
        }
    }

    #[inline]
    #[allow(dead_code)]
    pub fn blend(&mut self, x: i32, y: i32, c: Color, a: f32) {
        if a <= 0.0 {
            return;
        }
        if a >= 1.0 {
            self.set(x, y, c);
            return;
        }
        let under = self.get(x, y);
        self.set(x, y, mix(under, c, a));
    }

    pub fn clear(&mut self, c: Color) {
        for p in self.px.iter_mut() {
            *p = c;
        }
    }

    pub fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, c: Color) {
        for yy in y.max(0)..(y + h).min(self.h as i32) {
            let row = yy as usize * self.w;
            for xx in x.max(0)..(x + w).min(self.w as i32) {
                self.px[row + xx as usize] = c;
            }
        }
    }

    pub fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: Color) {
        self.fill(x, y, w, 1, c);
        self.fill(x, y + h - 1, w, 1, c);
        self.fill(x, y, 1, h, c);
        self.fill(x + w - 1, y, 1, h, c);
    }

    /// Two nested rectangles, the way an 80s UI drew a frame.
    #[allow(dead_code)]
    pub fn double_rect(&mut self, x: i32, y: i32, w: i32, h: i32, outer: Color, inner: Color) {
        self.rect(x, y, w, h, outer);
        self.rect(x + 2, y + 2, w - 4, h - 4, inner);
    }

    pub fn hline(&mut self, x: i32, y: i32, w: i32, c: Color) {
        self.fill(x, y, w, 1, c);
    }
    pub fn vline(&mut self, x: i32, y: i32, h: i32, c: Color) {
        self.fill(x, y, 1, h, c);
    }

    pub fn dotted_h(&mut self, x: i32, y: i32, w: i32, step: i32, c: Color) {
        let mut i = 0;
        while i < w {
            self.set(x + i, y, c);
            i += step;
        }
    }
    pub fn dotted_v(&mut self, x: i32, y: i32, h: i32, step: i32, c: Color) {
        let mut i = 0;
        while i < h {
            self.set(x, y + i, c);
            i += step;
        }
    }

    pub fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: Color) {
        let (dx, dy) = ((x1 - x0).abs(), -(y1 - y0).abs());
        let (sx, sy) = (if x0 < x1 { 1 } else { -1 }, if y0 < y1 { 1 } else { -1 });
        let (mut x, mut y, mut err) = (x0, y0, dx + dy);
        loop {
            self.set(x, y, c);
            if x == x1 && y == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x += sx;
            }
            if e2 <= dx {
                err += dx;
                y += sy;
            }
        }
    }

    /// Dashed line with a moving offset, for "this link is live" motion.
    pub fn dashed(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, on: i32, off: i32, phase: i32, c: Color) {
        let steps = ((x1 - x0).abs().max((y1 - y0).abs())).max(1);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let p = (i + phase).rem_euclid(on + off);
            if p < on {
                let x = x0 as f32 + (x1 - x0) as f32 * t;
                let y = y0 as f32 + (y1 - y0) as f32 * t;
                self.set(x.round() as i32, y.round() as i32, c);
            }
        }
    }

    pub fn circle(&mut self, cx: i32, cy: i32, r: i32, c: Color) {
        let (mut x, mut y, mut d) = (r, 0, 1 - r);
        while x >= y {
            for (a, b) in [(x, y), (y, x), (-x, y), (-y, x), (x, -y), (y, -x), (-x, -y), (-y, -x)] {
                self.set(cx + a, cy + b, c);
            }
            y += 1;
            if d < 0 {
                d += 2 * y + 1;
            } else {
                x -= 1;
                d += 2 * (y - x) + 1;
            }
        }
    }

    pub fn disc(&mut self, cx: i32, cy: i32, r: i32, c: Color) {
        for dy in -r..=r {
            for dx in -r..=r {
                if dx * dx + dy * dy <= r * r {
                    self.set(cx + dx, cy + dy, c);
                }
            }
        }
    }

    /* ---------- text ---------- */

    pub fn text(&mut self, x: i32, y: i32, s: &str, px: i32, c: Color) -> i32 {
        let mut cx = x;
        for ch in s.chars() {
            let g = glyph(ch);
            for (row, bits) in g.iter().enumerate() {
                for col in 0..5 {
                    if bits & (1 << (4 - col)) != 0 {
                        self.fill(cx + col * px, y + row as i32 * px, px, px, c);
                    }
                }
            }
            cx += 6 * px;
        }
        cx
    }

    pub fn text_w(s: &str, px: i32) -> i32 {
        s.chars().count() as i32 * 6 * px - px
    }

    pub fn text_right(&mut self, right: i32, y: i32, s: &str, px: i32, c: Color) {
        let w = Canvas::text_w(s, px);
        self.text(right - w, y, s, px, c);
    }

    pub fn text_center(&mut self, cx: i32, y: i32, s: &str, px: i32, c: Color) {
        let w = Canvas::text_w(s, px);
        self.text(cx - w / 2, y, s, px, c);
    }

    /// Text on a filled bar — the inverse-video header 80s software used.
    #[allow(dead_code)]
    pub fn label_bar(&mut self, x: i32, y: i32, w: i32, s: &str, px: i32, bg: Color, fg: Color) {
        let h = 7 * px + 2 * px;
        self.fill(x, y, w, h, bg);
        self.text(x + px * 2, y + px, s, px, fg);
    }



    /// Horizontal gradient fill.
    pub fn grad_h(&mut self, x: i32, y: i32, w: i32, h: i32, a: Color, b: Color) {
        if w <= 0 {
            return;
        }
        for i in 0..w {
            let t = i as f32 / (w - 1).max(1) as f32;
            self.fill(x + i, y, 1, h, mix(a, b, t));
        }
    }

    /// Vertical gradient fill.
    pub fn grad_v(&mut self, x: i32, y: i32, w: i32, h: i32, a: Color, b: Color) {
        if h <= 0 {
            return;
        }
        for j in 0..h {
            let t = j as f32 / (h - 1).max(1) as f32;
            self.fill(x, y + j, w, 1, mix(a, b, t));
        }
    }

    /// A bar that fades in from its own dim end and caps with a bright edge.
    pub fn meter(&mut self, x: i32, y: i32, w: i32, h: i32, col: Color, cap: Color) {
        if w <= 0 {
            return;
        }
        self.grad_h(x, y, w, h, scale(col, 0.30), col);
        self.vline(x + w - 1, y - 1, h + 2, cap);
    }

    /* ---------- HUD chrome ---------- */

    /// Rectangle with the corners cut off, the staple of a HUD frame.
    pub fn chamfer(&mut self, x: i32, y: i32, w: i32, h: i32, cut: i32, c: Color) {
        let (x2, y2) = (x + w - 1, y + h - 1);
        self.hline(x + cut, y, w - 2 * cut, c);
        self.hline(x + cut, y2, w - 2 * cut, c);
        self.vline(x, y + cut, h - 2 * cut, c);
        self.vline(x2, y + cut, h - 2 * cut, c);
        self.line(x, y + cut, x + cut, y, c);
        self.line(x2 - cut, y, x2, y + cut, c);
        self.line(x, y2 - cut, x + cut, y2, c);
        self.line(x2 - cut, y2, x2, y2 - cut, c);
    }

    /// Only the corners — lighter than a full frame, and reads as a HUD.
    pub fn brackets(&mut self, x: i32, y: i32, w: i32, h: i32, len: i32, c: Color) {
        let (x2, y2) = (x + w - 1, y + h - 1);
        self.hline(x, y, len, c);
        self.vline(x, y, len, c);
        self.hline(x2 - len, y, len, c);
        self.vline(x2, y, len, c);
        self.hline(x, y2, len, c);
        self.vline(x, y2 - len, len, c);
        self.hline(x2 - len, y2, len, c);
        self.vline(x2, y2 - len, len, c);
    }

    /// Diagonal hatching, for inert areas that still want texture.
    pub fn hatch(&mut self, x: i32, y: i32, w: i32, h: i32, step: i32, c: Color) {
        let mut d = -h;
        while d < w {
            let (mut px, mut py) = (x + d, y);
            while px < x + w && py < y + h {
                if px >= x {
                    self.set(px, py, c);
                }
                px += 1;
                py += 1;
            }
            d += step;
        }
    }

    /// A row of bars of varying width — the barcode motif, from a fixed seed so
    /// it does not flicker between frames.
    pub fn barcode(&mut self, x: i32, y: i32, w: i32, h: i32, seed: u32, c: Color) {
        let mut st = seed | 1;
        let mut px = x;
        while px < x + w {
            st ^= st << 13;
            st ^= st >> 17;
            st ^= st << 5;
            let bar = 1 + (st % 3) as i32;
            if st & 8 != 0 {
                self.fill(px, y, bar.min(x + w - px), h, c);
            }
            px += bar + 1;
        }
    }

    /// Small chevrons pointing right, used as flow markers.
    pub fn chevron(&mut self, x: i32, y: i32, size: i32, c: Color) {
        for i in 0..size {
            self.set(x + i, y - size + i, c);
            self.set(x + i, y + size - i, c);
        }
    }

    /// A tick rule: long marks every `major`, short ones between.
    pub fn ruler(&mut self, x: i32, y: i32, w: i32, step: i32, major: i32, short: i32, long: i32, c: Color) {
        let mut i = 0;
        let mut n = 0;
        while i < w {
            let len = if n % major == 0 { long } else { short };
            self.vline(x + i, y, len, c);
            i += step;
            n += 1;
        }
    }

    /// An angled tab with a label, for panel headers.
    pub fn tab(&mut self, x: i32, y: i32, text: &str, px: i32, line: Color, fg: Color) -> i32 {
        let tw = Canvas::text_w(text, px) + 6 * px;
        let h = 9 * px;
        let slant = h / 2;
        self.hline(x, y, tw, line);
        self.vline(x, y, h, line);
        self.hline(x, y + h, tw - slant, line);
        self.line(x + tw - slant, y + h, x + tw, y + h - slant, line);
        self.vline(x + tw, y, h - slant, line);
        self.text(x + 3 * px, y + px, text, px, fg);
        x + tw
    }

    /* ---------- CRT post ---------- */

    /// Darken every other row. The single most convincing CRT cue.
    pub fn scanlines(&mut self, strength: f32) {
        for y in (1..self.h).step_by(2) {
            let row = y * self.w;
            for x in 0..self.w {
                self.px[row + x] = scale(self.px[row + x], 1.0 - strength);
            }
        }
    }

    /// Phosphor bleed: blur a quarter-size copy and add it back.
    pub fn glow(&mut self, amount: f32) {
        let (sw, sh) = (self.w / 4, self.h / 4);
        if sw < 4 || sh < 4 {
            return;
        }
        let mut small = vec![(0u32, 0u32, 0u32); sw * sh];
        for y in 0..sh {
            for x in 0..sw {
                let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
                for dy in 0..4 {
                    for dx in 0..4 {
                        let (pr, pg, pb) = parts(self.px[(y * 4 + dy) * self.w + x * 4 + dx]);
                        r += pr;
                        g += pg;
                        b += pb;
                    }
                }
                small[y * sw + x] = (r / 16, g / 16, b / 16);
            }
        }
        // one 3x3 box blur pass
        let mut blur = small.clone();
        for y in 1..sh - 1 {
            for x in 1..sw - 1 {
                let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
                for dy in 0..3 {
                    for dx in 0..3 {
                        let (pr, pg, pb) = small[(y + dy - 1) * sw + x + dx - 1];
                        r += pr;
                        g += pg;
                        b += pb;
                    }
                }
                blur[y * sw + x] = (r / 9, g / 9, b / 9);
            }
        }
        for y in 0..self.h {
            let sy = (y / 4).min(sh - 1);
            for x in 0..self.w {
                let sx = (x / 4).min(sw - 1);
                let (r, g, b) = blur[sy * sw + sx];
                let glow = rgb(
                    (r as f32 * amount) as u8,
                    (g as f32 * amount) as u8,
                    (b as f32 * amount) as u8,
                );
                self.px[y * self.w + x] = add(self.px[y * self.w + x], glow);
            }
        }
    }

    pub fn vignette(&mut self, strength: f32) {
        let (cx, cy) = (self.w as f32 / 2.0, self.h as f32 / 2.0);
        let maxd = (cx * cx + cy * cy).sqrt();
        for y in 0..self.h {
            for x in 0..self.w {
                let dx = x as f32 - cx;
                let dy = y as f32 - cy;
                let d = (dx * dx + dy * dy).sqrt() / maxd;
                let f = 1.0 - (d * d) * strength;
                let i = y * self.w + x;
                self.px[i] = scale(self.px[i], f);
            }
        }
    }

    /// Binary PPM, so a frame can be checked over SSH or turned into a PNG.
    pub fn write_ppm(&self, path: &str) -> std::io::Result<()> {
        use std::io::Write;
        let mut out = Vec::with_capacity(self.w * self.h * 3 + 32);
        out.extend_from_slice(format!("P6\n{} {}\n255\n", self.w, self.h).as_bytes());
        for p in &self.px {
            let (r, g, b) = parts(*p);
            out.push(r as u8);
            out.push(g as u8);
            out.push(b as u8);
        }
        std::fs::File::create(path)?.write_all(&out)
    }
}

/* ---------- 5x7 font, authored here so there is nothing to install ---------- */

const BLANK: [u8; 7] = [0; 7];

pub fn glyph(ch: char) -> [u8; 7] {
    let c = ch.to_ascii_uppercase();
    match c {
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b11111],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
        '3' => [0b11111, 0b00010, 0b00100, 0b00010, 0b00001, 0b10001, 0b01110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        '.' => [0, 0, 0, 0, 0, 0b01100, 0b01100],
        ',' => [0, 0, 0, 0, 0b01100, 0b01100, 0b01000],
        ':' => [0, 0b01100, 0b01100, 0, 0b01100, 0b01100, 0],
        ';' => [0, 0b01100, 0b01100, 0, 0b01100, 0b01100, 0b01000],
        '-' => [0, 0, 0, 0b11111, 0, 0, 0],
        '+' => [0, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0],
        '*' => [0, 0b10101, 0b01110, 0b11111, 0b01110, 0b10101, 0],
        '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        '\\' => [0b10000, 0b01000, 0b01000, 0b00100, 0b00010, 0b00010, 0b00001],
        '%' => [0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011],
        '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        '[' => [0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110],
        ']' => [0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110],
        '<' => [0b00010, 0b00100, 0b01000, 0b10000, 0b01000, 0b00100, 0b00010],
        '>' => [0b01000, 0b00100, 0b00010, 0b00001, 0b00010, 0b00100, 0b01000],
        '=' => [0, 0, 0b11111, 0, 0b11111, 0, 0],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0, 0b00100],
        '?' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0, 0b00100],
        '#' => [0b01010, 0b11111, 0b01010, 0b01010, 0b01010, 0b11111, 0b01010],
        '_' => [0, 0, 0, 0, 0, 0, 0b11111],
        '|' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        '~' => [0, 0, 0b01001, 0b10110, 0, 0, 0],
        '\'' => [0b00100, 0b00100, 0, 0, 0, 0, 0],
        '"' => [0b01010, 0b01010, 0, 0, 0, 0, 0],
        '^' => [0b00100, 0b01010, 0b10001, 0, 0, 0, 0],
        '@' => [0b01110, 0b10001, 0b10111, 0b10101, 0b10111, 0b10000, 0b01110],
        '$' => [0b00100, 0b01111, 0b10100, 0b01110, 0b00101, 0b11110, 0b00100],
        '&' => [0b01100, 0b10010, 0b10100, 0b01000, 0b10101, 0b10010, 0b01101],
        '\u{00B0}' => [0b01100, 0b10010, 0b01100, 0, 0, 0, 0],   // degree
        '\u{2588}' => [0b11111; 7],                               // full block
        ' ' => BLANK,
        _ => [0b11111, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11111], // unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primitives_stay_in_bounds() {
        let mut c = Canvas::new(32, 16);
        c.clear(rgb(0, 0, 0));
        c.fill(-5, -5, 100, 100, rgb(255, 255, 255));
        assert_eq!(c.px.len(), 32 * 16);
        assert_eq!(c.get(0, 0), rgb(255, 255, 255));
        c.line(-20, -20, 200, 200, rgb(255, 0, 0));
        c.disc(31, 15, 9, rgb(0, 255, 0));
        c.text(28, 12, "ABC", 2, rgb(0, 0, 255));
        c.circle(2, 2, 40, rgb(1, 2, 3));
    }

    #[test]
    fn text_width_matches_what_is_drawn() {
        assert_eq!(Canvas::text_w("A", 1), 5);
        assert_eq!(Canvas::text_w("AB", 1), 11);
        assert_eq!(Canvas::text_w("AB", 2), 22);
    }

    #[test]
    fn colors_clamp() {
        assert_eq!(add(rgb(200, 200, 200), rgb(100, 100, 100)), rgb(255, 255, 255));
        assert_eq!(scale(rgb(100, 100, 100), 0.5), rgb(50, 50, 50));
        assert_eq!(mix(rgb(0, 0, 0), rgb(100, 200, 50), 0.5), rgb(50, 100, 25));
    }
}
