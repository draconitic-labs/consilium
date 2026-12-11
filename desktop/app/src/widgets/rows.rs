//! Rows of the index column: saved chats.
//!
//! A row is pressed to open. The current row takes a quiet surface, a
//! semibold name and a short corona bar at its left edge. The time is set in
//! the mono face, so the column of times lines up.

use super::{fit, focus_ring, style};
use crate::tokens::*;
use wisp::Color;
use wisp::event::{Cursor, Event, Key, MouseButton, PointerKind};
use wisp::geom::{Point, Radii, Rect, Size};
use wisp::text::{TextLayout, Weight};
use wisp::ui::access::{Access, AccessAction, Role};
use wisp::ui::{AccessCx, Constraints, Element, EventCx, LayoutCx, PaintCx, Widget};

fn current_bar(cx: &mut PaintCx, x: f32, h: f32, bar_h: f32) {
    cx.painter.fill(
        Rect::new(x, ((h - bar_h) * 0.5).round(), 2.0, bar_h),
        Radii::ZERO,
        CORONA,
    );
}

fn inside(p: Point, s: Size) -> bool {
    p.x >= 0.0 && p.y >= 0.0 && p.x < s.w && p.y < s.h
}

#[derive(Default)]
struct RowState {
    over_delete: bool,
}

/// A saved chat: its title and when it last changed. On hover or focus the
/// time gives way to Delete (the Delete key does the same).
pub struct SessionRow<M> {
    title: String,
    when: String,
    current: bool,
    on_open: M,
    on_delete: Option<M>,
    laid_title: TextLayout,
    laid_when: TextLayout,
    laid_delete: TextLayout,
}

pub fn session_row<M>(
    title: impl Into<String>,
    when: impl Into<String>,
    current: bool,
    on_open: M,
    on_delete: Option<M>,
) -> SessionRow<M> {
    SessionRow {
        title: title.into(),
        when: when.into(),
        current,
        on_open,
        on_delete,
        laid_title: TextLayout::default(),
        laid_when: TextLayout::default(),
        laid_delete: TextLayout::default(),
    }
}

impl<M: Clone + 'static> SessionRow<M> {
    pub fn el(self) -> Element<M> {
        Element::new(self)
    }
}

impl<M> SessionRow<M> {
    fn delete_zone(&self, size: Size) -> Rect {
        let w = self.laid_delete.size.w + S3 * 2.0;
        Rect::new(size.w - w, 0.0, w, size.h)
    }
}

impl<M: Clone> Widget<M> for SessionRow<M> {
    fn layout(&mut self, cx: &mut LayoutCx, bc: Constraints) -> Size {
        cx.state::<RowState>();
        let w = if bc.max.w.is_finite() {
            bc.max.w
        } else {
            INDEX_W
        };
        self.laid_when = cx.fonts.layout(&self.when, &super::mono(SIZE_XS), None);
        self.laid_delete = cx
            .fonts
            .layout("Delete", &style(SIZE_XS, Weight::Medium), None);
        let right = self.laid_when.size.w.max(self.laid_delete.size.w) + S3 * 2.0;
        let weight = if self.current {
            Weight::SemiBold
        } else {
            Weight::Regular
        };
        self.laid_title = fit(
            cx.fonts,
            &self.title,
            &style(SIZE_S, weight),
            w - S4 - right,
        );
        bc.constrain(Size::new(w, ROW))
    }

    fn paint(&self, cx: &mut PaintCx, size: Size) {
        let r = Rect::from_origin_size(Point::ZERO, size);
        let hover = cx.is_hovered();
        let bg = if cx.is_active() {
            PRESS
        } else if hover || self.current {
            HOVER
        } else {
            Color::TRANSPARENT
        };
        cx.painter.fill(r, Radii::all(RADIUS), bg);
        if cx.is_focused() {
            focus_ring(cx, r.inflate(-1.0), RADIUS);
        }
        if self.current {
            current_bar(cx, 0.0, size.h, size.h - S2);
        }
        let ty = ((size.h - self.laid_title.size.h) * 0.5).round();
        cx.painter.text(&self.laid_title, Point::new(S4, ty), INK);
        let reveal = (hover || cx.is_focused()) && self.on_delete.is_some();
        if reveal {
            let over = cx.state::<RowState>().is_some_and(|s| s.over_delete);
            let z = self.delete_zone(size);
            if over {
                cx.painter.fill(
                    z.inflate(-S1),
                    Radii::all(RADIUS_MARK),
                    HOVER.lerp(PRESS, 0.5),
                );
            }
            let dy = ((size.h - self.laid_delete.size.h) * 0.5).round();
            cx.painter.text(
                &self.laid_delete,
                Point::new(z.x + S3, dy),
                if over { WRONG } else { INK_2 },
            );
        } else {
            let dy = ((size.h - self.laid_when.size.h) * 0.5).round();
            cx.painter.text(
                &self.laid_when,
                Point::new(size.w - S3 - self.laid_when.size.w, dy),
                INK_3,
            );
        }
    }

    fn event(&mut self, cx: &mut EventCx<M>, ev: &Event, size: Size) -> bool {
        match ev {
            Event::Pointer(p) => {
                let over = self.on_delete.is_some() && self.delete_zone(size).contains(p.pos);
                let st = cx.state::<RowState>();
                if st.over_delete != over {
                    st.over_delete = over;
                    cx.request_paint();
                }
                match p.kind {
                    PointerKind::Down(MouseButton::Left) => {
                        cx.capture_pointer();
                        cx.request_paint();
                        true
                    }
                    PointerKind::Up(MouseButton::Left) if cx.has_capture() => {
                        if inside(p.pos, size) {
                            match (&self.on_delete, over) {
                                (Some(d), true) => cx.emit(d.clone()),
                                _ => cx.emit(self.on_open.clone()),
                            }
                        }
                        true
                    }
                    PointerKind::Leave => {
                        cx.state::<RowState>().over_delete = false;
                        false
                    }
                    _ => false,
                }
            }
            Event::Key(k) if k.key == Key::Enter || k.key == Key::Space => {
                cx.emit(self.on_open.clone());
                true
            }
            Event::Key(k) if k.key == Key::Delete => {
                if let Some(d) = self.on_delete.clone() {
                    cx.emit(d);
                }
                true
            }
            Event::Access(AccessAction::Click) => {
                cx.emit(self.on_open.clone());
                true
            }
            _ => false,
        }
    }

    fn access(&self, _cx: &AccessCx) -> Access {
        Access {
            name: self.title.clone(),
            description: self.when.clone(),
            checked: Some(self.current),
            ..Access::new(Role::Button)
        }
    }
    fn focusable(&self) -> bool {
        true
    }
    fn cursor(&self) -> Option<Cursor> {
        Some(Cursor::Pointer)
    }
}
