//! Consilium's particle field on the CPU: a port of `ui/aurora/engine.js`.
//!
//! The WebGL original simulates the particles with transform feedback,
//! accumulates soft trails at half resolution (the fibres), bright-passes
//! and blurs them (dual Kawase bloom) at quarter and eighth resolution,
//! composites on pure black with a vignette, grain and a soft shoulder, then
//! adds crisp point heads at full resolution. This runs the same passes over
//! plain buffers, split across threads, and writes opaque `0xAARRGGBB`
//! pixels that any toolkit can show behind its widgets.
//!
//! Two deliberate differences: noise looks its lattice up in a table and
//! grain hashes pixels, instead of calling `sin` (same statistics, a
//! fraction of the cost), and
//! the curl field uses the noise's analytic gradient instead of four
//! finite-difference samples. Trails are kept in `f32`, so fibres fade out
//! completely instead of sticking at the last 8-bit step.
//!
//! Behind the particles, an addition of this port: a web of neurons grown
//! for each window size (`neural`), drawn once into a still plate on its
//! own thread (`plate`) and faded in when it is ready, so the first frame
//! never waits for it. Pulses run along the web's fibres all the time,
//! forking where the fibres fork and setting off the cells they reach; they
//! are splatted into the trails, so the fibre a pulse has run along stays
//! lit a moment behind it, and their heads are drawn at full resolution for
//! one frame. On an empty chat the particles settle into the web's cluster.
//! The web is painted in a confocal red (`moods::CALM`); the plate is kept
//! in that colouring and in a surge's violet blue (`moods::SURGE`).
//!
//! A surge (`Field::surge`, when the user sets an agent to work): a burst
//! of cells near the field's centre fires at once and the cascade carries
//! across the web, pulses run faster and further, the particles boil out of
//! their shape and swirl, and every colour swings to the surge's: the
//! particles' stops, the firing, and the plate, blended between its two
//! colourings only while the surge lasts. It holds half a second and ebbs
//! over about three.
//!
//! Last, the marks the window would otherwise draw over the field every
//! frame (`Mark`: veils that dim it behind text, the iris's orbits) are laid
//! into the finished frame here, visiting only the pixels they touch.

mod formations;
mod moods;
mod neural;
mod plate;

pub use formations::{Formation, Ring};
pub use moods::{mood_for_state, Mood};

use formations::Rng;
use moods::{FormationKind, Rgb, CALM, SPECTRAL, SURGE, SURGE_STOPS};
use std::time::{Duration, Instant};

type Px = [f32; 4];

/// Field frame rate while idle with no recent pointer activity.
const IDLE_INTERVAL: Duration = Duration::from_micros(66_667);
/// How long pointer activity keeps an idle field at full rate.
const ACTIVE_FOR: Duration = Duration::from_secs(3);
/// How long a surge holds at its height (seconds), how fast it rises to
/// it and how fast it ebbs after (per second).
const SURGE_HOLD: f32 = 0.5;
const SURGE_RISE: f32 = 9.0;
const SURGE_EBB: f32 = 0.9;

#[derive(Debug, Clone, Copy)]
struct Params {
    c0: Rgb,
    c1: Rgb,
    c2: Rgb,
    drift: f32,
    swirl: f32,
    stream: f32,
    energy: f32,
    bright: f32,
    decay: f32,
    irid: f32,
    bloom: f32,
    formation_pull: f32,
}

fn mix3(a: Rgb, b: Rgb, t: f32) -> Rgb {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn snap(mood: Mood) -> Params {
    let m = mood.spec();
    Params {
        c0: m.c0,
        c1: m.c1,
        c2: m.c2,
        drift: m.drift,
        swirl: m.swirl,
        stream: m.stream,
        energy: m.energy,
        bright: m.bright,
        decay: m.decay,
        irid: m.irid,
        bloom: m.bloom,
        formation_pull: m.formation_pull,
    }
}

/// Hue rotation about the Rec. 601 luma axis: the palette breathes without
/// leaving its family.
fn hue_rotate(c: Rgb, a: f32) -> Rgb {
    let (ca, sa) = (a.cos(), a.sin());
    let m = [
        0.213 + ca * 0.787 - sa * 0.213,
        0.715 - ca * 0.715 - sa * 0.715,
        0.072 - ca * 0.072 + sa * 0.928,
        0.213 - ca * 0.213 + sa * 0.143,
        0.715 + ca * 0.285 + sa * 0.140,
        0.072 - ca * 0.072 - sa * 0.283,
        0.213 - ca * 0.213 - sa * 0.787,
        0.715 - ca * 0.715 + sa * 0.715,
        0.072 + ca * 0.928 + sa * 0.072,
    ];
    [
        (c[0] * m[0] + c[1] * m[1] + c[2] * m[2]).max(0.0),
        (c[0] * m[3] + c[1] * m[4] + c[2] * m[5]).max(0.0),
        (c[0] * m[6] + c[1] * m[7] + c[2] * m[8]).max(0.0),
    ]
}

/// floor(x) without a library call: the baseline x86-64 target has no
/// rounding instruction, and the step, the looks and the splats take a
/// floor or a fract a dozen times a particle a frame.
fn floor(x: f32) -> f32 {
    // Past 2²³ every f32 is whole; below it a cast truncates toward zero.
    if x.abs() >= 8_388_608.0 {
        return x;
    }
    let t = x as i32 as f32;
    if t > x {
        t - 1.0
    } else {
        t
    }
}

fn ceil(x: f32) -> f32 {
    -floor(-x)
}

/// The whole part of a light `v >= 0`, held at 255: `(v as u32).min(255)`
/// without the checks a saturating cast carries, which were a fifth of the
/// head pass. Adding 1.5 × 2²³ leaves `v - 0.5` rounded to a whole number in
/// the low bits, which is the whole part of `v` (an exact whole `v` can tie
/// one below, a step no eye sees).
fn whole_255(v: f32) -> u32 {
    ((v.min(255.4) - 0.5) + 12_582_912.0).to_bits() & 0xff
}

fn fract(x: f32) -> f32 {
    x - floor(x)
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    // A product, not a quotient: the edges are constants nearly everywhere,
    // so the reciprocal folds away and no division is left.
    let t = ((x - e0) * (1.0 / (e1 - e0))).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The composite's vignette at (u, v), fractions of the window.
fn vignette(u: f32, v: f32) -> f32 {
    let (dx, dy) = ((u - 0.5) * 1.9, (v - 0.5) * 1.9);
    0.55 + 0.45 * smoothstep(1.25, 0.35, (dx * dx + dy * dy).sqrt())
}

/// The composite's soft shoulder, to an 8-bit channel.
fn tone(v: f32) -> u32 {
    let v = v.max(0.0);
    let v = v / (1.0 + v * 0.6);
    (v.min(1.0) * 255.0 + 0.5) as u32
}

/// A pixel of the composite: red and blue (`rb`, 8 bits in 16-bit lanes)
/// and green (`g`, at bits 8..16), plus the plate pixel `p` × `k` / 256,
/// each channel held at 255; opaque.
fn add_plate(rb: u32, g: u32, p: u32, k: u32) -> u32 {
    let rb = rb + ((((p & 0x00ff_00ff) * k) >> 8) & 0x00ff_00ff);
    let g = g + ((((p & 0x0000_ff00) * k) >> 8) & 0x0000_ff00);
    // A channel past 255 carries into the bit above it: fill it.
    let (over_rb, over_g) = (rb & 0x0100_0100, g & 0x0001_0000);
    0xff00_0000
        | ((rb | (over_rb - (over_rb >> 8))) & 0x00ff_00ff)
        | ((g | (over_g - (over_g >> 8))) & 0x0000_ff00)
}

/// Output pixel from half pixels `c` (3/4) and `n` (1/4), each already a
/// 3 : 1 blend of two half rows (`rb` in 16-bit lanes, `g` alone), plus
/// the plate.
fn blend_px(c_rb: u32, c_g: u32, n_rb: u32, n_g: u32, p: u32, k: u32) -> u32 {
    let rb = ((3 * c_rb + n_rb + 0x0008_0008) >> 4) & 0x00ff_00ff;
    let g = (3 * c_g + n_g + 8) << 4 & 0x0000_ff00;
    add_plate(rb, g, p, k)
}

/// One output line of the composite, twice as wide as `m_rb`/`m_g` (and
/// one more when odd): output 2j blends half pixel j 3 : 1 with j - 1,
/// 2j + 1 with j + 1, held at the edges; with the plate added.
fn upsample_line(line: &mut [u32], m_rb: &[u32], m_g: &[u32], plate: &[u32], k: u32) {
    let tw = m_rb.len();
    let w = line.len();
    let plate_at = |x: usize| plate.get(x).copied().unwrap_or(0);
    let px =
        |c: usize, n: usize, x: usize| blend_px(m_rb[c], m_g[c], m_rb[n], m_g[n], plate_at(x), k);
    line[0] = px(0, 0, 0);
    line[1] = px(0, 1.min(tw - 1), 1);
    if tw > 2 {
        let plate_mid: &[u32] = if plate.is_empty() {
            &[]
        } else {
            &plate[2..2 * (tw - 1)]
        };
        let mid = line[2..2 * (tw - 1)].chunks_exact_mut(2);
        let near = m_rb.windows(3).zip(m_g.windows(3));
        if plate_mid.is_empty() {
            for (o, (rb, g)) in mid.zip(near) {
                o[0] = blend_px(rb[1], g[1], rb[0], g[0], 0, 0);
                o[1] = blend_px(rb[1], g[1], rb[2], g[2], 0, 0);
            }
        } else {
            for ((o, p), (rb, g)) in mid.zip(plate_mid.chunks_exact(2)).zip(near) {
                o[0] = blend_px(rb[1], g[1], rb[0], g[0], p[0], k);
                o[1] = blend_px(rb[1], g[1], rb[2], g[2], p[1], k);
            }
        }
    }
    if tw > 1 {
        let j = tw - 1;
        line[2 * j] = px(j, j - 1, 2 * j);
        line[2 * j + 1] = px(j, j, 2 * j + 1);
        if w > 2 * tw {
            line[2 * tw] = px(j, j - 1, 2 * tw);
        }
    }
}

/// A plate row between its two colourings, `a` (at rest) × `wa` / 256 plus
/// `b` (a surge's) × `wb` / 256, with `wa + wb` at most 256 so no channel
/// passes 255: two products per pair of channels. `alpha` is or-ed in (a
/// row with nothing else in it is finished here).
fn mix_plate_row(out: &mut [u32], a: &[u32], b: &[u32], (wa, wb): (u32, u32), alpha: u32) {
    for ((o, &a), &b) in out.iter_mut().zip(a).zip(b) {
        let rb = ((a & 0x00ff_00ff) * wa + (b & 0x00ff_00ff) * wb) >> 8;
        let g = ((a & 0x0000_ff00) * wa + (b & 0x0000_ff00) * wb) >> 8;
        *o = alpha | (rb & 0x00ff_00ff) | (g & 0x0000_ff00);
    }
}

const TONE_STEPS: usize = 2048;
/// `tone` reaches 255 at 2.5.
const TONE_TOP: f32 = 2.5;
const VIGNETTE_STEPS: usize = 1024;
/// The largest squared distance the vignette is asked for: a corner.
const VIGNETTE_TOP: f32 = 0.95 * 0.95 * 2.0;

/// The composite's curves as tables: the shoulder by value, the vignette
/// by squared distance from the centre.
struct Tables {
    tone: [u16; TONE_STEPS + 1],
    vignette: [f32; VIGNETTE_STEPS + 1],
}

impl Tables {
    fn tone(&self, v: f32) -> u32 {
        let i = (v * (TONE_STEPS as f32 / TONE_TOP) + 0.5).clamp(0.0, TONE_STEPS as f32);
        self.tone[i as usize] as u32
    }

    fn vignette(&self, d2: f32) -> f32 {
        let i = (d2 * (VIGNETTE_STEPS as f32 / VIGNETTE_TOP)).min(VIGNETTE_STEPS as f32);
        self.vignette[i as usize]
    }
}

fn tables() -> &'static Tables {
    static TABLES: std::sync::OnceLock<Tables> = std::sync::OnceLock::new();
    TABLES.get_or_init(|| {
        let mut t = Tables {
            tone: [0; TONE_STEPS + 1],
            vignette: [0.0; VIGNETTE_STEPS + 1],
        };
        for (i, slot) in t.tone.iter_mut().enumerate() {
            *slot = tone(i as f32 * TONE_TOP / TONE_STEPS as f32) as u16;
        }
        for (i, slot) in t.vignette.iter_mut().enumerate() {
            let d = (i as f32 * VIGNETTE_TOP / VIGNETTE_STEPS as f32).sqrt();
            *slot = 0.55 + 0.45 * smoothstep(1.25, 0.35, d);
        }
        t
    })
}

fn hash_u32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

/// The noise lattice, repeating every 256 points: a gradient in [-1, 1]²
/// for each of 256 slots, and a shuffle of the slots laid twice over so two
/// lookups in a row never wrap. Made once from the hash and then looked up:
/// hashing each corner was most of a noise call, and the particle step makes
/// two calls a particle a frame.
struct Lattice {
    perm: [u8; 512],
    grad: [(f32, f32); 256],
}

fn lattice() -> &'static Lattice {
    static LATTICE: std::sync::OnceLock<Lattice> = std::sync::OnceLock::new();
    LATTICE.get_or_init(|| {
        let mut perm = [0u8; 512];
        for (i, p) in perm.iter_mut().take(256).enumerate() {
            *p = i as u8;
        }
        for i in (1..256).rev() {
            let j = hash_u32(i as u32 ^ 0x5bd1_e995) as usize % (i + 1);
            perm.swap(i, j);
        }
        perm.copy_within(0..256, 256);
        let grad = std::array::from_fn(|i| {
            let h = hash_u32((i as u32).wrapping_mul(0x9e37_79b9));
            let gx = (h & 0xffff) as f32 / 32767.5 - 1.0;
            let gy = (h >> 16) as f32 / 32767.5 - 1.0;
            (gx, gy)
        });
        Lattice { perm, grad }
    })
}

/// Gradient noise with its analytic gradient: (value, d/dx, d/dy).
fn noise_d(x: f32, y: f32) -> (f32, f32, f32) {
    let (xf, yf) = (floor(x), floor(y));
    let (ix, iy) = (xf as i32, yf as i32);
    let (fx, fy) = (x - xf, y - yf);
    let (ux, uy) = (fx * fx * (3.0 - 2.0 * fx), fy * fy * (3.0 - 2.0 * fy));
    let (dux, duy) = (6.0 * fx * (1.0 - fx), 6.0 * fy * (1.0 - fy));
    let l = lattice();
    let (xi, yi) = ((ix & 255) as usize, (iy & 255) as usize);
    let (a, b) = (l.perm[xi] as usize, l.perm[xi + 1] as usize);
    let g00 = l.grad[l.perm[a + yi] as usize];
    let g10 = l.grad[l.perm[b + yi] as usize];
    let g01 = l.grad[l.perm[a + yi + 1] as usize];
    let g11 = l.grad[l.perm[b + yi + 1] as usize];
    let a = g00.0 * fx + g00.1 * fy;
    let b = g10.0 * (fx - 1.0) + g10.1 * fy;
    let c = g01.0 * fx + g01.1 * (fy - 1.0);
    let d = g11.0 * (fx - 1.0) + g11.1 * (fy - 1.0);
    let value = a + (b - a) * ux + (c - a) * uy + (a - b - c + d) * ux * uy;
    let dx = g00.0
        + (g10.0 - g00.0) * ux
        + (g01.0 - g00.0) * uy
        + (g00.0 - g10.0 - g01.0 + g11.0) * ux * uy
        + (b - a + (a - b - c + d) * uy) * dux;
    let dy = g00.1
        + (g10.1 - g00.1) * ux
        + (g01.1 - g00.1) * uy
        + (g00.1 - g10.1 - g01.1 + g11.1) * ux * uy
        + (c - a + (a - b - c + d) * ux) * duy;
    (value, dx, dy)
}

/// sin(x) to within 0.001: the angle brought into [-π, π], then a parabola
/// and one refinement. For the twinkle of every particle every frame, where
/// the library sine was a fifth of a particle's look.
fn fast_sin(x: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    let x = x - floor(x * (1.0 / TAU) + 0.5) * TAU;
    let y = x * (4.0 / PI) - x * x.abs() * (4.0 / (PI * PI));
    y + 0.225 * (y * y.abs() - y)
}

/// atan2(y, x) to within 0.002 radians, for a particle's hue by its heading.
fn fast_atan2(y: f32, x: f32) -> f32 {
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI};
    let (ax, ay) = (x.abs(), y.abs());
    if ax == 0.0 && ay == 0.0 {
        return 0.0;
    }
    // atan on [0, 1], then the octant.
    let z = ax.min(ay) / ax.max(ay);
    let a = z * (FRAC_PI_4 + (1.0 - z) * (0.2447 + 0.0663 * z));
    let a = if ay > ax { FRAC_PI_2 - a } else { a };
    let a = if x < 0.0 { PI - a } else { a };
    if y < 0.0 {
        -a
    } else {
        a
    }
}

fn rand2(a: f32, b: f32) -> f32 {
    fract((a * 12.9898 + b * 78.233).sin() * 43_758.547)
}

#[derive(Debug, Clone, Copy)]
struct Particle {
    p: [f32; 2],
    v: [f32; 2],
    seed: f32,
    life: f32,
}

impl Particle {
    /// A particle anywhere on the field, at rest, partway through its life.
    fn fresh(rng: &mut Rng) -> Particle {
        Particle {
            p: [rng.next() * 2.5 - 1.25, rng.next() * 2.3 - 1.15],
            v: [0.0; 2],
            seed: rng.next(),
            life: rng.next(),
        }
    }
}

/// An RGB image in linear float, top row first.
#[derive(Debug, Clone, Default)]
struct Buf {
    w: usize,
    h: usize,
    px: Vec<Px>,
}

impl Buf {
    fn new(w: usize, h: usize) -> Self {
        Buf {
            w: w.max(2),
            h: h.max(2),
            px: vec![[0.0; 4]; w.max(2) * h.max(2)],
        }
    }
}

/// How a particle looks this frame: worked out once, with its step, and
/// used by both point passes.
#[derive(Debug, Clone, Copy, Default)]
struct Look {
    /// Clip-space position.
    x: f32,
    y: f32,
    /// Point size before the pass's scale.
    size: f32,
    /// Size as a bokeh disc in the head pass; 0 when it is not one.
    bokeh: f32,
    /// Colour × alpha × brightness, before the pass's factor.
    color: Rgb,
}

const WEIGHT_STEPS: usize = 64;

/// Soft-disc weights by squared distance from the centre (0..0.25, in point
/// sizes): `core²` for dots, `core × 0.35` with a wider soft edge for bokeh.
struct Weights {
    dot: [f32; WEIGHT_STEPS + 1],
    bokeh: [f32; WEIGHT_STEPS + 1],
}

fn weights() -> &'static Weights {
    static TABLE: std::sync::OnceLock<Weights> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = Weights {
            dot: [0.0; WEIGHT_STEPS + 1],
            bokeh: [0.0; WEIGHT_STEPS + 1],
        };
        for i in 0..=WEIGHT_STEPS {
            let r = (i as f32 / WEIGHT_STEPS as f32 * 0.25).sqrt();
            let dot = smoothstep(0.5, 0.10, r);
            table.dot[i] = dot * dot;
            table.bokeh[i] = smoothstep(0.5, 0.30, r) * 0.35;
        }
        table
    })
}

/// One point pass: the display scale for point sizes, whether it is the
/// crisp head pass (smaller points, bokeh discs), and its colour factor.
#[derive(Debug, Clone, Copy)]
struct Pass {
    dpr: f32,
    crisp: bool,
    gain: f32,
}

impl Pass {
    /// A point's size in this pass, and whether it is drawn as bokeh.
    fn size(&self, look: &Look) -> (f32, bool) {
        let bokeh = self.crisp && look.bokeh > 0.0;
        let size = if bokeh { look.bokeh } else { look.size };
        let k = if self.crisp { 0.72 } else { 1.0 };
        ((size * self.dpr * k).clamp(1.0, 30.0 * self.dpr), bokeh)
    }
}

/// A point pass over a `w` × `h` target cut into bands of `rows` rows.
#[derive(Debug, Clone, Copy)]
struct Banding {
    pass: Pass,
    w: usize,
    h: usize,
    rows: usize,
    /// `1 / rows` and the band count, worked out once: `span` runs for
    /// every particle twice a frame.
    per_row: f32,
    bands: usize,
}

impl Banding {
    fn new(pass: Pass, w: usize, h: usize, rows: usize) -> Banding {
        Banding {
            pass,
            w,
            h,
            rows,
            per_row: 1.0 / rows as f32,
            bands: h.div_ceil(rows),
        }
    }

    fn bands(&self) -> usize {
        self.bands
    }

    /// The first and last band a point touches; `(1, 0)` (none) when it
    /// is off the target.
    fn span(&self, look: &Look) -> (u16, u16) {
        let (wf, hf) = (self.w as f32, self.h as f32);
        let half = self.pass.size(look).0 * 0.5;
        let cx = (look.x * 0.5 + 0.5) * wf;
        let cy = (0.5 - look.y * 0.5) * hf;
        if cx + half < 0.0 || cx - half > wf || cy + half < 0.0 || cy - half > hf {
            return (1, 0);
        }
        let b0 = ((cy - half).max(0.0) * self.per_row) as usize;
        let b1 = (((cy + half).min(hf - 1.0) * self.per_row) as usize).min(self.bands - 1);
        (b0 as u16, b1 as u16)
    }
}

/// Sorts points into bands from their spans (see `Banding::span`): the
/// points touching band `b` are `sorted[starts[b]..starts[b + 1]]`, a point
/// across a band edge in both. They are copied, so a band's points lie
/// together in memory and drawing them reads straight through.
fn bucket(
    looks: &[Look],
    spans: &[(u16, u16)],
    bands: usize,
    starts: &mut Vec<u32>,
    sorted: &mut Vec<Look>,
) {
    starts.clear();
    starts.resize(bands + 1, 0);
    for &(b0, b1) in spans {
        for b in b0..=b1 {
            starts[b as usize + 1] += 1;
        }
    }
    for b in 0..bands {
        starts[b + 1] += starts[b];
    }
    sorted.resize(starts[bands] as usize, Look::default());
    let mut fill: Vec<u32> = starts[..bands].to_vec();
    for (look, &(b0, b1)) in looks.iter().zip(spans) {
        for f in &mut fill[b0 as usize..=b1 as usize] {
            sorted[*f as usize] = *look;
            *f += 1;
        }
    }
}

/// Draws the given points of a pass that touch rows `y0..y1` of a `w` × `h`
/// target, as GL point sprites: each covered pixel gets the soft-disc weight.
fn splat_band(
    looks: &[Look],
    pass: Pass,
    (w, h): (usize, usize),
    (y0, y1): (usize, usize),
    mut put: impl FnMut(usize, usize, [f32; 3]),
) {
    let table = weights();
    let scale = WEIGHT_STEPS as f32 * 4.0;
    for look in looks {
        let (size, bokeh) = pass.size(look);
        let half = size * 0.5;
        let cy = (0.5 - look.y * 0.5) * h as f32;
        if cy + half < y0 as f32 || cy - half > y1 as f32 {
            continue;
        }
        let cx = (look.x * 0.5 + 0.5) * w as f32;
        if cx + half < 0.0 || cx - half > w as f32 {
            continue;
        }
        // Bokeh discs kept faint: brighter, they haze the black around the
        // cluster.
        let gain = pass.gain * if bokeh { 0.3 } else { 1.0 };
        let color = [
            look.color[0] * gain,
            look.color[1] * gain,
            look.color[2] * gain,
        ];
        let curve = if bokeh { &table.bokeh } else { &table.dot };
        let inv = 1.0 / size;
        let weight_at = |px: usize, py: usize| {
            let (dx, dy) = ((px as f32 + 0.5 - cx) * inv, (py as f32 + 0.5 - cy) * inv);
            // Past the disc's edge the table's last weight, 0.
            curve[(((dx * dx + dy * dy) * scale) as usize).min(WEIGHT_STEPS)]
        };
        // A point no wider than 2 pixels covers at most the 2 × 2 pixels
        // from the first centre past its left and top edges: those four,
        // without a branch on where in the pixel it falls (most points are
        // this small, and such branches are coin tosses).
        if size <= 2.0 {
            let x = floor(cx - 0.5 - half) as isize + 1;
            let y = floor(cy - 0.5 - half) as isize + 1;
            if x >= 0 && x + 1 < w as isize && y >= y0 as isize && y + 1 < y1 as isize {
                let (x, y) = (x as usize, y as usize);
                for (px, py) in [(x, y), (x + 1, y), (x, y + 1), (x + 1, y + 1)] {
                    let k = weight_at(px, py);
                    put(px, py, [color[0] * k, color[1] * k, color[2] * k]);
                }
                continue;
            }
        }
        let py0 = (floor(cy - half).max(0.0) as usize).max(y0);
        let py1 = (ceil(cy + half) as usize).min(y1 - 1);
        for py in py0..=py1 {
            let dy = (py as f32 + 0.5 - cy) * inv;
            let dy2 = dy * dy;
            if dy2 > 0.25 {
                continue;
            }
            // Only the pixels whose centres the disc covers on this row.
            let reach = (0.25 - dy2).sqrt() * size;
            let px0 = ceil(cx - 0.5 - reach).max(0.0) as usize;
            let px1 = floor(cx - 0.5 + reach).min(w as f32 - 1.0);
            if px1 < px0 as f32 {
                continue;
            }
            for px in px0..=px1 as usize {
                let dx = (px as f32 + 0.5 - cx) * inv;
                let r2 = dx * dx + dy2;
                let weight = curve[((r2 * scale) as usize).min(WEIGHT_STEPS)];
                if weight > 0.0 {
                    put(
                        px,
                        py,
                        [color[0] * weight, color[1] * weight, color[2] * weight],
                    );
                }
            }
        }
    }
}

/// Splits `rows` rows of `width` items into one band per thread and runs `f`
/// on each band with the index of its first row.
fn par_rows<T: Send>(
    data: &mut [T],
    width: usize,
    threads: usize,
    f: impl Fn(usize, &mut [T]) + Sync,
) {
    let rows = data.len() / width.max(1);
    if threads <= 1 || rows < threads * 4 {
        f(0, data);
        return;
    }
    let band = rows.div_ceil(threads);
    std::thread::scope(|scope| {
        for (i, chunk) in data.chunks_mut(band * width).enumerate() {
            let f = &f;
            scope.spawn(move || f(i * band, chunk));
        }
    });
}

/// Splits `data` (rows of `width` items) into bands of `band_rows` rows and
/// runs `f` on each with the index of its first row, on `threads` threads
/// that each take the next band as they finish one: light falls unevenly
/// (the cluster holds most of the particles), and small bands handed out
/// as they are wanted keep every thread busy to the end.
fn par_bands<T: Send>(
    data: &mut [T],
    width: usize,
    band_rows: usize,
    threads: usize,
    f: impl Fn(usize, &mut [T]) + Sync,
) {
    let band_rows = band_rows.max(1);
    let chunks = std::sync::Mutex::new(data.chunks_mut(band_rows * width.max(1)).enumerate());
    let work = || loop {
        let next = chunks.lock().unwrap_or_else(|e| e.into_inner()).next();
        let Some((i, chunk)) = next else { break };
        f(i * band_rows, chunk);
    };
    if threads <= 1 {
        work();
        return;
    }
    std::thread::scope(|scope| {
        for _ in 1..threads {
            scope.spawn(work);
        }
        work();
    });
}

/// Rows per band for `par_bands` over `h` rows: about four bands a thread.
fn band_rows(h: usize, threads: usize) -> usize {
    h.div_ceil(threads.max(1) * 4).max(4)
}

/// The window's size, the display scale and the scene a plate is made for.
type PlateKey = (usize, usize, u32, Scene);
/// A web and the plate drawn from it, painted at rest and in a surge.
type Made = (neural::Web, Vec<u32>, Vec<u32>);

/// Grows the web for a `tw` × `th` trail and draws its plate for a `w` ×
/// `h` window, in both colourings.
fn make(
    tw: usize,
    th: usize,
    w: usize,
    h: usize,
    scale: f32,
    scene: Scene,
    threads: usize,
) -> Made {
    let web = neural::build(tw, th, scale, scene);
    let planes = plate::render(&web, w, h, threads);
    let calm = plate::colour(&planes, w, &CALM, threads);
    let surge = plate::colour(&planes, w, &SURGE, threads);
    (web, calm, surge)
}

/// What is on screen, which decides how the field shows the wanted mood.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scene {
    /// An empty chat: at rest the field forms an iris centred on `center`
    /// (window pixels) with outer radius `radius` (pixels), at full brightness.
    Empty { center: (f32, f32), radius: f32 },
    /// A conversation: the field dims behind the messages, and what turns
    /// turns about `focus_x`, the middle of the space the messages stand in
    /// (a fraction of the window's width).
    Conversation { focus_x: f32 },
}

impl Scene {
    /// A conversation centred in the window.
    pub const CONVERSATION: Scene = Scene::Conversation { focus_x: 0.5 };
}

/// What the window has the field lay in its frame instead of drawing over
/// it each frame (see `Field::set_marks`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mark {
    Veil(Veil),
    Orbit(Orbit),
}

/// A thin opaque ring, in window pixels: `width` wide about `radius` from
/// `center`, anti-aliased, drawn only inside `clip` (x, y, w, h).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Orbit {
    pub center: (f32, f32),
    pub radius: f32,
    pub width: f32,
    /// `0xRRGGBB`.
    pub color: u32,
    pub clip: (f32, f32, f32, f32),
}

/// A darkening over part of the field, behind words the window draws on
/// it, in window pixels: inside the rectangle the field is multiplied by
/// `1 - strength`, fading linearly to nothing over `feather` pixels at its
/// sides (`.0`) and ends (`.1`). Where veils overlap they multiply, as dark
/// fills laid one on another do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Veil {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub strength: f32,
    pub feather: (f32, f32),
}

impl Veil {
    /// How much of the veil falls at `at` along a span of `len` that a
    /// feather of `feather` fades in at both ends: 0 outside, 1 inside.
    fn ramp(at: f32, len: f32, feather: f32) -> f32 {
        if at <= 0.0 || at >= len {
            0.0
        } else if feather <= 0.0 {
            1.0
        } else {
            (at.min(len - at) / feather).min(1.0)
        }
    }
}

/// The particle field.
pub struct Field {
    width: usize,
    height: usize,
    scale: f32,
    aspect: f32,
    count: usize,
    /// The count set from the first size, which shedding may lower for a
    /// while (see `pace`).
    full_count: usize,
    particles: Vec<Particle>,
    looks: Vec<Look>,
    targets: Vec<[f32; 2]>,
    trail: Buf,
    bloom_q: Buf,
    bloom_e: Buf,
    bloom_e2: Buf,
    /// Per half-resolution column: the bloom columns to blend and the weight
    /// of the second, and the vignette's squared x distance.
    columns: Vec<(u32, u32, f32, f32)>,
    mood: Mood,
    wanted: Mood,
    scene: Scene,
    /// Where what turns turns about (the swirl's centre), in clip space.
    focus: [f32; 2],
    cur: Params,
    target: Params,
    palette: [Rgb; 3],
    /// How far the colours have swung to a surge's (0 to 1), and the
    /// firing's colour this frame.
    tint: f32,
    fire: Rgb,
    /// A surge (see `surge`): how far in it the field is (0 to 1), how
    /// long it holds at full before it ebbs, and whether its cascade of
    /// firing is still to start.
    surge: f32,
    surge_hold: f32,
    burst: bool,
    formation: Formation,
    formation_w: f32,
    formation_w_target: f32,
    pointer: [f32; 3],
    click: [f32; 4],
    lights: [[f32; 3]; 4],
    dim: f32,
    dim_target: f32,
    time: f32,
    still: bool,
    idle: bool,
    active_until: Option<Instant>,
    frame_ema_ms: f32,
    /// Time in each pass of the last frame (ms): simulate, trails, bloom,
    /// composite, heads.
    pass_ms: [f32; 5],
    frame_index: u32,
    rng: Rng,
    threads: usize,
    /// The neural web (see `neural`, at the trail's size) and the still art
    /// drawn from it (see `plate`, at the window's size, finished 8-bit
    /// colour, at rest and in a surge's colours), and the size, scale and
    /// scene they were made for.
    web: neural::Web,
    plate: Vec<u32>,
    plate_surge: Vec<u32>,
    plate_for: Option<PlateKey>,
    /// A web and plate being made on their own thread, for a key, so a
    /// frame never waits for them; and how far the plate has faded in.
    making: Option<(PlateKey, std::thread::JoinHandle<Made>)>,
    plate_fade: f32,
    /// The pulses running through the web, and what they draw this frame.
    firing: neural::Firing,
    sparks: Vec<neural::Spark>,
    pulse_heads: Vec<neural::Spark>,
    /// The points of the pass being drawn, sorted into row bands (see
    /// `bucket`), kept to reuse their memory.
    band_starts: Vec<u32>,
    band_looks: Vec<Look>,
    /// Each point's bands in the trail pass and the head pass, worked out
    /// with its step.
    spans: [Vec<(u16, u16)>; 2],
    /// What the window has laid in the frame: orbits, then veils.
    orbits: Vec<Orbit>,
    veils: Vec<Veil>,
}

impl Field {
    /// A field for a `width` × `height` pixel buffer. `scale` is the display
    /// scale (device pixels per logical pixel); it sizes the points and, as
    /// in the browser, is capped at 1.5.
    pub fn new(width: u32, height: u32, scale: f32) -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x5eed);
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(2)
            .clamp(1, 6);
        let params = snap(Mood::Idle);
        let mut field = Field {
            width: 0,
            height: 0,
            scale: 1.0,
            aspect: 1.0,
            count: 0,
            full_count: 0,
            particles: Vec::new(),
            looks: Vec::new(),
            targets: Vec::new(),
            trail: Buf::default(),
            bloom_q: Buf::default(),
            bloom_e: Buf::default(),
            bloom_e2: Buf::default(),
            columns: Vec::new(),
            mood: Mood::Idle,
            wanted: Mood::Idle,
            scene: Scene::CONVERSATION,
            focus: [0.0; 2],
            cur: params,
            target: params,
            palette: [params.c0, params.c1, params.c2],
            tint: 0.0,
            fire: CALM.fire,
            surge: 0.0,
            surge_hold: 0.0,
            burst: false,
            formation: Formation::Terrain,
            formation_w: 0.0,
            formation_w_target: 0.0,
            pointer: [0.0; 3],
            click: [0.0, 0.0, 10.0, 0.0],
            lights: [[0.0; 3]; 4],
            dim: 0.0,
            dim_target: 0.0,
            time: 0.0,
            still: false,
            idle: false,
            active_until: None,
            frame_ema_ms: 16.0,
            pass_ms: [0.0; 5],
            frame_index: 0,
            rng: Rng::new(seed),
            threads,
            web: neural::Web::default(),
            plate: Vec::new(),
            plate_surge: Vec::new(),
            plate_for: None,
            making: None,
            plate_fade: 0.0,
            firing: neural::Firing::new(seed ^ 0xf1_2e),
            sparks: Vec::new(),
            pulse_heads: Vec::new(),
            band_starts: Vec::new(),
            band_looks: Vec::new(),
            spans: [Vec::new(), Vec::new()],
            orbits: Vec::new(),
            veils: Vec::new(),
        };
        field.resize(width, height, scale);
        let count = field.count;
        field.particles = (0..count)
            .map(|_| Particle::fresh(&mut field.rng))
            .collect();
        field.set_formation(Formation::Terrain, 1.0);
        field
    }

    /// Follows a window resize. The particle count is set once, from the
    /// first size, as the original does.
    pub fn resize(&mut self, width: u32, height: u32, scale: f32) {
        let (w, h) = (width.max(2) as usize, height.max(2) as usize);
        if self.count == 0 {
            let logical = (w as f32 / scale.max(0.5)) * (h as f32 / scale.max(0.5));
            self.count = ((logical / 30.0) as usize).clamp(16_000, 60_000);
            self.full_count = self.count;
        }
        if (w, h) == (self.width, self.height) && scale == self.scale {
            return;
        }
        self.width = w;
        self.height = h;
        self.scale = scale.clamp(0.5, 1.5);
        self.aspect = w as f32 / h as f32;
        self.trail = Buf::new(w >> 1, h >> 1);
        self.bloom_q = Buf::new(w >> 2, h >> 2);
        self.bloom_e = Buf::new(w >> 3, h >> 3);
        self.bloom_e2 = Buf::new(w >> 3, h >> 3);
        let (tw, ew) = (self.trail.w, self.bloom_e.w);
        self.columns = (0..tw)
            .map(|x| {
                let u = (x as f32 + 0.5) / tw as f32;
                let ex = (u * ew as f32 - 0.5).clamp(0.0, (ew - 1) as f32);
                let x0 = ex as u32;
                let dx = (u - 0.5) * 1.9;
                (x0, (x0 + 1).min(ew as u32 - 1), ex - x0 as f32, dx * dx)
            })
            .collect();
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width as u32, self.height as u32)
    }

    pub fn mood(&self) -> Mood {
        self.mood
    }

    /// The mood the request state calls for (idle, thinking, writing, tool,
    /// error). In an empty scene, idle shows as the iris. The frame rate
    /// drops while the shown mood is idle.
    pub fn show(&mut self, wanted: Mood) {
        self.wanted = wanted;
        self.sync_scene(false);
    }

    /// What is on screen: an empty chat (with where the iris goes) or a
    /// conversation. Call again when the window or the title moves.
    pub fn set_scene(&mut self, scene: Scene) {
        let reform = scene != self.scene;
        self.scene = scene;
        self.sync_scene(reform);
    }

    fn sync_scene(&mut self, reform: bool) {
        let shown = match (self.wanted, self.scene) {
            (Mood::Idle, Scene::Empty { .. }) => Mood::Iris,
            (wanted, _) => wanted,
        };
        let changed = reform || shown != self.mood;
        let (w, h) = (self.width.max(1) as f32, self.height.max(1) as f32);
        self.focus = match self.scene {
            Scene::Empty { center, .. } => [center.0 / w * 2.0 - 1.0, -(center.1 / h * 2.0 - 1.0)],
            Scene::Conversation { focus_x } => [focus_x * 2.0 - 1.0, 0.0],
        };
        self.set_dim(if matches!(self.scene, Scene::Empty { .. }) {
            0.0
        } else {
            0.45
        });
        self.set_mood(shown);
        self.set_idle(shown.is_idle());
        if let (true, Mood::Iris, Scene::Empty { center, radius }) = (changed, shown, self.scene) {
            let (w, h) = (self.width as f32, self.height as f32);
            let r1 = radius / (h / 2.0);
            self.set_formation(
                Formation::Cluster(Ring {
                    cx: center.0 / w * 2.0 - 1.0,
                    cy: -(center.1 / h * 2.0 - 1.0),
                    r0: r1 * 0.62,
                    r1,
                    sx: h / w,
                }),
                // Held hard, so its fibres and folds stay sharp.
                1.0,
            );
        }
    }

    /// Changes the mood directly; its formation forms unless one is
    /// already showing. Most callers want [`Field::show`].
    pub fn set_mood(&mut self, mood: Mood) {
        if mood == self.mood {
            return;
        }
        self.mood = mood;
        self.target = snap(mood);
        let wanted = match mood.spec().formation {
            FormationKind::Scatter => Formation::Scatter,
            FormationKind::Terrain => Formation::Terrain,
            FormationKind::Curtain => Formation::Curtain,
            FormationKind::Ring => match self.formation {
                Formation::Ring(ring) => Formation::Ring(ring),
                _ => Formation::Ring(Ring::default()),
            },
            FormationKind::Cluster => match self.formation {
                Formation::Cluster(ring) => Formation::Cluster(ring),
                _ => Formation::Cluster(Ring::default()),
            },
        };
        if std::mem::discriminant(&wanted) != std::mem::discriminant(&self.formation) {
            self.set_formation(wanted, if mood == Mood::Idle { 0.85 } else { 0.5 });
        }
    }

    /// Animated (true) or a still frame (false). A still field keeps
    /// moving for a moment so it forms, then holds.
    pub fn set_motion(&mut self, on: bool) {
        self.still = !on;
    }

    pub fn set_formation(&mut self, formation: Formation, weight: f32) {
        // Particles shed under load come back with a new formation, when
        // every particle moves anyway, if frames have been quick since.
        if self.count < self.full_count && self.frame_ema_ms < 12.0 {
            self.count = (self.count * 10 / 7).min(self.full_count);
            while self.particles.len() < self.count {
                self.particles.push(Particle::fresh(&mut self.rng));
            }
        }
        formations::generate(formation, self.count, &mut self.rng, &mut self.targets);
        self.formation = formation;
        self.formation_w_target = weight;
        if self.frame_index == 0 && formation != Formation::Scatter {
            self.start_on_targets();
        }
        // Forming is fast movement: show it at the full frame rate, even
        // in an idle mood.
        self.wake();
    }

    /// Before the first frame, puts the particles just outside their
    /// targets, so the field opens already gathering into its shape
    /// rather than streaming in from the whole window for seconds.
    fn start_on_targets(&mut self) {
        let n = self.targets.len().max(1) as f32;
        let (sx, sy) = self
            .targets
            .iter()
            .fold((0.0, 0.0), |(x, y), t| (x + t[0], y + t[1]));
        let centre = [sx / n, sy / n];
        for (part, t) in self.particles.iter_mut().zip(&self.targets) {
            let out = 1.0 + 0.3 * self.rng.next();
            part.p = [
                centre[0] + (t[0] - centre[0]) * out + (self.rng.next() - 0.5) * 0.06,
                centre[1] + (t[1] - centre[1]) * out + (self.rng.next() - 0.5) * 0.06,
            ];
            part.v = [0.0; 2];
        }
        self.formation_w = self.formation_w_target;
    }

    pub fn release_formation(&mut self) {
        self.formation_w_target = 0.0;
    }

    /// Up to four lights (clip-space x, y and intensity) that brighten nearby dust.
    pub fn set_lights(&mut self, lights: &[(f32, f32, f32)]) {
        for (i, slot) in self.lights.iter_mut().enumerate() {
            *slot = lights.get(i).map_or([0.0; 3], |l| [l.0, l.1, l.2]);
        }
    }

    /// An expanding ripple from a clip-space point.
    pub fn pulse(&mut self, x: f32, y: f32, strength: f32) {
        self.click = [x, y, 0.0, strength];
    }

    /// Dims the whole field (0 to 0.7): 0.45 behind a conversation.
    pub fn set_dim(&mut self, dim: f32) {
        self.dim_target = dim.clamp(0.0, 0.7);
    }

    /// Idle moods run at a low frame rate unless the pointer moved recently.
    /// The marks laid in the frame from the next frame on: orbits over the
    /// field, then veils over both, as the window drew them.
    pub fn set_marks(&mut self, marks: &[Mark]) {
        self.orbits.clear();
        self.veils.clear();
        for m in marks {
            match *m {
                Mark::Orbit(o) => self.orbits.push(o),
                Mark::Veil(v) => self.veils.push(v),
            }
        }
    }

    pub fn set_idle(&mut self, idle: bool) {
        self.idle = idle;
        if !idle {
            self.wake();
        }
    }

    /// The pointer moved, in window pixels.
    pub fn pointer_moved(&mut self, x: f32, y: f32) {
        let (cx, cy) = self.to_clip(x, y);
        self.pointer[0] = cx;
        self.pointer[1] = cy;
        self.pointer[2] = (self.pointer[2] + 0.22).min(1.0);
        self.wake();
    }

    /// A press, in window pixels: a ripple from there.
    pub fn pressed(&mut self, x: f32, y: f32) {
        let (cx, cy) = self.to_clip(x, y);
        self.pulse(cx, cy, 0.9);
        self.wake();
    }

    /// A surge, for when the user sets an agent to work: the web fires in
    /// a cascade out from the field's centre, the particles boil out of
    /// their shape and swirl, and every colour swings to the surge's (the
    /// corona's violet blue). It holds half a second, then ebbs back over
    /// about three. A still field (reduced motion) does not surge.
    pub fn surge(&mut self) {
        if self.still {
            return;
        }
        self.surge_hold = SURGE_HOLD;
        self.burst = true;
        self.wake();
    }

    /// How far into a surge the field is: 0 at rest, 1 at its height.
    pub fn surging(&self) -> f32 {
        self.surge
    }

    fn to_clip(&self, x: f32, y: f32) -> (f32, f32) {
        (
            x / self.width as f32 * 2.0 - 1.0,
            -(y / self.height as f32 * 2.0 - 1.0),
        )
    }

    fn wake(&mut self) {
        self.active_until = Some(Instant::now() + ACTIVE_FOR);
    }

    /// When the next frame is wanted: `Some(Duration::ZERO)` for every
    /// display frame, a longer interval while idle, `None` once a still
    /// field has formed (keep showing the last frame).
    pub fn frame_interval(&self) -> Option<Duration> {
        let plate_settling = self.making.is_some() || self.plate_fade < 1.0;
        if self.still && self.time > 2.5 && !plate_settling {
            return None;
        }
        let active = self.active_until.is_some_and(|t| Instant::now() < t);
        let surging = self.surge > 0.0 || self.surge_hold > 0.0;
        if self.idle && !active && !surging {
            Some(IDLE_INTERVAL)
        } else {
            Some(Duration::ZERO)
        }
    }

    /// Average time one frame takes to compute, in milliseconds.
    pub fn frame_ms(&self) -> f32 {
        self.frame_ema_ms
    }

    /// Milliseconds each pass took in the last frame: simulate, trails,
    /// bloom, composite, heads.
    pub fn pass_ms(&self) -> [f32; 5] {
        self.pass_ms
    }

    pub fn particle_count(&self) -> usize {
        self.count
    }

    /// Advances by `dt` and draws the frame into `out` (opaque `0xAARRGGBB`,
    /// `stride` pixels per row, at least the field's size).
    pub fn frame(&mut self, dt: Duration, out: &mut [u32], stride: usize) {
        let started = Instant::now();
        let dt = dt.as_secs_f32().min(0.05);
        self.advance(dt);
        let mut mark = Instant::now();
        let mut lap = |slot: &mut f32| {
            *slot = mark.elapsed().as_secs_f32() * 1000.0;
            mark = Instant::now();
        };
        let mut pass = [0.0f32; 5];
        self.simulate(dt);
        self.ensure_plate(dt);
        lap(&mut pass[0]);
        self.draw_trails(dt);
        lap(&mut pass[1]);
        self.draw_bloom();
        lap(&mut pass[2]);
        self.composite(out, stride);
        lap(&mut pass[3]);
        self.draw_heads(out, stride);
        self.draw_orbits(out, stride);
        self.draw_veils(out, stride);
        lap(&mut pass[4]);
        self.pass_ms = pass;
        self.frame_index = self.frame_index.wrapping_add(1);

        // Not while a web is being made: its thread takes the cores for a
        // moment, and a field thinned for that would stay thin.
        if self.making.is_none() {
            self.pace(started.elapsed().as_secs_f32() * 1000.0);
        }
    }

    /// As the original: sheds particles when frames run long. It thins
    /// them evenly, three in ten by a hash of their place, not the last
    /// three tenths: a formation lays its targets out in order (the
    /// terrain row by row), and cutting the tail cut off part of its shape.
    fn pace(&mut self, ms: f32) {
        self.frame_ema_ms = self.frame_ema_ms * 0.95 + ms * 0.05;
        if self.frame_ema_ms > 24.0 && self.count > 12_000 {
            let salt = self.frame_index;
            let keep = |i: usize| hash_u32(i as u32 ^ salt) % 10 < 7;
            let (mut i, mut j) = (0, 0);
            self.particles.retain(|_| {
                i += 1;
                keep(i - 1)
            });
            self.targets.retain(|_| {
                j += 1;
                keep(j - 1)
            });
            self.count = self.particles.len();
            self.frame_ema_ms = 15.0;
        }
    }

    /// Grows the web and draws the plate again when the size, scale or
    /// scene has changed, on their own thread, one at a time. Until a new
    /// size's plate is ready there is none, and it fades in when it comes;
    /// a new scene at the same size replaces the old plate when ready.
    fn ensure_plate(&mut self, dt: f32) {
        let key = (self.width, self.height, self.scale.to_bits(), self.scene);
        if self
            .making
            .as_ref()
            .is_some_and(|(_, job)| job.is_finished())
        {
            if let Some((made_for, job)) = self.making.take() {
                if let (true, Ok((web, plate, surge))) = (made_for == key, job.join()) {
                    if self.plate.len() != plate.len() {
                        self.plate_fade = 0.0;
                    }
                    self.web = web;
                    self.plate = plate;
                    self.plate_surge = surge;
                    self.firing.clear();
                    self.plate_for = Some(key);
                    // A surge's cascade ran on the web just replaced (a first
                    // prompt changes the scene): start it again on this one.
                    self.burst |= self.surge > 0.3;
                }
            }
        }
        if self.plate_for != Some(key) && self.making.is_none() {
            let (w, h, tw, th, scale, scene, threads) = (
                self.width,
                self.height,
                self.trail.w,
                self.trail.h,
                self.scale,
                self.scene,
                self.threads,
            );
            let job = std::thread::Builder::new()
                .name("consilium-plate".into())
                .spawn(move || make(tw, th, w, h, scale, scene, threads));
            match job {
                Ok(job) => self.making = Some((key, job)),
                // No thread: make it here.
                Err(_) => {
                    (self.web, self.plate, self.plate_surge) =
                        make(tw, th, w, h, scale, scene, threads);
                    self.firing.clear();
                    self.plate_for = Some(key);
                }
            }
        }
        if self.plate.len() != self.width * self.height {
            self.plate.clear();
            self.plate_surge.clear();
            self.web = neural::Web::default();
            self.firing.clear();
        }
        self.plate_fade = (self.plate_fade + dt / 0.6).min(1.0);
    }

    /// Waits for the plate being made, and shows it at once (screenshots).
    pub fn settle(&mut self) {
        if let Some((_, job)) = self.making.as_ref() {
            while !job.is_finished() {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        self.ensure_plate(0.0);
        self.plate_fade = 1.0;
    }

    /// The trail pass (soft points at half resolution) and the head pass
    /// (crisp points and bokeh at full resolution), banded for drawing.
    fn bandings(&self) -> [Banding; 2] {
        let (tw, th) = (self.trail.w, self.trail.h);
        let trail = Pass {
            dpr: self.scale * 0.5,
            crisp: false,
            gain: 0.55 * 0.5,
        };
        let head = Pass {
            dpr: self.scale,
            crisp: true,
            gain: 255.0,
        };
        [
            Banding::new(trail, tw, th, band_rows(th, self.threads)),
            Banding::new(
                head,
                self.width,
                self.height,
                band_rows(self.height, self.threads),
            ),
        ]
    }

    fn advance(&mut self, dt: f32) {
        if self.surge_hold > 0.0 {
            self.surge_hold -= dt;
            self.surge += (1.0 - self.surge) * (1.0 - (-dt * SURGE_RISE).exp());
        } else if self.surge > 0.0 {
            self.surge *= (-dt * SURGE_EBB).exp();
            // Below this nothing of it shows: let an idle field slow again.
            if self.surge < 0.02 {
                self.surge = 0.0;
            }
        }
        self.time += dt * (0.6 + self.cur.energy + 0.8 * self.surge);
        let k = 1.0 - (-dt * 2.6).exp();
        let lerp = |a: &mut f32, b: f32| *a += (b - *a) * k;
        let t = self.target;
        let c = &mut self.cur;
        lerp(&mut c.drift, t.drift);
        lerp(&mut c.swirl, t.swirl);
        lerp(&mut c.stream, t.stream);
        lerp(&mut c.energy, t.energy);
        lerp(&mut c.bright, t.bright);
        lerp(&mut c.decay, t.decay);
        lerp(&mut c.irid, t.irid);
        lerp(&mut c.bloom, t.bloom);
        lerp(&mut c.formation_pull, t.formation_pull);
        for i in 0..3 {
            lerp(&mut c.c0[i], t.c0[i]);
            lerp(&mut c.c1[i], t.c1[i]);
            lerp(&mut c.c2[i], t.c2[i]);
        }
        lerp(&mut self.formation_w, self.formation_w_target);
        lerp(&mut self.dim, self.dim_target);
        self.pointer[2] *= (-dt * 1.4).exp();
        self.click[2] += dt;
        self.click[3] *= (-dt * 1.4).exp();

        // Living colour: mids and tips breathe around the key, wider when
        // the field is excited; shadows stay anchored.
        let breath = ((self.time * 0.11).sin() + 0.45 * (self.time * 0.047 + 1.7).sin())
            * (0.05 + 0.11 * self.cur.energy);
        // A surge swings the colours fast and gives them back slowly: its
        // tint follows the surge's ebb, eased.
        let tint = smoothstep(0.0, 0.8, self.surge);
        self.palette = [
            mix3(self.cur.c0, SURGE_STOPS[0], tint),
            mix3(hue_rotate(self.cur.c1, breath), SURGE_STOPS[1], tint),
            mix3(hue_rotate(self.cur.c2, breath * 1.5), SURGE_STOPS[2], tint),
        ];
        self.tint = tint;
        self.fire = mix3(CALM.fire, SURGE.fire, tint);
    }

    /// The parameters and formation weight the particles step with: the
    /// mood's, stirred by a surge (more energy and swirl, a looser hold on
    /// the formation, brighter).
    fn stirred(&self) -> (Params, f32) {
        let s = self.surge;
        let mut c = self.cur;
        c.energy += 0.75 * s;
        c.swirl += 0.6 * s;
        c.bright *= 1.0 + 0.2 * s;
        c.irid += 0.3 * s;
        (c, self.formation_w * (1.0 - 0.6 * s))
    }

    /// Steps every particle and works out how it looks, across threads.
    fn simulate(&mut self, dt: f32) {
        let (c, fw) = self.stirred();
        let ctx = StepCtx {
            dt,
            t: self.time,
            aspect: self.aspect,
            fw,
            c,
            palette: self.palette,
            pointer: self.pointer,
            click: self.click,
            lights: self.lights,
            focus: self.focus,
        };
        let bandings = self.bandings();
        let targets = &self.targets;
        let n = self.particles.len();
        self.looks.resize(n, Look::default());
        let [trail_spans, head_spans] = &mut self.spans;
        trail_spans.resize(n, (1, 0));
        head_spans.resize(n, (1, 0));
        let chunk = n.div_ceil(self.threads).max(2048);
        let run = |offset: usize,
                   parts: &mut [Particle],
                   looks: &mut [Look],
                   trail: &mut [(u16, u16)],
                   head: &mut [(u16, u16)]| {
            for (i, (part, look)) in parts.iter_mut().zip(looks.iter_mut()).enumerate() {
                let target = targets.get(offset + i).copied().unwrap_or([0.0; 2]);
                step_particle(part, target, &ctx);
                *look = look_of(part, &ctx);
                trail[i] = bandings[0].span(look);
                head[i] = bandings[1].span(look);
            }
        };
        if self.threads <= 1 || n <= chunk {
            run(
                0,
                &mut self.particles,
                &mut self.looks,
                trail_spans,
                head_spans,
            );
            return;
        }
        std::thread::scope(|scope| {
            let parts = self.particles.chunks_mut(chunk);
            let looks = self.looks.chunks_mut(chunk);
            let trail = trail_spans.chunks_mut(chunk);
            let head = head_spans.chunks_mut(chunk);
            for (i, (((parts, looks), trail), head)) in
                parts.zip(looks).zip(trail).zip(head).enumerate()
            {
                let run = &run;
                scope.spawn(move || run(i * chunk, parts, looks, trail, head));
            }
        });
    }

    /// Fades the trail buffer, then adds the soft trail points (half
    /// resolution), in row bands across threads, and the firing.
    fn draw_trails(&mut self, dt: f32) {
        let decay = self.cur.decay;
        let (tw, th) = (self.trail.w, self.trail.h);
        let banding = self.bandings()[0];
        let (pass, rows_per) = (banding.pass, banding.rows);
        bucket(
            &self.looks,
            &self.spans[0],
            banding.bands(),
            &mut self.band_starts,
            &mut self.band_looks,
        );
        let (starts, sorted) = (&self.band_starts, &self.band_looks);
        par_bands(
            &mut self.trail.px,
            tw,
            rows_per,
            self.threads,
            |row0, band| {
                // All four lanes, though the fourth is always 0: one vector
                // operation a pixel instead of three picked-out channels.
                for p in band.iter_mut() {
                    *p = p.map(|c| (c * decay - 0.0015).max(0.0));
                }
                let rows = band.len() / tw;
                let b = row0 / rows_per;
                let looks = &sorted[starts[b] as usize..starts[b + 1] as usize];
                splat_band(looks, pass, (tw, th), (row0, row0 + rows), |x, y, c| {
                    let p = &mut band[(y - row0) * tw + x];
                    // The GL target is 8-bit: additive light saturates at 1.
                    p[0] = (p[0] + c[0]).min(1.0);
                    p[1] = (p[1] + c[1]).min(1.0);
                    p[2] = (p[2] + c[2]).min(1.0);
                });
            },
        );
        self.fire(dt);
    }

    /// Runs the web's firing and draws its pulses into the trails, whose
    /// fade leaves each fibre lit for a moment behind its pulse. A busy
    /// field fires faster; a still one does not fire.
    fn fire(&mut self, dt: f32) {
        if self.still {
            return;
        }
        let rate = (self.web.somata.len() as f32 * 0.06).max(4.0)
            * (0.5 + 2.2 * self.cur.energy)
            * (1.0 + 5.0 * self.surge);
        self.sparks.clear();
        self.pulse_heads.clear();
        if std::mem::take(&mut self.burst) {
            let (tw, th) = (self.trail.w as f32, self.trail.h as f32);
            let at = [
                (self.focus[0] + 1.0) * 0.5 * tw,
                (1.0 - self.focus[1]) * 0.5 * th,
            ];
            let cells = (self.web.somata.len() / 10).clamp(8, 60);
            self.firing.burst(&self.web, at, cells, &mut self.sparks);
        }
        self.firing.step(
            &self.web,
            dt,
            rate,
            self.surge,
            &mut self.sparks,
            &mut self.pulse_heads,
        );
        let fire = self.fire;
        let (w, h) = (self.trail.w, self.trail.h);
        let px = &mut self.trail.px;
        // A round spot is a column of weights times a row of them, so a
        // spot takes one exponential per row and column, not per pixel.
        let mut across = Vec::new();
        for &(p, r, k, _) in &self.sparks {
            let reach = (r * 2.2).ceil() as i32;
            let (cx, cy) = (p[0] - 0.5, p[1] - 0.5);
            let (x0, y0) = (cx.round() as i32, cy.round() as i32);
            let inv = 1.0 / (r * r);
            let (xa, xb) = ((x0 - reach).max(0), (x0 + reach).min(w as i32 - 1));
            if xa > xb {
                continue;
            }
            across.clear();
            across.extend((xa..=xb).map(|x| (-(x as f32 - cx).powi(2) * inv).exp()));
            for y in (y0 - reach).max(0)..=(y0 + reach).min(h as i32 - 1) {
                let down = k * (-(y as f32 - cy).powi(2) * inv).exp();
                if down < 1e-3 {
                    continue;
                }
                let row = y as usize * w;
                let row = &mut px[row + xa as usize..=row + xb as usize];
                for (q, &g) in row.iter_mut().zip(&across) {
                    let a = down * g;
                    if a < 1e-3 {
                        continue;
                    }
                    for (c, f) in q.iter_mut().zip(fire) {
                        *c = (*c + f * a).min(1.0);
                    }
                }
            }
        }
    }

    /// Bloom: a bright pass to quarter resolution, then down to an eighth
    /// and blurred there. At these exact 2:1 ratios the GL passes reduce to
    /// box averages (the Kawase down taps land on texel centres), and the
    /// Kawase up kernel is applied at eighth resolution; the composite then
    /// upsamples it, which is softer by a hair and far cheaper.
    fn draw_bloom(&mut self) {
        fn avg4(b: &Buf, x0: usize, y0: usize) -> Px {
            let (x1, y1) = ((x0 + 1).min(b.w - 1), (y0 + 1).min(b.h - 1));
            let (x0, y0) = (x0.min(b.w - 1), y0.min(b.h - 1));
            let (a, c, d, e) = (
                b.px[y0 * b.w + x0],
                b.px[y0 * b.w + x1],
                b.px[y1 * b.w + x0],
                b.px[y1 * b.w + x1],
            );
            [
                (a[0] + c[0] + d[0] + e[0]) * 0.25,
                (a[1] + c[1] + d[1] + e[1]) * 0.25,
                (a[2] + c[2] + d[2] + e[2]) * 0.25,
                0.0,
            ]
        }
        let qw = self.bloom_q.w;
        let trail = &self.trail;
        par_rows(&mut self.bloom_q.px, qw, self.threads, |y0, band| {
            for (dy, row) in band.chunks_mut(qw).enumerate() {
                for (x, px) in row.iter_mut().enumerate() {
                    let c = avg4(trail, 2 * x, 2 * (y0 + dy));
                    let l = c[0] * 0.2126 + c[1] * 0.7152 + c[2] * 0.0722;
                    let k = smoothstep(0.32, 0.57, l);
                    *px = [c[0] * k, c[1] * k, c[2] * k, 0.0];
                }
            }
        });
        let (ew, eh) = (self.bloom_e.w, self.bloom_e.h);
        for y in 0..eh {
            for x in 0..ew {
                self.bloom_e.px[y * ew + x] = avg4(&self.bloom_q, 2 * x, 2 * y);
            }
        }
        // The Kawase up kernel: the four cross taps (weight 1) and the four
        // quads around the pixel (weight 2 each, a quarter per texel) come
        // to one 3 × 3 kernel, ½ 2 ½ / 2 2 2 / ½ 2 ½, over 12.
        let e = &self.bloom_e;
        par_rows(&mut self.bloom_e2.px, ew, self.threads, |y0, band| {
            for (dy, row) in band.chunks_mut(ew).enumerate() {
                let y = y0 + dy;
                let rows =
                    [y.saturating_sub(1), y, (y + 1).min(eh - 1)].map(|r| &e.px[r * ew..][..ew]);
                for (x, px) in row.iter_mut().enumerate() {
                    let (l, r) = (x.saturating_sub(1), (x + 1).min(ew - 1));
                    let mut sum = [0.0f32; 3];
                    for (row, edge, middle) in [
                        (rows[0], 0.5, 2.0),
                        (rows[1], 2.0, 2.0),
                        (rows[2], 0.5, 2.0),
                    ] {
                        for j in 0..3 {
                            sum[j] += (row[l][j] + row[r][j]) * edge + row[x][j] * middle;
                        }
                    }
                    *px = [sum[0] / 12.0, sum[1] / 12.0, sum[2] / 12.0, 0.0];
                }
            }
        });
    }

    /// One half-resolution row of the composite: trail plus bloom on pure
    /// black, vignette, grain where light already is, dimmer and a soft
    /// shoulder, as `0x00RRGGBB`. Returns whether anything in the row is
    /// lit.
    fn composite_row(&self, i: usize, out: &mut [u32], bloom_row: &mut Vec<Px>) -> bool {
        let (tw, th) = (self.trail.w, self.trail.h);
        let e2 = &self.bloom_e2;
        let v = (i as f32 + 0.5) / th as f32;
        let ey = (v * e2.h as f32 - 0.5).clamp(0.0, (e2.h - 1) as f32);
        let y0 = ey as usize;
        let y1 = (y0 + 1).min(e2.h - 1);
        let fy = ey - y0 as f32;
        bloom_row.clear();
        bloom_row.extend((0..e2.w).map(|x| {
            let (a, b) = (e2.px[y0 * e2.w + x], e2.px[y1 * e2.w + x]);
            [
                a[0] + (b[0] - a[0]) * fy,
                a[1] + (b[1] - a[1]) * fy,
                a[2] + (b[2] - a[2]) * fy,
                0.0,
            ]
        }));
        let gain = self.cur.bloom * (1.0 + 0.25 * self.surge);
        let dim = 1.0 - self.dim;
        let dy = (v - 0.5) * 1.9;
        let dy2 = dy * dy;
        let frame = hash_u32(self.frame_index);
        let tables = tables();
        let trail = &self.trail.px[i * tw..(i + 1) * tw];
        let mut lit = false;
        for (x, px) in out[..tw].iter_mut().enumerate() {
            let t = trail[x];
            let (x0, x1, fx, dx2) = self.columns[x];
            let (a, b) = (bloom_row[x0 as usize], bloom_row[x1 as usize]);
            let c = [
                t[0] + (a[0] + (b[0] - a[0]) * fx) * gain,
                t[1] + (a[1] + (b[1] - a[1]) * fx) * gain,
                t[2] + (a[2] + (b[2] - a[2]) * fx) * gain,
            ];
            let peak = c[0].max(c[1]).max(c[2]);
            if peak <= 1e-5 {
                *px = 0;
                continue;
            }
            lit = true;
            let vig = tables.vignette(dx2 + dy2);
            let glow = ((peak * vig - 0.004) * (1.0 / 0.056)).clamp(0.0, 1.0);
            let glow = glow * glow * (3.0 - 2.0 * glow);
            let g = (hash_u32(((i as u32) << 16) ^ x as u32 ^ frame) & 0xffff) as f32;
            let grain = (g * (1.0 / 65535.0) - 0.5) * 0.028 * glow;
            let (vig, grain) = (vig * dim, grain * dim);
            *px = (tables.tone(c[0] * vig + grain) << 16)
                | (tables.tone(c[1] * vig + grain) << 8)
                | tables.tone(c[2] * vig + grain);
        }
        lit
    }

    /// The composite at half resolution, upsampled 2× (bilinear, in integer
    /// steps) into `out`, with the plate added at full resolution. Each
    /// thread builds the half rows its band needs; rows with no light take
    /// the plate alone.
    fn composite(&mut self, out: &mut [u32], stride: usize) {
        let (w, h) = (self.width, self.height);
        let (tw, th) = (self.trail.w, self.trail.h);
        // The plate, scaled by the fade-in and the dimming, brighter in a
        // surge (but never past full), and in a surge blended toward its
        // surge colouring: (rest, surge, its weight, the plate's strength).
        let k = (self.plate_fade * (1.0 - self.dim) * (1.0 + 0.25 * self.surge)).clamp(0.0, 1.0);
        let plate_k = (k * 256.0) as u32;
        let tint = ((self.tint * 256.0) as u32).min(256);
        let plate = (plate_k > 0 && self.plate.len() == w * h && self.plate_surge.len() == w * h)
            .then_some((&self.plate[..], &self.plate_surge[..]));
        let this = &*self;
        par_bands(
            &mut out[..stride * h],
            stride,
            band_rows(h, self.threads),
            self.threads,
            |y_start, band| {
                let rows = band.len().div_ceil(stride);
                // Output row y blends half rows (near, 3/4) and (far, 1/4).
                let half = |y: usize| -> (usize, usize) {
                    let i = y / 2;
                    let far = if y.is_multiple_of(2) {
                        i.saturating_sub(1)
                    } else {
                        i + 1
                    };
                    (i.min(th - 1), far.min(th - 1))
                };
                let lo = half(y_start).1.min(half(y_start).0);
                let hi = half(y_start + rows - 1).0.max(half(y_start + rows - 1).1);
                let mut cache = vec![0u32; (hi - lo + 1) * tw];
                let mut lit = vec![false; hi - lo + 1];
                let mut bloom_row = Vec::new();
                for (i, (row, lit)) in cache.chunks_mut(tw).zip(lit.iter_mut()).enumerate() {
                    *lit = this.composite_row(lo + i, row, &mut bloom_row);
                }
                let (mut m_rb, mut m_g) = (vec![0u32; tw], vec![0u32; tw]);
                let mut mixed = if tint > 0 { vec![0u32; w] } else { Vec::new() };
                for (r, line) in band.chunks_mut(stride).enumerate() {
                    let y = y_start + r;
                    let (near, far) = half(y);
                    let line = &mut line[..w];
                    let unlit = !lit[near - lo] && !lit[far - lo];
                    let row = y * w..(y + 1) * w;
                    let (plate_row, k) = match plate {
                        Some((rest, _)) if tint == 0 => (&rest[row], plate_k),
                        Some((rest, surge)) => {
                            let wb = (plate_k * tint) >> 8;
                            let weights = (plate_k - wb, wb);
                            if unlit {
                                mix_plate_row(
                                    line,
                                    &rest[row.clone()],
                                    &surge[row],
                                    weights,
                                    0xff00_0000,
                                );
                                continue;
                            }
                            mix_plate_row(&mut mixed, &rest[row.clone()], &surge[row], weights, 0);
                            (&mixed[..], 256)
                        }
                        None => (&[][..], 0),
                    };
                    if unlit {
                        if k == 0 {
                            line.fill(0xff00_0000);
                        } else {
                            for (o, &p) in line.iter_mut().zip(plate_row) {
                                *o = add_plate(0, 0, p, k);
                            }
                        }
                        continue;
                    }
                    let a = &cache[(near - lo) * tw..][..tw];
                    let b = &cache[(far - lo) * tw..][..tw];
                    for (((rb, g), &pa), &pb) in m_rb.iter_mut().zip(m_g.iter_mut()).zip(a).zip(b) {
                        *rb = 3 * (pa & 0x00ff_00ff) + (pb & 0x00ff_00ff);
                        *g = 3 * ((pa >> 8) & 0xff) + ((pb >> 8) & 0xff);
                    }
                    upsample_line(line, &m_rb, &m_g, plate_row, k);
                }
            },
        );
    }

    /// Crisp point heads and bokeh, added onto the composite at full
    /// resolution, in row bands across threads.
    fn draw_heads(&mut self, out: &mut [u32], stride: usize) {
        let (w, h) = (self.width, self.height);
        let banding = self.bandings()[1];
        let (pass, rows_per) = (banding.pass, banding.rows);
        bucket(
            &self.looks,
            &self.spans[1],
            banding.bands(),
            &mut self.band_starts,
            &mut self.band_looks,
        );
        let (starts, sorted) = (&self.band_starts, &self.band_looks);
        let heads = &self.pulse_heads;
        let fire = self.fire;
        let dim = 1.0 - self.dim;
        par_bands(
            &mut out[..stride * h],
            stride,
            rows_per,
            self.threads,
            |row0, band| {
                let rows = band.len() / stride;
                // The pulses' heads, at full resolution: drawn for this
                // frame only, so a pulse is a point of light, not a bead
                // left on the fibre.
                let mut across = Vec::new();
                for &(p, r, k, _) in heads {
                    let (cx, cy, r) = (p[0] * 2.0, p[1] * 2.0, r * 2.0);
                    let reach = (r * 2.0).ceil() as i32;
                    let (x0, y0) = (cx as i32, cy as i32);
                    let inv = 1.0 / (r * r);
                    let ys =
                        (y0 - reach).max(row0 as i32)..=(y0 + reach).min((row0 + rows) as i32 - 1);
                    let (xa, xb) = ((x0 - reach).max(0), (x0 + reach).min(w as i32 - 1));
                    if ys.is_empty() || xa > xb {
                        continue;
                    }
                    // A column of weights times a row of them, as for the
                    // sparks in the trails.
                    across.clear();
                    across.extend((xa..=xb).map(|x| (-(x as f32 + 0.5 - cx).powi(2) * inv).exp()));
                    for y in ys {
                        let down = k * dim * 255.0 * (-(y as f32 + 0.5 - cy).powi(2) * inv).exp();
                        if down < 1.0 {
                            continue;
                        }
                        for (x, &g) in (xa..=xb).zip(&across) {
                            let a = down * g;
                            if a < 1.0 {
                                continue;
                            }
                            let px = &mut band[(y as usize - row0) * stride + x as usize];
                            let mut rgb = 0xff00_0000u32;
                            for (i, f) in fire.iter().enumerate() {
                                let shift = 16 - 8 * i;
                                let v = ((*px >> shift) & 0xff) as f32 + a * f;
                                rgb |= (v.min(255.0) as u32) << shift;
                            }
                            *px = rgb;
                        }
                    }
                }
                let b = row0 / rows_per;
                let looks = &sorted[starts[b] as usize..starts[b + 1] as usize];
                splat_band(looks, pass, (w, h), (row0, row0 + rows), |x, y, c| {
                    // The channels are whole, so adding the light's whole
                    // part and holding at 255 is the float sum truncated.
                    let px = &mut band[(y - row0) * stride + x];
                    let [r, g, b] = c.map(whole_255);
                    let rb = (*px & 0x00ff_00ff) + (r << 16 | b);
                    let g = (*px & 0x0000_ff00) + (g << 8);
                    let (over_rb, over_g) = (rb & 0x0100_0100, g & 0x0001_0000);
                    *px = 0xff00_0000
                        | ((rb | (over_rb - (over_rb >> 8))) & 0x00ff_00ff)
                        | ((g | (over_g - (over_g >> 8))) & 0x0000_ff00);
                });
            },
        );
    }
}

impl Field {
    /// The orbits over the finished frame: each row visits only the pixels
    /// within reach of the ring, with coverage as a box filter would give a
    /// stroke `width` wide.
    fn draw_orbits(&self, out: &mut [u32], stride: usize) {
        let (w, h) = (self.width as f32, self.height as f32);
        for o in &self.orbits {
            let (cx, cy) = o.center;
            let reach = o.width * 0.5 + 0.5;
            let (outer, inner) = (o.radius + reach, (o.radius - reach).max(0.0));
            let (x_lo, x_hi) = (o.clip.0.max(0.0), (o.clip.0 + o.clip.2).min(w));
            let (y_lo, y_hi) = (o.clip.1.max(0.0), (o.clip.1 + o.clip.3).min(h));
            let y0 = (cy - outer).max(y_lo).floor() as usize;
            let y1 = ((cy + outer).min(y_hi).ceil().max(0.0) as usize).min(self.height);
            let ink = [
                (o.color >> 16) & 0xff,
                (o.color >> 8) & 0xff,
                o.color & 0xff,
            ]
            .map(|c| c as f32);
            for y in y0..y1 {
                let yc = y as f32 + 0.5;
                if yc < y_lo || yc > y_hi {
                    continue;
                }
                let dy2 = (yc - cy) * (yc - cy);
                let far = (outer * outer - dy2).max(0.0).sqrt();
                let near = (inner * inner - dy2).max(0.0).sqrt();
                // Left and right of the ring; near the top and bottom the
                // two meet in one.
                let (both, one) = (
                    [(cx - far, cx - near), (cx + near, cx + far)],
                    [(cx - far, cx + far)],
                );
                let spans: &[(f32, f32)] = if near <= 0.0 { &one } else { &both };
                let row = &mut out[y * stride..y * stride + self.width];
                for &(a, b) in spans {
                    let a = a.max(x_lo).floor().max(0.0) as usize;
                    let b = (b.min(x_hi).ceil().max(0.0) as usize).min(self.width);
                    for (x, px) in row.iter_mut().enumerate().take(b).skip(a) {
                        let xc = x as f32 + 0.5;
                        if xc < x_lo || xc > x_hi {
                            continue;
                        }
                        let d = ((xc - cx) * (xc - cx) + dy2).sqrt();
                        let cover = (reach - (d - o.radius).abs()).clamp(0.0, 1.0);
                        if cover <= 0.0 {
                            continue;
                        }
                        let mut rgb = 0xff00_0000u32;
                        for (c, &to) in ink.iter().enumerate() {
                            let shift = 16 - 8 * c;
                            let from = ((*px >> shift) & 0xff) as f32;
                            rgb |= ((from + (to - from) * cover + 0.5) as u32).min(255) << shift;
                        }
                        *px = rgb;
                    }
                }
            }
        }
    }

    /// Darkens the finished frame under the veils, row by row across
    /// threads. Each veil's fade across its width is worked out once (in
    /// 256ths); a pixel is then one integer scale.
    fn draw_veils(&self, out: &mut [u32], stride: usize) {
        if self.veils.is_empty() {
            return;
        }
        let (w, h) = (self.width, self.height);
        let across: Vec<(usize, Vec<u32>)> = self
            .veils
            .iter()
            .map(|v| {
                let x0 = v.x.max(0.0) as usize;
                let x1 = ((v.x + v.w).ceil().max(0.0) as usize).min(w).max(x0);
                let fade = (x0..x1)
                    .map(|x| {
                        (Veil::ramp(x as f32 + 0.5 - v.x, v.w, v.feather.0) * 256.0 + 0.5) as u32
                    })
                    .collect();
                (x0, fade)
            })
            .collect();
        let veils = &self.veils;
        par_bands(
            &mut out[..stride * h],
            stride,
            band_rows(h, self.threads),
            self.threads,
            |row0, band| {
                for (r, line) in band.chunks_mut(stride).enumerate() {
                    let y = (row0 + r) as f32 + 0.5;
                    for (v, (x0, fade)) in veils.iter().zip(&across) {
                        let down = Veil::ramp(y - v.y, v.h, v.feather.1) * v.strength;
                        let down = (down.clamp(0.0, 1.0) * 256.0 + 0.5) as u32;
                        if down == 0 {
                            continue;
                        }
                        for (px, &a) in line[*x0..x0 + fade.len()].iter_mut().zip(fade) {
                            let keep = 256 - ((down * a) >> 8);
                            let rb = (((*px & 0x00ff_00ff) * keep) >> 8) & 0x00ff_00ff;
                            let g = (((*px & 0x0000_ff00) * keep) >> 8) & 0x0000_ff00;
                            *px = 0xff00_0000 | rb | g;
                        }
                    }
                }
            },
        );
    }
}

/// What one frame's step needs to know.
struct StepCtx {
    dt: f32,
    t: f32,
    aspect: f32,
    fw: f32,
    c: Params,
    palette: [Rgb; 3],
    pointer: [f32; 3],
    click: [f32; 4],
    lights: [[f32; 3]; 4],
    focus: [f32; 2],
}

/// The particle's colour, size and brightness this frame (the GL point
/// vertex and fragment shaders, minus what differs between passes).
fn look_of(part: &Particle, ctx: &StepCtx) -> Look {
    let c = &ctx.c;
    let (x, y) = (part.p[0], part.p[1]);
    let seed = part.seed;
    let speed = (part.v[0] * part.v[0] + part.v[1] * part.v[1]).sqrt();
    let (wx, wy) = (x * ctx.aspect, y);
    let prox = if ctx.pointer[2] > 0.001 {
        let pd =
            ((wx - ctx.pointer[0] * ctx.aspect).powi(2) + (wy - ctx.pointer[1]).powi(2)).sqrt();
        (-pd * 3.4).exp() * ctx.pointer[2]
    } else {
        0.0
    };
    let shell = if ctx.click[3] > 0.001 {
        let cd = ((wx - ctx.click[0] * ctx.aspect).powi(2) + (wy - ctx.click[1]).powi(2)).sqrt();
        (-((cd - ctx.click[2] * 1.6) * 7.0).powi(2)).exp() * ctx.click[3]
    } else {
        0.0
    };
    let vprox = (prox + shell).min(1.2);
    let base = 1.4 + fract(seed * 6.11);
    // A surge's energy past any mood's (0.7) does not swell the points
    // further: they would blow out to white and cost their area in both
    // passes.
    let size = base * (1.0 + speed * (2.0 + 3.0 * c.energy.min(0.7))) * (1.0 + vprox * 0.5);
    let bokeh = if fract(seed * 17.77) >= 1.0 - 0.055 {
        9.0 + fract(seed * 3.3) * 14.0
    } else {
        0.0
    };
    let mut light = 0.0;
    for l in &ctx.lights {
        if l[2] > 0.0 {
            let d2 = (wx - l[0] * ctx.aspect).powi(2) + (wy - l[1]).powi(2);
            light += l[2] / (1.0 + d2 * 14.0);
        }
    }
    let vmix =
        (speed * (1.8 + 4.5 * c.energy) + fract(seed * 11.317) * 0.35 + light * 0.6 + vprox * 0.5)
            .clamp(0.0, 1.0);
    let twinkle = 0.6 + 0.4 * fast_sin(ctx.t * (0.7 + fract(seed * 5.7) * 2.4) + seed * 40.0);
    let life = part.life;
    let alpha = twinkle
        * smoothstep(0.0, 0.15, life)
        * (0.45 + 0.55 * life.clamp(0.0, 1.0))
        * (1.0 + light)
        * (1.0 + vprox * 0.7)
        * c.bright;
    let [c0, c1, c2] = ctx.palette;
    let mut col = if vmix < 0.5 {
        mix3(c0, c1, vmix * 2.0)
    } else {
        mix3(c1, c2, vmix * 2.0 - 1.0)
    };
    let glint = (smoothstep(0.55, 0.9, vmix) * c.irid + vprox * c.irid * 0.85).clamp(0.0, 1.0);
    if glint > 0.0 {
        let angle = fast_atan2(part.v[1], part.v[0]);
        col = mix3(
            col,
            spectral(angle / std::f32::consts::TAU + seed * 0.7),
            glint,
        );
    }
    for ch in col.iter_mut() {
        *ch *= (1.0 + vprox * 0.3) * alpha.max(0.0);
    }
    Look {
        x,
        y,
        size,
        bokeh,
        color: col,
    }
}

fn spectral(t: f32) -> Rgb {
    let t = fract(t) * 4.0;
    let mut c = mix3(SPECTRAL[0], SPECTRAL[1], t.clamp(0.0, 1.0));
    c = mix3(c, SPECTRAL[2], (t - 1.0).clamp(0.0, 1.0));
    c = mix3(c, SPECTRAL[3], (t - 2.0).clamp(0.0, 1.0));
    mix3(c, SPECTRAL[4], (t - 3.0).clamp(0.0, 1.0))
}

fn step_particle(part: &mut Particle, target: [f32; 2], ctx: &StepCtx) {
    let StepCtx {
        dt,
        t,
        aspect,
        fw,
        pointer,
        click,
        focus,
        ..
    } = *ctx;
    let c = &ctx.c;
    let [mut px, mut py] = part.p;
    let [mut vx, mut vy] = part.v;
    let seed = part.seed;
    let (wx, wy) = (px * aspect, py);
    let (mut ax, mut ay) = (0.0f32, 0.0f32);

    // Shared turbulence, calmer inside strong formations.
    let (_, nx, ny) = noise_d(
        wx * 1.25 + t * 0.03 + seed * 3.7,
        wy * 1.25 - t * 0.02 + seed * 3.7,
    );
    let k = (0.14 + 0.5 * c.energy) * (1.0 - 0.85 * fw);
    ax += ny * k;
    ay -= nx * k;

    if c.drift > 0.001 {
        let band = (fract(seed * 7.919) * 2.0 - 1.0) * 0.9;
        let (n, _, _) = noise_d(wx * 1.1 + band * 9.7, t * 0.045 + band * 4.0);
        let ridge = band + n * 0.3;
        ax += (0.026 + 0.05 * c.energy) * c.drift;
        ay += (ridge - py) * 1.2 * c.drift;
    }
    if c.swirl > 0.001 {
        let (rx, ry) = (wx - focus[0] * aspect + 1e-4, wy - focus[1] + 1e-4);
        let len = (rx * rx + ry * ry).sqrt();
        let (ux, uy) = (rx / len, ry / len);
        let target_r = 0.16 + fract(seed * 13.61) * 0.8;
        let spin = (0.5 + 0.85 * fract(seed * 5.13)) * (0.35 + 0.9 * c.energy);
        let pull = (target_r - len) * 1.5;
        ax += (-uy * spin + ux * pull) * c.swirl;
        ay += (ux * spin + uy * pull) * c.swirl;
    }
    if c.stream > 0.001 {
        let wave = (wx * 2.4 + t * 0.7 + seed * std::f32::consts::TAU).sin() * 0.15;
        let lane = (fract(seed * 3.77) * 2.0 - 1.0) * 0.85;
        ax += (0.4 + 0.5 * fract(seed * 9.29)) * c.stream;
        ay += (lane + wave - py) * 0.85 * c.stream;
    }
    if fw > 0.001 {
        let k = 2.2 * c.formation_pull * fw;
        ax += (target[0] - px) * k;
        ay += (target[1] - py) * k;
        let settle = 1.0 - 0.07 * fw * c.formation_pull;
        vx *= settle;
        vy *= settle;
    }
    if pointer[2] > 0.001 {
        let (dx, dy) = (wx - pointer[0] * aspect, wy - pointer[1]);
        let l = (dx * dx + dy * dy).sqrt() + 1e-4;
        let fall = (-l * 4.4).exp() * pointer[2] / l;
        ax += dx * fall * 1.6 - dy * fall * 1.2;
        ay += dy * fall * 1.6 + dx * fall * 1.2;
    }
    if click[3] > 0.001 {
        let (dx, dy) = (wx - click[0] * aspect, wy - click[1]);
        let l = (dx * dx + dy * dy).sqrt() + 1e-4;
        let shell = (-((l - click[2] * 1.6) * 9.0).powi(2)).exp() * 2.4 * click[3] / l;
        ax += dx * shell;
        ay += dy * shell;
    }

    let energy = c.energy.clamp(0.0, 1.0);
    let drag = 0.965 + (0.915 - 0.965) * energy;
    vx = vx * drag + ax * dt * 1.7;
    vy = vy * drag + ay * dt * 1.7;
    let speed = (vx * vx + vy * vy).sqrt();
    let max_speed = 0.32 + 0.5 * c.energy;
    if speed > max_speed {
        let k = max_speed / speed;
        vx *= k;
        vy *= k;
    }
    let move_k = dt * (0.55 + 0.75 * c.energy);
    px += vx * move_k;
    py += vy * move_k;
    if px > 1.28 {
        px = -1.27;
    } else if px < -1.28 {
        px = 1.27;
    }
    if py > 1.18 {
        py = -1.17;
    } else if py < -1.18 {
        py = 1.17;
    }

    let mut life = part.life - dt * (0.012 + fract(seed * 8.31) * 0.028) * (1.0 - 0.75 * fw);
    if life <= 0.0 {
        px = rand2(seed, t) * 2.5 - 1.25;
        py = rand2(t, seed) * 2.3 - 1.15;
        if fw > 0.5 {
            px = target[0] + (rand2(seed, t + 9.0) - 0.5) * 0.1;
            py = target[1] + (rand2(t + 7.0, seed) - 0.5) * 0.1;
        }
        vx = 0.0;
        vy = 0.0;
        life = 0.6 + rand2(seed * 2.7, t * 1.3);
    }
    part.p = [px, py];
    part.v = [vx, vy];
    part.life = life;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_map_like_the_web_ui() {
        assert_eq!(mood_for_state("reasoning…"), Mood::Thinking);
        assert_eq!(mood_for_state("writing…"), Mood::Streaming);
        assert_eq!(mood_for_state("ready"), Mood::Idle);
        assert!(Mood::Iris.is_idle() && !Mood::Thinking.is_idle());
    }

    #[test]
    fn the_upsample_matches_channel_by_channel() {
        let ch = |p: u32, c: usize| (p >> (16 - 8 * c)) & 0xff;
        let mut x = 0x1234_5678u32;
        let mut next = || {
            x = hash_u32(x);
            x
        };
        for (tw, w) in [(2usize, 4usize), (2, 5), (3, 6), (7, 15), (40, 80)] {
            let near: Vec<u32> = (0..tw).map(|_| next() & 0xff_ffff).collect();
            let far: Vec<u32> = (0..tw).map(|_| next() & 0xff_ffff).collect();
            let plate: Vec<u32> = (0..w).map(|_| next() & 0xff_ffff).collect();
            let k = next() % 257;
            let m_rb: Vec<u32> = near
                .iter()
                .zip(&far)
                .map(|(a, b)| 3 * (a & 0xff00ff) + (b & 0xff00ff))
                .collect();
            let m_g: Vec<u32> = near
                .iter()
                .zip(&far)
                .map(|(a, b)| 3 * ((a >> 8) & 0xff) + ((b >> 8) & 0xff))
                .collect();
            for plate in [&plate[..], &[]] {
                let k = if plate.is_empty() { 0 } else { k };
                let mut line = vec![0u32; w];
                upsample_line(&mut line, &m_rb, &m_g, plate, k);
                for (x, &got) in line.iter().enumerate() {
                    let j = (x / 2).min(tw - 1);
                    let n = if x % 2 == 0 {
                        j.saturating_sub(1)
                    } else {
                        (j + 1).min(tw - 1)
                    };
                    let m = |i: usize, c: usize| 3 * ch(near[i], c) + ch(far[i], c);
                    let want = [0, 1, 2].map(|c| {
                        let p = plate.get(x).map_or(0, |&p| (ch(p, c) * k) >> 8);
                        (((3 * m(j, c) + m(n, c) + 8) >> 4) + p).min(255)
                    });
                    assert_eq!(got >> 24, 0xff);
                    assert_eq!(
                        [0, 1, 2].map(|c| ch(got, c)),
                        want,
                        "tw {tw} w {w} x {x} k {k}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_composite_tables_follow_their_curves() {
        let t = tables();
        for i in 0..4000 {
            let v = i as f32 * 0.001;
            let (got, want) = (t.tone(v) as i32, tone(v) as i32);
            assert!((got - want).abs() <= 1, "tone {v}: {got} vs {want}");
        }
        assert_eq!(t.tone(-1.0), 0);
        assert_eq!(t.tone(f32::MAX), 255);
        for i in 0..=100 {
            let (u, v) = (i as f32 / 100.0, (100 - i) as f32 / 130.0);
            let (dx, dy) = ((u - 0.5) * 1.9, (v - 0.5) * 1.9);
            let got = t.vignette(dx * dx + dy * dy);
            assert!(
                (got - vignette(u, v)).abs() < 0.01,
                "vignette at ({u}, {v})"
            );
        }
    }

    #[test]
    fn a_veil_darkens_its_rectangle_and_fades_at_its_edges() {
        let (w, h) = (200usize, 100usize);
        let mut field = Field::new(w as u32, h as u32, 1.0);
        field.set_marks(&[Mark::Veil(Veil {
            x: 50.0,
            y: 20.0,
            w: 100.0,
            h: 60.0,
            strength: 0.5,
            feather: (20.0, 0.0),
        })]);
        let mut out = vec![0xff80_8080u32; w * h];
        field.draw_veils(&mut out, w);
        let at = |x: usize, y: usize| out[y * w + x] & 0xff;
        // Outside: as it was. Inside past the feather: half. In the
        // feather: between, rising towards the middle.
        assert_eq!((at(10, 50), at(100, 10), at(100, 90)), (0x80, 0x80, 0x80));
        assert_eq!(at(100, 50), 0x40);
        assert!(at(55, 50) < 0x80 && at(55, 50) > at(65, 50) && at(65, 50) > 0x40);
        assert!(out.iter().all(|&p| p >> 24 == 0xff));
    }

    #[test]
    fn an_orbit_is_a_thin_ring_inside_its_clip() {
        let (w, h) = (200usize, 200usize);
        let mut field = Field::new(w as u32, h as u32, 1.0);
        field.set_marks(&[Mark::Orbit(Orbit {
            // On pixel centres at the left, right and top.
            center: (100.5, 100.5),
            radius: 60.0,
            width: 1.0,
            color: 0xffffff,
            clip: (0.0, 0.0, 200.0, 150.0),
        })]);
        let mut out = vec![0xff00_0000u32; w * h];
        field.draw_orbits(&mut out, w);
        let at = |x: usize, y: usize| out[y * w + x] & 0xff;
        // On the ring at the left, right and top: lit; inside, outside and
        // below the clip: dark.
        assert_eq!((at(40, 100), at(160, 100), at(100, 40)), (0xff, 0xff, 0xff));
        assert_eq!((at(100, 100), at(10, 10), at(100, 159)), (0, 0, 0));
        // About one pixel wide all round: 2πr pixels' worth of light.
        let light: f32 = out.iter().map(|&p| (p & 0xff) as f32 / 255.0).sum();
        let ring = 2.0 * std::f32::consts::PI * 60.0;
        assert!(light > ring * 0.6 && light < ring * 0.95, "light {light}");
    }

    #[test]
    fn slow_frames_thin_the_field_evenly_and_a_new_formation_refills_it() {
        let mut field = Field::new(1920, 1080, 1.0);
        field.set_formation(Formation::Terrain, 1.0);
        let full = field.particle_count();
        // Where the targets lie top to bottom: the 5th, 50th and 95th
        // percentiles of their heights.
        let spread = |f: &Field| {
            let mut ys: Vec<f32> = f.targets.iter().map(|t| t[1]).collect();
            ys.sort_by(f32::total_cmp);
            [0.05, 0.5, 0.95].map(|q| ys[(q * (ys.len() - 1) as f32) as usize])
        };
        let before = spread(&field);
        for _ in 0..200 {
            field.pace(40.0);
            if field.particle_count() < full {
                break;
            }
        }
        let thinned = field.particle_count();
        assert!(
            (full * 6 / 10..full * 8 / 10).contains(&thinned),
            "{thinned} of {full}"
        );
        assert_eq!(field.targets.len(), thinned);
        // The terrain keeps its whole depth, near rows and far.
        let after = spread(&field);
        for (a, b) in after.iter().zip(before) {
            assert!((a - b).abs() < 0.02, "{before:?} {after:?}");
        }
        // Quick frames, then a new formation: the shed particles return.
        for _ in 0..200 {
            field.pace(5.0);
        }
        field.set_formation(Formation::Curtain, 1.0);
        assert!(field.particle_count() > thinned);
        assert_eq!(field.targets.len(), field.particle_count());
        assert_eq!(field.particles.len(), field.particle_count());
    }

    #[test]
    fn whole_255_is_the_held_whole_part() {
        for i in 0..40_000 {
            let v = i as f32 * 0.0101 + 0.003;
            let want = (v as u32).min(255);
            let got = whole_255(v);
            assert!(
                got == want || (v.fract() == 0.0 && got + 1 == want),
                "{v}: {got} vs {want}"
            );
        }
        assert_eq!(whole_255(0.0), 0);
        assert_eq!(whole_255(255.2), 255);
        assert_eq!(whole_255(1e9), 255);
    }

    #[test]
    fn floor_and_ceil_match_the_library() {
        for x in [
            -3.5f32, -3.0, -2.7, -0.2, -0.0, 0.0, 0.3, 1.0, 2.5, 7.9, 1e7, -1e7, 3e9, -3e9,
        ] {
            assert_eq!(floor(x), x.floor(), "floor {x}");
            assert_eq!(ceil(x), x.ceil(), "ceil {x}");
        }
        for i in -5000..5000 {
            let x = i as f32 * 0.0137;
            assert_eq!(
                (floor(x), ceil(x), fract(x)),
                (x.floor(), x.ceil(), x - x.floor())
            );
        }
    }

    #[test]
    fn the_fast_curves_follow_the_library() {
        for i in -2000..=2000 {
            let x = i as f32 * 0.0173;
            assert!((fast_sin(x) - x.sin()).abs() < 0.0012, "sin {x}");
            // Far along, as the twinkle's angle grows with time.
            let far = x + 900.0;
            assert!((fast_sin(far) - far.sin()).abs() < 0.0015, "sin {far}");
            let (y, xx) = ((i as f32 * 0.37).sin() * 3.0, (i as f32 * 0.61).cos() * 2.0);
            assert!(
                (fast_atan2(y, xx) - y.atan2(xx)).abs() < 0.002,
                "atan2 {y} {xx}"
            );
        }
        assert_eq!(fast_atan2(0.0, 0.0), 0.0);
    }

    #[test]
    fn the_noise_gradient_matches_finite_differences() {
        for &(x, y) in &[(0.3f32, 0.7f32), (5.25, -2.5), (-13.1, 8.9)] {
            let (_, dx, dy) = noise_d(x, y);
            let e = 1e-3;
            let fdx = (noise_d(x + e, y).0 - noise_d(x - e, y).0) / (2.0 * e);
            let fdy = (noise_d(x, y + e).0 - noise_d(x, y - e).0) / (2.0 * e);
            assert!(
                (dx - fdx).abs() < 2e-2 && (dy - fdy).abs() < 2e-2,
                "{dx} {fdx} {dy} {fdy}"
            );
        }
    }

    #[test]
    fn an_iris_forms_light_on_black() {
        let (w, h) = (320usize, 200usize);
        let mut field = Field::new(w as u32, h as u32, 1.0);
        field.set_mood(Mood::Iris);
        field.set_formation(
            Formation::Ring(Ring {
                sx: h as f32 / w as f32,
                ..Ring::default()
            }),
            0.9,
        );
        let mut out = vec![0u32; w * h];
        for i in 0..90 {
            field.frame(Duration::from_millis(16), &mut out, w);
            if i == 0 {
                field.settle();
            }
        }
        let lit = out.iter().filter(|&&p| p & 0x00ff_ffff != 0).count();
        // Black to the eye: no channel above 4 of 255.
        let black = out
            .iter()
            .filter(|&&p| [16, 8, 0].iter().all(|s| (p >> s) & 0xff <= 4))
            .count();
        assert!(out.iter().all(|&p| p >> 24 == 0xff), "opaque");
        assert!(lit > w * h / 50, "lit pixels: {lit}");
        // The web runs across the whole window, dense, with black between
        // its fibres: 30 to 36% of a window this small is black to the eye
        // over five seeds, so the web does not bleed into the background.
        assert!(black > w * h / 4, "black pixels: {black}");
    }

    #[test]
    fn an_empty_scene_shows_idle_as_the_iris_and_a_conversation_dims() {
        let mut field = Field::new(400, 300, 1.0);
        field.set_scene(Scene::Empty {
            center: (200.0, 100.0),
            radius: 60.0,
        });
        field.show(Mood::Idle);
        assert_eq!(field.mood(), Mood::Iris);
        assert_eq!(field.dim_target, 0.0);
        assert!(
            matches!(field.formation, Formation::Cluster(r) if (r.cy - 1.0 / 3.0).abs() < 1e-3 && (r.r1 - 0.4).abs() < 1e-3)
        );
        field.show(Mood::Thinking);
        assert_eq!(field.mood(), Mood::Thinking);
        field.set_scene(Scene::CONVERSATION);
        field.show(Mood::Idle);
        assert_eq!(field.mood(), Mood::Idle);
        assert_eq!(field.dim_target, 0.45);
        // A busy mood keeps full rate a few seconds after it ends, and a
        // new field runs at full rate while it forms; after that, a field
        // that has only been idle runs at the idle rate.
        assert_eq!(field.frame_interval(), Some(Duration::ZERO));
        let mut quiet = Field::new(400, 300, 1.0);
        quiet.show(Mood::Idle);
        assert_eq!(quiet.frame_interval(), Some(Duration::ZERO));
        quiet.active_until = None;
        assert_eq!(quiet.frame_interval(), Some(IDLE_INTERVAL));
    }

    #[test]
    fn a_new_field_opens_gathered_on_its_shape() {
        let (w, h) = (400, 300);
        let mut field = Field::new(w as u32, h as u32, 1.0);
        field.show(Mood::Idle);
        field.set_scene(Scene::Empty {
            center: (200.0, 120.0),
            radius: 70.0,
        });
        let reach = |f: &Field| {
            f.particles
                .iter()
                .zip(&f.targets)
                .map(|(p, t)| (p.p[0] - t[0]).hypot(p.p[1] - t[1]))
                .fold(0.0f32, f32::max)
        };
        assert!(reach(&field) < 0.25, "reach {}", reach(&field));
        // Once a frame is up, a new shape is reached by moving there.
        let mut out = vec![0u32; w * h];
        field.frame(Duration::from_millis(16), &mut out, w);
        field.set_scene(Scene::Empty {
            center: (120.0, 200.0),
            radius: 50.0,
        });
        assert!(reach(&field) > 0.25);
    }

    #[test]
    fn a_still_field_stops_once_formed() {
        let mut field = Field::new(200, 120, 1.0);
        field.set_motion(false);
        let mut out = vec![0u32; 200 * 120];
        assert!(field.frame_interval().is_some());
        for _ in 0..200 {
            field.frame(Duration::from_millis(16), &mut out, 200);
        }
        assert_eq!(field.frame_interval(), None);
        // Nor does a still field surge.
        field.surge();
        field.frame(Duration::from_millis(16), &mut out, 200);
        assert_eq!(field.surging(), 0.0);
        field.set_idle(true);
        field.set_motion(true);
        assert!(field.frame_interval().is_some());
    }

    #[test]
    fn a_surge_swings_the_colours_and_ebbs_back() {
        let (w, h) = (240usize, 160usize);
        let mut field = Field::new(w as u32, h as u32, 1.0);
        let mut out = vec![0u32; w * h];
        let dt = Duration::from_millis(16);
        for i in 0..30 {
            field.frame(dt, &mut out, w);
            if i == 0 {
                field.settle();
            }
        }
        field.set_idle(true);
        field.active_until = None;
        assert_eq!(field.frame_interval(), Some(IDLE_INTERVAL));
        assert_eq!((field.tint, field.fire), (0.0, CALM.fire));
        field.surge();
        // Every frame while it lasts, though the mood is idle.
        field.active_until = None;
        assert_eq!(field.frame_interval(), Some(Duration::ZERO));
        // Half a second in: at its height, in the surge's colours.
        for _ in 0..30 {
            field.frame(dt, &mut out, w);
        }
        assert!(field.surging() > 0.95, "{}", field.surging());
        assert_eq!((field.tint, field.fire), (1.0, SURGE.fire));
        // Four and a half seconds later it has ebbed away.
        for _ in 0..290 {
            field.frame(dt, &mut out, w);
        }
        assert_eq!(field.surging(), 0.0);
        assert_eq!((field.tint, field.fire), (0.0, CALM.fire));
        assert_eq!(field.frame_interval(), Some(IDLE_INTERVAL));
    }

    #[test]
    fn a_plate_row_mixes_channel_by_channel() {
        let ch = |p: u32, s: u32| (p >> s) & 0xff;
        let mut x = 0x9e37_79b9u32;
        let mut next = || {
            x = hash_u32(x);
            x
        };
        let a: Vec<u32> = (0..64).map(|_| next() & 0xff_ffff).collect();
        let b: Vec<u32> = (0..64).map(|_| next() & 0xff_ffff).collect();
        for (wa, wb) in [(256, 0), (0, 256), (128, 128), (200, 31), (17, 90)] {
            let mut out = vec![0u32; 64];
            mix_plate_row(&mut out, &a, &b, (wa, wb), 0xff00_0000);
            for i in 0..64 {
                for s in [16, 8, 0] {
                    let want = (ch(a[i], s) * wa + ch(b[i], s) * wb) >> 8;
                    assert_eq!(ch(out[i], s), want, "{wa} {wb} {i} {s}");
                }
                assert_eq!(out[i] >> 24, 0xff);
            }
        }
    }
}
