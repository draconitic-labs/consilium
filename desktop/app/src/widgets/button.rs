//! Buttons in three ranks, and the picker (a quiet button that opens a menu
//! below or above itself).
//!
//! Filled is the one thing a screen exists to do; outlined makes or saves
//! something; quiet is words with a surface only under the pointer. Every
//! rank draws rest, hover, pressed, focus and off.

use super::{FOCUS_TOKEN, GLYPH, Glyph, draw_glyph, focus_ring, style};
use crate::tokens::*;
use std::cell::Cell;
use std::time::Duration;
use wisp::event::{Cursor, Event, Key, MouseButton, PointerKind};
use wisp::geom::{Point, Radii, Rect, Size};
use wisp::text::{TextLayout, Weight};
use wisp::ui::access::{Access, AccessAction, Role};
use wisp::ui::{AccessCx, Constraints, Element, EventCx, LayoutCx, PaintCx, Widget};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rank {
    Filled,
    Outlined,
    Quiet,
}

enum Press<M> {
    Msg(M),
    /// A picker: the message carries the button's rectangle in the window.
    Anchor(Box<dyn Fn(Rect) -> M>),
}

/// Where the button was last painted, in window coordinates.
#[derive(Default)]
struct Anchor {
    origin: Cell<Point>,
}

pub struct Btn<M> {
    label: String,
    rank: Rank,
    press: Option<Press<M>>,
    lead: Option<Glyph>,
    trail: Option<Glyph>,
    pad: f32,
    access: Option<String>,
    focus_now: Option<M>,
    laid: TextLayout,
}

pub fn btn<M>(label: impl Into<String>, rank: Rank) -> Btn<M> {
    Btn {
        label: label.into(),
        rank,
        press: None,
        lead: None,
        trail: None,
        pad: if rank == Rank::Quiet { S3 } else { S4 },
        access: None,
        focus_now: None,
        laid: TextLayout::default(),
    }
}

pub fn filled<M>(label: impl Into<String>) -> Btn<M> {
    btn(label, Rank::Filled)
}
pub fn outlined<M>(label: impl Into<String>) -> Btn<M> {
    btn(label, Rank::Outlined)
}
pub fn quiet<M>(label: impl Into<String>) -> Btn<M> {
    btn(label, Rank::Quiet)
}

/// A picker: shows the current value and a chevron; pressing it reports
/// where it is so the menu can open against it.
pub fn picker<M>(value: impl Into<String>, open: impl Fn(Rect) -> M + 'static) -> Btn<M> {
    let mut b = btn(value, Rank::Quiet);
    b.trail = Some(Glyph::ChevronDown);
    b.pad = S2;
    b.press = Some(Press::Anchor(Box::new(open)));
    b
}

impl<M> Btn<M> {
    /// Without a message the button is off; say why somewhere near it.
    pub fn on_press(mut self, m: M) -> Self {
        self.press = Some(Press::Msg(m));
        self
    }
    pub fn on_press_if(mut self, enabled: bool, m: M) -> Self {
        if enabled {
            self.press = Some(Press::Msg(m));
        }
        self
    }
    /// A picker that is off keeps its place and its value.
    pub fn enabled(mut self, on: bool) -> Self {
        if !on {
            self.press = None;
        }
        self
    }
    pub fn lead(mut self, g: Glyph) -> Self {
        self.lead = Some(g);
        self
    }
    /// What a screen reader says, when the label alone is not enough.
    pub fn access_name(mut self, name: impl Into<String>) -> Self {
        self.access = Some(name.into());
        self
    }
    /// Take keyboard focus now; `done` tells the app it happened.
    pub fn focus_now(mut self, want: bool, done: M) -> Self {
        if want {
            self.focus_now = Some(done);
        }
        self
    }

    fn enabled_now(&self) -> bool {
        self.press.is_some()
    }
}

impl<M: Clone + 'static> Btn<M> {
    pub fn el(self) -> Element<M> {
        Element::new(self)
    }
}

impl<M: Clone> Widget<M> for Btn<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        cx.state::<Anchor>();
        self.laid = cx
            .fonts
            .layout(&self.label, &style(SIZE_S, Weight::Medium), None);
        let glyphs = self.lead.iter().chain(self.trail.iter()).count() as f32;
        // A glyph alone makes a square button.
        let natural = if self.label.is_empty() {
            CONTROL
        } else {
            self.pad * 2.0 + self.laid.size.w + glyphs * (GLYPH + S1)
        };
        bc.constrain(Size::new(natural.max(CONTROL), CONTROL))
    }

    fn paint(&self, cx: &mut PaintCx, size: Size) {
        if let Some(a) = cx.state::<Anchor>() {
            a.origin.set(cx.painter.origin());
        }
        if self.focus_now.is_some() {
            cx.request_timer(Duration::ZERO, FOCUS_TOKEN);
        }
        let on = self.enabled_now();
        let (hover, down) = (on && cx.is_hovered(), on && cx.is_active());
        let accent = INK;
        let (bg, border, fg) = match self.rank {
            Rank::Filled if !on => (PRESS, None, INK_3),
            Rank::Filled if down => (CORONA_DOWN, None, ON_CORONA),
            Rank::Filled if hover => (CORONA_HOVER, None, ON_CORONA),
            Rank::Filled => (CORONA, None, ON_CORONA),
            Rank::Outlined if !on => (wisp::Color::TRANSPARENT, Some(LINE), INK_3),
            Rank::Outlined if down => (PRESS, Some(accent), accent),
            Rank::Outlined if hover => (FIELD, Some(accent), accent),
            Rank::Outlined => (wisp::Color::TRANSPARENT, Some(EDGE), accent),
            Rank::Quiet if !on => (wisp::Color::TRANSPARENT, None, INK_3),
            Rank::Quiet if down => (PRESS, None, accent),
            Rank::Quiet if hover => (HOVER, None, accent),
            Rank::Quiet => (wisp::Color::TRANSPARENT, None, INK_2),
        };
        let r = Rect::from_origin_size(Point::ZERO, size);
        cx.painter.fill(r, Radii::all(RADIUS), bg);
        if let Some(b) = border {
            cx.painter.border(r, Radii::all(RADIUS), 1.0, b);
        }
        if cx.is_focused() {
            focus_ring(cx, r, RADIUS);
        }
        let glyph_y = (size.h - GLYPH) * 0.5;
        let mut x = if self.label.is_empty() {
            (size.w - GLYPH) * 0.5 + 2.0
        } else {
            self.pad
        };
        if let Some(g) = self.lead {
            draw_glyph(cx, g, Point::new(x - 2.0, glyph_y), fg);
            x += GLYPH + S1;
        }
        let ty = ((size.h - self.laid.size.h) * 0.5).round();
        cx.painter.text(&self.laid, Point::new(x, ty), fg);
        x += self.laid.size.w + S1;
        if let Some(g) = self.trail {
            draw_glyph(
                cx,
                g,
                Point::new(x, glyph_y),
                if on { INK_3.lerp(fg, 0.5) } else { INK_3 },
            );
        }
    }

    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, size: Size) -> bool {
        if let Event::Timer(FOCUS_TOKEN) = ev {
            cx.request_focus();
            if let Some(m) = self.focus_now.clone() {
                cx.emit(m);
            }
            return true;
        }
        let Some(press) = &self.press else {
            return false;
        };
        let msg = |cx: &mut EventCx<M>| match press {
            Press::Msg(m) => m.clone(),
            Press::Anchor(f) => {
                let origin = cx.state::<Anchor>().origin.get();
                f(Rect::from_origin_size(origin, size))
            }
        };
        match ev {
            Event::Pointer(p) => match p.kind {
                PointerKind::Down(MouseButton::Left) => {
                    cx.capture_pointer();
                    cx.request_paint();
                    true
                }
                PointerKind::Up(MouseButton::Left) if cx.has_capture() => {
                    if p.pos.x >= 0.0 && p.pos.y >= 0.0 && p.pos.x < size.w && p.pos.y < size.h {
                        let m = msg(cx);
                        cx.emit(m);
                    }
                    cx.request_paint();
                    true
                }
                _ => false,
            },
            Event::Key(k) if (k.key == Key::Enter || k.key == Key::Space) && !k.repeat => {
                let m = msg(cx);
                cx.emit(m);
                true
            }
            Event::Key(k) if k.key == Key::Down && matches!(press, Press::Anchor(_)) => {
                let m = msg(cx);
                cx.emit(m);
                true
            }
            Event::Access(AccessAction::Click) => {
                let m = msg(cx);
                cx.emit(m);
                true
            }
            _ => false,
        }
    }

    fn access(&self, _cx: &AccessCx) -> Access {
        Access {
            name: self.access.clone().unwrap_or_else(|| self.label.clone()),
            disabled: !self.enabled_now(),
            ..Access::new(Role::Button)
        }
    }
    fn focusable(&self) -> bool {
        self.enabled_now()
    }
    fn cursor(&self) -> Option<Cursor> {
        self.enabled_now().then_some(Cursor::Pointer)
    }
}
