//! The neural web: the field's art and the paths its firing runs along.
//!
//! Neurons fill the whole window at three depths. Each is a cell body with
//! three to six dendrites that wander, fork and taper, and one long axon
//! that steers to another cell and joins it. A dendrite that ends beside
//! another cell's fork joins it too, so the cells make one mesh rather than
//! separate trees. In an empty chat the centre holds the cluster: a dense,
//! lobed knot of cells and short dendrites with winding folds across it,
//! the same shape every time, its axons running out into the web. The
//! particles settle into it (`cluster_targets`).
//!
//! Firing: a cell fires now and then, more often in the cluster and when
//! the field is busy. A pulse of light runs out along each of its branches,
//! splits where a branch forks, fades at the tips, and may make the cell it
//! reaches fire in turn. A surge starts with a burst of the cells nearest
//! the field's centre, and while it lasts pulses run faster and brighter
//! and set off more of the cells they reach, so the cascade crosses the web.
//!
//! Web positions are in the trail's half-resolution pixels. The cluster is
//! grown once in its own units (radius 1) and placed into each web. The
//! same size and scene always give the same web.

use crate::formations::{Ring, Rng};
use crate::{fract, noise_d, smoothstep, Scene};
use std::collections::HashMap;
use std::f32::consts::{PI, TAU};
use std::sync::OnceLock;

/// Depth layers, far to near, then the cluster's own fibres.
pub(crate) const FAR: u8 = 0;
pub(crate) const MID: u8 = 1;
pub(crate) const NEAR: u8 = 2;
pub(crate) const CORE: u8 = 3;
pub(crate) const LAYERS: usize = 4;

#[derive(Debug, Clone)]
pub(crate) struct Node {
    pub p: [f32; 2],
    pub soma: bool,
    pub layer: u8,
    /// A cell body's radius; 0 for a fork or a tip.
    pub size: f32,
    /// The cell it grew from (that cell's body).
    pub cell: u32,
    pub edges: Vec<u32>,
}

/// A stretch of fibre from one node to another.
#[derive(Debug, Clone)]
pub(crate) struct Edge {
    pub a: u32,
    pub b: u32,
    pub pts: Vec<[f32; 2]>,
    pub width: Vec<f32>,
    /// Arc length at each point.
    pub len: Vec<f32>,
    pub layer: u8,
    /// A dendrite, which carries spines; an axon or a join does not.
    pub spiny: bool,
}

impl Edge {
    pub fn length(&self) -> f32 {
        self.len.last().copied().unwrap_or(0.0)
    }

    /// The point at arc length `s`.
    pub fn at(&self, s: f32) -> [f32; 2] {
        let n = self.pts.len();
        if n < 2 {
            return self.pts[0];
        }
        let s = s.clamp(0.0, self.length());
        let i = self.len.partition_point(|&l| l < s).clamp(1, n - 1);
        let (l0, l1) = (self.len[i - 1], self.len[i]);
        let t = if l1 > l0 { (s - l0) / (l1 - l0) } else { 0.0 };
        let (p, q) = (self.pts[i - 1], self.pts[i]);
        [p[0] + (q[0] - p[0]) * t, p[1] + (q[1] - p[1]) * t]
    }
}

/// A mote of light floating between the cells.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Mote {
    pub p: [f32; 2],
    pub r: f32,
    pub bright: f32,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Web {
    /// Its width in half-resolution pixels.
    pub w: usize,
    /// Half-resolution pixels per logical pixel.
    pub unit: f32,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    /// Every cell body, and the cell bodies of each layer (the cluster's
    /// last).
    pub somata: Vec<u32>,
    pub layers: [Vec<u32>; LAYERS],
    pub motes: Vec<Mote>,
}

impl Web {
    fn node(&mut self, p: [f32; 2], soma: bool, layer: u8, size: f32, cell: u32) -> u32 {
        let id = self.nodes.len() as u32;
        let cell = if soma { id } else { cell };
        self.nodes.push(Node {
            p,
            soma,
            layer,
            size,
            cell,
            edges: Vec::new(),
        });
        id
    }

    fn edge(
        &mut self,
        a: u32,
        b: u32,
        pts: Vec<[f32; 2]>,
        width: Vec<f32>,
        layer: u8,
        spiny: bool,
    ) {
        let mut len = Vec::with_capacity(pts.len());
        let mut s = 0.0;
        for (i, p) in pts.iter().enumerate() {
            if i > 0 {
                s += (p[0] - pts[i - 1][0]).hypot(p[1] - pts[i - 1][1]);
            }
            len.push(s);
        }
        let id = self.edges.len() as u32;
        self.edges.push(Edge {
            a,
            b,
            pts,
            width,
            len,
            layer,
            spiny,
        });
        self.nodes[a as usize].edges.push(id);
        self.nodes[b as usize].edges.push(id);
    }
}

fn dist(p: [f32; 2], q: [f32; 2]) -> f32 {
    (p[0] - q[0]).hypot(p[1] - q[1])
}

/// A generator for one numbered thing, so leaving one out (a cell under
/// the cluster) changes nothing else.
pub(crate) fn rng_for(a: u64, b: u64) -> Rng {
    let mut x = a.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ b.wrapping_mul(0xc2b2_ae3d_27d4_eb4f);
    x ^= x >> 31;
    Rng::new(x.wrapping_mul(0xbf58_476d_1ce4_e5b9) ^ 0x5eed)
}

/// How branches grow, in the units of the space they grow in.
#[derive(Debug, Clone, Copy)]
struct Growth {
    step: f32,
    /// The random turn per step, and the most steady bend a branch takes
    /// (radians per step).
    wobble: f32,
    bend: f32,
    /// How many times a branch may fork.
    depth: u8,
    /// The width at a branch's end, as a share of its start.
    taper: f32,
}

struct Bud {
    from: u32,
    p: [f32; 2],
    a: f32,
    width: f32,
    reach: f32,
    depth: u8,
}

/// Grows one dendrite tree from `bud`, forking as it goes, while `inside`
/// holds.
fn dendrite(
    web: &mut Web,
    rng: &mut Rng,
    g: Growth,
    bud: Bud,
    layer: u8,
    cell: u32,
    inside: &dyn Fn([f32; 2]) -> bool,
) {
    let mut stack = vec![bud];
    while let Some(b) = stack.pop() {
        let mut pts = vec![b.p];
        let mut width = vec![b.width];
        let (mut a, mut p, mut used) = (b.a, b.p, 0.0f32);
        let bend = (rng.next() - 0.5) * g.bend;
        let fork_at = if b.depth < g.depth {
            b.reach * (0.28 + 0.42 * rng.next())
        } else {
            f32::MAX
        };
        let mut forks = false;
        loop {
            a += bend + (rng.next() - 0.5) * g.wobble;
            p = [p[0] + a.cos() * g.step, p[1] + a.sin() * g.step];
            used += g.step;
            pts.push(p);
            width.push(b.width * (1.0 - (1.0 - g.taper) * (used / b.reach).min(1.0)));
            if used >= b.reach || !inside(p) {
                break;
            }
            if used >= fork_at {
                forks = true;
                break;
            }
        }
        let end_width = *width.last().unwrap_or(&b.width);
        let end = web.node(p, false, layer, 0.0, cell);
        web.edge(b.from, end, pts, width, layer, true);
        if forks {
            let rest = b.reach - used;
            let spread = 0.28 + 0.45 * rng.next();
            let lean = (rng.next() - 0.5) * 0.35;
            for (side, share, thin) in [
                (1.0, 0.85 + 0.25 * rng.next(), 0.82),
                (-1.0, 0.55 + 0.35 * rng.next(), 0.66),
            ] {
                stack.push(Bud {
                    from: end,
                    p,
                    a: a + lean + side * spread * (0.6 + 0.7 * rng.next()),
                    width: end_width * thin,
                    reach: rest * share + g.step * 3.0,
                    depth: b.depth + 1,
                });
            }
        }
    }
}

/// An axon from `from` that steers to `to` and joins it, or, with no cell
/// to reach, runs free for `limit`.
#[allow(clippy::too_many_arguments)]
fn axon(
    web: &mut Web,
    rng: &mut Rng,
    from: u32,
    to: Option<u32>,
    a0: f32,
    width: f32,
    step: f32,
    limit: f32,
    layer: u8,
) {
    let cell = web.nodes[from as usize].cell;
    let mut p = web.nodes[from as usize].p;
    let mut pts = vec![p];
    let mut a = a0;
    let mut used = 0.0;
    // A free axon bends at most about a quarter turn along its length.
    let bend = (rng.next() - 0.5) * 0.9 * step / limit.max(step);
    let mut joined = None;
    while used < limit {
        if let Some(t) = to {
            let (q, size) = (web.nodes[t as usize].p, web.nodes[t as usize].size);
            let d = dist(p, q);
            if d <= size + step {
                pts.push(q);
                joined = Some(t);
                break;
            }
            let want = (q[1] - p[1]).atan2(q[0] - p[0]);
            let turn = (want - a + PI).rem_euclid(TAU) - PI;
            // Turns harder the nearer it gets, so it lands rather than
            // circling its cell.
            a += turn * (0.08 + 0.6 * smoothstep(step * 14.0, step * 3.0, d));
        }
        a += bend + (rng.next() - 0.5) * 0.1;
        p = [p[0] + a.cos() * step, p[1] + a.sin() * step];
        pts.push(p);
        used += step;
    }
    let end = joined.unwrap_or_else(|| web.node(p, false, layer, 0.0, cell));
    let n = pts.len().max(2) as f32;
    let widths = (0..pts.len())
        .map(|i| width * (1.0 - 0.45 * i as f32 / n))
        .collect();
    web.edge(from, end, pts, widths, layer, false);
}

/// Joins the tips of `layer` to a fork or cell body of another cell within
/// `reach`, with a gently curved fibre, so the cells make one mesh.
fn join_tips(web: &mut Web, rng: &mut Rng, layer: u8, reach: f32, step: f32, chance: f32) {
    let mut grid: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
    let key = |p: [f32; 2]| ((p[0] / reach).floor() as i32, (p[1] / reach).floor() as i32);
    for (i, n) in web.nodes.iter().enumerate() {
        if n.layer == layer && (n.soma || n.edges.len() >= 3) {
            grid.entry(key(n.p)).or_default().push(i as u32);
        }
    }
    let tips: Vec<u32> = (0..web.nodes.len() as u32)
        .filter(|&i| {
            let n = &web.nodes[i as usize];
            n.layer == layer && !n.soma && n.edges.len() == 1
        })
        .collect();
    for tip in tips {
        let (p, cell) = (web.nodes[tip as usize].p, web.nodes[tip as usize].cell);
        let (kx, ky) = key(p);
        let mut best: Option<(u32, f32)> = None;
        for gy in ky - 1..=ky + 1 {
            for gx in kx - 1..=kx + 1 {
                for &c in grid.get(&(gx, gy)).map_or(&[][..], |v| v) {
                    let n = &web.nodes[c as usize];
                    let d = dist(p, n.p);
                    if n.cell != cell && d < reach && best.is_none_or(|b| d < b.1) {
                        best = Some((c, d));
                    }
                }
            }
        }
        let Some((to, d)) = best else { continue };
        if rng.next() >= chance {
            continue;
        }
        let q = web.nodes[to as usize].p;
        let bow = (rng.next() - 0.5) * 0.6 * d;
        let (nx, ny) = (-(q[1] - p[1]) / d.max(1e-4), (q[0] - p[0]) / d.max(1e-4));
        let ctrl = [
            (p[0] + q[0]) * 0.5 + nx * bow,
            (p[1] + q[1]) * 0.5 + ny * bow,
        ];
        let steps = (d / step).ceil().max(2.0) as usize;
        let pts: Vec<[f32; 2]> = (0..=steps)
            .map(|i| {
                let t = i as f32 / steps as f32;
                let (u, v, w) = ((1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t), t * t);
                [
                    u * p[0] + v * ctrl[0] + w * q[0],
                    u * p[1] + v * ctrl[1] + w * q[1],
                ]
            })
            .collect();
        let tip_w = web.edges[web.nodes[tip as usize].edges[0] as usize]
            .width
            .last()
            .copied()
            .unwrap_or(0.4);
        let widths = vec![tip_w; pts.len()];
        web.edge(tip, to, pts, widths, layer, false);
    }
}

/// One depth of the background web, in logical pixels.
struct Depth {
    spacing: f32,
    soma: f32,
    trunk: f32,
    reach: (f32, f32),
    axon: (f32, f32),
    branches: (u32, u32),
    forks: u8,
    /// The share of cells that send a second, long axon off across the
    /// window, joined to nothing, and how long it runs.
    stray: f32,
    stray_len: (f32, f32),
}

const DEPTHS: [Depth; 3] = [
    Depth {
        spacing: 60.0,
        soma: 1.4,
        trunk: 0.8,
        reach: (35.0, 95.0),
        axon: (80.0, 240.0),
        branches: (3, 5),
        forks: 3,
        stray: 0.12,
        stray_len: (250.0, 700.0),
    },
    Depth {
        spacing: 82.0,
        soma: 2.1,
        trunk: 1.1,
        reach: (50.0, 140.0),
        axon: (120.0, 360.0),
        branches: (4, 6),
        forks: 3,
        stray: 0.12,
        stray_len: (300.0, 900.0),
    },
    Depth {
        spacing: 145.0,
        soma: 3.2,
        trunk: 1.9,
        reach: (75.0, 210.0),
        axon: (180.0, 520.0),
        branches: (5, 8),
        forks: 4,
        stray: 0.1,
        stray_len: (350.0, 1000.0),
    },
];

/// Up to `want` points over `aw` × `ah` (offset by `-margin`), none
/// closer than `min` to another: darts thrown at a grid.
fn scatter(rng: &mut Rng, aw: f32, ah: f32, margin: f32, min: f32, want: usize) -> Vec<[f32; 2]> {
    let cell = min / std::f32::consts::SQRT_2;
    let (gw, gh) = (
        (aw / cell).ceil() as usize + 1,
        (ah / cell).ceil() as usize + 1,
    );
    let mut grid = vec![u32::MAX; gw * gh];
    let mut placed: Vec<[f32; 2]> = Vec::with_capacity(want);
    let mut tries = 0;
    while placed.len() < want && tries < want * 30 {
        tries += 1;
        let (x, y) = (rng.next() * aw, rng.next() * ah);
        let (gx, gy) = ((x / cell) as usize, (y / cell) as usize);
        let clear = (gy.saturating_sub(2)..(gy + 3).min(gh)).all(|cy| {
            (gx.saturating_sub(2)..(gx + 3).min(gw)).all(|cx| {
                let i = grid[cy * gw + cx];
                i == u32::MAX || {
                    let q = placed[i as usize];
                    (q[0] - x).hypot(q[1] - y) > min
                }
            })
        });
        if clear {
            grid[gy * gw + gx] = placed.len() as u32;
            placed.push([x, y]);
        }
    }
    placed
        .into_iter()
        .map(|p| [p[0] - margin, p[1] - margin])
        .collect()
}

/// The web for a half-resolution buffer of `w` × `h`; the scene's centre
/// and radius are in full-resolution pixels.
pub(crate) fn build(w: usize, h: usize, scale: f32, scene: Scene) -> Web {
    let unit = (scale * 0.5).max(0.25);
    let (wf, hf) = (w as f32, h as f32);
    let cluster = match scene {
        Scene::Empty { center, radius } => Some(([center.0 * 0.5, center.1 * 0.5], radius * 0.5)),
        Scene::Conversation { .. } => None,
    };
    let mut web = Web {
        w,
        unit,
        ..Web::default()
    };
    let margin = 50.0 * unit;
    // How far into the cluster's lobed outline a point is: 0 outside it.
    let within = move |p: [f32; 2]| {
        cluster.map_or(0.0, |(c, r)| {
            envelope([(p[0] - c[0]) / r, (p[1] - c[1]) / r])
        })
    };
    let inside = move |p: [f32; 2]| {
        p[0] > -margin * 2.0
            && p[1] > -margin * 2.0
            && p[0] < wf + margin * 2.0
            && p[1] < hf + margin * 2.0
            && within(p) < 0.05
    };
    let step = (2.5 * unit).max(1.0);

    for (layer, d) in DEPTHS.iter().enumerate() {
        let layer = layer as u8;
        let sp = d.spacing * unit;
        let (aw, ah) = (wf + 2.0 * margin, hf + 2.0 * margin);
        let want = (aw * ah / (sp * sp)) as usize;
        let mut rng = rng_for(layer as u64, 1);
        let placed = scatter(&mut rng, aw, ah, margin, sp * 0.72, want);
        let mut cells = Vec::new();
        for (i, p) in placed.into_iter().enumerate() {
            if within(p) > 0.0 {
                continue;
            }
            let mut rng = rng_for(layer as u64 + 10, i as u64);
            let size = d.soma * unit * (0.75 + 0.5 * rng.next());
            let soma = web.node(p, true, layer, size, 0);
            let span = d.branches.1 - d.branches.0 + 1;
            let n = d.branches.0 + ((rng.next() * span as f32) as u32).min(span - 1);
            let a0 = rng.next() * TAU;
            let g = Growth {
                step,
                wobble: 0.2,
                bend: 0.05,
                depth: d.forks,
                taper: 0.25,
            };
            for k in 0..n {
                let bud = Bud {
                    from: soma,
                    p,
                    a: a0 + TAU * k as f32 / n as f32 + (rng.next() - 0.5) * 0.8,
                    width: d.trunk * unit * (0.7 + 0.6 * rng.next()),
                    reach: (d.reach.0 + (d.reach.1 - d.reach.0) * rng.next()) * unit,
                    depth: 0,
                };
                dendrite(&mut web, &mut rng, g, bud, layer, soma, &inside);
            }
            cells.push(soma);
        }
        // Each cell's axon reaches another cell of its depth.
        for (i, &s) in cells.iter().enumerate() {
            let mut rng = rng_for(layer as u64 + 20, i as u64);
            let p = web.nodes[s as usize].p;
            let (lo, hi) = (d.axon.0 * unit, d.axon.1 * unit);
            let near: Vec<u32> = cells
                .iter()
                .copied()
                .filter(|&t| t != s && (lo..hi).contains(&dist(p, web.nodes[t as usize].p)))
                .collect();
            let to = (!near.is_empty())
                .then(|| near[((rng.next() * near.len() as f32) as usize).min(near.len() - 1)]);
            let a0 = match to {
                Some(t) => {
                    let q = web.nodes[t as usize].p;
                    (q[1] - p[1]).atan2(q[0] - p[0]) + (rng.next() - 0.5) * 1.3
                }
                None => rng.next() * TAU,
            };
            axon(
                &mut web,
                &mut rng,
                s,
                to,
                a0,
                d.trunk * unit * 0.45,
                step,
                hi * 1.8,
                layer,
            );
            // Now and then a second, long axon off across the window.
            if rng.next() < d.stray {
                let len = (d.stray_len.0 + (d.stray_len.1 - d.stray_len.0) * rng.next()) * unit;
                let a0 = rng.next() * TAU;
                axon(
                    &mut web,
                    &mut rng,
                    s,
                    None,
                    a0,
                    d.trunk * unit * 0.35,
                    step * 1.6,
                    len,
                    layer,
                );
            }
        }
        let mut rng = rng_for(layer as u64 + 30, 0);
        join_tips(&mut web, &mut rng, layer, 24.0 * unit, step, 0.8);
        web.somata.extend(cells.iter().copied());
        web.layers[layer as usize] = cells;
    }

    if let Some((c, r)) = cluster {
        place_cluster(&mut web, c, r, step);
    }

    // Motes between the cells, a few of them large and soft.
    let mut rng = rng_for(99, 0);
    let count = (wf * hf / (6000.0 * unit * unit)) as usize;
    for _ in 0..count {
        let p = [rng.next() * wf, rng.next() * hf];
        if within(p) > 0.0 {
            continue;
        }
        let bokeh = rng.next() < 0.05;
        web.motes.push(Mote {
            p,
            r: if bokeh {
                (2.5 + rng.next() * 4.0) * unit * 2.0
            } else {
                (0.5 + rng.next() * 0.5) * unit * 2.0
            },
            bright: if bokeh {
                0.05 + rng.next() * 0.05
            } else {
                0.05 + rng.next().powi(4) * 0.6
            },
        });
    }
    web
}

/// The cluster's outline: overlapping lobes, wider than tall, with a
/// wavering edge. 1 well inside, 0 outside; units of the cluster's radius,
/// y down.
pub(crate) fn envelope(u: [f32; 2]) -> f32 {
    const LOBES: [(f32, f32, f32); 8] = [
        (0.0, 0.02, 0.62),
        (-0.42, -0.16, 0.46),
        (0.42, -0.18, 0.48),
        (-0.3, 0.32, 0.44),
        (0.32, 0.3, 0.42),
        (0.04, -0.46, 0.38),
        (-0.62, 0.1, 0.28),
        (0.64, 0.06, 0.27),
    ];
    let mut m = 0.0f32;
    for &(x, y, r) in &LOBES {
        m = m.max(1.0 - (u[0] - x).hypot(u[1] - y) / r);
    }
    let wave = noise_d(u[0] * 3.1 + 7.3, u[1] * 3.1 - 2.9).0;
    smoothstep(0.0, 0.22, m + wave * 0.14)
}

/// The folds across the cluster: 0 in a fold, 1 on the ridge between two.
pub(crate) fn fold(u: [f32; 2]) -> f32 {
    let g = noise_d(u[0] * 2.4 + 1.7, u[1] * 2.4 + 4.1).0
        + 0.5 * noise_d(u[0] * 5.1 - 3.3, u[1] * 5.1 + 0.6).0;
    let f = (fract(g * 2.8 + 0.5) - 0.5).abs() * 2.0;
    smoothstep(0.14, 0.55, f)
}

/// The cluster, grown once in its own units, and the ends of the axons
/// that leave it (with the way they point).
struct Tissue {
    web: Web,
    ports: Vec<(u32, f32)>,
}

fn tissue() -> &'static Tissue {
    static TISSUE: OnceLock<Tissue> = OnceLock::new();
    TISSUE.get_or_init(|| {
        let mut web = Web::default();
        let mut rng = Rng::new(0xa11e_4e57);
        let mut placed: Vec<[f32; 2]> = Vec::new();
        let mut tries = 0;
        while placed.len() < 80 && tries < 30_000 {
            tries += 1;
            let u = [rng.next() * 2.0 - 1.0, rng.next() * 2.0 - 1.0];
            if envelope(u) > 0.6 && fold(u) > 0.6 && placed.iter().all(|&q| dist(u, q) > 0.1) {
                placed.push(u);
            }
        }
        let g = Growth {
            step: 0.011,
            wobble: 0.34,
            bend: 0.09,
            depth: 3,
            taper: 0.35,
        };
        // Branches keep to the ridges: the folds stay dark channels.
        let inside = |u: [f32; 2]| envelope(u) > 0.25 && fold(u) > 0.15;
        for &u in &placed {
            let soma = web.node(u, true, CORE, 0.014 + 0.014 * rng.next(), 0);
            let n = 3 + ((rng.next() * 3.0) as u32).min(2);
            let a0 = rng.next() * TAU;
            for k in 0..n {
                let bud = Bud {
                    from: soma,
                    p: u,
                    a: a0 + TAU * k as f32 / n as f32 + (rng.next() - 0.5) * 0.9,
                    width: 0.007 + 0.005 * rng.next(),
                    reach: 0.08 + 0.13 * rng.next(),
                    depth: 0,
                };
                dendrite(&mut web, &mut rng, g, bud, CORE, soma, &inside);
            }
            web.somata.push(soma);
        }
        join_tips(&mut web, &mut rng, CORE, 0.06, 0.011, 0.85);
        // Axons out of the cluster in every direction, from the cells
        // furthest out that way.
        let mut ports = Vec::new();
        let mut used: Vec<u32> = Vec::new();
        let count = 16;
        for k in 0..count {
            let a = TAU * k as f32 / count as f32 + (rng.next() - 0.5) * 0.3;
            let dir = [a.cos(), a.sin()];
            let from = web
                .somata
                .iter()
                .copied()
                .filter(|s| !used.contains(s))
                .max_by(|&x, &y| {
                    let (p, q) = (web.nodes[x as usize].p, web.nodes[y as usize].p);
                    let (dp, dq) = (p[0] * dir[0] + p[1] * dir[1], q[0] * dir[0] + q[1] * dir[1]);
                    dp.total_cmp(&dq)
                });
            let Some(from) = from else { break };
            used.push(from);
            let p = web.nodes[from as usize].p;
            let out = (1.04 - (p[0] * dir[0] + p[1] * dir[1])).max(0.12);
            let before = web.nodes.len();
            axon(&mut web, &mut rng, from, None, a, 0.006, 0.011, out, CORE);
            if web.nodes.len() > before {
                ports.push(((web.nodes.len() - 1) as u32, a));
            }
        }
        Tissue { web, ports }
    })
}

/// Places the cluster at `c` with radius `r`, and runs its axons out to
/// the nearest cells of the web in front of them.
fn place_cluster(web: &mut Web, c: [f32; 2], r: f32, step: f32) {
    let t = tissue();
    let base = web.nodes.len() as u32;
    let to_px = |u: [f32; 2]| [c[0] + u[0] * r, c[1] + u[1] * r];
    let min_w = 0.35 * web.unit / 0.5;
    for n in &t.web.nodes {
        web.nodes.push(Node {
            p: to_px(n.p),
            soma: n.soma,
            layer: CORE,
            size: n.size * r,
            cell: n.cell + base,
            edges: Vec::new(),
        });
    }
    for e in &t.web.edges {
        web.edge(
            e.a + base,
            e.b + base,
            e.pts.iter().map(|&u| to_px(u)).collect(),
            e.width.iter().map(|w| (w * r).max(min_w)).collect(),
            CORE,
            e.spiny,
        );
    }
    let core: Vec<u32> = t.web.somata.iter().map(|s| s + base).collect();
    web.somata.extend(core.iter().copied());
    web.layers[CORE as usize] = core;
    let mut rng = rng_for(77, 0);
    for &(port, a) in &t.ports {
        let port = port + base;
        let p = web.nodes[port as usize].p;
        let dir = [a.cos(), a.sin()];
        let to = web
            .somata
            .iter()
            .copied()
            .filter(|&s| {
                let n = &web.nodes[s as usize];
                if n.layer != MID && n.layer != NEAR {
                    return false;
                }
                let (dx, dy) = (n.p[0] - p[0], n.p[1] - p[1]);
                let d = dx.hypot(dy);
                d > r * 0.15 && d < r * 2.6 && (dx * dir[0] + dy * dir[1]) > d * 0.55
            })
            .min_by(|&x, &y| {
                dist(p, web.nodes[x as usize].p).total_cmp(&dist(p, web.nodes[y as usize].p))
            });
        axon(
            web,
            &mut rng,
            port,
            to,
            a,
            1.1 * web.unit,
            step,
            r * 2.4,
            NEAR,
        );
    }
}

/// Targets for `n` particles settling into the cluster: along its fibres,
/// in its cell bodies, and through its volume away from the folds.
pub(crate) fn cluster_targets(ring: Ring, n: usize, rng: &mut Rng, out: &mut Vec<[f32; 2]>) {
    let t = &tissue().web;
    let place = |u: [f32; 2]| [ring.cx + u[0] * ring.r1 * ring.sx, ring.cy - u[1] * ring.r1];
    let mut acc = Vec::with_capacity(t.edges.len());
    let mut total = 0.0;
    for e in &t.edges {
        total += e.length();
        acc.push(total);
    }
    let pick = |rng: &mut Rng, len: usize| ((rng.next() * len as f32) as usize).min(len - 1);
    for _ in 0..n {
        let k = rng.next();
        let u = if k < 0.5 && !t.edges.is_empty() {
            let s = rng.next() * total;
            let e = &t.edges[acc.partition_point(|&a| a < s).min(t.edges.len() - 1)];
            let at = e.at(rng.next() * e.length());
            [
                at[0] + (rng.next() - 0.5) * 0.01,
                at[1] + (rng.next() - 0.5) * 0.01,
            ]
        } else if k < 0.7 && !t.somata.is_empty() {
            let c = &t.nodes[t.somata[pick(rng, t.somata.len())] as usize];
            let (a, d) = (rng.next() * TAU, c.size * 1.3 * rng.next().sqrt());
            [c.p[0] + a.cos() * d, c.p[1] + a.sin() * d]
        } else {
            let mut u = [0.0, 0.0];
            for _ in 0..60 {
                let q = [rng.next() * 2.0 - 1.0, rng.next() * 2.0 - 1.0];
                // Denser towards the middle, so it reads as a mass.
                let depth = 0.35 + 0.65 * (1.0 - (q[0] * q[0] + q[1] * q[1])).max(0.0);
                if rng.next() < envelope(q) * fold(q).powi(3) * depth {
                    u = q;
                    break;
                }
            }
            u
        };
        out.push(place(u));
    }
}

/// A point of light the firing draws this frame: position, radius,
/// strength (the peak it adds) and depth layer.
pub(crate) type Spark = ([f32; 2], f32, f32, u8);

/// Strength and speed (logical pixels a second) of a pulse on each layer.
const GAIN: [f32; LAYERS] = [0.28, 0.62, 0.9, 0.34];
const SPEED: [f32; LAYERS] = [60.0, 95.0, 135.0, 110.0];
/// The most pulses at once in the web, and in the cluster, which would
/// otherwise take them all: it is dense and its cells fire often.
const MAX_PULSES: usize = 420;
const MAX_CORE: usize = 120;

#[derive(Debug, Clone, Copy)]
struct Pulse {
    edge: u32,
    s: f32,
    dir: f32,
    speed: f32,
    energy: f32,
    hops: u8,
}

/// The pulses running through a web.
pub(crate) struct Firing {
    pulses: Vec<Pulse>,
    /// How many of them run on the cluster's fibres.
    in_core: usize,
    rng: Rng,
    due: f32,
    /// The pulses that reached a node this step, and the node.
    arrived: Vec<(u32, Pulse)>,
    /// How far into a surge the field is (0 to 1): pulses run faster and
    /// brighter, carry further and set off more cells, and more run at once.
    surge: f32,
}

impl Firing {
    pub fn new(seed: u64) -> Self {
        Firing {
            pulses: Vec::new(),
            in_core: 0,
            rng: Rng::new(seed),
            due: 0.0,
            arrived: Vec::new(),
            surge: 0.0,
        }
    }

    pub fn clear(&mut self) {
        self.pulses.clear();
        self.in_core = 0;
        self.due = 0.0;
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.pulses.len()
    }

    /// Fires the `n` cells nearest `at` (web pixels) at once, the far
    /// plane's aside: the start of a surge's cascade, which the cells they
    /// reach carry on across the web.
    pub fn burst(&mut self, web: &Web, at: [f32; 2], n: usize, out: &mut Vec<Spark>) {
        let mut cells: Vec<(f32, u32)> = web
            .somata
            .iter()
            .map(|&s| (s, &web.nodes[s as usize]))
            .filter(|(_, c)| c.layer != FAR)
            .map(|(s, c)| ((c.p[0] - at[0]).hypot(c.p[1] - at[1]), s))
            .collect();
        let n = n.min(cells.len());
        if n == 0 {
            return;
        }
        cells.select_nth_unstable_by(n - 1, |a, b| a.0.total_cmp(&b.0));
        for &(_, s) in &cells[..n] {
            self.fire(web, s, 1.0, u32::MAX, out);
        }
    }

    /// Advances by `dt` with `rate` cells starting to fire a second, `surge`
    /// into a surge, and adds what to draw: to `out` what stays lit for a
    /// while (the fibre a pulse has run along, a cell that fires), to
    /// `heads` the pulses themselves, which are drawn for this frame only.
    pub fn step(
        &mut self,
        web: &Web,
        dt: f32,
        rate: f32,
        surge: f32,
        out: &mut Vec<Spark>,
        heads: &mut Vec<Spark>,
    ) {
        self.surge = surge;
        if web.somata.is_empty() {
            return;
        }
        self.due = (self.due + rate * dt).min(8.0);
        while self.due >= 1.0 {
            self.due -= 1.0;
            let s = self.pick(web);
            self.fire(web, s, 1.0, u32::MAX, out);
        }
        let spacing = 0.8 * (web.unit / 0.5).max(0.5);
        let mut i = 0;
        while i < self.pulses.len() {
            let p = self.pulses[i];
            let e = &web.edges[p.edge as usize];
            let len = e.length();
            let next = p.s + p.dir * p.speed * dt;
            let end = next.clamp(0.0, len);
            // The stretch run this frame, as a streak the trails' fade
            // leaves lit behind the pulse, rising to the pulse's head and
            // dimmer than its head, which is drawn on top.
            let r = radius(e.layer, web.unit);
            let n = ((end - p.s).abs() / spacing).ceil().max(1.0) as usize;
            let g = p.energy * GAIN[e.layer as usize] * (1.0 + 0.6 * surge);
            let k = g * spacing / (r * 1.77);
            for j in 1..=n {
                let t = j as f32 / n as f32;
                out.push((e.at(p.s + (end - p.s) * t), r, k * (0.3 + 0.5 * t), e.layer));
            }
            heads.push((e.at(end), r * 1.15, g, e.layer));
            if next < 0.0 || next > len {
                self.pulses.swap_remove(i);
                if e.layer == CORE {
                    self.in_core -= 1;
                }
                self.arrived.push((if p.dir > 0.0 { e.b } else { e.a }, p));
            } else {
                self.pulses[i].s = next;
                i += 1;
            }
        }
        // What they start runs from the next step, so a cascade crosses
        // one fibre a frame.
        let mut arrived = std::mem::take(&mut self.arrived);
        for (node, p) in arrived.drain(..) {
            self.arrive(web, node, p, out);
        }
        self.arrived = arrived;
    }

    /// A cell to fire: by layer first, so the many dim far cells do not
    /// take most of the firing, then any cell of that layer.
    fn pick(&mut self, web: &Web) -> u32 {
        const SHARE: [f32; LAYERS] = [0.12, 0.33, 0.3, 0.25];
        let total: f32 = (0..LAYERS)
            .filter(|&l| !web.layers[l].is_empty())
            .map(|l| SHARE[l])
            .sum();
        let mut k = self.rng.next() * total;
        for (l, cells) in web.layers.iter().enumerate() {
            if cells.is_empty() {
                continue;
            }
            k -= SHARE[l];
            if k <= 0.0 || l == LAYERS - 1 {
                return cells
                    [((self.rng.next() * cells.len() as f32) as usize).min(cells.len() - 1)];
            }
        }
        web.somata[0]
    }

    fn fire(&mut self, web: &Web, soma: u32, energy: f32, except: u32, out: &mut Vec<Spark>) {
        let n = &web.nodes[soma as usize];
        out.push((n.p, n.size * 1.6, energy * GAIN[n.layer as usize], n.layer));
        for &e in &n.edges {
            if e != except {
                self.launch(web, e, soma, energy, 10);
            }
        }
    }

    fn arrive(&mut self, web: &Web, node: u32, p: Pulse, out: &mut Vec<Spark>) {
        let n = &web.nodes[node as usize];
        let layer = web.edges[p.edge as usize].layer;
        let g = GAIN[layer as usize] * p.energy;
        if n.soma {
            out.push((n.p, n.size * 1.3, g * 0.8, n.layer));
            let s = self.surge;
            if p.energy > 0.3 && self.rng.next() < 0.45 + 0.4 * s {
                self.fire(web, node, p.energy * (0.8 + 0.15 * s), p.edge, out);
            }
            return;
        }
        let r = radius(layer, web.unit);
        if n.edges.len() <= 1 {
            out.push((n.p, r * 1.4, g * 0.5, layer));
            return;
        }
        out.push((n.p, r * 1.2, g * 0.45, layer));
        for &e in &n.edges {
            if e != p.edge && self.rng.next() < 0.8 {
                self.launch(web, e, node, p.energy * 0.9, p.hops.saturating_sub(1));
            }
        }
    }

    fn launch(&mut self, web: &Web, edge: u32, from: u32, energy: f32, hops: u8) {
        let e = &web.edges[edge as usize];
        let core = e.layer == CORE;
        let room = 1.0 + 2.0 * self.surge;
        let full = if core {
            self.in_core as f32 >= MAX_CORE as f32 * room
        } else {
            (self.pulses.len() - self.in_core) as f32 >= MAX_PULSES as f32 * room
        };
        if hops == 0 || energy < 0.15 || full {
            return;
        }
        self.in_core += core as usize;
        let forward = e.a == from;
        self.pulses.push(Pulse {
            edge,
            s: if forward { 0.0 } else { e.length() },
            dir: if forward { 1.0 } else { -1.0 },
            speed: SPEED[e.layer as usize]
                * web.unit
                * (0.8 + 0.4 * self.rng.next())
                * (1.0 + 0.7 * self.surge),
            energy,
            hops,
        });
    }
}

/// A pulse's radius on a layer, in half-resolution pixels.
fn radius(layer: u8, unit: f32) -> f32 {
    let k = (unit / 0.5).max(0.5);
    k * match layer {
        FAR => 0.75,
        MID => 0.8,
        _ => 0.9,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wide() -> Web {
        build(
            640,
            400,
            1.0,
            Scene::Empty {
                center: (560.0, 400.0),
                radius: 220.0,
            },
        )
    }

    #[test]
    fn the_web_is_one_network() {
        let web = wide();
        assert!(web.somata.len() > 60, "cells {}", web.somata.len());
        // Most cells reach one another through fibres.
        let mut seen = vec![false; web.nodes.len()];
        let start = web.layers[CORE as usize][0];
        let mut stack = vec![start];
        seen[start as usize] = true;
        while let Some(n) = stack.pop() {
            for &e in &web.nodes[n as usize].edges {
                let e = &web.edges[e as usize];
                for m in [e.a, e.b] {
                    if !seen[m as usize] {
                        seen[m as usize] = true;
                        stack.push(m);
                    }
                }
            }
        }
        // The far cells are a plane of their own, out of focus behind.
        let near: Vec<u32> = web
            .somata
            .iter()
            .copied()
            .filter(|&s| web.nodes[s as usize].layer != FAR)
            .collect();
        let linked = near.iter().filter(|&&s| seen[s as usize]).count();
        assert!(
            linked * 10 >= near.len() * 6,
            "{linked} of {} cells linked to the cluster",
            near.len()
        );
        // Same size and scene, same web.
        assert_eq!(wide().edges.len(), web.edges.len());
    }

    #[test]
    fn the_firing_runs_and_stays_bounded() {
        let web = wide();
        let mut firing = Firing::new(7);
        let (mut out, mut heads) = (Vec::new(), Vec::new());
        let mut drawn = 0;
        for _ in 0..600 {
            out.clear();
            heads.clear();
            firing.step(&web, 1.0 / 30.0, 30.0, 0.0, &mut out, &mut heads);
            drawn += out.len();
            assert!(firing.len() <= MAX_PULSES + MAX_CORE);
            assert!(firing.in_core <= MAX_CORE);
        }
        assert!(
            firing.len() > 10 && drawn > 10_000,
            "{} {drawn}",
            firing.len()
        );
        assert!(out
            .iter()
            .chain(&heads)
            .all(|s| s.2.is_finite() && s.1 > 0.0));
        assert!(!heads.is_empty() && heads.len() <= MAX_PULSES + MAX_CORE);
    }

    #[test]
    fn a_burst_starts_a_cascade_and_a_surge_carries_it() {
        let web = wide();
        let mut drawn = [0usize; 2];
        for (surge, drawn) in [0.0, 1.0].into_iter().zip(drawn.iter_mut()) {
            let mut firing = Firing::new(11);
            let (mut out, mut heads) = (Vec::new(), Vec::new());
            firing.burst(&web, [320.0, 200.0], 30, &mut out);
            // Thirty cells fire at once, each down all its fibres.
            assert!(
                out.len() >= 30 && firing.len() > 60,
                "{} {}",
                out.len(),
                firing.len()
            );
            for _ in 0..90 {
                out.clear();
                heads.clear();
                firing.step(&web, 1.0 / 30.0, 10.0, surge, &mut out, &mut heads);
                *drawn += out.len();
                assert!(firing.len() <= 3 * (MAX_PULSES + MAX_CORE));
            }
        }
        // In a surge the cascade carries further.
        assert!(drawn[1] > drawn[0] * 3 / 2, "{drawn:?}");
    }

    #[test]
    fn particles_settle_inside_the_cluster() {
        let ring = Ring {
            cx: 0.2,
            cy: 0.0,
            r0: 0.3,
            r1: 0.5,
            sx: 0.6,
        };
        let mut out = Vec::new();
        cluster_targets(ring, 5000, &mut Rng::new(3), &mut out);
        assert_eq!(out.len(), 5000);
        let outside = out
            .iter()
            .filter(|t| ((t[0] - 0.2) / (0.5 * 0.6)).hypot(t[1] / 0.5) > 1.08)
            .count();
        assert!(outside < 50, "{outside} outside");
    }
}
