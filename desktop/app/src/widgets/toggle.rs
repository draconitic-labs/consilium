//! A switch with its label: on or off, applied at once. On and off differ
//! in the knob's place and the track's fill, never in colour alone.

use super::{focus_ring, style};
use crate::tokens::*;
use wisp::event::{Cursor, Event, Key, MouseButton, PointerKind};
use wisp::geom::{Point, Radii, Rect, Size};
use wisp::text::{TextLayout, Weight};
use wisp::ui::access::{Access, AccessAction, Role};
use wisp::ui::{AccessCx, Constraints, Element, EventCx, LayoutCx, PaintCx, Widget};

/// The check's square, and the mark inside it when on.
const BOX: f32 = 14.0;
const MARK: f32 = 6.0;

pub struct Switch<M> {
    label: String,
    on: bool,
    on_toggle: Option<M>,
    laid: TextLayout,
}

pub fn switch<M>(label: impl Into<String>, on: bool, on_toggle: Option<M>) -> Switch<M> {
    Switch {
        label: label.into(),
        on,
        on_toggle,
        laid: TextLayout::default(),
    }
}

impl<M: Clone + 'static> Switch<M> {
    pub fn el(self) -> Element<M> {
        Element::new(self)
    }
}

impl<M: Clone> Widget<M> for Switch<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        self.laid = cx
            .fonts
            .layout(&self.label, &style(SIZE_S, Weight::Medium), None);
        bc.constrain(Size::new(S2 + BOX + S2 + self.laid.size.w + S2, CONTROL))
    }

    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let enabled = self.on_toggle.is_some();
        let hover = enabled && cx.is_hovered();
        let r = Rect::from_origin_size(Point::ZERO, size);
        if hover {
            cx.painter.fill(r, Radii::all(RADIUS), HOVER);
        }
        if cx.is_active() && enabled {
            cx.painter.fill(r, Radii::all(RADIUS), PRESS);
        }
        if cx.is_focused() {
            focus_ring(cx, r, RADIUS);
        }
        // A square that holds a mark while on: shape, not colour alone.
        let b = Rect::new(S2, ((size.h - BOX) * 0.5).round(), BOX, BOX);
        let edge = match (enabled, self.on, hover) {
            (false, _, _) => LINE,
            (true, true, _) => CORONA,
            (true, false, true) => INK,
            (true, false, false) => EDGE,
        };
        cx.painter.border(b, Radii::ZERO, 1.0, edge);
        if self.on {
            let inset = (BOX - MARK) * 0.5;
            cx.painter.fill(
                Rect::new(b.x + inset, b.y + inset, MARK, MARK),
                Radii::ZERO,
                if enabled { CORONA } else { EDGE },
            );
        }
        let label = if !enabled {
            INK_3
        } else if hover || self.on {
            INK
        } else {
            INK_2
        };
        let ty = ((size.h - self.laid.size.h) * 0.5).round();
        cx.painter
            .text(&self.laid, Point::new(S2 + BOX + S2, ty), label);
    }

    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, size: Size) -> bool {
        let Some(m) = self.on_toggle.clone() else {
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
            Event::Key(k) if (k.key == Key::Space || k.key == Key::Enter) && !k.repeat => {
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
            name: self.label.clone(),
            checked: Some(self.on),
            disabled: self.on_toggle.is_none(),
            ..Access::new(Role::Switch)
        }
    }
    fn focusable(&self) -> bool {
        self.on_toggle.is_some()
    }
    fn cursor(&self) -> Option<Cursor> {
        self.on_toggle.is_some().then_some(Cursor::Pointer)
    }
}
