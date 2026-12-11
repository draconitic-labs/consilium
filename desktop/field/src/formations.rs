//! Target shapes the particles condense into, from `ui/aurora/formations.js`.
//! Targets are in clip space (x and y in -1..1, y up).

use std::f32::consts::TAU;

/// A small, fast generator (xorshift64*); the field needs variety, not quality.
#[derive(Debug, Clone)]
pub(crate) struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed | 1)
    }
    /// Uniform in [0, 1).
    pub fn next(&mut self) -> f32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        ((self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 40) as f32) / (1u64 << 24) as f32
    }
}

/// The ring (iris) parameters: centre, inner and outer radius, and the
/// horizontal squash that keeps it round on a wide window (height / width).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ring {
    pub cx: f32,
    pub cy: f32,
    pub r0: f32,
    pub r1: f32,
    pub sx: f32,
}

impl Default for Ring {
    fn default() -> Self {
        Ring {
            cx: 0.0,
            cy: 0.02,
            r0: 0.34,
            r1: 0.5,
            sx: 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Formation {
    /// Free drift; targets are unused but kept for morphing out.
    Scatter,
    /// Lit dot terrain receding upward in perspective.
    Terrain,
    /// Ring or iris.
    Ring(Ring),
    /// The neural cluster of an empty chat, centred and sized like the
    /// ring's outer edge (see `neural`).
    Cluster(Ring),
    /// Vertical fibre curtain.
    Curtain,
}

/// Fills `targets` (x, y pairs) for `n` particles.
pub(crate) fn generate(formation: Formation, n: usize, rng: &mut Rng, targets: &mut Vec<[f32; 2]>) {
    targets.clear();
    match formation {
        Formation::Scatter => {
            for _ in 0..n {
                targets.push([rng.next() * 2.4 - 1.2, rng.next() * 2.2 - 1.1]);
            }
        }
        Formation::Terrain => {
            let (rows, horizon, drop) = (90usize, 0.15f32, 0.85f32);
            let per_row = (n / rows).max(8);
            'rows: for r in 0..rows {
                let t = r as f32 / (rows - 1) as f32;
                let persp = 0.22 + t * t * 1.15;
                let y0 = horizon + 0.08 - t * drop;
                for c in 0..per_row {
                    if targets.len() >= n {
                        break 'rows;
                    }
                    let u = (c as f32 / (per_row - 1) as f32) * 2.0 - 1.0;
                    let rf = r as f32;
                    let e = (u * 4.1 + rf * 0.37).sin() * 0.5
                        + (u * 9.7 - rf * 0.21).sin() * 0.28
                        + (u * 2.3 + rf * 0.11).sin() * 0.42;
                    let elev = (e + 1.2) / 2.4;
                    targets.push([u * 1.25 * persp, y0 + elev * 0.16 * (0.4 + t)]);
                }
            }
            while targets.len() < n {
                targets.push([rng.next() * 2.4 - 1.2, rng.next() * 2.2 - 1.1]);
            }
        }
        Formation::Ring(ring) => {
            for _ in 0..n {
                let a = rng.next() * TAU;
                let rr = ring.r0 + (ring.r1 - ring.r0) * rng.next().powf(0.6);
                let wob = 1.0 + (a * 5.0 + rr * 20.0).sin() * 0.03;
                targets.push([
                    ring.cx + a.cos() * rr * wob * ring.sx,
                    ring.cy + a.sin() * rr * wob * 0.98,
                ]);
            }
        }
        Formation::Cluster(ring) => crate::neural::cluster_targets(ring, n, rng, targets),
        Formation::Curtain => {
            let (x0, x1, top, bottom, cols) = (-0.9f32, 0.9f32, 0.75f32, -0.75f32, 46usize);
            for _ in 0..n {
                let c = ((rng.next() * cols as f32) as usize).min(cols - 1);
                let u = c as f32 / (cols - 1) as f32;
                let x = x0 + (x1 - x0) * u + (rng.next() - 0.5) * 0.015;
                let y = bottom + (top - bottom) * rng.next();
                targets.push([x + (y * 5.0 + u * 9.0).sin() * 0.02, y]);
            }
        }
    }
}
