//! The places in the top bar, and the Activity and Terminal tabs of an
//! agent: wide capitals in the display face. The current one is in full ink
//! with a corona bar under it; never a filled pill, which is the filled
//! button's look. Left and Right move between them.

use super::{display, focus_ring, style};
use crate::tokens::*;
use wisp::event::{Cursor, Event, Key, MouseButton, PointerKind};
use wisp::geom::{Point, Radii, Rect, Size};
use wisp::text::{TextLayout, Weight};
use wisp::ui::access::{Access, AccessAction, Role};
use wisp::ui::{AccessCx, Constraints, Element, EventCx, LayoutCx, PaintCx, Widget};

pub struct PlaceTab<M> {
    label: String,
    count: Option<String>,
    current: bool,
    on_press: M,
    on_prev: Option<M>,
    on_next: Option<M>,
    laid: TextLayout,
    laid_count: TextLayout,
}

pub fn place_tab<M>(label: impl Into<String>, current: bool, on_press: M) -> PlaceTab<M> {
    PlaceTab {
        label: label.into(),
        count: None,
        current,
        on_press,
        on_prev: None,
        on_next: None,
        laid: TextLayout::default(),
        laid_count: TextLayout::default(),
    }
}

impl<M: Clone + 'static> PlaceTab<M> {
    /// A number shown after the label, in the least ink.
    pub fn count(mut self, n: Option<usize>) -> Self {
        self.count = n.map(|n| n.to_string());
        self
    }
    pub fn arrows(mut self, prev: Option<M>, next: Option<M>) -> Self {
        self.on_prev = prev;
        self.on_next = next;
        self
    }
    pub fn el(self) -> Element<M> {
        Element::new(self)
    }
}

impl<M: Clone> Widget<M> for PlaceTab<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        self.laid = cx
            .fonts
            .layout(&self.label.to_uppercase(), &display(SIZE_LABEL), None);
        let mut width = S3 * 2.0 + self.laid.size.w;
        if let Some(c) = &self.count {
            self.laid_count = cx.fonts.layout(c, &style(SIZE_XS, Weight::Medium), None);
            width += S2 + self.laid_count.size.w;
        }
        let h = if bc.max.h.is_finite() {
            bc.max.h.min(TOPBAR_H)
        } else {
            40.0
        };
        bc.constrain(Size::new(width, h))
    }

    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let hover = cx.is_hovered();
        let pill = Rect::new(0.0, (size.h - CONTROL) * 0.5, size.w, CONTROL);
        if cx.is_active() {
            cx.painter.fill(pill, Radii::all(RADIUS), PRESS);
        } else if hover && !self.current {
            cx.painter.fill(pill, Radii::all(RADIUS), HOVER);
        }
        if cx.is_focused() {
            focus_ring(cx, pill, RADIUS);
        }
        let ink = if self.current || hover { INK } else { INK_3 };
        let ty = ((size.h - self.laid.size.h) * 0.5).round();
        cx.painter.text(&self.laid, Point::new(S3, ty), ink);
        if self.count.is_some() {
            let cy = ((size.h - self.laid_count.size.h) * 0.5).round();
            cx.painter.text(
                &self.laid_count,
                Point::new(S3 + self.laid.size.w + S2, cy),
                if self.current { CORONA } else { INK_3 },
            );
        }
        if self.current {
            cx.painter.fill(
                Rect::new(S3, size.h - 2.0, size.w - S3 * 2.0, 2.0),
                Radii::all(1.0),
                CORONA,
            );
        }
    }

    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, size: Size) -> bool {
        match ev {
            Event::Pointer(p) => match p.kind {
                PointerKind::Down(MouseButton::Left) => {
                    cx.capture_pointer();
                    cx.request_paint();
                    true
                }
                PointerKind::Up(MouseButton::Left) if cx.has_capture() => {
                    if p.pos.x >= 0.0 && p.pos.y >= 0.0 && p.pos.x < size.w && p.pos.y < size.h {
                        cx.emit(self.on_press.clone());
                    }
                    true
                }
                _ => false,
            },
            Event::Key(k) if k.key == Key::Enter || k.key == Key::Space => {
                cx.emit(self.on_press.clone());
                true
            }
            Event::Key(k) if k.key == Key::Left => {
                if let Some(m) = self.on_prev.clone() {
                    cx.emit(m);
                }
                true
            }
            Event::Key(k) if k.key == Key::Right => {
                if let Some(m) = self.on_next.clone() {
                    cx.emit(m);
                }
                true
            }
            Event::Access(AccessAction::Click) => {
                cx.emit(self.on_press.clone());
                true
            }
            _ => false,
        }
    }

    fn access(&self, _cx: &AccessCx) -> Access {
        let name = match &self.count {
            Some(c) => format!("{} {c}", self.label),
            None => self.label.clone(),
        };
        Access {
            name,
            checked: Some(self.current),
            ..Access::new(Role::RadioButton)
        }
    }
    fn focusable(&self) -> bool {
        true
    }
    fn cursor(&self) -> Option<Cursor> {
        Some(Cursor::Pointer)
    }
}
