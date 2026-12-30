//! The stage's cluster, small: the mark at the head of a conversation or an
//! agent's feed, so the art carries into the views where the work is done.
//! It is the app's logo and icon too: the folded mass of red tissue that
//! forms at the centre of an empty chat, cut from the field
//! (`desktop/icons/cluster/`, which makes `mark.png`). It is the picture of
//! a state that is always also said in words beside it: dim at rest; lit
//! while working, with its cells firing one after another (still when
//! motion is off); a cell at its heart amber while an agent waits for the
//! user, as amber means everywhere else.

use crate::tokens::*;
use std::sync::OnceLock;
use std::time::Instant;
use wisp::geom::{Point, Radii, Rect, Size};
use wisp::image::Image;
use wisp::render::raster::Paint;
use wisp::ui::{Constraints, Element, LayoutCx, PaintCx, Widget};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Rest,
    Working,
    Waiting,
}

pub struct Beacon {
    phase: Phase,
    motion: bool,
    size: f32,
}

/// The object, `size` across.
pub fn beacon(phase: Phase, motion: bool, size: f32) -> Beacon {
    Beacon {
        phase,
        motion,
        size,
    }
}

impl Beacon {
    pub fn el<M: 'static>(self) -> Element<M> {
        Element::new(self)
    }
}

fn seconds(now: Instant) -> f32 {
    static START: OnceLock<Instant> = OnceLock::new();
    now.duration_since(*START.get_or_init(Instant::now))
        .as_secs_f32()
}

/// The mark, drawn at twice the 40 px it is mostly shown at.
fn mark() -> &'static Image {
    static MARK: OnceLock<Image> = OnceLock::new();
    MARK.get_or_init(|| {
        Image::from_png(include_bytes!("../../../icons/cluster/mark.png"))
            .expect("the mark is a valid PNG")
    })
}

/// The mark's brightest cells, as shares of its size (printed by
/// `make_icon.py`), where the firing shows while there is work.
const CELLS: [(f32, f32); 6] = [
    (0.247, 0.577),
    (0.472, 0.34),
    (0.335, 0.714),
    (0.713, 0.369),
    (0.751, 0.575),
    (0.586, 0.484),
];

impl<M> Widget<M> for Beacon {
    fn layout(&mut self, _cx: &mut LayoutCx, bc: Constraints) -> Size {
        bc.constrain(Size::new(self.size, self.size))
    }

    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let d = size.w.min(size.h);
        let o = Point::new((size.w - d) * 0.5, (size.h - d) * 0.5);
        let lit = self.phase != Phase::Rest;
        cx.painter.image(
            mark(),
            Rect::new(o.x, o.y, d, d),
            Radii::all(0.0),
            if lit { 1.0 } else { 0.55 },
        );
        let at = |(x, y): (f32, f32)| Point::new(o.x + x * d, o.y + y * d);

        // Waiting: the cell at its heart turns amber.
        if self.phase == Phase::Waiting {
            let c = at(CELLS[5]);
            glow(cx, c, d * 0.16, ATTENTION, 0.5);
            dot(cx, c, d * 0.06, ATTENTION);
        }

        // While there is work, its cells fire one after another: each
        // flares and fades over a beat.
        if lit && self.motion {
            let t = seconds(cx.now) * 1.6;
            let k = (t.floor() as usize) % CELLS.len();
            let flare = (t.fract() * std::f32::consts::PI).sin();
            glow(cx, at(CELLS[k]), d * 0.14, NEURON_CORE, flare);
            cx.request_anim_frame();
        }
    }
}

/// A soft round light of `color` at `strength` (0 to 1), `r` in radius.
fn glow(cx: &mut PaintCx, c: Point, r: f32, color: wisp::Color, strength: f32) {
    cx.painter.fill(
        Rect::new(c.x - r, c.y - r, r * 2.0, r * 2.0),
        Radii::all(r),
        Paint::Radial {
            center: c,
            radius: r,
            stops: vec![
                (0.0, color.with_alpha(strength)),
                (0.35, color.with_alpha(0.45 * strength)),
                (1.0, color.with_alpha(0.0)),
            ],
        },
    );
}

fn dot(cx: &mut PaintCx, c: Point, r: f32, color: wisp::Color) {
    cx.painter.fill(
        Rect::new(c.x - r, c.y - r, r * 2.0, r * 2.0),
        Radii::all(r),
        color,
    );
}
