//! Consilium's own widgets, drawn from the tokens. wisp's built-in text
//! field and layout containers are used as they are; everything with a
//! state worth drawing (buttons, pickers, switches, rows, menus, the
//! transcript's text) is here, so every state follows the system.

pub mod beacon;
pub mod button;
pub mod composer;
pub mod dock;
pub mod faces;
pub mod field_view;
pub mod follow;
mod math;
pub mod menu;
pub mod overlay;
pub mod pill;
pub mod rich;
pub mod rows;
pub mod tabs;
pub mod toggle;

use crate::tokens::*;
use std::rc::Rc;
use wisp::geom::{Point, Radii, Rect};
use wisp::render::path::{LineCap, Path};
use wisp::text::{FamilyId, Fonts, TextLayout, TextStyle, Weight};
use wisp::ui::PaintCx;

/// Timer token a widget uses to take keyboard focus a frame after it asks.
pub const FOCUS_TOKEN: u64 = 0x636f_6e73_666f_6375;

/// Keep a single-line caption inside its allocated width. Expose the
/// complete identifier to assistive technology even when abbreviated.
pub fn caption<M: 'static>(value: &str) -> wisp::ui::Element<M> {
    use wisp::geom::Size;
    use wisp::ui::access::{Access, Role};
    use wisp::ui::{AccessCx, Constraints, Element, LayoutCx, Widget};
    struct Caption(String, TextLayout);
    impl<M> Widget<M> for Caption {
        fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
            self.1 = fit(cx.fonts, &self.0, &mono(SIZE_XS), bc.max.w.max(1.0));
            bc.constrain(self.1.size)
        }
        fn paint(&self, cx: &mut PaintCx, _: Size) {
            cx.painter.text(&self.1, Point::ZERO, INK_3);
        }
        fn access(&self, _: &AccessCx) -> Access {
            Access::new(Role::Label).name(self.0.clone())
        }
    }
    Element::new(Caption(value.into(), TextLayout::default()))
}

pub fn style(size: f32, weight: Weight) -> TextStyle {
    TextStyle {
        family: FamilyId::SANS,
        size,
        weight,
        line_height: 1.3,
        ..Default::default()
    }
}

/// The display face, for the name and the capital labels that name a region.
pub fn display(size: f32) -> TextStyle {
    TextStyle {
        family: DISPLAY,
        size,
        weight: Weight::Regular,
        line_height: 1.3,
        ..Default::default()
    }
}

/// A state's dot, centred on `at`. While the thing is live the dot is lit:
/// a glow of its own colour around it.
pub fn state_dot(cx: &mut PaintCx, at: Point, color: wisp::Color, lit: bool) {
    if lit {
        cx.painter.fill(
            Rect::new(at.x - GLOW, at.y - GLOW, GLOW * 2.0, GLOW * 2.0),
            Radii::all(GLOW),
            wisp::render::raster::Paint::Radial {
                center: at,
                radius: GLOW,
                stops: vec![
                    (0.0, color.with_alpha(0.6)),
                    (0.45, color.with_alpha(0.22)),
                    (1.0, color.with_alpha(0.0)),
                ],
            },
        );
    }
    let r = DOT * 0.5;
    cx.painter.fill(
        Rect::new(at.x - r, at.y - r, DOT, DOT),
        Radii::all(r),
        color,
    );
}

pub fn mono(size: f32) -> TextStyle {
    TextStyle {
        family: FamilyId::MONO,
        size,
        weight: Weight::Regular,
        line_height: 1.4,
        ..Default::default()
    }
}

/// One line of `text` no wider than `max_w`, ending in an ellipsis when cut.
pub fn fit(fonts: &mut Fonts, text: &str, style: &TextStyle, max_w: f32) -> TextLayout {
    let first = text.lines().next().unwrap_or("");
    let full = fonts.layout(first, style, None);
    if full.size.w <= max_w || max_w <= 0.0 {
        return full;
    }
    let bounds: Vec<usize> = first
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(first.len()))
        .collect();
    let (mut lo, mut hi) = (0usize, bounds.len() - 1);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let candidate = format!("{}…", first[..bounds[mid]].trim_end());
        if fonts.layout(&candidate, style, None).size.w <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    fonts.layout(&format!("{}…", first[..bounds[lo]].trim_end()), style, None)
}

/// Corner brackets around `r`, arms `arm` long: what marks the chosen one
/// of a row of things, like a sight's reticle.
pub fn brackets(cx: &mut PaintCx, r: Rect, arm: f32, color: wisp::Color) {
    let (l, t, rr, b) = (
        r.x.round(),
        r.y.round(),
        (r.x + r.w).round() - 1.0,
        (r.y + r.h).round() - 1.0,
    );
    for (x, y, sx, sy) in [
        (l, t, 1.0, 1.0),
        (rr, t, -1.0, 1.0),
        (l, b, 1.0, -1.0),
        (rr, b, -1.0, -1.0),
    ] {
        let hx = if sx > 0.0 { x } else { x - arm + 1.0 };
        let vy = if sy > 0.0 { y } else { y - arm + 1.0 };
        cx.painter
            .fill(Rect::new(hx, y, arm, 1.0), Radii::ZERO, color);
        cx.painter
            .fill(Rect::new(x, vy, 1.0, arm), Radii::ZERO, color);
    }
}

/// The keyboard focus outline: two pixels of corona, a pixel outside.
pub fn focus_ring(cx: &mut PaintCx, r: Rect, radius: f32) {
    cx.painter.border(
        r.inflate(FOCUS_WIDTH + 1.0),
        Radii::all(radius + FOCUS_WIDTH + 1.0),
        FOCUS_WIDTH,
        CORONA,
    );
}

/// Plain glyphs for the controls everyone reads, drawn in one stroke weight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glyph {
    Plus,
    ChevronDown,
    ChevronRight,
    Close,
    Clip,
    Copy,
    Thought,
    Activity,
    Details,
    Context(Option<u8>),
}

pub const GLYPH: f32 = 16.0;

pub fn draw_glyph(cx: &mut PaintCx, g: Glyph, at: Point, color: wisp::Color) {
    let (x, y) = (at.x, at.y);
    let mut p = Path::new();
    match g {
        Glyph::Activity => {
            p.move_to(x + 2.0, y + 4.0)
                .line_to(x + 6.0, y + 8.0)
                .line_to(x + 2.0, y + 12.0);
            p.move_to(x + 8.0, y + 12.0).line_to(x + 14.0, y + 12.0);
        }
        Glyph::Details => {
            for (offset, top) in [(3.0, 9.0), (8.0, 3.0), (13.0, 6.0)] {
                p.move_to(x + offset, y + top).line_to(x + offset, y + 13.0);
            }
        }
        Glyph::Thought => {
            p.move_to(x + 5.5, y + 11.0)
                .cubic_to(x + 0.6, y + 11.0, x, y + 5.4, x + 4.2, y + 5.0)
                .cubic_to(x + 4.4, y + 1.6, x + 9.7, y + 0.7, x + 11.0, y + 4.4)
                .cubic_to(x + 15.5, y + 4.3, x + 16.0, y + 11.0, x + 11.0, y + 11.0)
                .line_to(x + 8.5, y + 11.0);
            for (dx, dy) in [(6.5, 13.0), (3.7, 14.4)] {
                cx.painter.fill(
                    Rect::new(x + dx - 0.9, y + dy - 0.9, 1.8, 1.8),
                    Radii::all(0.9),
                    color,
                );
            }
        }
        Glyph::Context(percent) => {
            cx.painter.border(
                Rect::new(x + 1.0, y + 1.0, 14.0, 14.0),
                Radii::all(7.0),
                2.0,
                if percent.is_some() { EDGE } else { INK_3 },
            );
            let Some(n) = percent else { return };
            if n == 0 {
                return;
            }
            p.move_to(x + 8.0, y + 2.0);
            for i in 1..=n {
                let angle = std::f32::consts::TAU * f32::from(i) / 100.0;
                p.line_to(x + 8.0 + 6.0 * angle.sin(), y + 8.0 - 6.0 * angle.cos());
            }
            cx.painter.path(
                &Rc::new(p),
                Some((2.0, LineCap::Round)),
                if n >= 90 { ATTENTION } else { CORONA },
            );
            return;
        }
        Glyph::Plus => {
            p.move_to(x + 8.0, y + 3.5).line_to(x + 8.0, y + 12.5);
            p.move_to(x + 3.5, y + 8.0).line_to(x + 12.5, y + 8.0);
        }
        Glyph::ChevronDown => {
            p.move_to(x + 4.5, y + 6.5)
                .line_to(x + 8.0, y + 10.0)
                .line_to(x + 11.5, y + 6.5);
        }
        Glyph::ChevronRight => {
            p.move_to(x + 6.5, y + 4.5)
                .line_to(x + 10.0, y + 8.0)
                .line_to(x + 6.5, y + 11.5);
        }
        Glyph::Close => {
            p.move_to(x + 4.5, y + 4.5).line_to(x + 11.5, y + 11.5);
            p.move_to(x + 11.5, y + 4.5).line_to(x + 4.5, y + 11.5);
        }
        Glyph::Copy => {
            // Two sheets, one over the other.
            p.move_to(x + 6.0, y + 3.5)
                .line_to(x + 12.5, y + 3.5)
                .line_to(x + 12.5, y + 10.0);
            p.move_to(x + 3.5, y + 6.0)
                .line_to(x + 10.0, y + 6.0)
                .line_to(x + 10.0, y + 12.5)
                .line_to(x + 3.5, y + 12.5)
                .line_to(x + 3.5, y + 6.0);
        }
        Glyph::Clip => {
            // A paper clip: two nested rounded loops.
            p.move_to(x + 10.5, y + 5.0).line_to(x + 10.5, y + 11.0);
            p.cubic_to(x + 10.5, y + 14.0, x + 5.5, y + 14.0, x + 5.5, y + 11.0);
            p.line_to(x + 5.5, y + 4.0);
            p.cubic_to(x + 5.5, y + 1.5, x + 9.0, y + 1.5, x + 9.0, y + 4.0);
            p.line_to(x + 9.0, y + 10.5);
            p.cubic_to(x + 9.0, y + 12.0, x + 7.0, y + 12.0, x + 7.0, y + 10.5);
            p.line_to(x + 7.0, y + 5.0);
        }
    }
    cx.painter
        .path(&Rc::new(p), Some((1.5, LineCap::Round)), color);
}
