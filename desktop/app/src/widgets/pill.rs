//! A status line in the top bar: a state's dot and a few words, set as
//! telemetry rather than in a capsule. The dot is lit only while the thing it
//! stands for is live. One with a message can be pressed, and shows a
//! hairline box under the pointer; one without is only read.

use super::{focus_ring, state_dot, style};
use crate::tokens::*;
use wisp::Color;
use wisp::event::{Cursor, Event, Key, MouseButton, PointerKind};
use wisp::geom::{Point, Radii, Rect, Size};
use wisp::text::{TextLayout, Weight};
use wisp::ui::access::{Access, AccessAction, Role};
use wisp::ui::{AccessCx, Constraints, Element, EventCx, LayoutCx, PaintCx, Widget};

pub const PILL_H: f32 = 26.0;

pub struct Pill<M> {
    words: String,
    dot: Color,
    lit: bool,
    on_press: Option<M>,
    laid: TextLayout,
}

pub fn pill<M>(words: impl Into<String>, dot: Color, lit: bool) -> Pill<M> {
    Pill {
        words: words.into(),
        dot,
        lit,
        on_press: None,
        laid: TextLayout::default(),
    }
}

impl<M: Clone + 'static> Pill<M> {
    pub fn on_press(mut self, m: M) -> Self {
        self.on_press = Some(m);
        self
    }
    pub fn el(self) -> Element<M> {
        Element::new(self)
    }
}

impl<M: Clone> Widget<M> for Pill<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        self.laid = cx
            .fonts
            .layout(&self.words, &style(SIZE_XS, Weight::Medium), None);
        bc.constrain(Size::new(S3 + DOT + S2 + self.laid.size.w + S3, PILL_H))
    }

    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let r = Rect::from_origin_size(Point::ZERO, size);
        let radii = Radii::all(RADIUS);
        let pressable = self.on_press.is_some();
        if pressable && cx.is_active() {
            cx.painter.fill(r, radii, PRESS);
        } else if pressable && cx.is_hovered() {
            cx.painter.fill(r, radii, HOVER);
            cx.painter.border(r, radii, 1.0, EDGE);
        }
        if cx.is_focused() {
            focus_ring(cx, r, RADIUS);
        }
        state_dot(
            cx,
            Point::new(S3 + DOT * 0.5, size.h * 0.5),
            self.dot,
            self.lit,
        );
        let ty = ((size.h - self.laid.size.h) * 0.5).round();
        let ink = if self.lit { INK } else { INK_2 };
        cx.painter
            .text(&self.laid, Point::new(S3 + DOT + S2, ty), ink);
    }

    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, size: Size) -> bool {
        let Some(m) = self.on_press.clone() else {
            return false;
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
                        cx.emit(m);
                    }
                    true
                }
                _ => false,
            },
            Event::Key(k) if k.key == Key::Enter || k.key == Key::Space => {
                cx.emit(m);
                true
            }
            Event::Access(AccessAction::Click) => {
                cx.emit(m);
                true
            }
            _ => false,
        }
    }

    fn access(&self, _cx: &AccessCx) -> Access {
        Access {
            name: self.words.clone(),
            ..Access::new(if self.on_press.is_some() {
                Role::Button
            } else {
                Role::Label
            })
        }
    }
    fn focusable(&self) -> bool {
        self.on_press.is_some()
    }
    fn cursor(&self) -> Option<Cursor> {
        self.on_press.as_ref().map(|_| Cursor::Pointer)
    }
}
