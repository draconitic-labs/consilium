//! The still art under the particles: the neural web (see `neural`) on
//! true black, at three depths. Far cells are small and out of focus; the
//! middle ones sharper; the near ones sharp, with bright bodies. Fibres are
//! fine, beaded a little along their length, and the dendrites carry
//! spines, as neurons do under a microscope. Each cell takes up its own
//! amount of stain: most are dim, a few blaze, so the web has a few bright
//! cells in front of many faint ones, as a confocal image does, instead of
//! one even grey texture. Faint light is left as true black.
//!
//! Drawn once for each size and scene, at the window's full resolution so
//! a fibre can be a pixel wide, in row bands across threads. The result is
//! four planes of light, a byte each (far, middle and near fibres, and the
//! bodies' hot cores), with the composite's vignette and shoulder already
//! applied, which `colour` then paints in a set of inks (`moods::Inks`):
//! once at rest and once in a surge's colours, so a frame adds the one
//! plate, or a blend of the two while the field surges, and the web's
//! colour can swing without drawing it again. The firing is not here: it
//! runs in the trails (`Field::fire`).

use crate::moods::Inks;
use crate::neural::{rng_for, Edge, Web, CORE, FAR, LAYERS, MID, NEAR};
use std::f32::consts::PI;

/// The planes of the sharp image: middle fibres, near fibres (and the
/// cluster's), hot cores. The far plane is its own, blurred image.
const P_MID: usize = 0;
const P_NEAR: usize = 1;
const P_HOT: usize = 2;
/// How bright each layer's fibres are.
const BRIGHT: [f32; LAYERS] = [0.26, 0.6, 1.1, 0.7];
/// Where the shoulder flattens, which the brightest byte stands for.
const PEAK: f32 = 0.6;
/// Light under this is left as true black.
const FLOOR: f32 = 0.04;
/// The soft pass under the sharp fibres: enough that a hairline is light,
/// not a line, and no more, so it does not haze the black.
const SOFT: f32 = 0.12;

/// How much stain a cell takes up, from 0.3 to 1: most cells middling to
/// dim, one in seven bright. The far plane is even (it is out of focus
/// anyway) and the cluster's cells are all well lit.
fn stain(cell: u32, layer: u8) -> f32 {
    let r = rng_for(0x57a1, cell as u64).next();
    match layer {
        FAR => 1.0,
        CORE => 0.75 + 0.25 * r,
        _ => 0.3 + 0.7 * r * r.sqrt(),
    }
}

/// A plane's light to its byte: the shoulder, the floor left black, the
/// vignette.
fn plane_byte(v: f32, vig: f32) -> u32 {
    let v = (v.max(0.0) / (1.0 + v.max(0.0) / PEAK) - FLOOR).max(0.0) * vig;
    ((v * (255.0 / PEAK)).min(255.0) + 0.5) as u32
}

/// What a band of rows adds light into: one plane (the far layer) or the
/// sharp image's three.
trait Light: Copy + Send {
    fn add(&mut self, plane: usize, a: f32);
}

impl Light for f32 {
    fn add(&mut self, _: usize, a: f32) {
        *self += a;
    }
}

impl Light for [f32; 3] {
    fn add(&mut self, plane: usize, a: f32) {
        self[plane] += a;
    }
}

/// Rows `y0..y1` of a `w`-wide image: what one thread draws into. Light
/// that falls outside its rows is left to the band it falls in.
struct Band<'a, T> {
    w: usize,
    y0: usize,
    y1: usize,
    px: &'a mut [T],
}

impl<T: Light> Band<'_, T> {
    /// Adds `a` to `plane` at a fractional position, shared bilinearly.
    fn splat(&mut self, x: f32, y: f32, c: usize, a: f32) {
        let (fx, fy) = (x - 0.5, y - 0.5);
        if fx < 0.0 || fy < 0.0 {
            return;
        }
        let (x0, y0) = (fx as usize, fy as usize);
        if x0 + 1 >= self.w || y0 + 1 < self.y0 || y0 >= self.y1 {
            return;
        }
        let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
        for (y, wy) in [(y0, 1.0 - ty), (y0 + 1, ty)] {
            if y < self.y0 || y >= self.y1 {
                continue;
            }
            let row = (y - self.y0) * self.w + x0;
            self.px[row].add(c, a * wy * (1.0 - tx));
            self.px[row + 1].add(c, a * wy * tx);
        }
    }

    /// A small round glow of radius `r` pixels.
    fn glow(&mut self, x: f32, y: f32, r: f32, c: usize, a: f32) {
        let reach = (r * 2.5).ceil() as i32;
        if (y + reach as f32 + 1.0) < self.y0 as f32 || (y - reach as f32 - 1.0) > self.y1 as f32 {
            return;
        }
        let norm = 1.0 / (PI * r * r).max(1.0);
        for dy in -reach..=reach {
            for dx in -reach..=reach {
                let d2 = (dx * dx + dy * dy) as f32;
                let k = (-d2 / (r * r)).exp() * norm;
                if k > 1e-4 {
                    self.splat(x + dx as f32, y + dy as f32, c, a * k);
                }
            }
        }
    }
}

/// The plate for a web, for a `w` × `h` window (the web is in half of
/// that): per pixel the far, middle, near and hot planes in its bytes, low
/// to high, top row first.
pub(crate) fn render(web: &Web, w: usize, h: usize, threads: usize) -> Vec<u32> {
    let z = w as f32 / web.w.max(1) as f32;
    // Full-resolution pixels per logical pixel.
    let k = web.unit * z;
    let threads = threads.max(1);
    // Each fibre's reach in the window, so a band skips the ones that
    // cannot touch it.
    let spans: Vec<(f32, f32)> = web
        .edges
        .iter()
        .map(|e| {
            let (lo, hi) = e.pts.iter().fold((f32::MAX, f32::MIN), |(lo, hi), p| {
                (lo.min(p[1]), hi.max(p[1]))
            });
            let pad = 4.0 * k + 2.0;
            (lo * z - pad, hi * z + pad)
        })
        .collect();
    let mut far = vec![0.0f32; w * h];
    let mut sharp = vec![[0.0f32; 3]; w * h];
    let band_rows = h.div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        for (i, (f, s)) in far
            .chunks_mut(band_rows * w)
            .zip(sharp.chunks_mut(band_rows * w))
            .enumerate()
        {
            let spans = &spans;
            scope.spawn(move || {
                let (y0, y1) = (i * band_rows, (i * band_rows + f.len() / w).min(h));
                let mut far = Band { w, y0, y1, px: f };
                let mut sharp = Band { w, y0, y1, px: s };
                draw_band(web, spans, z, k, &mut far, &mut sharp);
            });
        }
    });
    // The far layer out of focus.
    let r = (1.4 * k).round().max(1.0) as usize;
    let far = blur(blur(far, w, h, r, threads), w, h, r, threads);
    let mut out = vec![0u32; w * h];
    super::par_rows(&mut out, w, threads, |y0, band| {
        for (r, row) in band.chunks_mut(w).enumerate() {
            let y = y0 + r;
            let (ya, yc) = (y.saturating_sub(1), (y + 1).min(h - 1));
            let v = (y as f32 + 0.5) / h as f32;
            for (x, p) in row.iter_mut().enumerate() {
                let (xa, xc) = (x.saturating_sub(1), (x + 1).min(w - 1));
                // A tight soft pass ([1 2 1] each way) under the sharp
                // fibres, so a hairline is light, not a line.
                let tap = |yy: usize, c: usize| {
                    let row = &sharp[yy * w..];
                    row[xa][c] + 2.0 * row[x][c] + row[xc][c]
                };
                let i = y * w + x;
                let vig = super::vignette((x as f32 + 0.5) / w as f32, v);
                let mut planes = plane_byte(far[i], vig);
                for (c, &v) in sharp[i].iter().enumerate() {
                    let soft = (tap(ya, c) + 2.0 * tap(y, c) + tap(yc, c)) / 16.0;
                    planes |= plane_byte(v + soft * SOFT, vig) << (8 + 8 * c);
                }
                *p = planes;
            }
        }
    });
    out
}

/// The plate's planes (from `render`) painted in `inks`: `0x00RRGGBB` per
/// pixel, each channel held at 255.
pub(crate) fn colour(planes: &[u32], w: usize, inks: &Inks, threads: usize) -> Vec<u32> {
    let weight = |v: f32| (v * 256.0 + 0.5) as u32;
    let ink = [inks.far, inks.mid, inks.near, inks.hot].map(|c| c.map(weight));
    let mut out = vec![0u32; planes.len()];
    super::par_rows(&mut out, w, threads, |y0, band| {
        for (o, &p) in band.iter_mut().zip(&planes[y0 * w..]) {
            if p == 0 {
                continue;
            }
            let b = [p & 0xff, (p >> 8) & 0xff, (p >> 16) & 0xff, p >> 24];
            let mut rgb = 0;
            for (c, shift) in [16, 8, 0].into_iter().enumerate() {
                let v: u32 = b.iter().zip(&ink).map(|(b, ink)| b * ink[c]).sum();
                rgb |= ((v + 128) >> 8).min(255) << shift;
            }
            *o = rgb;
        }
    });
    out
}

/// One band's share of the web: every fibre, cell body and mote that can
/// reach its rows.
fn draw_band(
    web: &Web,
    spans: &[(f32, f32)],
    z: f32,
    k: f32,
    far: &mut Band<f32>,
    sharp: &mut Band<[f32; 3]>,
) {
    let (top, bottom) = (far.y0 as f32, far.y1 as f32);
    for (i, e) in web.edges.iter().enumerate() {
        let (lo, hi) = spans[i];
        if hi < top || lo > bottom {
            continue;
        }
        let b = BRIGHT[e.layer as usize] * stain(web.nodes[e.a as usize].cell, e.layer);
        match e.layer {
            FAR => stroke(far, e, i, z, k, 0, b),
            MID => stroke(sharp, e, i, z, k, P_MID, b),
            _ => stroke(sharp, e, i, z, k, P_NEAR, b),
        }
    }
    for (id, n) in web.nodes.iter().enumerate() {
        if !n.soma {
            continue;
        }
        let (x, y, size) = (n.p[0] * z, n.p[1] * z, n.size * z);
        let b = BRIGHT[n.layer as usize] * stain(id as u32, n.layer);
        // A bright core in a soft body.
        let core = size * 0.5;
        if n.layer == FAR {
            far.glow(x, y, size * 1.4, 0, b * 0.8 * peak_area(size * 1.4));
        } else {
            let plane = if n.layer == MID { P_MID } else { P_NEAR };
            sharp.glow(x, y, size * 1.4, plane, b * 0.6 * peak_area(size * 1.4));
            let hot = if n.layer == CORE { 0.6 } else { 1.2 };
            sharp.glow(x, y, core, P_HOT, b * hot * peak_area(core));
        }
    }
    for m in &web.motes {
        let r = m.r * z * 0.5;
        far.glow(m.p[0] * z, m.p[1] * z, r, 0, 0.4 * m.bright * peak_area(r));
    }
}

/// What to pass `Band::glow` for a glow of radius `r` to peak at 1.
fn peak_area(r: f32) -> f32 {
    (PI * r * r).max(1.0)
}

/// Draws a fibre as a brush run along it: stamps 0.6 px apart, as many
/// across as its width needs, so it is as bright at any width and thins to
/// a dim hairline at the tips. Its width swells and narrows a little along
/// it (the beading of a real fibre), and a dendrite near enough to see
/// carries spines: short necks off to either side with a bright head.
fn stroke<T: Light>(b: &mut Band<T>, e: &Edge, id: usize, z: f32, k: f32, c: usize, bright: f32) {
    let mut rng = rng_for(0x5b1e, id as u64);
    let phase = rng.next() * 40.0;
    let spines = e.spiny && (e.layer == NEAR || e.layer == CORE);
    let gap = |rng: &mut crate::formations::Rng| (5.0 + 7.0 * rng.next()) * k;
    let mut next_spine = gap(&mut rng);
    let mut s = 0.0f32;
    for i in 1..e.pts.len() {
        let (p, q) = (e.pts[i - 1], e.pts[i]);
        let (p, q) = ([p[0] * z, p[1] * z], [q[0] * z, q[1] * z]);
        let (w0, w1) = (e.width[i - 1] * z, e.width[i] * z);
        let (dx, dy) = (q[0] - p[0], q[1] - p[1]);
        let seg = dx.hypot(dy);
        if seg <= 1e-4 {
            continue;
        }
        let (nx, ny) = (-dy / seg, dx / seg);
        let n = (seg / 0.6).ceil() as usize;
        let ds = seg / n as f32;
        for j in 0..n {
            let t = (j as f32 + 0.5) / n as f32;
            let (x, y) = (p[0] + dx * t, p[1] + dy * t);
            let at = (s + seg * t) / k;
            let bead = 0.8 + 0.4 * ((at * 0.9 + phase).sin() * (at * 0.37 + phase * 0.5).sin());
            let wd = (w0 + (w1 - w0) * t) * bead;
            let across = (wd / 0.7).ceil().max(1.0) as usize;
            let a = bright * ds * wd.max(0.35) / across as f32;
            for m in 0..across {
                let o = ((m as f32 + 0.5) / across as f32 - 0.5) * wd;
                b.splat(x + nx * o, y + ny * o, c, a);
            }
            if spines && s + seg * t >= next_spine {
                next_spine += gap(&mut rng);
                let side = if rng.next() < 0.5 { 1.0 } else { -1.0 };
                let reach = wd * 0.5 + (0.8 + 1.4 * rng.next()) * k;
                let lean = (rng.next() - 0.5) * 0.8;
                let (sx, sy) = (nx * side + dx / seg * lean, ny * side + dy / seg * lean);
                for m in 1..=3 {
                    let o = reach * m as f32 / 4.0;
                    b.splat(x + sx * o, y + sy * o, c, bright * 0.25);
                }
                b.splat(x + sx * reach, y + sy * reach, c, bright * 0.7);
            }
        }
        s += seg;
    }
}

/// A box blur of radius `r` across and down, in row bands across threads.
fn blur(src: Vec<f32>, w: usize, h: usize, r: usize, threads: usize) -> Vec<f32> {
    let norm = 1.0 / (2 * r + 1) as f32;
    let mut across = vec![0.0f32; w * h];
    super::par_rows(&mut across, w, threads, |y0, band| {
        for (dy, row) in band.chunks_mut(w).enumerate() {
            let line = &src[(y0 + dy) * w..(y0 + dy + 1) * w];
            // The window at the first pixel: the edge pixel stands in for
            // the r pixels beyond it.
            let mut sum =
                line[0] * (r + 1) as f32 + (1..=r).map(|i| line[i.min(w - 1)]).sum::<f32>();
            for (x, out) in row.iter_mut().enumerate() {
                *out = sum * norm;
                sum += line[(x + r + 1).min(w - 1)] - line[x.saturating_sub(r)];
            }
        }
    });
    // Down: each row its own sum, so the result is the same whatever the
    // bands are.
    let mut down = src;
    super::par_rows(&mut down, w, threads, |y0, band| {
        for (dy, row) in band.chunks_mut(w).enumerate() {
            let y = (y0 + dy) as isize;
            row.fill(0.0);
            for j in y - r as isize..=y + r as isize {
                let from = &across[(j.clamp(0, h as isize - 1) as usize) * w..][..w];
                for (o, v) in row.iter_mut().zip(from) {
                    *o += v;
                }
            }
            for o in row.iter_mut() {
                *o *= norm;
            }
        }
    });
    down
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{neural, Scene};

    #[test]
    fn the_web_is_light_on_true_black() {
        let (w, h) = (800usize, 520usize);
        let web = neural::build(
            w / 2,
            h / 2,
            1.0,
            Scene::Empty {
                center: (800.0, 520.0),
                radius: 300.0,
            },
        );
        let planes = render(&web, w, h, 2);
        assert_eq!(planes.len(), w * h);
        // As it is seen: painted at rest.
        let a = colour(&planes, w, &crate::moods::CALM, 2);
        let lum = |p: u32| {
            let (r, g, b) = ((p >> 16) & 0xff, (p >> 8) & 0xff, p & 0xff);
            (r * 54 + g * 183 + b * 19) / 256
        };
        let black = a.iter().filter(|&&p| p == 0).count();
        let lit = a.iter().filter(|&&p| lum(p) > 8).count();
        let bright = a.iter().filter(|&&p| lum(p) > 100).count();
        // Fibres across the window, with true black between them, and the
        // web stays under the particles and the words.
        assert!(lit > w * h / 12, "lit {lit}");
        assert!(black > w * h / 4, "black {black}");
        assert!(bright < w * h / 100, "bright {bright}");
        // The same web, the same plate, whatever the threads.
        assert_eq!(render(&web, w, h, 3), planes);
        assert_eq!(colour(&planes, w, &crate::moods::CALM, 3), a);
    }

    #[test]
    fn the_planes_are_painted_in_their_inks() {
        let inks = crate::moods::Inks {
            far: [1.0, 0.0, 0.0],
            mid: [0.0, 1.0, 0.0],
            near: [0.0, 0.0, 0.5],
            hot: [1.0, 1.0, 1.0],
            fire: [0.0; 3],
        };
        let planes = [
            0,
            0x0000_0080,
            0x0000_8000,
            0x0080_0000,
            0x4000_0000,
            0xffff_ffff,
        ];
        let out = colour(&planes, 3, &inks, 1);
        assert_eq!(out[0], 0);
        assert_eq!(out[1], 0x80_00_00);
        assert_eq!(out[2], 0x00_80_00);
        assert_eq!(out[3], 0x00_00_40);
        assert_eq!(out[4], 0x40_40_40);
        // Planes add, and each channel holds at 255.
        assert_eq!(out[5], 0xff_ff_ff);
    }

    #[test]
    fn the_blur_keeps_light_and_spreads_it() {
        let (w, h) = (40usize, 30usize);
        let mut img = vec![0.0f32; w * h];
        img[15 * w + 20] = 9.0;
        let out = blur(img, w, h, 2, 3);
        let total: f32 = out.iter().sum();
        assert!((total - 9.0).abs() < 1e-3, "{total}");
        assert!(out[15 * w + 21] > 0.0 && out[17 * w + 20] > 0.0 && out[15 * w + 23] == 0.0);
    }
}
